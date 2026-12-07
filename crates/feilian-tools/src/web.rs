//! `web_search` and `fetch_url`: process-local web retrieval with SSRF guards.

use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::time::Duration;

use feilian_provider::ToolDefinition;
use regex::Regex;
use reqwest::Url;
use serde_json::{Value, json};

use crate::{Tool, ToolContext, ToolOutput, required_str};

const MAX_FETCH_CHARS: usize = 20_000;
const MAX_REDIRECTS: usize = 5;

pub struct WebSearch;
pub struct FetchUrl;

impl Tool for WebSearch {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "web_search".to_owned(),
            description: "Search the web for up-to-date information and documentation.\n\n\
                          CRITICAL REQUIREMENT:\n\
                          - After answering based on search results, include a Sources section listing \
                          relevant URLs as markdown hyperlinks: [Title](URL)."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum results to return (default 5, max 10)",
                        "minimum": 1,
                        "maximum": 10
                    }
                },
                "required": ["query"]
            }),
        }
    }

    fn is_read_only(&self, _arguments: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _arguments: &Value) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let query = match required_str("web_search", &arguments, "query") {
                Ok(q) => q.trim(),
                Err(error) => return ToolOutput::error(error.to_string()),
            };
            if query.is_empty() {
                return ToolOutput::error("query must not be empty");
            }
            let limit = arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| usize::try_from(n).unwrap_or(5).clamp(1, 10))
                .unwrap_or(5);

            if let Some(endpoint) = &ctx.search_endpoint {
                return query_json_search(ctx, endpoint, query, limit).await;
            }
            query_ddg_html(ctx, query, limit).await
        })
    }
}

impl Tool for FetchUrl {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "fetch_url".to_owned(),
            description: "Fetches content from a specified HTTP/HTTPS URL and converts HTML to readable text.\n\n\
                          Usage notes:\n\
                          - The URL must be a fully-formed valid http:// or https:// URL.\n\
                          - Private/loopback network hosts are blocked.\n\
                          - If the URL redirects to a different host, the redirect target is returned \
                          so you can inspect and decide whether to fetch it."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "URL to fetch"
                    }
                },
                "required": ["url"]
            }),
        }
    }

    fn is_read_only(&self, _arguments: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _arguments: &Value) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let raw_url = match required_str("fetch_url", &arguments, "url") {
                Ok(url) => url.trim(),
                Err(error) => return ToolOutput::error(error.to_string()),
            };

            let mut current = match Url::parse(raw_url) {
                Ok(url) => url,
                Err(error) => return ToolOutput::error(format!("invalid URL: {error}")),
            };
            if !matches!(current.scheme(), "http" | "https") {
                return ToolOutput::error("only http and https URLs are supported");
            }

            let initial_host = current.host_str().map(str::to_ascii_lowercase);

            for _ in 0..=MAX_REDIRECTS {
                if let Err(reason) = validate_public_target(&current).await {
                    return ToolOutput::error(reason);
                }
                let response = match ctx
                    .http_client
                    .get(current.clone())
                    .timeout(Duration::from_secs(20))
                    .send()
                    .await
                {
                    Ok(resp) => resp,
                    Err(error) => return ToolOutput::error(format!("fetch failed: {error}")),
                };

                if response.status().is_redirection() {
                    let Some(loc) = response
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                    else {
                        return ToolOutput::error("redirect response missing Location header");
                    };
                    let next = match current.join(loc) {
                        Ok(url) => url,
                        Err(error) => {
                            return ToolOutput::error(format!("invalid redirect URL: {error}"));
                        }
                    };
                    let next_host = next.host_str().map(str::to_ascii_lowercase);
                    if next_host != initial_host {
                        return ToolOutput::success(format!(
                            "Redirected to a different host: {next}\nCall fetch_url with that URL if you want to retrieve it."
                        ));
                    }
                    current = next;
                    continue;
                }

                if !response.status().is_success() {
                    return ToolOutput::error(format!(
                        "HTTP {} fetching {}",
                        response.status().as_u16(),
                        current
                    ));
                }

                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let body = match response.text().await {
                    Ok(text) => text,
                    Err(error) => {
                        return ToolOutput::error(format!("failed reading body: {error}"));
                    }
                };

                let rendered =
                    if content_type.contains("html") || body.trim_start().starts_with('<') {
                        html_to_text(&body)
                    } else {
                        body
                    };

                return clip_web_output(rendered);
            }

            ToolOutput::error("too many redirects")
        })
    }
}

async fn query_json_search(
    ctx: &ToolContext,
    endpoint: &str,
    query: &str,
    limit: usize,
) -> ToolOutput {
    let mut req = ctx
        .http_client
        .get(endpoint)
        .query(&[("q", query), ("format", "json")])
        .timeout(Duration::from_secs(15));
    if let Some(key) = &ctx.search_api_key {
        req = req.bearer_auth(key);
    }
    let response = match req.send().await {
        Ok(resp) => resp,
        Err(error) => return ToolOutput::error(format!("search request failed: {error}")),
    };
    if !response.status().is_success() {
        return ToolOutput::error(format!(
            "search returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let body: Value = match response.json().await {
        Ok(v) => v,
        Err(error) => return ToolOutput::error(format!("invalid search JSON: {error}")),
    };
    let Some(results) = body.get("results").and_then(Value::as_array) else {
        return ToolOutput::success("no search results");
    };
    let lines: Vec<String> = results
        .iter()
        .take(limit)
        .filter_map(|item| {
            let title = item.get("title").and_then(Value::as_str)?;
            let url = item.get("url").and_then(Value::as_str)?;
            let snippet = item
                .get("content")
                .or_else(|| item.get("snippet"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(format!("- [{title}]({url})\n  {snippet}"))
        })
        .collect();
    if lines.is_empty() {
        ToolOutput::success("no search results")
    } else {
        ToolOutput::success(lines.join("\n"))
    }
}

async fn query_ddg_html(ctx: &ToolContext, query: &str, limit: usize) -> ToolOutput {
    let response = match ctx
        .http_client
        .get("https://html.duckduckgo.com/html/")
        .query(&[("q", query)])
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(error) => return ToolOutput::error(format!("web search failed: {error}")),
    };
    if !response.status().is_success() {
        return ToolOutput::error(format!(
            "web search returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let html = match response.text().await {
        Ok(text) => text,
        Err(error) => return ToolOutput::error(format!("failed reading search response: {error}")),
    };
    let results = parse_ddg_results(&html, limit);
    if results.is_empty() {
        return ToolOutput::success("no search results found");
    }
    ToolOutput::success(results.join("\n"))
}

pub(crate) fn parse_ddg_results(html: &str, limit: usize) -> Vec<String> {
    let Ok(link_re) =
        Regex::new(r#"(?is)<a[^>]*class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
    else {
        return Vec::new();
    };
    link_re
        .captures_iter(html)
        .take(limit)
        .map(|cap| {
            let url = cap.get(1).map(|m| m.as_str()).unwrap_or_default();
            let title = strip_tags(cap.get(2).map(|m| m.as_str()).unwrap_or_default());
            format!("- [{title}]({url})")
        })
        .collect()
}

pub(crate) async fn validate_public_target(url: &Url) -> Result<(), String> {
    let Some(host) = url.host_str() else {
        return Err("URL has no host".to_owned());
    };
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return Err(format!("refusing to fetch loopback host: {host}"));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_disallowed_ip(ip) {
            return Err(format!("refusing to fetch private/local IP: {ip}"));
        }
        return Ok(());
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| format!("DNS resolution failed for {host}: {error}"))?;
    for addr in addrs {
        if is_disallowed_ip(addr.ip()) {
            return Err(format!(
                "refusing to fetch {host}: resolves to private/local address {}",
                addr.ip()
            ));
        }
    }
    Ok(())
}

pub(crate) fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
        }
    }
}

pub(crate) fn html_to_text(html: &str) -> String {
    let mut cleaned = html.to_owned();
    for tag in ["script", "style", "noscript"] {
        let pattern = format!(r"(?is)<{tag}\b[^>]*>.*?</{tag}>");
        if let Ok(re) = Regex::new(&pattern) {
            cleaned = re.replace_all(&cleaned, " ").into_owned();
        }
    }
    let with_breaks = match Regex::new(r"(?i)</?(p|div|br|li|h[1-6]|tr)[^>]*>") {
        Ok(re) => re.replace_all(&cleaned, "\n").into_owned(),
        Err(_) => cleaned,
    };
    let plain = strip_tags(&with_breaks);
    plain
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_tags(input: &str) -> String {
    let stripped = match Regex::new(r"<[^>]+>") {
        Ok(re) => re.replace_all(input, "").into_owned(),
        Err(_) => input.to_owned(),
    };
    stripped
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn clip_web_output(text: String) -> ToolOutput {
    if text.chars().count() <= MAX_FETCH_CHARS {
        return ToolOutput::success(text);
    }
    let kept: String = text.chars().take(MAX_FETCH_CHARS).collect();
    ToolOutput::success(kept).with_notice(format!(
        "response truncated at {MAX_FETCH_CHARS} characters"
    ))
}
