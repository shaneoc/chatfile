use super::*;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

fn config(dir: &Path) -> ToolConfig {
    ToolConfig {
        enabled: true,
        network: false,
        allow_shell: false,
        work_dir: dir.to_path_buf(),
        allowed_tools: None,
        sandbox: SandboxConfig::default(),
        max_tool_output_bytes: MAX_TOOL_OUTPUT,
        reasoning_history: ReasoningHistory::default(),
    }
}

/// A session with only the given provider-tier settings set (everything
/// else at the built-in defaults).
fn test_session(
    max_tool_output_bytes: Option<usize>,
    reasoning_history: ReasoningHistory,
    allowed_tools: Option<Vec<String>>,
) -> Session {
    Session {
        provider: None,
        profile: None,
        mode: None,
        endpoint: crate::llm::DEFAULT_ENDPOINT.to_string(),
        model: crate::config::DEFAULT_MODEL.to_string(),
        api_key: None,
        max_output_tokens: None,
        max_tool_output_bytes,
        reasoning_history,
        scope: None,
        context_limit: None,
        auto_compact_percent: None,
        compact_activate_percent: None,
        system_prompt: None,
        compaction_prompt: None,
        mode_switch_prompt: None,
        allowed_tools,
        sandbox: SandboxConfig::default(),
    }
}

#[test]
fn tool_config_for_session_applies_session_settings() {
    let dir = TempDir::new().unwrap();
    let fm = parser::Frontmatter::default();
    let file = dir.path().join("c.chat.md");
    let s = test_session(
        Some(123),
        ReasoningHistory::None,
        Some(vec!["read_file".into(), "bash".into()]),
    );
    let cfg = ToolConfig::for_session(&fm, &file, &s);
    assert_eq!(cfg.max_tool_output_bytes, 123);
    assert_eq!(cfg.reasoning_history, ReasoningHistory::None);
    assert_eq!(
        cfg.allowed_tools.as_deref(),
        Some(["read_file".to_string(), "bash".to_string()].as_slice())
    );

    // An unset cap falls back to the built-in default; an unset allow-list
    // leaves all built-in tools enabled.
    let s = Session {
        max_tool_output_bytes: None,
        allowed_tools: None,
        ..s
    };
    let cfg = ToolConfig::for_session(&fm, &file, &s);
    assert_eq!(cfg.max_tool_output_bytes, MAX_TOOL_OUTPUT);
    assert_eq!(cfg.allowed_tools, None);
}

#[test]
fn tool_config_for_session_resolves_work_dir_from_scope() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("c.chat.md");
    let canonical = dir.path().canonicalize().unwrap();
    let s = test_session(None, ReasoningHistory::ActiveTurn, None);

    // `folder` (the frontmatter default): the file's own directory.
    let fm = parser::Frontmatter::default();
    let cfg = ToolConfig::for_session(&fm, &file, &s);
    assert_eq!(cfg.work_dir, canonical);

    // An explicit `scope: vault` with no project root falls back to the
    // file's directory.
    let fm = parser::Frontmatter {
        scope: parser::Scope::Vault,
        ..Default::default()
    };
    let cfg = ToolConfig::for_session(&fm, &file, &s);
    assert_eq!(cfg.work_dir, canonical);
}

// -----------------------------------------------------------------------
// resolve_safe_path
// -----------------------------------------------------------------------

#[test]
fn resolve_safe_path_accepts_relative_paths() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.txt"), "x").unwrap();
    let got = resolve_safe_path(dir.path(), "a.txt").unwrap();
    assert_eq!(got, dir.path().canonicalize().unwrap().join("a.txt"));
}

#[test]
fn resolve_safe_path_nonexistent_nested_path_resolves() {
    let dir = TempDir::new().unwrap();
    let got = resolve_safe_path(dir.path(), "a/b/c.txt").unwrap();
    assert_eq!(got, dir.path().canonicalize().unwrap().join("a/b/c.txt"));
}

#[test]
fn resolve_safe_path_rejects_empty_absolute_and_dotdot() {
    let dir = TempDir::new().unwrap();
    assert!(resolve_safe_path(dir.path(), "").is_err());
    assert!(resolve_safe_path(dir.path(), "   ").is_err());
    assert!(resolve_safe_path(dir.path(), "/etc/passwd").is_err());
    assert!(resolve_safe_path(dir.path(), "../sibling.txt").is_err());
    // `..` in the middle of a path is rejected too.
    assert!(resolve_safe_path(dir.path(), "a/../../b").is_err());
}

#[test]
fn resolve_safe_path_rejects_symlink_escape() {
    let dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "top secret").unwrap();
    // A symlinked directory inside the work dir pointing outside.
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    assert!(resolve_safe_path(dir.path(), "link/secret.txt").is_err());
    // A symlinked file pointing outside.
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        dir.path().join("file_link"),
    )
    .unwrap();
    assert!(resolve_safe_path(dir.path(), "file_link").is_err());
}

// -----------------------------------------------------------------------
// File tools
// -----------------------------------------------------------------------

#[tokio::test]
async fn write_and_read_file_round_trip() {
    let dir = TempDir::new().unwrap();
    let cfg = config(dir.path());
    let out = execute(
        "write_file",
        r#"{"path": "deep/dir/notes.md", "content": "one\ntwo\nthree"}"#,
        &cfg,
    )
    .await;
    assert!(out.starts_with("Wrote"), "{out}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("deep/dir/notes.md")).unwrap(),
        "one\ntwo\nthree"
    );
    let out = execute("read_file", r#"{"path": "deep/dir/notes.md"}"#, &cfg).await;
    assert_eq!(
        out,
        "1 | one\n2 | two\n3 | three\n(3 lines total, showing 1-3)\n"
    );
}

#[tokio::test]
async fn read_file_window_and_past_end() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("n.txt"), "a\nb\nc\nd\ne").unwrap();
    let cfg = config(dir.path());
    let out = execute(
        "read_file",
        r#"{"path": "n.txt", "start_line": 2, "limit": 2}"#,
        &cfg,
    )
    .await;
    assert_eq!(out, "2 | b\n3 | c\n(5 lines total, showing 2-3)\n");
    let out = execute("read_file", r#"{"path": "n.txt", "start_line": 99}"#, &cfg).await;
    assert!(out.contains("past the end"), "{out}");
}

#[tokio::test]
async fn read_file_rejects_binary_and_outside() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("bin.dat"), [0u8, 1, 2]).unwrap();
    let cfg = config(dir.path());
    let out = execute("read_file", r#"{"path": "bin.dat"}"#, &cfg).await;
    assert!(out.contains("binary"), "{out}");
    let out = execute("read_file", r#"{"path": "/etc/passwd"}"#, &cfg).await;
    assert!(out.starts_with("Error:"), "{out}");
}

#[tokio::test]
async fn edit_file_requires_unique_match() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("e.txt"), "foo\nbar\nfoo\n").unwrap();
    let cfg = config(dir.path());

    // Two matches: refused.
    let out = execute(
        "edit_file",
        r#"{"path": "e.txt", "old_text": "foo", "new_text": "qux"}"#,
        &cfg,
    )
    .await;
    assert!(out.contains("matches 2 times"), "{out}");

    // Zero matches: refused with a hint.
    let out = execute(
        "edit_file",
        r#"{"path": "e.txt", "old_text": "nope", "new_text": "x"}"#,
        &cfg,
    )
    .await;
    assert!(out.contains("not found"), "{out}");

    // Unique match: applied exactly once.
    let out = execute(
        "edit_file",
        r#"{"path": "e.txt", "old_text": "bar", "new_text": "baz"}"#,
        &cfg,
    )
    .await;
    assert!(out.starts_with("Edited"), "{out}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("e.txt")).unwrap(),
        "foo\nbaz\nfoo\n"
    );
}

#[tokio::test]
async fn list_files_skips_dotfiles_and_target() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::create_dir_all(dir.path().join("target")).unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join(".hidden"), "x").unwrap();
    std::fs::write(dir.path().join("keep.txt"), "12345").unwrap();
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").unwrap();
    let cfg = config(dir.path());
    let out = execute("list_files", r#"{"subdir": "."}"#, &cfg).await;
    assert!(out.contains("keep.txt  5"), "{out}");
    assert!(out.contains("src/main.rs  12"), "{out}");
    assert!(!out.contains(".git"), "{out}");
    assert!(!out.contains("target"), "{out}");
    assert!(!out.contains(".hidden"), "{out}");
}

#[tokio::test]
async fn search_files_is_case_insensitive_and_capped() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("a.txt"),
        "Hello world\nnothing\nHELLO again",
    )
    .unwrap();
    let cfg = config(dir.path());
    let out = execute("search_files", r#"{"query": "hello"}"#, &cfg).await;
    assert_eq!(out, "a.txt:1: Hello world\na.txt:3: HELLO again\n");

    // Cap at 50 matches.
    let mut many = String::new();
    for i in 0..60 {
        many.push_str(&format!("needle line {i}\n"));
    }
    std::fs::write(dir.path().join("b.txt"), many).unwrap();
    let out = execute("search_files", r#"{"query": "needle"}"#, &cfg).await;
    assert!(out.contains("truncated at 50 matches"), "{out}");
    let lines: Vec<&str> = out.lines().filter(|l| l.starts_with('b')).collect();
    assert_eq!(lines.len(), 50);
}

#[tokio::test]
async fn repo_map_and_find_references_tools_work() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("a.rs"),
        "pub struct Thing {\n    pub x: u32,\n}\n\nimpl Thing {\n    pub fn make() -> Self {\n        Self { x: 1 }\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("t_test.rs"),
        "pub fn t() {}\n\n#[cfg(test)]\nmod tests {\n    fn inner() {}\n}\n",
    )
    .unwrap();
    let cfg = config(dir.path());

    let out = execute("repo_map", "{}", &cfg).await;
    assert!(out.contains("== a.rs =="), "{out}");
    assert!(out.contains("pub struct Thing L1-L3"), "{out}");
    assert!(out.contains("impl Thing L5-L9"), "{out}");
    assert!(out.contains("pub fn make() -> Self L6-L8"), "{out}");

    let out = execute("find_references", r#"{"symbol": "Thing"}"#, &cfg).await;
    assert!(out.contains("a.rs:1 [def]:"), "{out}");
    assert!(out.contains("a.rs:5 [def]:"), "{out}");

    let out = execute("find_references", r#"{"symbol": "make"}"#, &cfg).await;
    assert!(out.contains("a.rs:6 [def]:"), "{out}");

    // Errors are reported as text, never panicked.
    let out = execute("find_references", r#"{"symbol": ""}"#, &cfg).await;
    assert!(out.contains("'symbol' is empty"), "{out}");
    let out = execute("repo_map", r#"{"subdir": "../outside"}"#, &cfg).await;
    assert!(out.starts_with("Error:"), "{out}");

    // Test code is excluded by default and included on request.
    let out = execute("repo_map", "{}", &cfg).await;
    assert!(!out.contains("t_test.rs"), "{out}");
    let out = execute("repo_map", r#"{"include_tests": true}"#, &cfg).await;
    assert!(out.contains("== t_test.rs =="), "{out}");
    assert!(out.contains("mod tests L4-L6"), "{out}");
}

#[tokio::test]
async fn unknown_tool_and_bad_json_report_errors() {
    let dir = TempDir::new().unwrap();
    let cfg = config(dir.path());
    let out = execute("nope", "{}", &cfg).await;
    assert!(out.contains("unknown tool"), "{out}");
    let out = execute("read_file", "not json", &cfg).await;
    assert!(out.contains("invalid JSON"), "{out}");
}

#[tokio::test]
async fn tool_output_truncated_at_custom_byte_limit() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("big.txt"), "x".repeat(100)).unwrap();
    let mut cfg = config(dir.path());
    cfg.max_tool_output_bytes = 32;
    let out = execute("read_file", r#"{"path": "big.txt"}"#, &cfg).await;
    assert!(out.ends_with("\n[truncated]"), "{out}");
    let kept = out.strip_suffix("\n[truncated]").unwrap();
    assert!(
        kept.len() <= 32,
        "kept {len} bytes: {out:?}",
        len = kept.len()
    );
    // The cut happened in the middle of the content.
    assert!(kept.starts_with("1 | xxx"), "{out}");
}

#[tokio::test]
async fn tool_output_below_custom_limit_is_untouched() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("small.txt"), "abc").unwrap();
    let mut cfg = config(dir.path());
    cfg.max_tool_output_bytes = 64;
    let out = execute("read_file", r#"{"path": "small.txt"}"#, &cfg).await;
    assert_eq!(out, "1 | abc\n(1 lines total, showing 1-1)\n");
}

#[tokio::test]
async fn tool_output_default_limit_still_truncates_oversized() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("huge.txt"), "x".repeat(30_000)).unwrap();
    let cfg = config(dir.path());
    let out = execute("read_file", r#"{"path": "huge.txt"}"#, &cfg).await;
    assert!(out.ends_with("\n[truncated]"), "{}", out.len());
    let kept = out.strip_suffix("\n[truncated]").unwrap();
    assert!(kept.len() <= MAX_TOOL_OUTPUT, "kept {} bytes", kept.len());
}

// -----------------------------------------------------------------------
// Schemas and frontmatter gating
// -----------------------------------------------------------------------

#[test]
fn tool_schemas_follow_config() {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(dir.path());

    let names: Vec<String> = tool_schemas(&cfg)
        .iter()
        .map(|v| v["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        names,
        vec![
            "list_files",
            "read_file",
            "read_pdf",
            "write_file",
            "edit_file",
            "search_files",
            "repo_map",
            "find_references"
        ]
    );

    cfg.network = true;
    let names: Vec<String> = tool_schemas(&cfg)
        .iter()
        .map(|v| v["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names.last(), Some(&"fetch_url".to_string()));

    cfg.allow_shell = true;
    let names: Vec<String> = tool_schemas(&cfg)
        .iter()
        .map(|v| v["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names.last(), Some(&"bash".to_string()));

    cfg.enabled = false;
    assert!(tool_schemas(&cfg).is_empty());
}

#[test]
fn tool_schemas_filtered_by_the_session_allow_list() {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(dir.path());

    // The session's resolved allow-list (mode → profile → provider)
    // restricts what is advertised to the model; the frontmatter gates
    // (`network` / `allow_shell`) still apply on top.
    cfg.allowed_tools = Some(vec!["read_file".into(), "bash".into()]);
    cfg.allow_shell = true;
    let names: Vec<String> = tool_schemas(&cfg)
        .iter()
        .map(|v| v["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["read_file", "bash"]);

    // A named tool that fails its gate is dropped, not an error.
    cfg.allowed_tools = Some(vec!["bash".into(), "fetch_url".into()]);
    let names: Vec<String> = tool_schemas(&cfg)
        .iter()
        .map(|v| v["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["bash"]);

    // An empty allow-list advertises nothing.
    cfg.allowed_tools = Some(vec![]);
    assert!(tool_schemas(&cfg).is_empty());
}

#[tokio::test]
async fn fetch_url_gated_by_network_flag() {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(dir.path());
    let out = execute("fetch_url", r#"{"url": "https://x.test"}"#, &cfg).await;
    assert!(out.contains("network access is disabled"), "{out}");

    cfg.network = true;
    let out = execute("fetch_url", r#"{"url": "ftp://x.test"}"#, &cfg).await;
    assert!(out.contains("only http(s)"), "{out}");
}

#[tokio::test]
async fn bash_gated_by_allow_shell_flag() {
    let dir = TempDir::new().unwrap();
    let cfg = config(dir.path());
    let out = execute("bash", r#"{"command": "echo hi"}"#, &cfg).await;
    assert!(out.contains("allow_shell"), "{out}");
}

/// Run a `bash` tool call in the real sandbox when bwrap is installed;
/// skip otherwise.
async fn sandboxed(command_json: &str, dir: &Path, network: bool) -> Option<String> {
    let ok = std::process::Command::new("bwrap")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("skipping: bwrap not installed (e.g. `apt install bubblewrap`)");
        return None;
    }
    let mut cfg = config(dir);
    cfg.allow_shell = true;
    cfg.network = network;
    Some(execute("bash", command_json, &cfg).await)
}

#[tokio::test]
async fn bash_runs_in_sandbox_when_enabled() {
    let dir = TempDir::new().unwrap();
    let Some(out) = sandboxed(r#"{"command": "echo hello && pwd"}"#, dir.path(), false).await
    else {
        return;
    };
    assert!(out.starts_with("exit code: 0"), "{out}");
    assert!(out.contains("hello"), "{out}");
    // The sandboxed cwd is the working directory.
    let cwd = dir
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(out.contains(&cwd), "{out}");
}

#[tokio::test]
async fn bash_reports_nonzero_exit_codes() {
    let dir = TempDir::new().unwrap();
    let Some(out) = sandboxed(r#"{"command": "echo oops >&2; exit 3"}"#, dir.path(), false).await
    else {
        return;
    };
    assert!(out.starts_with("exit code: 3"), "{out}");
    assert!(out.contains("oops"), "{out}");
}

// -----------------------------------------------------------------------
// The multi-turn loop (mock server)
// -----------------------------------------------------------------------

/// A one-shot-per-connection mock LLM server: each accepted connection
/// gets the next canned response; request bodies are captured.
async fn mock_server(responses: Vec<Vec<u8>>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&bodies);
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut remaining = responses;
        while let Ok((mut sock, _)) = listener.accept().await {
            if remaining.is_empty() {
                break;
            }
            let raw = remaining.remove(0);
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                match sock.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos + 4]).to_string();
                    let body_len = head
                        .lines()
                        .find_map(|l| {
                            let l = l.trim().to_ascii_lowercase();
                            l.strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    let have = buf.len() - (pos + 4);
                    let need = body_len.saturating_sub(have);
                    if need > 0 {
                        let mut rest = vec![0u8; need];
                        let _ = sock.read_exact(&mut rest).await;
                        buf.extend_from_slice(&rest);
                    }
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buf).to_string();
            if let Some(pos) = text.find("\r\n\r\n") {
                captured.lock().unwrap().push(text[pos + 4..].to_string());
            }
            let _ = sock.write_all(&raw).await;
            let _ = sock.flush().await;
        }
    });
    (format!("http://{addr}/v1/chat/completions"), bodies)
}

fn sse(body: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}")
        .into_bytes()
}

const TOOL_CALL_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\": \\\"hello.txt\\\", \\\"content\\\": \\\"hi there\\\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: [DONE]\n\n";

/// A tool-call response that also streams reasoning content first.
const REASONING_TOOL_CALL_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me write the file.\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\": \\\"hello.txt\\\", \\\"content\\\": \\\"hi there\\\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: [DONE]\n\n";

const FINAL_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Done writing.\"}}]}\n\n\
data: [DONE]\n\n";

const STOP_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"All good.\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";

const CONTENT_FILTERED_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Some answer.\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\n\
data: [DONE]\n\n";

const UNKNOWN_FINISH_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Odd end.\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop_with_tools\"}]}\n\n\
data: [DONE]\n\n";

/// A response cut off at the output-token limit mid-stream: partial content
/// and a tool call whose id and arguments are both incomplete.
const LENGTH_TRUNCATED_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"Partial answ\",\"tool_calls\":[{\"index\":0,\"id\":\"call_9\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"path\\\": \\\"x.txt\\\"\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n\
data: [DONE]\n\n";

#[tokio::test]
async fn run_turn_executes_tool_call_then_finalizes() {
    let dir = TempDir::new().unwrap();
    let (url, bodies) = mock_server(vec![sse(TOOL_CALL_RESPONSE), sse(FINAL_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());

    let mut events = Vec::new();
    run_turn(
        &client,
        vec![Message::user("write hello.txt")],
        &cfg,
        None,
        |ev| {
            events.push(format!("{ev:?}"));
            true
        },
    )
    .await
    .unwrap();

    // The tool ran: the file exists with the right content.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
        "hi there"
    );
    // Events: a ToolResult between two ResponseEnds, then final content.
    let tool_idx = events
        .iter()
        .position(|e| e.contains("ToolResult"))
        .expect("a ToolResult event");
    assert!(events[tool_idx].contains("write_file"));
    assert!(events[tool_idx].contains("call_1"));
    let ends = events.iter().filter(|e| e.contains("ResponseEnd")).count();
    assert_eq!(ends, 2);
    assert!(
        events
            .iter()
            .any(|e| e.contains("Content(\"Done writing.\")"))
    );

    // The second request carried the assistant tool call and the tool
    // result message.
    let b = bodies.lock().unwrap();
    assert_eq!(b.len(), 2);
    let v: Json = serde_json::from_str(&b[1]).unwrap();
    let roles: Vec<&str> = v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, vec!["user", "assistant", "tool"]);
    assert_eq!(v["messages"][1]["tool_calls"][0]["id"], "call_1");
    assert_eq!(v["messages"][2]["tool_call_id"], "call_1");
    // The tool message carries the write_file output, not the content.
    assert_eq!(v["messages"][2]["content"], "Wrote 8 bytes to hello.txt\n");
}

#[tokio::test]
async fn run_turn_resends_reasoning_on_intermediate_assistant_message() {
    let dir = TempDir::new().unwrap();
    let (url, bodies) =
        mock_server(vec![sse(REASONING_TOOL_CALL_RESPONSE), sse(FINAL_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());

    run_turn(
        &client,
        vec![Message::user("write hello.txt")],
        &cfg,
        None,
        |_| true,
    )
    .await
    .unwrap();

    // The follow-up request re-sends the response's reasoning on the
    // intermediate assistant message.
    let b = bodies.lock().unwrap();
    assert_eq!(b.len(), 2);
    let v: Json = serde_json::from_str(&b[1]).unwrap();
    assert_eq!(
        v["messages"][1]["reasoning_content"],
        "Let me write the file."
    );
}

#[tokio::test]
async fn run_turn_omits_reasoning_when_history_is_none() {
    let dir = TempDir::new().unwrap();
    let (url, bodies) =
        mock_server(vec![sse(REASONING_TOOL_CALL_RESPONSE), sse(FINAL_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None);
    let mut cfg = config(dir.path());
    cfg.reasoning_history = ReasoningHistory::None;

    run_turn(
        &client,
        vec![Message::user("write hello.txt")],
        &cfg,
        None,
        |_| true,
    )
    .await
    .unwrap();

    // Under `none` the follow-up request carries no reasoning content.
    let b = bodies.lock().unwrap();
    assert_eq!(b.len(), 2);
    let v: Json = serde_json::from_str(&b[1]).unwrap();
    assert!(v["messages"][1].get("reasoning_content").is_none());
}

#[tokio::test]
async fn run_turn_plain_response_needs_no_tools() {
    let dir = TempDir::new().unwrap();
    let (url, bodies) = mock_server(vec![sse(FINAL_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());

    let mut content = String::new();
    run_turn(&client, vec![Message::user("hi")], &cfg, None, |ev| {
        if let LoopEvent::Content(s) = ev {
            content.push_str(s);
        }
        true
    })
    .await
    .unwrap();
    assert_eq!(content, "Done writing.");
    // One request, no tools in the body (tools disabled? no — enabled,
    // but the response simply had no tool calls).
    let b = bodies.lock().unwrap();
    assert_eq!(b.len(), 1);
}

#[tokio::test]
async fn run_turn_stops_at_max_iterations() {
    let dir = TempDir::new().unwrap();
    let responses = vec![sse(TOOL_CALL_RESPONSE); MAX_TOOL_ITERATIONS];
    let (url, _) = mock_server(responses).await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());

    let err = run_turn(&client, vec![Message::user("loop")], &cfg, None, |_| true)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains(&MAX_TOOL_ITERATIONS.to_string()),
        "{err}"
    );
}

#[tokio::test]
async fn run_turn_stops_when_callback_returns_false() {
    let dir = TempDir::new().unwrap();
    let (url, _) = mock_server(vec![sse(FINAL_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());

    // The callback refuses after the first event: the loop must stop
    // cleanly without error.
    let mut seen = 0usize;
    run_turn(&client, vec![Message::user("hi")], &cfg, None, |_| {
        seen += 1;
        false
    })
    .await
    .unwrap();
    assert!(seen >= 1);
}

#[tokio::test]
async fn run_turn_reports_finish_reasons_on_response_end() {
    let dir = TempDir::new().unwrap();
    let (url, _) = mock_server(vec![
        sse(STOP_RESPONSE),
        sse(CONTENT_FILTERED_RESPONSE),
        sse(UNKNOWN_FINISH_RESPONSE),
    ])
    .await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());

    // One plain response per run_turn: collect the finish each ResponseEnd
    // reports.
    let mut finishes = Vec::new();
    for prompt in ["one", "two", "three"] {
        run_turn(&client, vec![Message::user(prompt)], &cfg, None, |ev| {
            if let LoopEvent::ResponseEnd { finish, .. } = ev {
                finishes.push(finish.clone());
            }
            true
        })
        .await
        .unwrap();
    }
    assert_eq!(finishes[0], FinishReason::Stop);
    assert_eq!(finishes[1], FinishReason::ContentFilter);
    assert_eq!(finishes[2], FinishReason::Unknown("stop_with_tools".into()));
    // The unknown value is a non-fatal warning, not an error.
    assert!(finishes[2].warning().is_some());
    assert!(FinishReason::Stop.warning().is_none());
    assert!(FinishReason::ContentFilter.warning().is_none());
}

#[tokio::test]
async fn run_turn_length_finish_does_not_execute_partial_calls() {
    let dir = TempDir::new().unwrap();
    let (url, bodies) = mock_server(vec![sse(LENGTH_TRUNCATED_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());

    let mut events = Vec::new();
    run_turn(&client, vec![Message::user("go")], &cfg, None, |ev| {
        events.push(format!("{ev:?}"));
        true
    })
    .await
    .unwrap();

    // The partial call is reported on ResponseEnd with the Length finish...
    let end = events
        .iter()
        .find(|e| e.contains("ResponseEnd"))
        .expect("a ResponseEnd event");
    assert!(end.contains("Length"), "{end}");
    assert!(end.contains("call_9"), "{end}");
    // ...but it must not be executed: no ToolResult event, the file was
    // never written, and no follow-up request was made.
    assert!(!events.iter().any(|e| e.contains("ToolResult")));
    assert!(!dir.path().join("x.txt").exists());
    assert_eq!(bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn run_turn_sends_max_tokens_when_set() {
    let dir = TempDir::new().unwrap();
    let (url, bodies) = mock_server(vec![sse(STOP_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None).with_max_output_tokens(Some(123));
    let cfg = config(dir.path());

    run_turn(&client, vec![Message::user("hi")], &cfg, None, |_| true)
        .await
        .unwrap();
    let v: Json = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
    assert_eq!(v["max_tokens"], 123);
}

#[tokio::test]
async fn run_turn_omits_max_tokens_when_unset() {
    let dir = TempDir::new().unwrap();
    let (url, bodies) = mock_server(vec![sse(STOP_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());

    run_turn(&client, vec![Message::user("hi")], &cfg, None, |_| true)
        .await
        .unwrap();
    let v: Json = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
    assert!(v.get("max_tokens").is_none());
}

/// A tool-call response that also reports token usage (100 total) in its
/// final chunk.
const TOOL_CALL_USAGE_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\": \\\"hello.txt\\\", \\\"content\\\": \\\"hi there\\\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: {\"choices\":[],\"usage\":{\"prompt_tokens\":60,\"completion_tokens\":40,\"total_tokens\":100}}\n\n\
data: [DONE]\n\n";

/// The compaction summary response (with its own usage report).
const COMPACT_SUMMARY_RESPONSE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"**Goal** write a file. **Next steps** nothing.\"}}]}\n\n\
data: {\"choices\":[],\"usage\":{\"prompt_tokens\":30,\"completion_tokens\":20,\"total_tokens\":50}}\n\n\
data: [DONE]\n\n";

#[tokio::test]
async fn run_turn_mid_loop_stages_auto_compaction_when_usage_crosses_threshold() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("c.chat.md");
    std::fs::write(&file, "**User**\n\nwrite hello.txt\n").unwrap();

    let (url, bodies) = mock_server(vec![
        sse(TOOL_CALL_USAGE_RESPONSE),
        sse(COMPACT_SUMMARY_RESPONSE),
        sse(FINAL_RESPONSE),
    ])
    .await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());
    // context_limit 100 with the default 80% → threshold 80; the tool-call
    // response reports 100 total tokens, so the loop must stage a compaction
    // (stage 1) before its next request.
    let ac = AutoCompact {
        file: file.clone(),
        context_limit: Some(100),
        auto_compact_percent: None,
        compact_activate_percent: None,
        system_prompt: "be terse".into(),
        compact_prompt: None,
        model: "test-model".into(),
    };

    let mut events = Vec::new();
    run_turn(
        &client,
        vec![Message::user("write hello.txt")],
        &cfg,
        Some(&ac),
        |ev| {
            events.push(format!("{ev:?}"));
            // Persist like the CLI does: the compaction re-reads the file.
            match ev {
                LoopEvent::ResponseEnd { tool_calls, finish } => {
                    if !tool_calls.is_empty() {
                        let turn = assistant_turn(
                            "test-model",
                            "",
                            "",
                            tool_calls,
                            finish.is_length(),
                            finish.is_content_filter(),
                            None,
                        );
                        append_turn(&file, &turn).unwrap();
                    }
                }
                LoopEvent::ToolResult {
                    id, name, output, ..
                } => {
                    append_turn(&file, &tool_turn(name, id, output)).unwrap();
                }
                _ => {}
            }
            true
        },
    )
    .await
    .unwrap();

    // The tool ran before the compaction...
    assert_eq!(
        std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
        "hi there"
    );
    // ...and the compaction status events were emitted around it.
    let start = events
        .iter()
        .position(|e| e.contains("CompactionStart"))
        .expect("a CompactionStart event");
    let done = events
        .iter()
        .position(|e| e.contains("CompactionDone"))
        .expect("a CompactionDone event");
    assert!(start < done, "{events:?}");

    // Both staged turns are persisted: the `compact: pending` request and
    // the summary (carrying its usage as the tokens: count).
    let conv = parser::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(conv.turns.len(), 5);
    assert_eq!(conv.turns[3].meta.compact, parser::CompactState::Pending);
    assert_eq!(conv.turns[4].role, parser::Role::Assistant);
    assert_eq!(conv.turns[4].meta.tokens, Some(50));

    // The follow-up request is the warm phase: the full history with the
    // staged pair skipped (the prompt, the assistant tool call, and its
    // result), under the overlaid system prompt.
    let b = bodies.lock().unwrap();
    assert_eq!(b.len(), 3);
    let v: Json = serde_json::from_str(&b[2]).unwrap();
    let roles: Vec<&str> = v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, vec!["system", "user", "assistant", "tool"]);
    assert_eq!(v["messages"][1]["content"], "write hello.txt");
}

#[tokio::test]
async fn pre_turn_auto_compact_stage1_stages_pending_pair_and_moves_prompt() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("c.chat.md");
    std::fs::write(
        &file,
        "**User**\n\nq1\n\n---\n\
         **Assistant** | model: test-model | tokens: 250000\n\na1\n\n---\n\
         **User**\n\nq2\n",
    )
    .unwrap();
    let conv = parser::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();

    let (url, bodies) = mock_server(vec![sse(COMPACT_SUMMARY_RESPONSE)]).await;
    let client = Client::new(url, "test-model", None);
    let cfg = config(dir.path());
    // context_limit 262144 with the default 80% → threshold 209715 < 250000.
    let ac = AutoCompact {
        file: file.clone(),
        context_limit: Some(262144),
        auto_compact_percent: None,
        compact_activate_percent: None,
        system_prompt: "be terse".into(),
        compact_prompt: None,
        model: "test-model".into(),
    };

    let mut events = Vec::new();
    let new_conv = pre_turn_auto_compact(&client, &ac, &cfg, &conv, |ev| {
        events.push(format!("{ev:?}"));
        true
    })
    .await
    .unwrap()
    .expect("stage 1 should fire");

    // The stage-1 summary request covered the full history (including the
    // trailing prompt) plus the `compact: pending` request.
    let b = bodies.lock().unwrap();
    assert_eq!(b.len(), 1);
    let v: Json = serde_json::from_str(&b[0]).unwrap();
    let msgs = v["messages"].as_array().unwrap();
    let roles: Vec<&str> = msgs.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, vec!["system", "user", "assistant", "user", "user"]);
    assert_eq!(msgs[4]["content"], crate::llm::COMPACT_INSTRUCTION);

    // The staged pair is persisted, and the trailing prompt is moved to
    // after the summary: [q1, a1, pending request, summary, q2].
    let turns = &new_conv.turns;
    assert_eq!(turns.len(), 5);
    assert_eq!(turns[2].meta.compact, parser::CompactState::Pending);
    assert_eq!(turns[2].content, crate::llm::COMPACT_INSTRUCTION);
    assert_eq!(turns[3].role, parser::Role::Assistant);
    assert_eq!(turns[3].meta.tokens, Some(50));
    assert_eq!(turns[4].content, "q2");
    assert_eq!(turns[4].meta.compact, parser::CompactState::None);

    // The pair is staged, not yet activated.
    assert!(new_conv.has_staged_pending());

    // The stage-1 events wrapped the summary stream.
    let start = events
        .iter()
        .position(|e| e.contains("CompactionStart"))
        .expect("a CompactionStart event");
    let done = events
        .iter()
        .position(|e| e.contains("CompactionDone"))
        .expect("a CompactionDone event");
    assert!(start < done, "{events:?}");
    assert!(
        !events.iter().any(|e| e.contains("CompactActivated")),
        "{events:?}"
    );
}

#[tokio::test]
async fn pre_turn_auto_compact_stage2_rewrites_trailing_prompt_in_place() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("c.chat.md");
    // A staged pair whose summary carries a usage past the default 92% of
    // 262144 (threshold 241172), with a trailing plain prompt.
    std::fs::write(
        &file,
        "**User**\n\nq1\n\n---\n\
         **Assistant** | model: test-model | tokens: 250000\n\na1\n\n---\n\
         **User** | compact: pending\n\nsummarize so far\n\n---\n\
         **Assistant** | model: test-model | tokens: 250000\n\nsummary\n\n---\n\
         **User**\n\nq2\n",
    )
    .unwrap();
    let conv = parser::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(conv.has_staged_pending());

    // No request is made at stage 2; the client is never used.
    let client = Client::new("http://127.0.0.1:1/v1/chat/completions", "test-model", None);
    let cfg = config(dir.path());
    let ac = AutoCompact {
        file: file.clone(),
        context_limit: Some(262144),
        auto_compact_percent: None,
        compact_activate_percent: None,
        system_prompt: "be terse".into(),
        compact_prompt: None,
        model: "test-model".into(),
    };

    let mut events = Vec::new();
    let new_conv = pre_turn_auto_compact(&client, &ac, &cfg, &conv, |ev| {
        events.push(format!("{ev:?}"));
        true
    })
    .await
    .unwrap()
    .expect("stage 2 should fire");

    // The trailing prompt was rewritten in place to carry the activation;
    // no new turn was appended and the file matches the returned conv.
    let last = new_conv.turns.last().unwrap();
    assert_eq!(last.role, parser::Role::User);
    assert_eq!(last.meta.compact, parser::CompactState::Activate);
    assert_eq!(last.content, "q2");
    assert_eq!(new_conv.turns.len(), conv.turns.len());
    assert_eq!(
        parser::parse(&std::fs::read_to_string(&file).unwrap()).unwrap(),
        new_conv
    );
    // The staged state is over: the last compact marker is the activation.
    assert!(!new_conv.has_staged_pending());
    assert_eq!(events, vec!["CompactActivated"]);
}

// -----------------------------------------------------------------------
// Persistence helpers
// -----------------------------------------------------------------------

#[test]
fn tool_turn_helper_builds_persistable_turn() {
    let turn = tool_turn("bash", "call_42", "exit code: 0\na b");
    assert_eq!(turn.role, parser::Role::Tool);
    assert_eq!(
        turn.meta.tags,
        vec![
            ("tool".to_string(), "bash".to_string()),
            ("id".to_string(), "call_42".to_string()),
        ]
    );
    let data = parser::parse_tool_turn(&turn).expect("well-formed");
    assert_eq!(data.name, "bash");
    assert_eq!(data.id, "call_42");
    assert_eq!(data.output, "exit code: 0\na b");
}

#[test]
fn assistant_turn_helper_sets_reasoning_field() {
    let turn = assistant_turn("m1", "thinking hard", "the answer", &[], false, false, None);
    assert_eq!(turn.role, parser::Role::Assistant);
    assert_eq!(turn.content, "the answer");
    assert_eq!(turn.reasoning.as_deref(), Some("thinking hard"));
    assert!(
        turn.meta
            .tags
            .iter()
            .any(|(k, v)| k == "thinking" && v == "true")
    );
    // Empty reasoning is omitted (no tag, no field).
    let turn = assistant_turn("m1", "  ", "just", &[], false, false, None);
    assert_eq!(turn.content, "just");
    assert_eq!(turn.reasoning, None);
    assert!(!turn.meta.tags.iter().any(|(k, _)| k == "thinking"));
}

#[test]
fn assistant_turn_helper_sets_finish_flags() {
    // Both flags set: they land in the meta (not the free-form tags) and
    // render right after the timestamp.
    let turn = assistant_turn("m1", "", "cut short", &[], true, true, None);
    assert!(turn.meta.length_limit_reached);
    assert!(turn.meta.content_filtered);
    assert!(
        !turn
            .meta
            .tags
            .iter()
            .any(|(k, _)| { k == "length_limit_reached" || k == "content_filtered" })
    );
    // The flags render right after the timestamp, before the other tags.
    let rendered = turn.meta.render().expect("metadata");
    let parts: Vec<&str> = rendered.split(" | ").collect();
    assert_eq!(parts[1], "length_limit_reached: true");
    assert_eq!(parts[2], "content_filtered: true");
    assert_eq!(parts[3], "model: m1");
    // Unset flags are omitted from the header entirely.
    let turn = assistant_turn("m1", "", "fine", &[], false, false, None);
    assert!(!turn.meta.length_limit_reached);
    assert!(!turn.meta.content_filtered);
    let rendered = turn.meta.render().expect("metadata");
    assert!(!rendered.contains("length_limit_reached"));
    assert!(!rendered.contains("content_filtered"));
}

#[test]
fn assistant_turn_helper_carries_tool_calls() {
    let calls = vec![
        CompletedToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: r#"{"path": "a.md"}"#.into(),
        },
        CompletedToolCall {
            id: "call_2".into(),
            name: "bash".into(),
            arguments: r#"{"command": "ls"}"#.into(),
        },
    ];
    let turn = assistant_turn("m1", "", "checking", &calls, false, false, None);
    assert_eq!(turn.tool_calls.len(), 2);
    assert_eq!(
        turn.meta.tags,
        vec![
            ("model".to_string(), "m1".to_string()),
            ("tool_calls".to_string(), "2".to_string()),
        ]
    );
    // No calls: no tag, no field.
    let turn = assistant_turn("m1", "", "plain", &[], false, false, None);
    assert!(!turn.meta.tags.iter().any(|(k, _)| k == "tool_calls"));
    assert!(turn.tool_calls.is_empty());
}

#[test]
fn append_turn_appends_and_round_trips() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("c.chat.md");
    std::fs::write(
        &path,
        "---\nmodel: m\n---\n**User** | 2026-11-22 14:30 +00:00\n\nhello\n",
    )
    .unwrap();

    let a = assistant_turn("m", "", "hi there", &[], false, false, None);
    append_turn(&path, &a).unwrap();
    let t = tool_turn("list_files", "c1", "x.md  1");
    append_turn(&path, &t).unwrap();

    let conv = parser::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(conv.turns.len(), 3);
    assert_eq!(conv.turns[1].role, parser::Role::Assistant);
    assert_eq!(conv.turns[1].content, "hi there");
    let data = parser::parse_tool_turn(&conv.turns[2]).expect("well-formed");
    assert_eq!(data.name, "list_files");
    assert_eq!(data.output, "x.md  1");
}

// -----------------------------------------------------------------------
// read_pdf
// -----------------------------------------------------------------------

#[test]
fn default_tools_include_read_pdf() {
    let pos = DEFAULT_TOOLS
        .iter()
        .position(|t| *t == "read_pdf")
        .expect("read_pdf in DEFAULT_TOOLS");
    assert_eq!(DEFAULT_TOOLS[pos - 1], "read_file");
    assert_eq!(DEFAULT_TOOLS[pos + 1], "write_file");
}

#[test]
fn tool_schemas_include_read_pdf() {
    let dir = TempDir::new().unwrap();
    let cfg = config(dir.path());
    let schema = tool_schemas(&cfg)
        .into_iter()
        .find(|v| v["function"]["name"] == "read_pdf")
        .expect("read_pdf in the schemas");
    assert_eq!(
        schema["function"]["parameters"]["required"],
        json!(["path"])
    );
    let props = &schema["function"]["parameters"]["properties"];
    assert!(props.get("path").is_some(), "{props}");
    assert!(props.get("start_page").is_some(), "{props}");
    assert!(props.get("end_page").is_some(), "{props}");
}

#[tokio::test]
async fn read_pdf_reports_missing_path() {
    let dir = TempDir::new().unwrap();
    let cfg = config(dir.path());
    let out = execute("read_pdf", "{}", &cfg).await;
    assert_eq!(out, "Error: missing 'path'");
}

#[tokio::test]
async fn read_pdf_rejects_path_escape() {
    let dir = TempDir::new().unwrap();
    let cfg = config(dir.path());
    let out = execute("read_pdf", r#"{"path": "../outside.pdf"}"#, &cfg).await;
    assert!(out.contains("escapes the working directory"), "{out}");
    let out = execute("read_pdf", r#"{"path": "/etc/passwd"}"#, &cfg).await;
    assert!(out.contains("absolute paths are not allowed"), "{out}");
}

#[tokio::test]
async fn read_pdf_rejects_invalid_page_ranges() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("doc.pdf"), "%PDF-1.4").unwrap();
    let cfg = config(dir.path());

    // start_page == 0.
    let out = execute("read_pdf", r#"{"path": "doc.pdf", "start_page": 0}"#, &cfg).await;
    assert!(out.starts_with("Error:"), "{out}");
    assert!(
        out.contains("'start_page' must be a positive integer"),
        "{out}"
    );

    // start_page > end_page.
    let out = execute(
        "read_pdf",
        r#"{"path": "doc.pdf", "start_page": 5, "end_page": 2}"#,
        &cfg,
    )
    .await;
    assert!(
        out.contains("start_page 5 is greater than end_page 2"),
        "{out}"
    );

    // More than 20 pages in one call (span 22).
    let out = execute(
        "read_pdf",
        r#"{"path": "doc.pdf", "start_page": 1, "end_page": 22}"#,
        &cfg,
    )
    .await;
    assert!(out.contains("at most 20 per call"), "{out}");
}

#[test]
fn parse_pdfinfo_pages_extracts_total() {
    let stdout = "Title:          A Mock Paper\nPages:          12\nPage size:      612 x 792 pts (letter)\n";
    assert_eq!(parse_pdfinfo_pages(stdout).unwrap(), 12);
    // Tab-separated, like some pdfinfo builds.
    assert_eq!(parse_pdfinfo_pages("Pages:\t3\n").unwrap(), 3);
    // No Pages: line at all.
    assert!(parse_pdfinfo_pages("Title: no count here\n").is_err());
    // Non-numeric count.
    assert!(parse_pdfinfo_pages("Pages:          many\n").is_err());
}

#[test]
fn format_pdf_pages_splits_form_feeds_and_appends_footer() {
    // Two form-feed-separated pages plus pdftotext's trailing form feed.
    let raw = "page one text\nline two\n\u{0c}page two text\n\u{0c}";
    assert_eq!(
        format_pdf_pages(raw, 1, 2, 5),
        "--- Page 1 ---\npage one text\nline two\n\n--- Page 2 ---\npage two text\n\n".to_string()
            + "(5 pages total, showing 1-2)\n"
    );
    // A single page with no form feed at all.
    assert_eq!(
        format_pdf_pages("only page", 3, 3, 3),
        "--- Page 3 ---\nonly page\n\n(3 pages total, showing 3-3)\n"
    );
}

#[test]
fn read_pdf_with_bins_end_to_end_with_mock_binaries() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TempDir::new().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let pdfinfo = bin.join("pdfinfo");
    let pdftotext = bin.join("pdftotext");
    // Mock pdfinfo: the page count is encoded in the file name (doc-<N>.pdf).
    // The raw string is intentionally left at column 0: the shebang and the
    // script's indentation must survive byte-for-byte.
    std::fs::write(
        &pdfinfo,
        r#"#!/bin/sh
path=""
for a in "$@"; do path="$a"; done
pages="${path##*-}"
pages="${pages%.pdf}"
printf 'Title:          mock\nPages:          %s\nPage size:      612 x 792 pts (letter)\n' "$pages"
"#,
    )
    .unwrap();
    // Mock pdftotext: one "page N text" line per requested page,
    // form-feed separated, with a trailing form feed like the real binary.
    std::fs::write(
        &pdftotext,
        r#"#!/bin/sh
start="1"; end="1"
while [ $# -gt 0 ]; do
case "$1" in
-f) start="$2"; shift 2;;
-l) end="$2"; shift 2;;
*) shift;;
esac
done
i="$start"; first=1
while [ "$i" -le "$end" ]; do
  [ "$first" -eq 1 ] || printf '\f'
printf 'page %s text\n' "$i"
  first=0
  i=$((i+1))
done
printf '\f'
"#,
    )
    .unwrap();
    for p in [&pdfinfo, &pdftotext] {
        let mut perm = std::fs::metadata(p).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(p, perm).unwrap();
    }

    let cfg = config(dir.path());
    std::fs::write(dir.path().join("doc-3.pdf"), "%PDF-1.4 mock bytes").unwrap();
    std::fs::write(dir.path().join("doc-10.pdf"), "%PDF-1.4 mock bytes").unwrap();

    // Default range 1..=5 clamps to the document's 3 pages, formatted with
    // page headers and the total-pages footer.
    let out = read_pdf_with_bins(&json!({"path": "doc-3.pdf"}), &cfg, &pdfinfo, &pdftotext);
    assert_eq!(
        out,
        "--- Page 1 ---\npage 1 text\n\n--- Page 2 ---\npage 2 text\n\n--- Page 3 ---\npage 3 text\n\n"
            .to_string()
            + "(3 pages total, showing 1-3)\n"
    );

    // Default range 1..=5 on a longer document: exactly 5 pages shown.
    let out = read_pdf_with_bins(&json!({"path": "doc-10.pdf"}), &cfg, &pdfinfo, &pdftotext);
    assert!(out.starts_with("--- Page 1 ---\npage 1 text\n"), "{out}");
    assert!(out.contains("\n--- Page 5 ---\npage 5 text\n"), "{out}");
    assert!(!out.contains("--- Page 6 ---"), "{out}");
    assert!(out.ends_with("(10 pages total, showing 1-5)\n"), "{out}");

    // start_page past the end is an informational note, not an error.
    let out = read_pdf_with_bins(
        &json!({"path": "doc-3.pdf", "start_page": 9}),
        &cfg,
        &pdfinfo,
        &pdftotext,
    );
    assert_eq!(out, "(PDF has 3 pages; start_page 9 is past the end)");

    // A missing binary reports the install hint naming poppler-utils.
    let out = read_pdf_with_bins(
        &json!({"path": "doc-3.pdf"}),
        &cfg,
        &bin.join("definitely-missing"),
        &pdftotext,
    );
    assert!(out.starts_with("Error:"), "{out}");
    assert!(out.contains("poppler-utils"), "{out}");
}
