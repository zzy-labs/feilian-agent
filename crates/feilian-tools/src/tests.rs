use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use feilian_store::{NewSession, Store};
use serde_json::json;

use crate::web::{html_to_text, is_disallowed_ip, parse_ddg_results};
use crate::{ToolContext, ToolError, ToolRegistry};

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("mkdir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ctx_in(workspace: &Path) -> (ToolContext, Arc<Store>, String) {
    let store = Arc::new(Store::open_in_memory().expect("store"));
    let session = store
        .create_session(NewSession {
            title: "tools-test".to_owned(),
            cwd: workspace.display().to_string(),
            provider: None,
            model: None,
            parent_id: None,
        })
        .expect("session");
    let ctx = ToolContext::new(workspace, &session.id, Arc::clone(&store));
    (ctx, store, session.id)
}

#[test]
fn builtin_registry_stays_within_core_cap() {
    let registry = ToolRegistry::with_builtins();
    let names: Vec<String> = registry.definitions().into_iter().map(|d| d.name).collect();
    assert!(names.len() <= 15);
    assert_eq!(
        names,
        vec![
            "exec_command",
            "read_file",
            "write_file",
            "edit_file",
            "search_files",
            "web_search",
            "fetch_url",
            "update_plan",
            "session_search",
            "memory",
            "skill_view",
        ]
    );
    assert!(registry.is_concurrency_safe("read_file", &json!({})));
    assert!(registry.is_concurrency_safe("search_files", &json!({})));
    assert!(!registry.is_concurrency_safe("edit_file", &json!({})));
    assert!(!registry.is_concurrency_safe("exec_command", &json!({})));
}

#[tokio::test]
async fn unknown_tool_is_an_error() {
    let ws = TempWorkspace::new("feilian-tools-unknown");
    let (ctx, _, _) = ctx_in(ws.path());
    let registry = ToolRegistry::with_builtins();
    assert!(matches!(
        registry.execute(&ctx, "nope", json!({})).await,
        Err(ToolError::UnknownTool(_))
    ));
}

#[tokio::test]
async fn read_before_write_and_edit_lifecycle() {
    let ws = TempWorkspace::new("feilian-tools-rw");
    let (ctx, _, _) = ctx_in(ws.path());
    let registry = ToolRegistry::with_builtins();

    // Creating a new file succeeds without a prior read.
    let created = registry
        .execute(
            &ctx,
            "write_file",
            json!({ "file_path": "hello.txt", "content": "line1\nline2\nline3\n" }),
        )
        .await
        .expect("write");
    assert!(!created.is_error, "{}", created.content);

    // Editing a file already created on disk by external code requires read_file first.
    std::fs::write(ws.path().join("external.txt"), "alpha\nbeta\ngamma\n").expect("write");
    let blocked_edit = registry
        .execute(
            &ctx,
            "edit_file",
            json!({
                "file_path": "external.txt",
                "old_string": "beta",
                "new_string": "BETA"
            }),
        )
        .await
        .expect("edit");
    assert!(blocked_edit.is_error);
    assert!(blocked_edit.content.contains("read_file"));

    let read = registry
        .execute(&ctx, "read_file", json!({ "file_path": "external.txt" }))
        .await
        .expect("read");
    assert!(!read.is_error);
    assert!(read.content.contains("2\tbeta"));

    let edited = registry
        .execute(
            &ctx,
            "edit_file",
            json!({
                "file_path": "external.txt",
                "old_string": "beta",
                "new_string": "BETA"
            }),
        )
        .await
        .expect("edit");
    assert!(!edited.is_error, "{}", edited.content);
    assert_eq!(
        std::fs::read_to_string(ws.path().join("external.txt")).expect("read"),
        "alpha\nBETA\ngamma\n"
    );
}

#[tokio::test]
async fn write_and_edit_refuse_workspace_escape() {
    let ws = TempWorkspace::new("feilian-tools-escape");
    let (ctx, _, _) = ctx_in(ws.path());
    let registry = ToolRegistry::with_builtins();

    let escaped = registry
        .execute(
            &ctx,
            "write_file",
            json!({ "file_path": "../escaped.txt", "content": "nope" }),
        )
        .await
        .expect("write");
    assert!(escaped.is_error);
    assert!(escaped.content.contains("outside workspace"));
}

#[tokio::test]
async fn search_files_supports_glob_and_regex_content() {
    let ws = TempWorkspace::new("feilian-tools-search");
    std::fs::create_dir_all(ws.path().join("src")).expect("mkdir");
    std::fs::write(ws.path().join("src/a.rs"), "fn alpha() {}\nfn beta() {}\n").expect("write");
    std::fs::write(ws.path().join("src/b.txt"), "fn ignored_ext() {}\n").expect("write");

    let (ctx, _, _) = ctx_in(ws.path());
    let registry = ToolRegistry::with_builtins();

    let globbed = registry
        .execute(&ctx, "search_files", json!({ "glob": "*.rs" }))
        .await
        .expect("glob");
    assert!(!globbed.is_error);
    assert!(globbed.content.contains("a.rs"));
    assert!(!globbed.content.contains("b.txt"));

    let grepped = registry
        .execute(
            &ctx,
            "search_files",
            json!({ "pattern": "fn beta", "output_mode": "content" }),
        )
        .await
        .expect("grep");
    assert!(!grepped.is_error);
    assert!(grepped.content.contains("a.rs:2:fn beta() {}"));
}

#[tokio::test]
async fn session_search_and_update_plan_hit_store() {
    let ws = TempWorkspace::new("feilian-tools-store");
    let (ctx, store, session_id) = ctx_in(ws.path());
    store
        .append_message(&session_id, "user", "we decided on bwrap isolation")
        .expect("msg");

    let registry = ToolRegistry::with_builtins();
    let hits = registry
        .execute(&ctx, "session_search", json!({ "query": "bwrap" }))
        .await
        .expect("search");
    assert!(!hits.is_error);
    assert!(hits.content.contains("bwrap"));

    let plan = registry
        .execute(
            &ctx,
            "update_plan",
            json!({
                "todos": [
                    { "content": "Run checks", "status": "in_progress", "activeForm": "Running checks" },
                    { "content": "Ship PR", "status": "pending", "activeForm": "Shipping PR" }
                ]
            }),
        )
        .await
        .expect("plan");
    assert!(!plan.is_error, "{}", plan.content);
    let saved = store.plan(&session_id).expect("query").expect("plan");
    assert!(saved.contains("Run checks"));
}

#[test]
fn ssrf_and_html_helpers_work() {
    assert!(is_disallowed_ip("127.0.0.1".parse::<IpAddr>().expect("ip")));
    assert!(is_disallowed_ip("10.0.0.1".parse::<IpAddr>().expect("ip")));
    assert!(is_disallowed_ip(
        "169.254.169.254".parse::<IpAddr>().expect("ip")
    ));
    assert!(!is_disallowed_ip("1.1.1.1".parse::<IpAddr>().expect("ip")));

    let text = html_to_text(
        "<html><script>alert(1)</script><body><h1>Hello</h1><p>World &amp; Co</p></body></html>",
    );
    assert_eq!(text, "Hello\nWorld & Co");

    let links = parse_ddg_results(
        r#"<a class="result__a" href="https://example.com">Example &amp; Docs</a>"#,
        5,
    );
    assert_eq!(links, vec!["- [Example & Docs](https://example.com)"]);
}

#[tokio::test]
async fn edit_file_checks_uniqueness_replace_all_and_staleness() {
    let ws = TempWorkspace::new("feilian-tools-edit-edge");
    std::fs::write(ws.path().join("dup.txt"), "foo\nbar\nfoo\n").expect("write");
    let (ctx, _, _) = ctx_in(ws.path());
    let registry = ToolRegistry::with_builtins();

    registry
        .execute(&ctx, "read_file", json!({ "file_path": "dup.txt" }))
        .await
        .expect("read");

    let non_unique = registry
        .execute(
            &ctx,
            "edit_file",
            json!({ "file_path": "dup.txt", "old_string": "foo", "new_string": "baz" }),
        )
        .await
        .expect("edit");
    assert!(non_unique.is_error);
    assert!(non_unique.content.contains("2 matches"));

    let replaced = registry
        .execute(
            &ctx,
            "edit_file",
            json!({
                "file_path": "dup.txt",
                "old_string": "foo",
                "new_string": "baz",
                "replace_all": true
            }),
        )
        .await
        .expect("replace_all");
    assert!(!replaced.is_error, "{}", replaced.content);
    assert_eq!(
        std::fs::read_to_string(ws.path().join("dup.txt")).expect("read"),
        "baz\nbar\nbaz\n"
    );

    // Simulate external disk edit updating mtime after last read.
    if let Ok(mut guard) = ctx.read_files.lock() {
        for val in guard.values_mut() {
            *val = Some(std::time::UNIX_EPOCH);
        }
    }
    let stale = registry
        .execute(
            &ctx,
            "edit_file",
            json!({ "file_path": "dup.txt", "old_string": "bar", "new_string": "BAR" }),
        )
        .await
        .expect("stale");
    assert!(stale.is_error);
    assert!(stale.content.contains("modified on disk"));
}

#[tokio::test]
async fn read_file_handles_pagination_empty_and_binary() {
    let ws = TempWorkspace::new("feilian-tools-read-edge");
    std::fs::write(ws.path().join("lines.txt"), "one\ntwo\nthree\nfour\n").expect("write");
    std::fs::write(ws.path().join("empty.txt"), "").expect("write");
    std::fs::write(ws.path().join("bin.dat"), b"\x00\x01\x02").expect("write");

    let (ctx, _, _) = ctx_in(ws.path());
    let registry = ToolRegistry::with_builtins();

    let paged = registry
        .execute(
            &ctx,
            "read_file",
            json!({ "file_path": "lines.txt", "offset": 2, "limit": 2 }),
        )
        .await
        .expect("paged");
    assert!(!paged.is_error);
    assert!(paged.content.contains("2\ttwo"));
    assert!(paged.content.contains("3\tthree"));
    assert!(!paged.content.contains("4\tfour"));

    let empty = registry
        .execute(&ctx, "read_file", json!({ "file_path": "empty.txt" }))
        .await
        .expect("empty");
    assert!(!empty.is_error);
    assert!(!empty.notices.is_empty());

    let bin = registry
        .execute(&ctx, "read_file", json!({ "file_path": "bin.dat" }))
        .await
        .expect("bin");
    assert!(bin.is_error);
    assert!(bin.content.contains("binary"));
}

#[tokio::test]
async fn update_plan_rejects_multiple_in_progress_and_fetch_blocks_ssrf() {
    let ws = TempWorkspace::new("feilian-tools-plan-ssrf");
    let (ctx, _, _) = ctx_in(ws.path());
    let registry = ToolRegistry::with_builtins();

    let bad_plan = registry
        .execute(
            &ctx,
            "update_plan",
            json!({
                "todos": [
                    { "content": "A", "status": "in_progress", "activeForm": "A" },
                    { "content": "B", "status": "in_progress", "activeForm": "B" }
                ]
            }),
        )
        .await
        .expect("plan");
    assert!(bad_plan.is_error);

    for bad_url in [
        "http://127.0.0.1:8080/secret",
        "http://localhost/admin",
        "file:///etc/passwd",
    ] {
        let fetched = registry
            .execute(&ctx, "fetch_url", json!({ "url": bad_url }))
            .await
            .expect("fetch");
        assert!(fetched.is_error, "url should be blocked: {bad_url}");
    }
}
