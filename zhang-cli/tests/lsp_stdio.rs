//! End-to-end stdio JSON-RPC integration tests spawning the real `zhang lsp` binary.
//!
//! Uses background reader and stderr-drain threads with real timeouts so stalled tests never hang,
//! and strictly frames every byte of `stdout` as LSP `Content-Length` headers + JSON-RPC payloads.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lsp_types::{
    CompletionResponse, DocumentSymbolResponse, FoldingRange, GotoDefinitionResponse, Hover, HoverContents, InitializeResult, MarkupKind,
    PublishDiagnosticsParams, SemanticTokensResult, TextEdit,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use url::Url;

enum FrameEvent {
    Message(Value),
    Eof(Vec<u8>),
    ProtocolError(String),
}

struct StdioLspHarness {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Receiver<FrameEvent>,
    reader_handle: Option<JoinHandle<()>>,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    stderr_handle: Option<JoinHandle<()>>,
    next_id: i64,
}

impl StdioLspHarness {
    fn spawn(extra_args: &[&str], extra_envs: &[(&str, &str)]) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_zhang"));
        cmd.arg("lsp")
            .args(extra_args)
            .env("ZHANG_LOG", "info")
            .env_remove("EXTISM_ENABLE_WASI_OUTPUT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in extra_envs {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().expect("spawn zhang lsp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");

        let (tx, rx) = mpsc::channel();
        let reader_handle = std::thread::spawn(move || read_stdout_frames(stdout, tx));

        let stderr_buf = Arc::new(Mutex::new(Vec::new()));
        let stderr_sink = Arc::clone(&stderr_buf);
        let stderr_handle = std::thread::spawn(move || {
            let mut reader = stderr;
            let mut buf = Vec::new();
            let _ = reader.read_to_end(&mut buf);
            if let Ok(mut guard) = stderr_sink.lock() {
                *guard = buf;
            }
        });

        Self {
            child: Some(child),
            stdin: Some(stdin),
            rx,
            reader_handle: Some(reader_handle),
            stderr_buf,
            stderr_handle: Some(stderr_handle),
            next_id: 1,
        }
    }

    fn send(&mut self, value: &Value) {
        let body = serde_json::to_string(value).expect("serialize json-rpc");
        let header = format!("Content-Length: {}\r\n\r\n", body.len());
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(header.as_bytes()).expect("write header");
        stdin.write_all(body.as_bytes()).expect("write body");
        stdin.flush().expect("flush stdin");
    }

    fn read_message(&mut self, timeout: Duration) -> Value {
        match self.rx.recv_timeout(timeout) {
            Ok(FrameEvent::Message(msg)) => msg,
            Ok(FrameEvent::Eof(trailing)) => panic!("unexpected stdout EOF (trailing={:?})", String::from_utf8_lossy(&trailing)),
            Ok(FrameEvent::ProtocolError(err)) => panic!("stdout protocol error: {}", err),
            Err(err) => panic!("timed out waiting for LSP message ({:?}); stderr={}", err, self.stderr_text()),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let msg = self.read_message(remaining);
            if msg.get("id").and_then(Value::as_i64) == Some(id) {
                assert!(msg.get("error").is_none(), "LSP error for {}: {}", method, msg);
                return msg.get("result").cloned().unwrap_or(Value::Null);
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn wait_diagnostics<F>(&mut self, mut predicate: F) -> PublishDiagnosticsParams
    where
        F: FnMut(&PublishDiagnosticsParams) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let msg = self.read_message(remaining);
            if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics") {
                let params: PublishDiagnosticsParams = serde_json::from_value(msg.get("params").cloned().expect("params")).expect("decode publishDiagnostics");
                if predicate(&params) {
                    return params;
                }
            }
        }
        panic!("timed out waiting for publishDiagnostics; stderr={}", self.stderr_text());
    }

    fn wait_hover(&mut self, uri: &Url, line: u32, character: u32) -> Hover {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let val = self.request(
                "textDocument/hover",
                json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }),
            );
            if !val.is_null() {
                return serde_json::from_value(val).expect("decode hover");
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        panic!("timed out waiting for hover; stderr={}", self.stderr_text());
    }

    fn wait_exit_with_timeout(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        let child = self.child.as_mut().expect("child process");
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                // Verify stdout stream ended with zero trailing garbage.
                let mut saw_clean_eof = false;
                while let Ok(event) = self.rx.recv_timeout(Duration::from_secs(2)) {
                    match event {
                        FrameEvent::Eof(trailing) => {
                            assert!(trailing.is_empty(), "stray stdout bytes: {:?}", String::from_utf8_lossy(&trailing));
                            saw_clean_eof = true;
                            break;
                        }
                        FrameEvent::ProtocolError(err) => panic!("stdout protocol error on exit: {}", err),
                        FrameEvent::Message(_) => {}
                    }
                }
                assert!(saw_clean_eof, "expected clean EOF on stdout");
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("zhang lsp hung past {:?}; stderr={}", timeout, self.stderr_text());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn shutdown_and_verify_clean_stdout(mut self) {
        let _ = self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        drop(self.stdin.take());
        let status = self.wait_exit_with_timeout(Duration::from_secs(5));
        assert!(status.success(), "zhang lsp exited non-zero: {}", status);
    }

    fn stderr_text(&self) -> String {
        self.stderr_buf
            .lock()
            .map(|guard| String::from_utf8_lossy(&guard).into_owned())
            .unwrap_or_default()
    }
}

impl Drop for StdioLspHarness {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_stdout_frames(stdout: std::process::ChildStdout, tx: mpsc::Sender<FrameEvent>) {
    read_frames_from(stdout, tx);
}

fn read_frames_from<R: Read>(stream: R, tx: mpsc::Sender<FrameEvent>) {
    let mut reader = BufReader::new(stream);
    loop {
        let mut content_length: Option<usize> = None;
        let mut first_line = true;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    if first_line {
                        let _ = tx.send(FrameEvent::Eof(Vec::new()));
                    } else {
                        let _ = tx.send(FrameEvent::ProtocolError("truncated LSP header before EOF".to_owned()));
                    }
                    return;
                }
                Ok(_) => {
                    if !line.ends_with("\r\n") {
                        let _ = tx.send(FrameEvent::ProtocolError(format!("header line missing CRLF terminator: {:?}", line)));
                        return;
                    }
                    if line == "\r\n" {
                        if first_line {
                            let _ = tx.send(FrameEvent::ProtocolError("unexpected empty line before header".to_owned()));
                            return;
                        }
                        break;
                    }
                    first_line = false;
                    let Some((name, value)) = line.trim_end_matches(&['\r', '\n'][..]).split_once(':') else {
                        let _ = tx.send(FrameEvent::ProtocolError(format!("non-LSP garbage on stdout: {:?}", line)));
                        return;
                    };
                    if name.eq_ignore_ascii_case("Content-Length") {
                        match value.trim().parse::<usize>() {
                            Ok(n) => content_length = Some(n),
                            Err(err) => {
                                let _ = tx.send(FrameEvent::ProtocolError(format!("invalid Content-Length: {}", err)));
                                return;
                            }
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(FrameEvent::ProtocolError(format!("stdout read error: {}", err)));
                    return;
                }
            }
        }
        let Some(len) = content_length else {
            let _ = tx.send(FrameEvent::ProtocolError("missing Content-Length header".to_owned()));
            return;
        };
        let mut buf = vec![0u8; len];
        if let Err(err) = reader.read_exact(&mut buf) {
            let _ = tx.send(FrameEvent::ProtocolError(format!("truncated JSON-RPC body: {}", err)));
            return;
        }
        match serde_json::from_slice::<Value>(&buf) {
            Ok(msg) => {
                if tx.send(FrameEvent::Message(msg)).is_err() {
                    return;
                }
            }
            Err(err) => {
                let _ = tx.send(FrameEvent::ProtocolError(format!("invalid JSON body: {}", err)));
                return;
            }
        }
    }
}

fn file_uri(path: &Path) -> Url {
    Url::from_file_path(path).expect("file URI")
}

fn full_capabilities() -> Value {
    json!({
        "textDocument": {
            "definition": { "linkSupport": true },
            "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
            "hover": { "contentFormat": ["markdown", "plaintext"] },
            "publishDiagnostics": { "relatedInformation": true }
        }
    })
}

struct CanonicalTempDir {
    _guard: TempDir,
    root: PathBuf,
}

impl CanonicalTempDir {
    fn new() -> Self {
        let guard = TempDir::new().expect("tempdir");
        let root = std::fs::canonicalize(guard.path()).unwrap_or_else(|_| guard.path().to_path_buf());
        Self { _guard: guard, root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

fn setup_zhang_fixture() -> (CanonicalTempDir, Url, Url, String) {
    let dir = CanonicalTempDir::new();
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir");

    let accounts_path = data_dir.join("accounts.zhang");
    let main_path = dir.path().join("main.zhang");
    let accounts_text = "1970-01-01 open Assets:Bank CNY, USD\n  alias: \"MainBank\"\n1970-01-01 open Expenses:Food\n";
    let main_text = concat!(
        "option \"operating_currency\" \"CNY\"\n",
        "include \"data/accounts.zhang\"\n\n",
        "2024-05-01 * \"Cafe\" \"Coffee\"\n  Expenses:Food 25.00 CNY\n  Assets:Bank -25.00 CNY\n\n",
        "2024-05-02 * \"Broken\" \"Unbalanced\"\n  Expenses:Food 10 CNY\n  Assets:Bank -5 CNY\n",
    );
    std::fs::write(&accounts_path, accounts_text).expect("write accounts");
    std::fs::write(&main_path, main_text).expect("write main");
    (dir, file_uri(&main_path), file_uri(&accounts_path), main_text.to_owned())
}

#[test]
fn stdio_e2e_multi_file_zhang_ledger_with_full_capabilities() {
    let (dir, main_uri, accounts_uri, main_text) = setup_zhang_fixture();
    let mut lsp = StdioLspHarness::spawn(&["--plugins", "read"], &[]);
    let init: InitializeResult = serde_json::from_value(lsp.request(
        "initialize",
        json!({
            "processId": null,
            "workspaceFolders": [{ "uri": file_uri(dir.path()), "name": "ledger" }],
            "capabilities": full_capabilities()
        }),
    ))
    .expect("decode InitializeResult");
    assert_eq!(init.server_info.as_ref().map(|i| i.name.as_str()), Some("zhang-lsp"));
    lsp.notify("initialized", json!({}));
    lsp.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": main_uri, "languageId": "zhang", "version": 1, "text": main_text } }),
    );

    let diags = lsp.wait_diagnostics(|p| p.uri == main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some("zhang")));
    assert!(diags.diagnostics.iter().any(|d| d.message == "Transaction is Unbalanced"));

    let HoverContents::Markup(markup) = lsp.wait_hover(&main_uri, 5, 5).contents else {
        panic!("expected markup hover");
    };
    assert_eq!(markup.kind, MarkupKind::Markdown);
    assert!(markup.value.contains("Assets:Bank") && markup.value.contains("MainBank"));

    let def: GotoDefinitionResponse = serde_json::from_value(lsp.request(
        "textDocument/definition",
        json!({ "textDocument": { "uri": main_uri }, "position": { "line": 5, "character": 5 } }),
    ))
    .expect("definition");
    let GotoDefinitionResponse::Link(links) = def else {
        panic!("expected LocationLink");
    };
    assert_eq!((&links[0].target_uri, links[0].target_range.start.line), (&accounts_uri, 0));

    let tokens: SemanticTokensResult =
        serde_json::from_value(lsp.request("textDocument/semanticTokens/full", json!({ "textDocument": { "uri": main_uri } }))).expect("tokens");
    assert!(matches!(tokens, SemanticTokensResult::Tokens(t) if !t.data.is_empty()));

    let folds: Vec<FoldingRange> =
        serde_json::from_value(lsp.request("textDocument/foldingRange", json!({ "textDocument": { "uri": main_uri } }))).expect("folds");
    assert!(folds.len() >= 2);

    let symbols: DocumentSymbolResponse =
        serde_json::from_value(lsp.request("textDocument/documentSymbol", json!({ "textDocument": { "uri": main_uri } }))).expect("symbols");
    assert!(matches!(symbols, DocumentSymbolResponse::Nested(n) if n.len() >= 4));

    let edits: Vec<TextEdit> = serde_json::from_value(lsp.request(
        "textDocument/formatting",
        json!({ "textDocument": { "uri": main_uri }, "options": { "tabSize": 2, "insertSpaces": true } }),
    ))
    .expect("formatting");
    assert!(!edits.is_empty());

    let completion: CompletionResponse = serde_json::from_value(lsp.request(
        "textDocument/completion",
        json!({ "textDocument": { "uri": main_uri }, "position": { "line": 5, "character": 9 } }),
    ))
    .expect("completion");
    assert!(matches!(completion, CompletionResponse::List(l) if l.items.iter().any(|it| it.label == "Assets:Bank")));
    lsp.shutdown_and_verify_clean_stdout();
}

#[test]
fn stdio_e2e_multi_file_beancount_ledger_with_empty_capabilities() {
    let dir = CanonicalTempDir::new();
    let accounts_path = dir.path().join("accounts.bean");
    let main_path = dir.path().join("main.bean");
    let accounts_text = "1970-01-01 open Assets:Checking USD\n1970-01-01 open Expenses:Groceries\n";
    let main_text = concat!(
        "option \"operating_currency\" \"USD\"\n",
        "include \"accounts.bean\"\n\n",
        "2024-06-01 txn \"Market\" \"Apples\"\n  Expenses:Groceries 12.50 USD\n  Assets:Checking -12.50 USD\n",
    );
    std::fs::write(&accounts_path, accounts_text).expect("write accounts.bean");
    std::fs::write(&main_path, main_text).expect("write main.bean");

    let main_uri = file_uri(&main_path);
    let accounts_uri = file_uri(&accounts_path);
    let mut lsp = StdioLspHarness::spawn(&["--root", dir.path().to_str().expect("utf8"), "--entry", "main.bean", "--plugins", "off"], &[]);
    let _ = lsp.request("initialize", json!({ "processId": null, "capabilities": {} }));
    lsp.notify("initialized", json!({}));
    lsp.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": main_uri, "languageId": "beancount", "version": 1, "text": main_text } }),
    );
    let diags = lsp.wait_diagnostics(|p| p.uri == main_uri && p.diagnostics.is_empty());
    assert!(diags.diagnostics.is_empty());

    // Empty client capabilities must negotiate PlainText hover, scalar Location, and flat SymbolInformation.
    let HoverContents::Markup(markup) = lsp.wait_hover(&main_uri, 5, 5).contents else {
        panic!("expected markup hover");
    };
    assert_eq!(markup.kind, MarkupKind::PlainText);
    assert!(markup.value.contains("Assets:Checking") && markup.value.contains("-12.50 USD"));

    let def: GotoDefinitionResponse = serde_json::from_value(lsp.request(
        "textDocument/definition",
        json!({ "textDocument": { "uri": main_uri }, "position": { "line": 5, "character": 5 } }),
    ))
    .expect("definition");
    assert!(matches!(def, GotoDefinitionResponse::Scalar(loc) if loc.uri == accounts_uri && loc.range.start.line == 0));

    let symbols: DocumentSymbolResponse =
        serde_json::from_value(lsp.request("textDocument/documentSymbol", json!({ "textDocument": { "uri": main_uri } }))).expect("symbols");
    assert!(matches!(symbols, DocumentSymbolResponse::Flat(list) if list.len() >= 3));
    lsp.shutdown_and_verify_clean_stdout();
}

#[test]
fn stdio_e2e_standalone_file_without_main_entry() {
    let dir = CanonicalTempDir::new();
    let solo_path = dir.path().join("notes.zhang");
    let solo_text = concat!(
        "1970-01-01 open Assets:Wallet CNY\n",
        "1970-01-01 open Expenses:Coffee\n",
        "2024-07-01 * \"Roastery\"\n  Expenses:Coffee 18 CNY\n  Assets:Wallet -18 CNY\n",
    );
    std::fs::write(&solo_path, solo_text).expect("write solo");
    let solo_uri = file_uri(&solo_path);

    let mut lsp = StdioLspHarness::spawn(&[], &[]);
    let _ = lsp.request("initialize", json!({ "processId": null, "capabilities": full_capabilities() }));
    lsp.notify("initialized", json!({}));
    lsp.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": solo_uri, "languageId": "zhang", "version": 1, "text": solo_text } }),
    );
    let diags = lsp.wait_diagnostics(|p| p.uri == solo_uri && p.diagnostics.is_empty());
    assert!(diags.diagnostics.is_empty());
    let HoverContents::Markup(markup) = lsp.wait_hover(&solo_uri, 4, 5).contents else {
        panic!("expected markup hover");
    };
    assert!(markup.value.contains("Assets:Wallet") && markup.value.contains("-18 CNY"));
    lsp.shutdown_and_verify_clean_stdout();
}

#[test]
fn stdio_e2e_exit_codes_do_not_hang_with_open_stdin() {
    // 1. Bare `exit` after initialize while keeping stdin OPEN -> exit code 1 within 3s.
    let mut bare = StdioLspHarness::spawn(&["--plugins", "off"], &[]);
    let _ = bare.request("initialize", json!({ "processId": null, "capabilities": {} }));
    bare.notify("initialized", json!({}));
    bare.notify("exit", Value::Null);
    let status = bare.wait_exit_with_timeout(Duration::from_secs(3));
    assert_eq!(status.code(), Some(1), "bare exit without shutdown must return code 1");

    // 2. Normal `shutdown` + `exit` while keeping stdin OPEN -> exit code 0 within 3s.
    let mut clean = StdioLspHarness::spawn(&["--plugins", "off"], &[]);
    let _ = clean.request("initialize", json!({ "processId": null, "capabilities": {} }));
    clean.notify("initialized", json!({}));
    let _ = clean.request("shutdown", Value::Null);
    clean.notify("exit", Value::Null);
    let status = clean.wait_exit_with_timeout(Duration::from_secs(3));
    assert_eq!(status.code(), Some(0), "shutdown+exit with open stdin must return code 0");

    // 3. `shutdown` then EOF without `exit` -> exit code 1 within 3s.
    let mut eof_after_shutdown = StdioLspHarness::spawn(&["--plugins", "off"], &[]);
    let _ = eof_after_shutdown.request("initialize", json!({ "processId": null, "capabilities": {} }));
    eof_after_shutdown.notify("initialized", json!({}));
    let _ = eof_after_shutdown.request("shutdown", Value::Null);
    drop(eof_after_shutdown.stdin.take());
    let status = eof_after_shutdown.wait_exit_with_timeout(Duration::from_secs(3));
    assert_eq!(status.code(), Some(1), "EOF after shutdown without exit must return code 1");

    // 4. Ordinary EOF after initialize without `shutdown` -> exit code 0 within 3s.
    let mut plain_eof = StdioLspHarness::spawn(&["--plugins", "off"], &[]);
    let _ = plain_eof.request("initialize", json!({ "processId": null, "capabilities": {} }));
    plain_eof.notify("initialized", json!({}));
    drop(plain_eof.stdin.take());
    let status = plain_eof.wait_exit_with_timeout(Duration::from_secs(3));
    assert_eq!(status.code(), Some(0), "ordinary EOF after initialize must return code 0");
}

#[test]
fn stdio_e2e_default_read_mode_writes_zero_disk_cache_files() {
    let dir = CanonicalTempDir::new();
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    let ledger_dir = dir.path().join("ledger");
    std::fs::create_dir_all(&home_dir).expect("mkdir home");
    std::fs::create_dir_all(&xdg_dir).expect("mkdir xdg");
    std::fs::create_dir_all(&ledger_dir).expect("mkdir ledger");

    // Include a budget directive so the bundled Lua `zhang:budget` plugin compiles and executes.
    let main_path = ledger_dir.join("main.zhang");
    let main_text = concat!(
        "option \"operating_currency\" \"CNY\"\n",
        "1970-01-01 open Assets:Cash CNY\n",
        "1970-01-01 open Expenses:Food\n",
        "2024-01-01 budget Food CNY\n",
        "2024-01-02 * \"Lunch\"\n  Expenses:Food 20 CNY\n  Assets:Cash -20 CNY\n",
    );
    std::fs::write(&main_path, main_text).expect("write main");
    let main_uri = file_uri(&main_path);
    let in_ledger_cache = ledger_dir.join("cache-inside-ledger");

    let mut lsp = StdioLspHarness::spawn(
        &["--root", ledger_dir.to_str().expect("utf8")],
        &[
            ("HOME", home_dir.to_str().expect("utf8")),
            ("XDG_CACHE_HOME", xdg_dir.to_str().expect("utf8")),
            ("ZHANG_PLUGIN_CACHE_DIR", in_ledger_cache.to_str().expect("utf8")),
        ],
    );
    let _ = lsp.request("initialize", json!({ "processId": null, "capabilities": full_capabilities() }));
    lsp.notify("initialized", json!({}));
    lsp.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": main_uri, "languageId": "zhang", "version": 1, "text": main_text } }),
    );
    let _ = lsp.wait_hover(&main_uri, 5, 5);
    lsp.shutdown_and_verify_clean_stdout();

    assert_eq!(std::fs::read_dir(&home_dir).expect("read home").count(), 0, "HOME must stay untouched");
    assert_eq!(std::fs::read_dir(&xdg_dir).expect("read xdg").count(), 0, "XDG_CACHE_HOME must stay untouched");
    assert!(!in_ledger_cache.exists(), "cache directory inside ledger must never be created");
    assert_eq!(
        std::fs::read_dir(&ledger_dir).expect("read ledger").count(),
        1,
        "ledger directory must have no new files"
    );
}

#[test]
fn stdio_e2e_wasi_plugin_stdout_isolation_and_env_guard() {
    let dir = CanonicalTempDir::new();
    let plugin_path = dir.path().join("noisy.wasm");
    let main_path = dir.path().join("main.zhang");
    // Real WASI processor plugin that writes directly to fd 1 (WASI stdout) via fd_write.
    let wat = concat!(
        "(module\n",
        "  (import \"wasi_snapshot_preview1\" \"fd_write\" (func $fd_write (param i32 i32 i32 i32) (result i32)))\n",
        "  (import \"extism:host/env\" \"input_offset\" (func $input_offset (result i64)))\n",
        "  (import \"extism:host/env\" \"input_length\" (func $input_length (result i64)))\n",
        "  (import \"extism:host/env\" \"alloc\" (func $alloc (param i64) (result i64)))\n",
        "  (import \"extism:host/env\" \"store_u8\" (func $store_u8 (param i64 i32)))\n",
        "  (import \"extism:host/env\" \"output_set\" (func $output_set (param i64 i64)))\n",
        "  (memory (export \"memory\") 1)\n",
        "  (data (i32.const 0) \"\\\"noisy\\\"\")\n",
        "  (data (i32.const 16) \"\\\"0.1.0\\\"\")\n",
        "  (data (i32.const 32) \"[\\\"Processor\\\"]\")\n",
        "  (data (i32.const 64) \"STDOUT_LEAK_ATTEMPT\\n\")\n",
        "  (data (i32.const 128) \"\\40\\00\\00\\00\\14\\00\\00\\00\")\n",
        "  (func $out (param $ptr i32) (param $len i32)\n",
        "    (local $blk i64) (local $i i32)\n",
        "    (local.set $blk (call $alloc (i64.extend_i32_u (local.get $len))))\n",
        "    (block $d (loop $c (br_if $d (i32.ge_u (local.get $i) (local.get $len)))\n",
        "      (call $store_u8 (i64.add (local.get $blk) (i64.extend_i32_u (local.get $i))) (i32.load8_u (i32.add (local.get $ptr) (local.get $i))))\n",
        "      (local.set $i (i32.add (local.get $i) (i32.const 1))) (br $c)))\n",
        "    (call $output_set (local.get $blk) (i64.extend_i32_u (local.get $len))))\n",
        "  (func (export \"name\") (result i32) (call $out (i32.const 0) (i32.const 7)) (i32.const 0))\n",
        "  (func (export \"version\") (result i32) (call $out (i32.const 16) (i32.const 7)) (i32.const 0))\n",
        "  (func (export \"supported_type\") (result i32) (call $out (i32.const 32) (i32.const 13)) (i32.const 0))\n",
        "  (func (export \"processor\") (result i32)\n",
        "    (drop (call $fd_write (i32.const 1) (i32.const 128) (i32.const 1) (i32.const 144)))\n",
        "    (call $output_set (call $input_offset) (call $input_length)) (i32.const 0)))\n",
    );
    std::fs::write(&plugin_path, wat).expect("write noisy.wasm");
    let main_text = concat!(
        "option \"features.plugin\" \"true\"\n",
        "plugin \"noisy.wasm\"\n",
        "1970-01-01 open Assets:Cash CNY\n",
        "1970-01-01 open Expenses:Food\n",
        "2024-01-01 * \"Cafe\"\n  Expenses:Food 10 CNY\n  Assets:Cash -10 CNY\n",
    );
    std::fs::write(&main_path, main_text).expect("write main");
    let main_uri = file_uri(&main_path);

    // 1. Default read mode executes WASI fd_write(1) while keeping LSP stdout 100% strictly framed.
    let mut lsp = StdioLspHarness::spawn(&["--root", dir.path().to_str().expect("utf8")], &[]);
    let _ = lsp.request("initialize", json!({ "processId": null, "capabilities": full_capabilities() }));
    lsp.notify("initialized", json!({}));
    lsp.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": main_uri, "languageId": "zhang", "version": 1, "text": main_text } }),
    );
    let HoverContents::Markup(markup) = lsp.wait_hover(&main_uri, 6, 5).contents else {
        panic!("expected markup hover");
    };
    assert!(markup.value.contains("Assets:Cash") && markup.value.contains("-10 CNY"));
    lsp.shutdown_and_verify_clean_stdout();

    // 2. Setting EXTISM_ENABLE_WASI_OUTPUT while plugins are enabled refuses cleanly before writing stdout.
    let output = Command::new(env!("CARGO_BIN_EXE_zhang"))
        .args(["lsp", "--plugins", "read"])
        .env("EXTISM_ENABLE_WASI_OUTPUT", "1")
        .stdin(Stdio::null())
        .output()
        .expect("run zhang lsp with EXTISM_ENABLE_WASI_OUTPUT");
    assert!(!output.status.success(), "must refuse EXTISM_ENABLE_WASI_OUTPUT with plugins enabled");
    assert!(output.stdout.is_empty(), "refusal must write 0 bytes to stdout");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("EXTISM_ENABLE_WASI_OUTPUT"), "stderr should explain refusal: {}", stderr);
}

#[test]
fn stdio_framer_rejects_truncated_headers_and_allows_clean_eof() {
    // 1. Empty stream -> clean EOF.
    let (tx, rx) = mpsc::channel();
    read_frames_from(std::io::Cursor::new(b""), tx);
    assert!(matches!(rx.recv(), Ok(FrameEvent::Eof(b)) if b.is_empty()));

    // 2. Truncated header ending with EOF before blank line -> ProtocolError.
    let (tx, rx) = mpsc::channel();
    read_frames_from(std::io::Cursor::new(b"Content-Length: 7\r\n"), tx);
    assert!(matches!(rx.recv(), Ok(FrameEvent::ProtocolError(_))));

    // 3. Partial header line missing CRLF before EOF -> ProtocolError.
    let (tx, rx) = mpsc::channel();
    read_frames_from(std::io::Cursor::new(b"Content-Length: 7"), tx);
    assert!(matches!(rx.recv(), Ok(FrameEvent::ProtocolError(_))));

    // 4. Valid frame followed by truncated trailing header -> Message then ProtocolError.
    let payload = br#"{"jsonrpc":"2.0","id":1,"result":null}"#;
    let mut stream = format!("Content-Length: {}\r\n\r\n", payload.len()).into_bytes();
    stream.extend_from_slice(payload);
    stream.extend_from_slice(b"Content-Length: 5\r\n");
    let (tx, rx) = mpsc::channel();
    read_frames_from(std::io::Cursor::new(stream), tx);
    assert!(matches!(rx.recv(), Ok(FrameEvent::Message(_))));
    assert!(matches!(rx.recv(), Ok(FrameEvent::ProtocolError(_))));
}

#[test]
fn stdio_e2e_runaway_lua_plugin_exits_promptly_on_shutdown() {
    let dir = CanonicalTempDir::new();
    std::fs::write(dir.path().join("spin.lua"), "while true do end\n").expect("write spin.lua");
    let main_path = dir.path().join("main.zhang");
    let main_text = concat!(
        "option \"features.plugin\" \"true\"\n",
        "plugin \"spin.lua\"\n",
        "1970-01-01 open Assets:Cash CNY\n",
    );
    std::fs::write(&main_path, main_text).expect("write main");
    let main_uri = file_uri(&main_path);

    let mut lsp = StdioLspHarness::spawn(&["--root", dir.path().to_str().expect("utf8"), "--plugins", "read"], &[]);
    let _ = lsp.request("initialize", json!({ "processId": null, "capabilities": full_capabilities() }));
    lsp.notify("initialized", json!({}));
    lsp.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": main_uri, "languageId": "zhang", "version": 1, "text": main_text } }),
    );
    // Let the background loader enter the runaway Lua loop before requesting shutdown.
    std::thread::sleep(Duration::from_millis(150));

    let started = Instant::now();
    let _ = lsp.request("shutdown", Value::Null);
    lsp.notify("exit", Value::Null);
    let status = lsp.wait_exit_with_timeout(Duration::from_secs(3));
    assert_eq!(status.code(), Some(0), "shutdown+exit during runaway plugin must exit cleanly with code 0");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown+exit took {:?} (must not hang waiting for runaway plugin)",
        started.elapsed()
    );
}
