//! Embedded Vite SPA bundle served via `include_dir`.

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, Uri, header};
use include_dir::{Dir, include_dir};

static DIST_DIR: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../../web/dist");

/// Verify that the compiled-in `web/dist/` directory contains `index.html`
/// (`docs/web.md`: fail on startup rather than serving a blank page).
pub fn verify_embedded_assets() -> Result<(), &'static str> {
    if DIST_DIR.get_file("index.html").is_none() {
        return Err("embedded web assets are missing web/dist/index.html; run `just web-build`");
    }
    Ok(())
}

/// Serve a static asset path if present, otherwise fall back to `index.html` for
/// client-side SPA routes (`/settings`, `/skills`, `/memory`, `/tasks`).
pub fn serve_spa_uri(uri: &Uri) -> Response<Body> {
    let raw = uri.path().trim_start_matches('/');
    if !raw.is_empty()
        && let Some(file) = DIST_DIR.get_file(raw)
    {
        let cache = if raw.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return build_asset_response(mime_for_path(raw), cache, file.contents());
    }

    match DIST_DIR.get_file("index.html") {
        Some(index) => {
            build_asset_response("text/html; charset=utf-8", "no-cache", index.contents())
        }
        None => Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Body::from("embedded web UI is missing"))
            .unwrap_or_else(|_| Response::new(Body::empty())),
    }
}

fn build_asset_response(
    mime: &'static str,
    cache: &'static str,
    bytes: &'static [u8],
) -> Response<Body> {
    let mut resp = Response::new(Body::from(bytes));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

fn mime_for_path(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or_default();
    match ext.to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "json" | "map" => "application/json; charset=utf-8",
        "woff2" => "font/woff2",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}
