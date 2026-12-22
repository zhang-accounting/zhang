//! In-memory LSP capability tests (`Connection::memory()`), edge-case tests,
//! and 10,000-line incremental latency benchmark.

use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument, Exit, Initialized,
    Notification as LspNotification, PublishDiagnostics,
};
use lsp_types::request::{
    Completion, DocumentSymbolRequest, FoldingRangeRequest, Formatting, GotoDefinition, HoverRequest, Initialize, RangeFormatting, Request as LspRequest,
    Shutdown,
};
use lsp_types::{
    CompletionParams, CompletionResponse, CompletionTextEdit, DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DidSaveTextDocumentParams, DocumentFormattingParams, DocumentRangeFormattingParams, DocumentSymbolParams,
    DocumentSymbolResponse, FileChangeType, FileEvent, FoldingRangeKind, FoldingRangeParams, FormattingOptions, GotoDefinitionParams, GotoDefinitionResponse,
    HoverContents, HoverParams, InitializeResult, InitializedParams, Position, PositionEncodingKind, PublishDiagnosticsParams, Range, SemanticTokensResult,
    TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextEdit, VersionedTextDocumentIdentifier, WorkDoneProgressParams, WorkspaceFolder,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use url::Url;
use zhang_syntax::{Dialect, FormatOptions};

use crate::lsp::convert::{format_document, format_document_range, semantic_tokens_full};
use crate::lsp::diagnostics::{SEMANTIC_SOURCE, SYNTAX_SOURCE};
use crate::lsp::document::{LspLineMap, OpenDocument};
use crate::lsp::server::LspServer;
use crate::lsp::workspace::{path_to_uri, Workspace};
use crate::lsp::{LspError, LspOpts, LspPluginMode};

struct MemoryClient {
    conn: Connection,
    next_id: i32,
    server_handle: Option<JoinHandle<Result<(), LspError>>>,
}

impl MemoryClient {
    fn start(opts: LspOpts, debounce: Duration) -> Self {
        let (server_conn, client_conn) = Connection::memory();
        let handle = std::thread::spawn(move || LspServer::run_with_debounce(server_conn, opts, debounce));
        Self {
            conn: client_conn,
            next_id: 1,
            server_handle: Some(handle),
        }
    }

    fn initialize(&mut self, root_dir: Option<&Path>, init_options: Option<Value>) -> InitializeResult {
        let workspace_folders = root_dir.map(|dir| {
            vec![WorkspaceFolder {
                uri: path_to_uri(dir).expect("valid dir URI"),
                name: "ledger".to_owned(),
            }]
        });
        let params = json!({
            "processId": null,
            "workspaceFolders": workspace_folders,
            "initializationOptions": init_options,
            "capabilities": {}
        });
        let resp = self.request_raw(Initialize::METHOD, params);
        assert!(resp.error.is_none(), "initialize error: {:?}", resp.error);
        let init: InitializeResult = serde_json::from_value(resp.result.expect("init result")).expect("decode init result");
        self.notify::<Initialized>(InitializedParams {});
        init
    }

    fn request<R: LspRequest>(&mut self, params: R::Params) -> R::Result {
        let resp = self.request_raw(R::METHOD, serde_json::to_value(params).expect("serialize params"));
        assert!(resp.error.is_none(), "request {} failed: {:?}", R::METHOD, resp.error);
        serde_json::from_value(resp.result.unwrap_or(Value::Null)).expect("decode response")
    }

    fn request_raw(&mut self, method: &str, params: Value) -> Response {
        let id = RequestId::from(self.next_id);
        self.next_id += 1;
        let req = Request::new(id.clone(), method.to_owned(), params);
        self.conn.sender.send(Message::Request(req)).expect("send request");

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let msg = self.conn.receiver.recv_timeout(remaining).expect("wait for response");
            if let Message::Response(resp) = msg {
                if resp.id == id {
                    return resp;
                }
            }
        }
    }

    fn notify<N: LspNotification>(&self, params: N::Params) {
        let notif = Notification::new(N::METHOD.to_owned(), params);
        self.conn.sender.send(Message::Notification(notif)).expect("send notification");
    }

    fn wait_diagnostics<F>(&self, timeout: Duration, mut predicate: F) -> PublishDiagnosticsParams
    where
        F: FnMut(&PublishDiagnosticsParams) -> bool,
    {
        let deadline = Instant::now() + timeout;
        let mut last = None;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.conn.receiver.recv_timeout(remaining) {
                Ok(Message::Notification(notif)) if notif.method == PublishDiagnostics::METHOD => {
                    let params: PublishDiagnosticsParams = serde_json::from_value(notif.params).expect("decode diagnostics");
                    if predicate(&params) {
                        return params;
                    }
                    last = Some(params);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        panic!("timed out waiting for matching diagnostics; last received: {:?}", last);
    }

    fn shutdown(mut self) {
        let resp = self.request_raw(Shutdown::METHOD, Value::Null);
        assert!(resp.error.is_none(), "shutdown error: {:?}", resp.error);
        self.notify::<Exit>(());
        drop(self.conn);
        if let Some(handle) = self.server_handle.take() {
            handle.join().expect("server thread panicked").expect("server returned error");
        }
    }
}

fn default_opts(root: Option<PathBuf>, entry: Option<String>) -> LspOpts {
    LspOpts {
        root,
        entry,
        amount_column: 52,
        plugins: LspPluginMode::Read,
    }
}

fn apply_text_edits(source: &str, edits: &[TextEdit]) -> String {
    let line_map = LspLineMap::new(source);
    let mut indexed: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|edit| {
            let start = line_map.position_to_byte(source, edit.range.start);
            let end = line_map.position_to_byte(source, edit.range.end);
            (start, end, edit.new_text.as_str())
        })
        .collect();
    // Apply from end to start so byte offsets remain valid.
    indexed.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut out = source.to_owned();
    for (start, end, replacement) in indexed {
        out.replace_range(start..end, replacement);
    }
    out
}

#[test]
fn initialize_capabilities_and_shutdown_lifecycle() {
    let dir = TempDir::new().expect("tempdir");
    let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(20));
    let init = client.initialize(Some(dir.path()), None);

    assert_eq!(init.capabilities.position_encoding, Some(PositionEncodingKind::UTF16));
    assert!(matches!(
        init.capabilities.text_document_sync,
        Some(TextDocumentSyncCapability::Options(ref opts)) if opts.change == Some(TextDocumentSyncKind::INCREMENTAL)
    ));
    let triggers = init
        .capabilities
        .completion_provider
        .as_ref()
        .and_then(|c| c.trigger_characters.as_ref())
        .expect("trigger characters");
    assert_eq!(triggers, &[":", "#", "^", "\""]);
    assert!(init.capabilities.semantic_tokens_provider.is_some());
    assert!(init.capabilities.document_formatting_provider.is_some());
    assert!(init.capabilities.document_range_formatting_provider.is_some());
    assert!(init.capabilities.hover_provider.is_some());
    assert!(init.capabilities.definition_provider.is_some());
    assert!(init.capabilities.folding_range_provider.is_some());
    assert!(init.capabilities.document_symbol_provider.is_some());

    client.shutdown();
}

#[test]
fn full_capabilities_multi_file_cjk_spaces_and_overlay() {
    let dir = TempDir::new().expect("tempdir");
    let sub_dir = dir.path().join("账本 目录");
    std::fs::create_dir_all(&sub_dir).expect("mkdir");

    let accounts_text = concat!(
        "; 账户定义\n",
        "; 第二行注释\n",
        "1970-01-01 open Assets:银行卡 CNY, USD\n",
        "  alias: \"工资卡\"\n",
        "1970-01-01 open Expenses:餐饮\n",
        "1970-01-01 commodity USD\n",
        "  precision: 4\n",
        "2024-01-01 price USD 7.10 CNY\n",
    );
    let main_text = concat!(
        "option \"operating_currency\" \"CNY\"\n",
        "include \"账本 目录/accounts.zhang\"\n",
        "\n",
        "2024-01-02 * \"星巴克\" \"拿铁 😀\" #coffee ^ref-1\n",
        "  Expenses:餐饮 35.50 CNY\n",
        "  Assets:银行卡 -35.50 CNY\n",
    );

    let accounts_path = sub_dir.join("accounts.zhang");
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&accounts_path, accounts_text).expect("write accounts");
    std::fs::write(&main_path, main_text).expect("write main");

    let main_uri = path_to_uri(&main_path).expect("main uri");
    let accounts_uri = path_to_uri(&accounts_path).expect("accounts uri");

    let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);

    client.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: main_uri.clone(),
            language_id: "zhang".to_owned(),
            version: 1,
            text: main_text.to_owned(),
        },
    });
    // Wait until initial background load completes and publishes clean diagnostics.
    let diags = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == main_uri && p.diagnostics.is_empty());
    assert!(diags.diagnostics.is_empty());

    // Hover on account (CJK) — wait briefly via retry if initial load raced with didOpen.
    let mut hover = None;
    for _ in 0..40 {
        hover = client.request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri.clone() },
                position: Position::new(5, 5),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        });
        if hover.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let hover = hover.expect("account hover");
    assert!(hover.range.is_some());
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("expected markdown hover");
    };
    assert!(markup.value.contains("Assets:银行卡"), "hover: {}", markup.value);
    assert!(markup.value.contains("工资卡"), "hover: {}", markup.value);
    assert!(markup.value.contains("-35.50 CNY"), "hover: {}", markup.value);

    // Go to definition across CJK + space path.
    let def = client
        .request::<GotoDefinition>(GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri.clone() },
                position: Position::new(5, 5),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
        .expect("definition");
    let GotoDefinitionResponse::Link(links) = def else {
        panic!("expected LocationLink");
    };
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].target_uri, accounts_uri);
    assert_eq!(links[0].target_range.start.line, 2); // 0-based line 2 == 1-based line 3
    assert!(links[0].origin_selection_range.is_some());

    // Document symbols (nested).
    let symbols = client
        .request::<DocumentSymbolRequest>(DocumentSymbolParams {
            text_document: TextDocumentIdentifier { uri: main_uri.clone() },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
        .expect("document symbols");
    let DocumentSymbolResponse::Nested(nested) = symbols else {
        panic!("expected nested symbols");
    };
    assert!(nested.len() >= 3, "symbols: {:?}", nested);
    for sym in &nested {
        assert!(sym.selection_range.start >= sym.range.start);
        assert!(sym.selection_range.end <= sym.range.end);
    }

    // Folding ranges on accounts.zhang (comment fold + directive metadata fold).
    client.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: accounts_uri.clone(),
            language_id: "zhang".to_owned(),
            version: 1,
            text: accounts_text.to_owned(),
        },
    });
    let folds = client
        .request::<FoldingRangeRequest>(FoldingRangeParams {
            text_document: TextDocumentIdentifier { uri: accounts_uri.clone() },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
        .expect("folding ranges");
    assert!(folds
        .iter()
        .any(|f| f.kind == Some(FoldingRangeKind::Comment) && f.start_line == 0 && f.end_line == 1));
    assert!(folds
        .iter()
        .any(|f| f.kind == Some(FoldingRangeKind::Region) && f.start_line == 2 && f.end_line == 3));

    // Completion with incremental unsaved overlay: add a brand-new account in accounts.zhang without saving to disk!
    client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier {
            uri: accounts_uri.clone(),
            version: 2,
        },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(8, 0), Position::new(8, 0))),
            range_length: None,
            text: "1970-01-01 open Assets:UnsavedOverlay\n".to_owned(),
        }],
    });

    // Incrementally append an incomplete posting in main.zhang and request completion.
    client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier {
            uri: main_uri.clone(),
            version: 2,
        },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(6, 0), Position::new(6, 0))),
            range_length: None,
            text: "\n2024-01-03 * \"Coffee\"\n  Assets:Un".to_owned(),
        }],
    });

    // Wait for background overlay reload so Assets:UnsavedOverlay appears in completion!
    let mut found_overlay = false;
    for _ in 0..80 {
        let comp = client.request::<Completion>(CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri.clone() },
                position: Position::new(8, 11),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
            context: None,
        });
        if let Some(CompletionResponse::List(list)) = comp {
            if let Some(item) = list.items.iter().find(|it| it.label == "Assets:UnsavedOverlay") {
                assert!(item.sort_text.is_some());
                assert!(matches!(item.text_edit, Some(CompletionTextEdit::Edit(_))));
                found_overlay = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(found_overlay, "unsaved overlay account should appear in completion without saving to disk");

    // Verify error recovery retains previous valid LedgerContext when main.zhang has a syntax error.
    client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier {
            uri: main_uri.clone(),
            version: 3,
        },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(0, 0), Position::new(0, 0))),
            range_length: None,
            text: "INVALID SYNTAX LINE {{{{\n".to_owned(),
        }],
    });
    let syn_diags = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SYNTAX_SOURCE))
    });
    assert!(syn_diags.diagnostics.iter().any(|d| d.source.as_deref() == Some(SYNTAX_SOURCE)));

    // Wait past debounce to confirm failed background load does NOT wipe context.
    std::thread::sleep(Duration::from_millis(100));
    let hover_after_err = client.request::<HoverRequest>(HoverParams {
        text_document_position_params: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: main_uri.clone() },
            position: Position::new(6, 5), // shifted down 1 line by inserted bad line
        },
        work_done_progress_params: WorkDoneProgressParams::default(),
    });
    assert!(hover_after_err.is_some(), "previous valid LedgerContext must be retained on parse failure");

    // DidSave, DidChangeWatchedFiles, DidClose smoke checks.
    client.notify::<DidSaveTextDocument>(DidSaveTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: accounts_uri.clone() },
        text: None,
    });
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: accounts_uri.clone(),
            typ: FileChangeType::CHANGED,
        }],
    });
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: accounts_uri },
    });

    client.shutdown();
}

#[test]
fn bom_crlf_semantic_diagnostics_and_clearing_on_fix() {
    let dir = TempDir::new().expect("tempdir");
    // UTF-8 BOM + CRLF + semantic error (unbalanced transaction on line 2).
    let broken =
        "\u{feff}1970-01-01 open Assets:Cash\r\n1970-01-01 open Expenses:Food\r\n2024-01-01 * \"Shop\"\r\n  Expenses:Food 10 CNY\r\n  Assets:Cash -5 CNY\r\n";
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&main_path, broken).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("uri");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);

    client.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: main_uri.clone(),
            language_id: "zhang".to_owned(),
            version: 1,
            text: broken.to_owned(),
        },
    });

    let sem = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    let unbalanced = sem
        .diagnostics
        .iter()
        .find(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
        .expect("semantic diagnostic");
    // Line 2 is `2024-01-01 * "Shop"` (0-based). Because BOM was accounted for (+3 bytes), start must be line 2 col 0!
    assert_eq!(
        unbalanced.range.start,
        Position::new(2, 0),
        "BOM offset must align line 2 col 0: {:?}",
        unbalanced
    );
    assert_eq!(unbalanced.message, "Transaction is Unbalanced");

    // Fix the transaction via incremental edit and verify semantic diagnostic clears!
    client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier {
            uri: main_uri.clone(),
            version: 2,
        },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(4, 14), Position::new(4, 16))),
            range_length: None,
            text: "-10".to_owned(),
        }],
    });

    let cleared = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && !p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    assert!(cleared.diagnostics.is_empty(), "fixed error must clear: {:?}", cleared);

    client.shutdown();
}

#[test]
fn multiline_semantic_tokens_are_split_per_line_with_utf16_emoji() {
    let source = "2024-01-01 * \"星巴克😀\n第二行\r\n第三行\" \"narration\"\r\n  Assets:Cash -10 CNY\r\n  Expenses:Food 10 CNY\r\n";
    let doc = OpenDocument::new(source.to_owned(), 1, Dialect::Zhang);
    let SemanticTokensResult::Tokens(tokens) = semantic_tokens_full(&doc) else {
        panic!("expected full tokens");
    };
    assert!(!tokens.data.is_empty());

    // Decode delta positions and verify every single token stays within its own line's UTF-16 length.
    let mut line = 0u32;
    let mut col = 0u32;
    let mut multiline_string_lines = Vec::new();
    for tok in &tokens.data {
        line += tok.delta_line;
        col = if tok.delta_line == 0 { col + tok.delta_start } else { tok.delta_start };
        let line_len = doc.line_map.line_content_utf16_len(&doc.text, line as usize);
        assert!(tok.length > 0, "zero-length semantic token");
        assert!(
            col + tok.length <= line_len,
            "token ({line}:{col}..{}) exceeds line UTF-16 length {line_len}",
            col + tok.length
        );
        // Payee token kind is 4; the multi-line payee spans lines 0, 1, 2.
        if tok.token_type == zhang_syntax::TokenKind::Payee as u32 {
            multiline_string_lines.push(line);
        }
    }
    assert_eq!(multiline_string_lines, vec![0, 1, 2], "multi-line string must be split across lines 0, 1, 2");
}

#[test]
fn formatting_and_range_formatting_produce_minimal_line_edits() {
    let source = concat!(
        "1970-01-01   open   Assets:Cash\n",
        "1970-01-01 open Expenses:Food\n",
        "\n",
        "2024-01-01 * \"Shop\" \"Lunch\"\n",
        "  Expenses:Food 10 CNY\n",
        "  Assets:Cash -10 CNY\n",
    );
    let doc = OpenDocument::new(source.to_owned(), 1, Dialect::Zhang);

    // Range-format ONLY line 0 (the `open` directive). The transaction on lines 3..6 must stay untouched!
    let range_edits = format_document_range(&doc, Range::new(Position::new(0, 0), Position::new(0, 10)), FormatOptions::default());
    assert_eq!(range_edits.len(), 1, "expected 1 minimal edit: {:?}", range_edits);
    assert_eq!(range_edits[0].range.start.line, 0);
    assert!(
        range_edits[0].range.end.line <= 1,
        "range edit must not touch later lines: {:?}",
        range_edits[0]
    );
    let after_range = apply_text_edits(source, &range_edits);
    assert!(after_range.starts_with("1970-01-01 open Assets:Cash\n"));
    assert!(after_range.contains("  Expenses:Food 10 CNY\n"), "unselected transaction must remain untouched");

    // Full format produces exact formatted text and re-formatting returns empty edits.
    let full_edits = format_document(&doc, FormatOptions::default());
    assert!(!full_edits.is_empty());
    let formatted = apply_text_edits(source, &full_edits);
    assert_eq!(formatted, zhang_syntax::format(source, Dialect::Zhang, FormatOptions::default()));

    let clean_doc = OpenDocument::new(formatted, 2, Dialect::Zhang);
    assert!(
        format_document(&clean_doc, FormatOptions::default()).is_empty(),
        "clean file must produce zero edits"
    );
}

#[test]
fn malformed_uri_out_of_bounds_positions_and_symlink_boundary_safety() {
    let dir = TempDir::new().expect("tempdir");
    let ledger_dir = dir.path().join("ledger");
    let outside_dir = dir.path().join("outside");
    std::fs::create_dir_all(&ledger_dir).expect("mkdir ledger");
    std::fs::create_dir_all(&outside_dir).expect("mkdir outside");
    std::fs::write(ledger_dir.join("main.zhang"), "1970-01-01 open Assets:Cash\n").expect("write main");
    std::fs::write(outside_dir.join("secret.zhang"), "1970-01-01 open Assets:Secret\n").expect("write secret");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside_dir.join("secret.zhang"), ledger_dir.join("escape.zhang")).expect("symlink");
        let mut ws = Workspace::new(Some(ledger_dir.clone()), None);
        ws.configure(Vec::new(), None);
        assert!(ws.resolve_ledger_file_to_uri("main.zhang").is_some());
        assert!(ws.resolve_ledger_file_to_uri("../outside/secret.zhang").is_none());
        assert!(ws.resolve_ledger_file_to_uri("/etc/passwd").is_none());
        assert!(ws.resolve_ledger_file_to_uri("escape.zhang").is_none(), "escaping symlink must be rejected");
    }

    // Exercise malformed URI, out-of-bounds coordinates, mid-surrogate column, invalid params, and unknown method.
    let mut client = MemoryClient::start(default_opts(Some(ledger_dir), None), Duration::from_millis(20));
    client.initialize(None, None);

    let untitled = Url::parse("untitled:Untitled-1").expect("untitled uri");
    client.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: untitled.clone(),
            language_id: "zhang".to_owned(),
            version: 1,
            text: "2024-01-01 * \"😀\"\n".to_owned(),
        },
    });

    // Out-of-bounds line/col and mid-surrogate position (line 0, col 15 is inside 😀).
    for pos in [Position::new(0, 15), Position::new(999_999, 999_999), Position::new(u32::MAX, u32::MAX)] {
        let _ = client.request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: untitled.clone() },
                position: pos,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        });
        let _ = client.request::<Completion>(CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: untitled.clone() },
                position: pos,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
            context: None,
        });
    }

    // Request on unknown URI returns null without panicking.
    let unknown_uri = Url::parse("file:///nonexistent/nowhere.zhang").expect("uri");
    let fmt = client.request::<Formatting>(DocumentFormattingParams {
        text_document: TextDocumentIdentifier { uri: unknown_uri },
        options: FormattingOptions::default(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    });
    assert!(fmt.is_none());

    // Invalid params & unknown method return structured JSON-RPC errors without crashing.
    let bad_params = client.request_raw(HoverRequest::METHOD, json!({"bad": true}));
    assert!(bad_params.error.is_some());
    let unknown_method = client.request_raw("zhang/doesNotExist", Value::Null);
    assert!(unknown_method.error.is_some());

    // Formatting via LSP request on untitled doc still works!
    let _ = client.request::<RangeFormatting>(DocumentRangeFormattingParams {
        text_document: TextDocumentIdentifier { uri: untitled },
        range: Range::new(Position::new(0, 0), Position::new(50, 50)),
        options: FormattingOptions::default(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    });

    client.shutdown();
}

/// 10,000-line synthetic ledger incremental edit + completion/hover/formatting latency benchmark.
#[test]
fn ten_thousand_line_incremental_latency_benchmark() {
    let mut source = String::with_capacity(600_000);
    source.push_str("option \"operating_currency\" \"CNY\"\n");
    source.push_str("1970-01-01 open Assets:银行卡 CNY\n");
    source.push_str("1970-01-01 open Expenses:餐饮 CNY\n");
    source.push_str("1970-01-01 open Expenses:交通 CNY\n");
    source.push_str("1970-01-01 commodity USD\n\n");

    // Each transaction block is 4 lines -> 2,500 transactions = ~10,006 lines.
    for idx in 0..2_500usize {
        let month = (idx % 12) + 1;
        let day = (idx % 28) + 1;
        let amount = (idx % 900) + 10;
        source.push_str(&format!(
            "2024-{month:02}-{day:02} * \"商户{idx}\" \"消费记录 #{idx}\"\n  Expenses:餐饮 {amount}.00 CNY\n  Assets:银行卡 -{amount}.00 CNY\n\n"
        ));
    }
    let line_count = source.lines().count();
    assert!(line_count >= 10_000, "expected >= 10,000 lines, got {}", line_count);

    let dir = TempDir::new().expect("tempdir");
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&main_path, &source).expect("write 10k ledger");
    let main_uri = path_to_uri(&main_path).expect("uri");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(200));
    client.initialize(Some(dir.path()), None);
    client.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: main_uri.clone(),
            language_id: "zhang".to_owned(),
            version: 1,
            text: source,
        },
    });
    // Wait for initial load so LedgerContext is populated.
    let _ = client.wait_diagnostics(Duration::from_secs(15), |p| p.uri == main_uri);
    for _ in 0..100 {
        let hover = client.request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri.clone() },
                position: Position::new(7, 5),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        });
        if hover.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    const ITERATIONS: usize = 30;
    let mut edit_diag_ms = Vec::with_capacity(ITERATIONS);
    let mut completion_ms = Vec::with_capacity(ITERATIONS);
    let mut hover_ms = Vec::with_capacity(ITERATIONS);
    let mut range_fmt_ms = Vec::with_capacity(ITERATIONS);

    let target_line = 5000u32;
    for iter in 0..ITERATIONS {
        let version = (iter as i32) + 2;
        let t0 = Instant::now();
        client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier {
                uri: main_uri.clone(),
                version,
            },
            content_changes: vec![TextDocumentContentChangeEvent {
                range: Some(Range::new(Position::new(target_line, 0), Position::new(target_line, 0))),
                range_length: None,
                text: format!("; edit {iter}\n"),
            }],
        });
        let _ = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == main_uri && p.version == Some(version));
        edit_diag_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

        let t1 = Instant::now();
        let comp = client.request::<Completion>(CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri.clone() },
                position: Position::new(7, 10),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
            context: None,
        });
        assert!(comp.is_some());
        completion_ms.push(t1.elapsed().as_secs_f64() * 1000.0);

        let t2 = Instant::now();
        let hov = client.request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri.clone() },
                position: Position::new(7, 5),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        });
        assert!(hov.is_some());
        hover_ms.push(t2.elapsed().as_secs_f64() * 1000.0);

        let t3 = Instant::now();
        let edits = client.request::<RangeFormatting>(DocumentRangeFormattingParams {
            text_document: TextDocumentIdentifier { uri: main_uri.clone() },
            range: Range::new(Position::new(6, 0), Position::new(9, 0)),
            options: FormattingOptions::default(),
            work_done_progress_params: WorkDoneProgressParams::default(),
        });
        assert!(edits.is_some());
        range_fmt_ms.push(t3.elapsed().as_secs_f64() * 1000.0);
    }

    let stats = |mut samples: Vec<f64>| -> (f64, f64, f64) {
        samples.sort_by(|a, b| a.total_cmp(b));
        let p50 = samples[samples.len() / 2];
        let p95 = samples[(samples.len() * 95) / 100];
        let max = *samples.last().unwrap_or(&0.0);
        (p50, p95, max)
    };

    let (ed_p50, ed_p95, ed_max) = stats(edit_diag_ms);
    let (co_p50, co_p95, co_max) = stats(completion_ms);
    let (ho_p50, ho_p95, ho_max) = stats(hover_ms);
    let (rf_p50, rf_p95, rf_max) = stats(range_fmt_ms);

    eprintln!("10k-line benchmark ({line_count} lines, {ITERATIONS} iters):");
    eprintln!("  didChange+diag : p50={ed_p50:.2}ms p95={ed_p95:.2}ms max={ed_max:.2}ms");
    eprintln!("  completion     : p50={co_p50:.2}ms p95={co_p95:.2}ms max={co_max:.2}ms");
    eprintln!("  hover          : p50={ho_p50:.2}ms p95={ho_p95:.2}ms max={ho_max:.2}ms");
    eprintln!("  rangeFormatting: p50={rf_p50:.2}ms p95={rf_p95:.2}ms max={rf_max:.2}ms");

    // Enforce strict < 30 ms p95 budget in release builds; allow debug headroom for unoptimized CI runs.
    let limit_ms = if cfg!(debug_assertions) { 250.0 } else { 30.0 };
    assert!(ed_p95 < limit_ms, "didChange+diag p95 {:.2}ms exceeded {}ms", ed_p95, limit_ms);
    assert!(co_p95 < limit_ms, "completion p95 {:.2}ms exceeded {}ms", co_p95, limit_ms);
    assert!(ho_p95 < limit_ms, "hover p95 {:.2}ms exceeded {}ms", ho_p95, limit_ms);
    assert!(rf_p95 < limit_ms, "rangeFormatting p95 {:.2}ms exceeded {}ms", rf_p95, limit_ms);

    client.shutdown();
}

#[test]
fn entry_discovery_priority_and_standalone_fallback() {
    use zhang_core::data_type::Dialect as CoreDialect;

    let dir = TempDir::new().expect("tempdir");
    let sub = dir.path().join("books/2026");
    std::fs::create_dir_all(&sub).expect("mkdir");
    std::fs::write(dir.path().join("main.zhang"), "1970-01-01 open Assets:Cash\n").expect("write main.zhang");
    std::fs::write(dir.path().join("custom.bean"), "1970-01-01 open Assets:Bean\n").expect("write custom.bean");
    let sub_file = sub.join("04.zhang");
    std::fs::write(&sub_file, "2026-04-01 * \"Tea\"\n  Assets:Cash -5 CNY\n").expect("write sub file");

    // 1. CLI --root/--entry wins over initializationOptions.entryFile and workspace root.
    let mut ws_cli = Workspace::new(Some(dir.path().to_path_buf()), Some("custom.bean".to_owned()));
    ws_cli.configure(vec![dir.path().to_path_buf()], Some("main.zhang".to_owned()));
    let target = ws_cli.target().expect("cli target");
    assert_eq!(target.entry, "custom.bean");
    assert_eq!(target.dialect, CoreDialect::Beancount);

    // 2. initializationOptions.entryFile wins over workspace root main.zhang.
    let mut ws_init = Workspace::new(None, None);
    ws_init.configure(vec![dir.path().to_path_buf()], Some("custom.bean".to_owned()));
    let target = ws_init.target().expect("init target");
    assert_eq!(target.entry, "custom.bean");
    assert_eq!(target.dialect, CoreDialect::Beancount);

    // 3. Workspace root probes main.zhang -> main.bean -> main.beancount -> main.bc.
    let mut ws_root = Workspace::new(None, None);
    ws_root.configure(vec![dir.path().to_path_buf()], None);
    let target = ws_root.target().expect("workspace root target");
    assert_eq!(target.entry, "main.zhang");
    assert_eq!(target.dialect, CoreDialect::Zhang);

    // 4. Upward discovery from didOpen finds parent main.zhang.
    let mut ws_upward = Workspace::new(None, None);
    ws_upward.configure(Vec::new(), None);
    let sub_uri = path_to_uri(&sub_file).expect("sub uri");
    assert!(ws_upward.ensure_target_for_uri(&sub_uri));
    let target = ws_upward.target().expect("upward target");
    assert_eq!(target.entry, "main.zhang");

    // 5. Standalone single file fallback when no main.* exists in ancestors.
    let standalone_dir = TempDir::new().expect("standalone dir");
    let scratch_path = standalone_dir.path().join("scratch.bean");
    std::fs::write(&scratch_path, "1970-01-01 open Assets:Solo\n").expect("write scratch");
    let mut ws_solo = Workspace::new(None, None);
    ws_solo.configure(Vec::new(), None);
    let scratch_uri = path_to_uri(&scratch_path).expect("scratch uri");
    assert!(ws_solo.ensure_target_for_uri(&scratch_uri));
    let target = ws_solo.target().expect("solo target");
    assert_eq!(target.entry, "scratch.bean");
    assert_eq!(target.dialect, CoreDialect::Beancount);
}

#[test]
fn overlay_data_source_supports_wildcard_include_and_is_read_only() {
    use std::collections::HashMap;
    use std::sync::Arc;

    use zhang_core::data_source::DataSource;
    use zhang_core::data_type::Dialect as CoreDialect;
    use zhang_core::ledger::Ledger;

    use crate::lsp::overlay::OverlayDataSource;

    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir");
    std::fs::write(dir.path().join("main.zhang"), "include \"data/*.zhang\"\n").expect("write main");
    std::fs::write(data_dir.join("01.zhang"), "1970-01-01 open Assets:Disk\n").expect("write 01");

    let mut overlays = HashMap::new();
    overlays.insert("data/02.zhang".to_owned(), b"1970-01-01 open Assets:MemoryOnly\n".to_vec());

    let source = Arc::new(OverlayDataSource::new(dir.path().to_path_buf(), CoreDialect::Zhang, overlays));
    let ledger = Ledger::load(dir.path().to_path_buf(), "main.zhang".to_owned(), source.clone()).expect("load overlay ledger");

    let accounts: Vec<&str> = ledger
        .directives
        .iter()
        .filter_map(|d| match &d.data {
            zhang_ast::Directive::Open(open) => Some(open.account.name()),
            _ => None,
        })
        .collect();
    assert!(accounts.contains(&"Assets:Disk"));
    assert!(accounts.contains(&"Assets:MemoryOnly"));

    // Read-only guarantee: save must refuse writes.
    assert!(source.save(&ledger, "main.zhang".to_owned(), b"").is_err());
}

#[test]
fn cli_opts_amount_column_clamping_and_plugin_modes() {
    use zhang_core::plugin_policy::{PluginLevel, RemoteHostsPolicy};
    use zhang_syntax::format::MAX_AMOUNT_COLUMN;

    let clamped = LspOpts {
        root: None,
        entry: None,
        amount_column: 9_999,
        plugins: LspPluginMode::Read,
    };
    assert_eq!(clamped.format_options().amount_column, MAX_AMOUNT_COLUMN);

    let read_policy = LspPluginMode::Read.into_policy();
    assert_eq!(read_policy.level, PluginLevel::Read);
    assert_eq!(read_policy.remote_hosts, RemoteHostsPolicy::None);
    assert!(read_policy.allowed_hosts.is_empty());

    let off_policy = LspPluginMode::Off.into_policy();
    assert_eq!(off_policy.level, PluginLevel::Off);
    assert_eq!(off_policy.remote_hosts, RemoteHostsPolicy::None);

    let all_policy = LspPluginMode::All.into_policy();
    assert_eq!(all_policy.level, PluginLevel::Write);
    assert_eq!(all_policy.remote_hosts, RemoteHostsPolicy::Any);
}

#[test]
fn hover_covers_commodity_directive_and_option_markdown() {
    let dir = TempDir::new().expect("tempdir");
    let text = concat!(
        "option \"operating_currency\" \"CNY\"\n",
        "1970-01-01 commodity USD\n",
        "  precision: 4\n",
        "2024-01-01 price USD 7.25 CNY\n",
        "1970-01-01 open Assets:Cash\n",
    );
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&main_path, text).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("uri");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: main_uri.clone(),
            language_id: "zhang".to_owned(),
            version: 1,
            text: text.to_owned(),
        },
    });
    let _ = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == main_uri);

    // Wait for LedgerContext population via commodity hover.
    let mut comm_hover = None;
    for _ in 0..40 {
        comm_hover = client.request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri.clone() },
                position: Position::new(1, 22), // `USD`
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        });
        if comm_hover.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let HoverContents::Markup(comm_md) = comm_hover.expect("commodity hover").contents else {
        panic!("expected markdown");
    };
    assert!(comm_md.value.contains("**Commodity** `USD`"));
    assert!(comm_md.value.contains("Precision: `4`"));
    assert!(comm_md.value.contains("7.25 CNY"));

    // Hover on directive keyword `open`.
    let dir_hover = client
        .request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri.clone() },
                position: Position::new(4, 12), // `open`
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        })
        .expect("directive hover");
    let HoverContents::Markup(dir_md) = dir_hover.contents else {
        panic!("expected markdown");
    };
    assert!(dir_md.value.contains("**Directive** `open`"));

    // Hover on option name `"operating_currency"`.
    let opt_hover = client
        .request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri },
                position: Position::new(0, 10),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        })
        .expect("option hover");
    let HoverContents::Markup(opt_md) = opt_hover.contents else {
        panic!("expected markdown");
    };
    assert!(opt_md.value.contains("**Option** `operating_currency`"));

    client.shutdown();
}

#[test]
fn formatting_roundtrip_preserves_bom_crlf_cjk_and_emoji() {
    let source = "\u{feff}1970-01-01   open   Assets:银行卡\r\n2024-01-01 * \"星巴克😀\" \"拿铁\"\r\n  Assets:银行卡 -10 CNY\r\n  Expenses:餐饮 10 CNY\r\n";
    let doc = OpenDocument::new(source.to_owned(), 1, Dialect::Zhang);
    let edits = format_document(&doc, FormatOptions::default());
    assert!(!edits.is_empty());
    let applied = apply_text_edits(source, &edits);
    let expected = zhang_syntax::format(source, Dialect::Zhang, FormatOptions::default());
    assert_eq!(applied, expected);
    assert!(applied.starts_with('\u{feff}'));
    assert!(applied.contains("\r\n"));
}
