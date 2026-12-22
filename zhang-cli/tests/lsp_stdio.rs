//! End-to-end stdio JSON-RPC integration tests spawning the real `zhang lsp` binary.
//!
//! Strictly frames every byte of `stdout` as LSP `Content-Length` headers + JSON-RPC payloads,
//! failing immediately if any stray log line or banner (such as `"operation completed"`) leaks to stdout.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use lsp_types::{
    CompletionResponse, DocumentSymbolResponse, FoldingRange, GotoDefinitionResponse, Hover, HoverContents, InitializeResult, PublishDiagnosticsParams,
    SemanticTokensResult, TextEdit,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use url::Url;

struct StdioLspHarness {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl StdioLspHarness {
    fn spawn(extra_args: &[&str]) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_zhang"));
        cmd.arg("lsp")
            .args(extra_args)
            .env("ZHANG_LOG", "info")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().expect("spawn zhang lsp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    fn send(&mut self, value: &Value) {
        let body = serde_json::to_string(value).expect("serialize json-rpc");
        let header = format!("Content-Length: {}\r\n\r\n", body.len());
        self.stdin.write_all(header.as_bytes()).expect("write header");
        self.stdin.write_all(body.as_bytes()).expect("write body");
        self.stdin.flush().expect("flush stdin");
    }

    fn read_message(&mut self) -> Value {
        let mut content_length: Option<usize> = None;
        loop {
            let mut line = String::new();
            let bytes = self.stdout.read_line(&mut line).expect("read header line");
            assert!(bytes > 0, "unexpected EOF on zhang lsp stdout");
            if line == "\r\n" {
                break;
            }
            // Strict framing guard: reject any stray stdout line that is not a valid LSP header.
            let (name, value) = line
                .trim_end_matches(&['\r', '\n'][..])
                .split_once(':')
                .unwrap_or_else(|| panic!("non-LSP garbage on stdout: {:?}", line));
            if name.eq_ignore_ascii_case("Content-Length") {
                content_length = Some(value.trim().parse::<usize>().expect("valid Content-Length"));
            }
        }
        let len = content_length.expect("missing Content-Length header");
        let mut buf = vec![0u8; len];
        self.stdout.read_exact(&mut buf).expect("read json-rpc body");
        serde_json::from_slice(&buf).expect("valid json-rpc payload")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));

        loop {
            let msg = self.read_message();
            if msg.get("id").and_then(Value::as_i64) == Some(id) {
                assert!(msg.get("error").is_none(), "LSP error for {}: {}", method, msg);
                return msg.get("result").cloned().unwrap_or(Value::Null);
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }));
    }

    fn wait_diagnostics<F>(&mut self, mut predicate: F) -> PublishDiagnosticsParams
    where
        F: FnMut(&PublishDiagnosticsParams) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let msg = self.read_message();
            if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics") {
                let params: PublishDiagnosticsParams = serde_json::from_value(msg.get("params").cloned().expect("params")).expect("decode publishDiagnostics");
                if predicate(&params) {
                    return params;
                }
            }
        }
        panic!("timed out waiting for matching publishDiagnostics");
    }

    fn shutdown_and_verify_clean_stdout(mut self) {
        let _ = self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        drop(self.stdin);

        // Drain any remaining bytes on stdout — must be 0 bytes (no "operation completed", no logs!).
        let mut trailing = Vec::new();
        self.stdout.read_to_end(&mut trailing).expect("read trailing stdout");
        assert!(
            trailing.is_empty(),
            "unexpected trailing bytes on stdout after exit: {:?}",
            String::from_utf8_lossy(&trailing)
        );

        let status = self.child.wait().expect("wait child");
        assert!(status.success(), "zhang lsp exited non-zero: {}", status);
    }
}

fn file_uri(path: &Path) -> Url {
    Url::from_file_path(path).expect("file URI")
}

#[test]
fn stdio_e2e_multi_file_zhang_ledger() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir");

    let accounts_path = data_dir.join("accounts.zhang");
    let main_path = dir.path().join("main.zhang");

    let accounts_text = concat!(
        "1970-01-01 open Assets:Bank CNY, USD\n",
        "  alias: \"MainBank\"\n",
        "1970-01-01 open Expenses:Food\n",
        "1970-01-01 commodity USD\n",
        "  precision: 2\n",
    );
    let main_text = concat!(
        "option \"operating_currency\" \"CNY\"\n",
        "include \"data/accounts.zhang\"\n",
        "\n",
        "2024-05-01 * \"Cafe\" \"Coffee\"\n",
        "  Expenses:Food 25.00 CNY\n",
        "  Assets:Bank -25.00 CNY\n",
        "\n",
        "2024-05-02 * \"Broken\" \"Unbalanced\"\n",
        "  Expenses:Food 10 CNY\n",
        "  Assets:Bank -5 CNY\n",
    );
    std::fs::write(&accounts_path, accounts_text).expect("write accounts");
    std::fs::write(&main_path, main_text).expect("write main");

    let root_uri = file_uri(dir.path());
    let main_uri = file_uri(&main_path);
    let accounts_uri = file_uri(&accounts_path);

    let mut lsp = StdioLspHarness::spawn(&["--plugins", "read"]);
    let init: InitializeResult = serde_json::from_value(lsp.request(
        "initialize",
        json!({
            "processId": null,
            "workspaceFolders": [{ "uri": root_uri, "name": "ledger" }],
            "capabilities": {}
        }),
    ))
    .expect("decode InitializeResult");
    assert_eq!(init.server_info.as_ref().map(|i| i.name.as_str()), Some("zhang-lsp"));
    lsp.notify("initialized", json!({}));

    lsp.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": main_uri,
                "languageId": "zhang",
                "version": 1,
                "text": main_text
            }
        }),
    );

    // Wait for semantic diagnostic on the unbalanced transaction.
    let diags = lsp.wait_diagnostics(|p| p.uri == main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some("zhang")));
    assert!(diags.diagnostics.iter().any(|d| d.message == "Transaction is Unbalanced"));

    // Hover on Assets:Bank.
    let hover: Hover = serde_json::from_value(lsp.request(
        "textDocument/hover",
        json!({
            "textDocument": { "uri": main_uri },
            "position": { "line": 5, "character": 5 }
        }),
    ))
    .expect("hover");
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("expected markdown hover");
    };
    assert!(markup.value.contains("Assets:Bank"));
    assert!(markup.value.contains("MainBank"));

    // Go to definition jumps into data/accounts.zhang.
    let def: GotoDefinitionResponse = serde_json::from_value(lsp.request(
        "textDocument/definition",
        json!({
            "textDocument": { "uri": main_uri },
            "position": { "line": 5, "character": 5 }
        }),
    ))
    .expect("definition");
    let GotoDefinitionResponse::Link(links) = def else {
        panic!("expected LocationLink");
    };
    assert_eq!(links[0].target_uri, accounts_uri);
    assert_eq!(links[0].target_range.start.line, 0);

    // Semantic tokens, folding, document symbols, formatting, completion.
    let tokens: SemanticTokensResult =
        serde_json::from_value(lsp.request("textDocument/semanticTokens/full", json!({ "textDocument": { "uri": main_uri } }))).expect("semantic tokens");
    let SemanticTokensResult::Tokens(tokens) = tokens else {
        panic!("expected tokens");
    };
    assert!(!tokens.data.is_empty());

    let folds: Vec<FoldingRange> =
        serde_json::from_value(lsp.request("textDocument/foldingRange", json!({ "textDocument": { "uri": main_uri } }))).expect("foldingRange");
    assert!(folds.len() >= 2);

    let symbols: DocumentSymbolResponse =
        serde_json::from_value(lsp.request("textDocument/documentSymbol", json!({ "textDocument": { "uri": main_uri } }))).expect("documentSymbol");
    let DocumentSymbolResponse::Nested(nested) = symbols else {
        panic!("expected nested symbols");
    };
    assert!(nested.len() >= 4);

    let edits: Vec<TextEdit> = serde_json::from_value(lsp.request(
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": main_uri },
            "options": { "tabSize": 2, "insertSpaces": true }
        }),
    ))
    .expect("formatting");
    assert!(!edits.is_empty());

    let completion: CompletionResponse = serde_json::from_value(lsp.request(
        "textDocument/completion",
        json!({
            "textDocument": { "uri": main_uri },
            "position": { "line": 5, "character": 9 }
        }),
    ))
    .expect("completion");
    let CompletionResponse::List(list) = completion else {
        panic!("expected completion list");
    };
    assert!(list.items.iter().any(|it| it.label == "Assets:Bank"));

    lsp.shutdown_and_verify_clean_stdout();
}

#[test]
fn stdio_e2e_multi_file_beancount_ledger() {
    let dir = TempDir::new().expect("tempdir");
    let accounts_path = dir.path().join("accounts.bean");
    let main_path = dir.path().join("main.bean");

    let accounts_text = concat!("1970-01-01 open Assets:Checking USD\n", "1970-01-01 open Expenses:Groceries\n",);
    let main_text = concat!(
        "option \"operating_currency\" \"USD\"\n",
        "include \"accounts.bean\"\n",
        "\n",
        "2024-06-01 txn \"Market\" \"Apples\"\n",
        "  Expenses:Groceries 12.50 USD\n",
        "  Assets:Checking -12.50 USD\n",
    );
    std::fs::write(&accounts_path, accounts_text).expect("write accounts.bean");
    std::fs::write(&main_path, main_text).expect("write main.bean");

    let main_uri = file_uri(&main_path);
    let accounts_uri = file_uri(&accounts_path);

    let mut lsp = StdioLspHarness::spawn(&["--root", dir.path().to_str().expect("utf8 path"), "--entry", "main.bean", "--plugins", "off"]);
    let _ = lsp.request(
        "initialize",
        json!({
            "processId": null,
            "capabilities": {}
        }),
    );
    lsp.notify("initialized", json!({}));

    lsp.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": main_uri,
                "languageId": "beancount",
                "version": 1,
                "text": main_text
            }
        }),
    );

    // Wait for clean diagnostics on valid beancount ledger.
    let diags = lsp.wait_diagnostics(|p| p.uri == main_uri && p.diagnostics.is_empty());
    assert!(diags.diagnostics.is_empty());

    // Hover on Assets:Checking (retry briefly if background load is finishing).
    let mut hover_val = Value::Null;
    for _ in 0..40 {
        hover_val = lsp.request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": main_uri },
                "position": { "line": 5, "character": 5 }
            }),
        );
        if !hover_val.is_null() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let hover: Hover = serde_json::from_value(hover_val).expect("beancount hover");
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("expected markdown hover");
    };
    assert!(markup.value.contains("Assets:Checking"));
    assert!(markup.value.contains("-12.50 USD"));

    // Go to definition jumps into accounts.bean.
    let def: GotoDefinitionResponse = serde_json::from_value(lsp.request(
        "textDocument/definition",
        json!({
            "textDocument": { "uri": main_uri },
            "position": { "line": 5, "character": 5 }
        }),
    ))
    .expect("beancount definition");
    let GotoDefinitionResponse::Link(links) = def else {
        panic!("expected LocationLink");
    };
    assert_eq!(links[0].target_uri, accounts_uri);
    assert_eq!(links[0].target_range.start.line, 0);

    lsp.shutdown_and_verify_clean_stdout();
}

#[test]
fn stdio_e2e_standalone_file_without_main_entry() {
    let dir = TempDir::new().expect("tempdir");
    let solo_path = dir.path().join("notes.zhang");
    let solo_text = concat!(
        "1970-01-01 open Assets:Wallet CNY\n",
        "1970-01-01 open Expenses:Coffee\n",
        "2024-07-01 * \"Roastery\"\n",
        "  Expenses:Coffee 18 CNY\n",
        "  Assets:Wallet -18 CNY\n",
    );
    std::fs::write(&solo_path, solo_text).expect("write solo");
    let solo_uri = file_uri(&solo_path);

    let mut lsp = StdioLspHarness::spawn(&[]);
    let _ = lsp.request("initialize", json!({ "processId": null, "capabilities": {} }));
    lsp.notify("initialized", json!({}));
    lsp.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": solo_uri,
                "languageId": "zhang",
                "version": 1,
                "text": solo_text
            }
        }),
    );

    let diags = lsp.wait_diagnostics(|p| p.uri == solo_uri && p.diagnostics.is_empty());
    assert!(diags.diagnostics.is_empty());

    let mut hover_val = Value::Null;
    for _ in 0..40 {
        hover_val = lsp.request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": solo_uri },
                "position": { "line": 4, "character": 5 }
            }),
        );
        if !hover_val.is_null() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let hover: Hover = serde_json::from_value(hover_val).expect("standalone hover");
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("expected markdown hover");
    };
    assert!(markup.value.contains("Assets:Wallet"));
    assert!(markup.value.contains("-18 CNY"));

    lsp.shutdown_and_verify_clean_stdout();
}
