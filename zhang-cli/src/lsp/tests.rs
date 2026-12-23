//! In-memory LSP capability tests (`Connection::memory()`), regression tests,
//! and 10,000-line / multi-file incremental latency benchmarks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument, Exit, Initialized,
    Notification as LspNotification, PublishDiagnostics,
};
use lsp_types::request::{
    Completion, DocumentSymbolRequest, FoldingRangeRequest, Formatting, GotoDefinition, HoverRequest, Initialize, RangeFormatting, Request as LspRequest,
    SemanticTokensFullRequest, Shutdown,
};
use lsp_types::{
    CompletionParams, CompletionResponse, CompletionTextEdit, DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DidSaveTextDocumentParams, DocumentFormattingParams, DocumentRangeFormattingParams, DocumentSymbolParams,
    DocumentSymbolResponse, FileChangeType, FileEvent, FoldingRangeKind, FoldingRangeParams, FormattingOptions, GotoDefinitionParams, GotoDefinitionResponse,
    Hover, HoverContents, HoverParams, InitializeResult, InitializedParams, MarkupKind, Position, PositionEncodingKind, PublishDiagnosticsParams, Range,
    SemanticTokensParams, SemanticTokensResult, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, VersionedTextDocumentIdentifier, WorkDoneProgressParams, WorkspaceFolder,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use url::Url;
use zhang_core::data_source::DataSource;
use zhang_core::data_type::Dialect as CoreDialect;
use zhang_core::ledger::Ledger;
use zhang_core::plugin_policy::{PluginLevel, PluginPolicy, RemoteHostsPolicy};
use zhang_lsp::{AccountStatus, AccountSymbol, CommoditySymbol, LedgerContext};
use zhang_syntax::format::MAX_AMOUNT_COLUMN;
use zhang_syntax::{Dialect, FormatOptions};

use crate::lsp::convert::{completion, format_document, format_document_range, semantic_tokens_full, NegotiatedCapabilities};
use crate::lsp::diagnostics::{syntax_diagnostics, SEMANTIC_SOURCE, SYNTAX_SOURCE};
use crate::lsp::document::{LspLineMap, OpenDocument};
use crate::lsp::overlay::{OverlayDataSource, OverlayEntry, ReloadWorker};
use crate::lsp::server::LspServer;
use crate::lsp::workspace::{path_to_uri, LedgerTarget, Workspace};
use crate::lsp::{ExitOutcome, LspError, LspOpts, LspPluginMode};

struct MemoryClient {
    conn: Connection,
    next_id: i32,
    server_handle: Option<JoinHandle<Result<ExitOutcome, LspError>>>,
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

    fn start_with_worker(opts: LspOpts, worker: ReloadWorker) -> Self {
        let (server_conn, client_conn) = Connection::memory();
        let handle = std::thread::spawn(move || LspServer::run_with_worker(server_conn, opts, worker));
        Self {
            conn: client_conn,
            next_id: 1,
            server_handle: Some(handle),
        }
    }

    fn initialize(&mut self, root_dir: Option<&Path>, init_options: Option<Value>) -> InitializeResult {
        self.initialize_with_caps(root_dir, init_options, full_client_caps())
    }

    fn initialize_with_caps(&mut self, root_dir: Option<&Path>, init_options: Option<Value>, capabilities: Value) -> InitializeResult {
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
            "capabilities": capabilities
        });
        let resp = self.request_raw(Initialize::METHOD, params);
        assert!(resp.error.is_none(), "initialize error: {:?}", resp.error);
        let init: InitializeResult = serde_json::from_value(resp.result.expect("init result")).expect("decode init result");
        self.notify::<Initialized>(InitializedParams {});
        init
    }

    fn open_doc(&self, uri: &Url, language_id: &str, version: i32, text: &str) {
        self.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri: uri.clone(),
                language_id: language_id.to_owned(),
                version,
                text: text.to_owned(),
            },
        });
    }

    fn change_range(&self, uri: &Url, version: i32, range: Range, text: &str) {
        self.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent {
                range: Some(range),
                range_length: None,
                text: text.to_owned(),
            }],
        });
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

    fn goto_definition(&mut self, uri: &Url, position: Position) -> Option<GotoDefinitionResponse> {
        self.request::<GotoDefinition>(GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
    }

    fn wait_hover(&mut self, uri: &Url, position: Position) -> Hover {
        self.wait_hover_matching(uri, position, |_| true)
    }

    fn wait_hover_matching(&mut self, uri: &Url, position: Position, mut predicate: impl FnMut(&str) -> bool) -> Hover {
        for _ in 0..80 {
            let res = self.request::<HoverRequest>(HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position,
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
            });
            if let Some(hover) = res {
                let text = match &hover.contents {
                    HoverContents::Markup(m) => m.value.as_str(),
                    _ => "",
                };
                if predicate(text) {
                    return hover;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for matching hover at {:?}", position);
    }

    fn wait_diagnostics<F>(&self, timeout: Duration, predicate: F) -> PublishDiagnosticsParams
    where
        F: FnMut(&PublishDiagnosticsParams) -> bool,
    {
        self.wait_diagnostics_collecting(timeout, predicate).0
    }

    fn wait_diagnostics_collecting<F>(&self, timeout: Duration, mut predicate: F) -> (PublishDiagnosticsParams, Vec<PublishDiagnosticsParams>)
    where
        F: FnMut(&PublishDiagnosticsParams) -> bool,
    {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.conn.receiver.recv_timeout(remaining) {
                Ok(Message::Notification(notif)) if notif.method == PublishDiagnostics::METHOD => {
                    let params: PublishDiagnosticsParams = serde_json::from_value(notif.params).expect("decode diagnostics");
                    seen.push(params.clone());
                    if predicate(&params) {
                        return (params, seen);
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        panic!("timed out waiting for matching diagnostics; received: {:?}", seen);
    }

    fn finish_without_shutdown(mut self) -> ExitOutcome {
        drop(self.conn);
        self.server_handle
            .take()
            .expect("server handle")
            .join()
            .expect("server thread panicked")
            .expect("server returned error")
    }

    fn shutdown(mut self) -> ExitOutcome {
        let resp = self.request_raw(Shutdown::METHOD, Value::Null);
        assert!(resp.error.is_none(), "shutdown error: {:?}", resp.error);
        self.notify::<Exit>(());
        drop(self.conn);
        self.server_handle
            .take()
            .expect("server handle")
            .join()
            .expect("server thread panicked")
            .expect("server returned error")
    }
}

struct BenchSpec {
    edit_line: u32,
    query_line: u32,
    iters: usize,
}

impl MemoryClient {
    fn measure_incremental_ops(&mut self, uri: &Url, spec: BenchSpec) -> [(f64, f64, f64); 4] {
        let (mut edit_ms, mut comp_ms, mut hover_ms, mut fmt_ms) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for iter in 0..spec.iters {
            let version = (iter as i32) + 2;
            let t0 = Instant::now();
            self.change_range(
                uri,
                version,
                Range::new(Position::new(spec.edit_line, 0), Position::new(spec.edit_line, 0)),
                &format!("; edit {iter}\n"),
            );
            let _ = self.wait_diagnostics(Duration::from_secs(5), |p| p.uri == *uri && p.version == Some(version));
            edit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            let comp = self.request::<Completion>(CompletionParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: Position::new(spec.query_line, 10),
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: Default::default(),
                context: None,
            });
            assert!(comp.is_some());
            comp_ms.push(t1.elapsed().as_secs_f64() * 1000.0);

            let t2 = Instant::now();
            let hov = self.request::<HoverRequest>(HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: Position::new(spec.query_line, 5),
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
            });
            assert!(hov.is_some());
            hover_ms.push(t2.elapsed().as_secs_f64() * 1000.0);

            let t3 = Instant::now();
            let edits = self.request::<RangeFormatting>(DocumentRangeFormattingParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                range: Range::new(Position::new(spec.query_line.saturating_sub(1), 0), Position::new(spec.query_line + 2, 0)),
                options: FormattingOptions::default(),
                work_done_progress_params: WorkDoneProgressParams::default(),
            });
            assert!(edits.is_some());
            fmt_ms.push(t3.elapsed().as_secs_f64() * 1000.0);
        }
        [percentiles(edit_ms), percentiles(comp_ms), percentiles(hover_ms), percentiles(fmt_ms)]
    }

    fn drain_publish_diagnostics(&self, wait: Duration) -> Vec<PublishDiagnosticsParams> {
        let deadline = Instant::now() + wait;
        let mut collected = Vec::new();
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.conn.receiver.recv_timeout(remaining) {
                Ok(Message::Notification(notif)) if notif.method == PublishDiagnostics::METHOD => {
                    if let Ok(params) = serde_json::from_value::<PublishDiagnosticsParams>(notif.params) {
                        collected.push(params);
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        collected
    }
}

fn full_client_caps() -> Value {
    json!({
        "textDocument": {
            "definition": { "linkSupport": true },
            "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
            "hover": { "contentFormat": ["markdown", "plaintext"] },
            "publishDiagnostics": { "relatedInformation": true }
        }
    })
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
    indexed.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut out = source.to_owned();
    for (start, end, replacement) in indexed {
        out.replace_range(start..end, replacement);
    }
    out
}

fn percentiles(mut samples: Vec<f64>) -> (f64, f64, f64) {
    samples.sort_by(|a, b| a.total_cmp(b));
    let p50 = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95) / 100];
    let max = *samples.last().unwrap_or(&0.0);
    (p50, p95, max)
}

struct CjkLedgerFixture {
    dir: TempDir,
    main_uri: Url,
    accounts_uri: Url,
    main_text: String,
    accounts_text: String,
}

fn create_cjk_ledger_fixture() -> CjkLedgerFixture {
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

    CjkLedgerFixture {
        main_uri: path_to_uri(&main_path).expect("main uri"),
        accounts_uri: path_to_uri(&accounts_path).expect("accounts uri"),
        dir,
        main_text: main_text.to_owned(),
        accounts_text: accounts_text.to_owned(),
    }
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

    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn exit_outcomes_cover_bare_exit_eof_and_shutdown_without_exit() {
    // 1. Bare exit before initialize -> ExitWithoutShutdown (exit code 1).
    let client = MemoryClient::start(default_opts(None, None), Duration::from_millis(10));
    client.notify::<Exit>(());
    assert_eq!(client.finish_without_shutdown(), ExitOutcome::ExitWithoutShutdown);

    // 2. Bare exit after initialize (without shutdown) -> ExitWithoutShutdown (exit code 1).
    let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(10));
    client.initialize(None, None);
    client.notify::<Exit>(());
    assert_eq!(client.finish_without_shutdown(), ExitOutcome::ExitWithoutShutdown);

    // 3. Ordinary EOF after initialize (without shutdown) -> CleanAfterEof (exit code 0).
    let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(10));
    client.initialize(None, None);
    assert_eq!(client.finish_without_shutdown(), ExitOutcome::CleanAfterEof);

    // 4. Shutdown followed by EOF without exit -> ShutdownWithoutExit (exit code 1).
    let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(10));
    client.initialize(None, None);
    let resp = client.request_raw(Shutdown::METHOD, Value::Null);
    assert!(resp.error.is_none());
    assert_eq!(client.finish_without_shutdown(), ExitOutcome::ShutdownWithoutExit);
}

#[test]
fn capability_negotiation_handles_empty_and_full_client_capabilities() {
    let fixture = create_cjk_ledger_fixture();

    // Empty client capabilities -> Location scalar, flat SymbolInformation, PlainText hover.
    let mut legacy = MemoryClient::start(default_opts(None, None), Duration::from_millis(20));
    legacy.initialize_with_caps(Some(fixture.dir.path()), None, json!({}));
    legacy.open_doc(&fixture.main_uri, "zhang", 1, &fixture.main_text);
    let hover = legacy.wait_hover(&fixture.main_uri, Position::new(5, 5));
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("expected markup hover");
    };
    assert_eq!(markup.kind, MarkupKind::PlainText);
    assert!(!markup.value.contains("**Account**"));
    assert!(markup.value.contains("Assets:银行卡"));

    let def = legacy
        .request::<GotoDefinition>(GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: fixture.main_uri.clone() },
                position: Position::new(5, 5),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
        .expect("scalar definition");
    assert!(matches!(def, GotoDefinitionResponse::Scalar(loc) if loc.uri == fixture.accounts_uri));

    let syms = legacy
        .request::<DocumentSymbolRequest>(DocumentSymbolParams {
            text_document: TextDocumentIdentifier { uri: fixture.main_uri.clone() },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
        .expect("flat symbols");
    assert!(matches!(syms, DocumentSymbolResponse::Flat(list) if list.len() >= 3));
    assert_eq!(legacy.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn multi_file_cjk_hover_definition_symbols_and_folding() {
    let fixture = create_cjk_ledger_fixture();
    let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(20));
    client.initialize(Some(fixture.dir.path()), None);
    client.open_doc(&fixture.main_uri, "zhang", 1, &fixture.main_text);
    let diags = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == fixture.main_uri && p.diagnostics.is_empty());
    assert!(diags.diagnostics.is_empty());

    let hover = client.wait_hover(&fixture.main_uri, Position::new(5, 5));
    let HoverContents::Markup(markup) = hover.contents else {
        panic!("expected markdown hover");
    };
    assert_eq!(markup.kind, MarkupKind::Markdown);
    assert!(markup.value.contains("Assets:银行卡") && markup.value.contains("工资卡") && markup.value.contains("-35.50 CNY"));

    let def = client
        .request::<GotoDefinition>(GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: fixture.main_uri.clone() },
                position: Position::new(5, 5),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
        .expect("definition");
    let GotoDefinitionResponse::Link(links) = def else {
        panic!("expected LocationLink");
    };
    assert_eq!((&links[0].target_uri, links[0].target_range.start.line), (&fixture.accounts_uri, 2));

    let symbols = client
        .request::<DocumentSymbolRequest>(DocumentSymbolParams {
            text_document: TextDocumentIdentifier { uri: fixture.main_uri.clone() },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
        .expect("document symbols");
    let DocumentSymbolResponse::Nested(nested) = symbols else {
        panic!("expected nested symbols");
    };
    assert!(nested.len() >= 3);
    assert!(nested
        .iter()
        .all(|s| s.selection_range.start >= s.range.start && s.selection_range.end <= s.range.end));

    client.open_doc(&fixture.accounts_uri, "zhang", 1, &fixture.accounts_text);
    let folds = client
        .request::<FoldingRangeRequest>(FoldingRangeParams {
            text_document: TextDocumentIdentifier {
                uri: fixture.accounts_uri.clone(),
            },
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
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn unsaved_overlay_completion_and_context_retention_on_error() {
    let fixture = create_cjk_ledger_fixture();
    let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(20));
    client.initialize(Some(fixture.dir.path()), None);
    client.open_doc(&fixture.main_uri, "zhang", 1, &fixture.main_text);
    client.open_doc(&fixture.accounts_uri, "zhang", 1, &fixture.accounts_text);
    let _ = client.wait_hover(&fixture.main_uri, Position::new(5, 5));

    // Add a new account only in memory without saving to disk.
    client.change_range(
        &fixture.accounts_uri,
        2,
        Range::new(Position::new(8, 0), Position::new(8, 0)),
        "1970-01-01 open Assets:UnsavedOverlay\n",
    );
    client.change_range(
        &fixture.main_uri,
        2,
        Range::new(Position::new(6, 0), Position::new(6, 0)),
        "\n2024-01-03 * \"Coffee\"\n  Assets:Un",
    );

    let mut found_overlay = false;
    for _ in 0..80 {
        let comp = client.request::<Completion>(CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: fixture.main_uri.clone() },
                position: Position::new(8, 11),
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
            context: None,
        });
        if let Some(CompletionResponse::List(list)) = comp {
            if let Some(item) = list.items.iter().find(|it| it.label == "Assets:UnsavedOverlay") {
                assert!(item.sort_text.is_some() && matches!(item.text_edit, Some(CompletionTextEdit::Edit(_))));
                found_overlay = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(found_overlay, "unsaved overlay account must appear in completion");

    // Introduce syntax error; verify syntax diagnostics fire while retained context still serves hover.
    client.change_range(
        &fixture.main_uri,
        3,
        Range::new(Position::new(0, 0), Position::new(0, 0)),
        "INVALID SYNTAX LINE {{{{\n",
    );
    let syn_diags = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == fixture.main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SYNTAX_SOURCE))
    });
    assert!(!syn_diags.diagnostics.is_empty());
    std::thread::sleep(Duration::from_millis(80));
    let _ = client.wait_hover(&fixture.main_uri, Position::new(6, 5));

    client.notify::<DidSaveTextDocument>(DidSaveTextDocumentParams {
        text_document: TextDocumentIdentifier {
            uri: fixture.accounts_uri.clone(),
        },
        text: None,
    });
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: fixture.accounts_uri.clone(),
            typ: FileChangeType::CHANGED,
        }],
    });
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: fixture.accounts_uri },
    });
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[cfg(unix)]
#[test]
fn root_internal_symlink_alias_shares_overlay_and_escaping_symlink_is_blocked() {
    let dir = TempDir::new().expect("tempdir");
    let ledger_dir = dir.path().join("ledger");
    let data_dir = ledger_dir.join("data");
    let outside_dir = dir.path().join("outside");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");
    std::fs::create_dir_all(&outside_dir).expect("mkdir outside");

    let real_path = data_dir.join("real.zhang");
    let alias_path = ledger_dir.join("alias.zhang");
    let escape_path = ledger_dir.join("escape.zhang");
    let secret_path = outside_dir.join("secret.zhang");

    std::fs::write(&real_path, "1970-01-01 open Assets:DiskOnly\n").expect("write real");
    std::fs::write(&secret_path, "1970-01-01 open Assets:SecretOutside\n").expect("write secret");
    std::os::unix::fs::symlink(&real_path, &alias_path).expect("internal symlink");
    std::os::unix::fs::symlink(&secret_path, &escape_path).expect("escaping symlink");
    std::fs::write(ledger_dir.join("main.zhang"), "include \"data/real.zhang\"\ninclude \"*.zhang\"\n").expect("write main");

    let target = LedgerTarget::new(ledger_dir.clone(), "main.zhang".to_owned(), CoreDialect::Zhang);
    // Opening alias.zhang maps to the exact same canonical key as data/real.zhang.
    let alias_key = target.canonical_relative_key(&alias_path).expect("alias inside root");
    let real_key = target.canonical_relative_key(&real_path).expect("real inside root");
    assert_eq!(alias_key, real_key);
    assert!(target.canonical_relative_key(&escape_path).is_none(), "escaping symlink rejected");
    assert!(target.resolve_within_root("escape.zhang").is_none());

    // Overlay opened under alias key is served when main.zhang includes `data/real.zhang`,
    // and wildcard `include "*.zhang"` never enumerates or reads `escape.zhang`.
    let mut overlays: HashMap<String, Arc<str>> = HashMap::new();
    overlays.insert(alias_key, Arc::from("1970-01-01 open Assets:FromAliasOverlay\n"));
    overlays.insert("data/unsaved.zhang".to_owned(), Arc::from("1970-01-01 open Assets:Unsaved\n"));
    let source = Arc::new(OverlayDataSource::new(target.clone(), overlays));
    assert!(source.get("escape.zhang".to_owned()).is_err(), "escaping symlink must not be read");
    let root_entries = source.list(String::new(), 64).expect("list root");
    assert!(!root_entries.iter().any(|e| e.name == "escape.zhang"), "escaping symlink must not be listed");

    let ledger = Ledger::load(target.root.clone(), "main.zhang".to_owned(), source).expect("load ledger");
    let accounts: Vec<&str> = ledger
        .directives
        .iter()
        .filter_map(|d| match &d.data {
            zhang_ast::Directive::Open(open) => Some(open.account.name()),
            _ => None,
        })
        .collect();
    assert!(accounts.contains(&"Assets:FromAliasOverlay"));
    assert!(!accounts.contains(&"Assets:DiskOnly"));
    assert!(!accounts.contains(&"Assets:SecretOutside"));
}

#[test]
fn range_formatting_enforces_strict_selection_boundaries() {
    let source = concat!(
        "1970-01-01   open   Assets:Cash\n",
        "1970-01-01 open Expenses:Food\n",
        "\n",
        "2024-01-01 * \"Shop\" \"Lunch\"\n",
        "  Expenses:Food 10 CNY\n",
        "  Assets:Cash -10 CNY\n",
    );
    let doc = OpenDocument::new(source.to_owned(), 1, Dialect::Zhang);

    // 1. Empty selection -> no edits.
    assert!(format_document_range(&doc, Range::new(Position::new(4, 0), Position::new(4, 0)), FormatOptions::default()).is_empty());

    // 2. Single-line selection [4:0, 5:0) inside multi-posting transaction formats ONLY line 4, NEVER line 5!
    let single_line = format_document_range(&doc, Range::new(Position::new(4, 0), Position::new(5, 0)), FormatOptions::default());
    assert_eq!(single_line.len(), 1);
    assert_eq!((single_line[0].range.start.line, single_line[0].range.end.line), (4, 4));
    let after_single = apply_text_edits(source, &single_line);
    let lines: Vec<&str> = after_single.lines().collect();
    assert!(lines[4].contains("Expenses:Food") && lines[4].len() > "  Expenses:Food 10 CNY".len());
    assert_eq!(lines[5], "  Assets:Cash -10 CNY", "unselected posting line 5 must remain untouched");

    // 3. Partial-column selection on line 0 covering only the gap before `open` leaves later gap untouched.
    let partial = format_document_range(&doc, Range::new(Position::new(0, 10), Position::new(0, 14)), FormatOptions::default());
    assert_eq!(partial.len(), 1);
    assert!(partial[0].range.start.character >= 10 && partial[0].range.end.character <= 14);
    let after_partial = apply_text_edits(source, &partial);
    assert!(after_partial.starts_with("1970-01-01 open   Assets:Cash\n"));

    // 4. CRLF + no trailing newline on last line.
    let crlf_no_eol = "2024-01-01 * \"Shop\"\r\n  Expenses:Food 10 CNY\r\n  Assets:Cash -10 CNY";
    let crlf_doc = OpenDocument::new(crlf_no_eol.to_owned(), 1, Dialect::Zhang);
    let last_only = format_document_range(&crlf_doc, Range::new(Position::new(2, 0), Position::new(2, 21)), FormatOptions::default());
    assert_eq!(last_only.len(), 1);
    let after_crlf = apply_text_edits(crlf_no_eol, &last_only);
    assert!(after_crlf.contains("  Expenses:Food 10 CNY\r\n"));
    assert!(!after_crlf.ends_with('\n'));
}

#[test]
fn diagnostics_invalidate_on_edit_and_clear_on_interleaved_two_file_failure() {
    let dir = TempDir::new().expect("tempdir");
    let a_path = dir.path().join("a.zhang");
    let b_path = dir.path().join("b.zhang");
    let main_path = dir.path().join("main.zhang");

    let a_broken = "2024-01-01 * \"A\"\n  Expenses:Food 10 CNY\n  Assets:Cash -5 CNY\n";
    let b_ok = "2024-01-02 * \"B\"\n  Expenses:Food 2 CNY\n  Assets:Cash -2 CNY\n";
    let main_text = "1970-01-01 open Assets:Cash\n1970-01-01 open Expenses:Food\ninclude \"a.zhang\"\ninclude \"b.zhang\"\n";
    std::fs::write(&a_path, a_broken).expect("write a");
    std::fs::write(&b_path, b_ok).expect("write b");
    std::fs::write(&main_path, main_text).expect("write main");

    let a_uri = path_to_uri(&a_path).expect("a uri");
    let b_uri = path_to_uri(&b_path).expect("b uri");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&a_uri, "zhang", 1, a_broken);
    client.open_doc(&b_uri, "zhang", 1, b_ok);

    // Wait for A's unbalanced error at version 1.
    let a_err = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == a_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    assert_eq!(a_err.version, Some(1));

    // Break B syntactically, then fix A's balance.
    client.change_range(&b_uri, 2, Range::new(Position::new(0, 0), Position::new(0, 0)), "BAD {{{{\n");
    client.change_range(&a_uri, 2, Range::new(Position::new(2, 14), Position::new(2, 16)), "-10");

    // A at version 2 MUST NOT carry the old version-1 semantic error, even though B prevents Ledger::load!
    let a_v2 = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == a_uri && p.version == Some(2));
    assert!(
        a_v2.diagnostics.is_empty(),
        "stale semantic error must not be stamped onto version 2: {:?}",
        a_v2
    );

    // Wait past debounce for failed reload; A remains clean and previous LedgerContext is still retained for hover.
    std::thread::sleep(Duration::from_millis(80));
    let _ = client.wait_hover(&a_uri, Position::new(2, 5));

    // Closing broken B clears B's diagnostics immediately.
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: b_uri.clone() },
    });
    let b_cleared = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == b_uri && p.diagnostics.is_empty());
    assert!(b_cleared.diagnostics.is_empty());
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn unopened_child_parse_failure_publishes_and_clears_diagnostics() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.zhang");
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&child_path, "INVALID CHILD LINE {{{{\n").expect("write broken child");
    std::fs::write(&main_path, "1970-01-01 open Assets:Cash\ninclude \"child.zhang\"\n").expect("write main");

    let child_uri = path_to_uri(&child_path).expect("child uri");
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);

    // Even without didOpen on child.zhang, parse failure surfaces diagnostics on child.zhang's URI!
    let child_diags = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == child_uri && !p.diagnostics.is_empty());
    assert!(!child_diags.diagnostics.is_empty());

    // Fix child.zhang on disk and notify watched-file change -> diagnostics clear!
    std::fs::write(&child_path, "1970-01-01 open Expenses:Food\n").expect("fix child");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: child_uri.clone(),
            typ: FileChangeType::CHANGED,
        }],
    });
    let cleared = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == child_uri && p.diagnostics.is_empty());
    assert!(cleared.diagnostics.is_empty());
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn duplicate_unopened_accounts_preserve_distinct_related_info() {
    let dir = TempDir::new().expect("tempdir");
    let text = "2024-01-01 * \"Shop\"\n  Expenses:MissingOne 10 CNY\n  Assets:MissingTwo -10 CNY\n";
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&main_path, text).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("uri");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, text);

    let diags = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    let missing: Vec<_> = diags.diagnostics.iter().filter(|d| d.message == "Account does not exist").collect();
    assert_eq!(missing.len(), 2, "both distinct missing accounts must be preserved: {:?}", missing);
    let related: Vec<&str> = missing
        .iter()
        .filter_map(|d| d.related_information.as_ref()?.first().map(|i| i.message.as_str()))
        .collect();
    assert!(related.contains(&"Account: Expenses:MissingOne"));
    assert!(related.contains(&"Account: Assets:MissingTwo"));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn bounded_pending_slot_under_slow_loader_drops_superseded_jobs() {
    let dir = TempDir::new().expect("tempdir");
    let main_path = dir.path().join("main.zhang");
    let base = "1970-01-01 open Assets:Cash\n";
    std::fs::write(&main_path, base).expect("write main");

    let worker =
        ReloadWorker::spawn_with_delay(Arc::new(PluginPolicy::default()), Duration::from_millis(10), Duration::from_millis(40)).expect("spawn slow worker");
    let target = LedgerTarget::new(dir.path().to_path_buf(), "main.zhang".to_owned(), CoreDialect::Zhang);
    let main_uri = path_to_uri(&main_path).expect("main uri");
    let shared_text: Arc<str> = Arc::from(base);

    for generation in 1..=60u64 {
        let mut overlays = HashMap::new();
        overlays.insert(
            "main.zhang".to_owned(),
            OverlayEntry {
                owner_uri: main_uri.clone(),
                version: generation as i32,
                text: Arc::clone(&shared_text),
            },
        );
        worker.schedule(crate::lsp::overlay::ReloadJob {
            generation,
            target: target.clone(),
            overlays,
            is_immediate: false,
        });
        assert!(worker.pending_count() <= 1, "pending queue must stay bounded at <= 1");
    }

    // Drain until final generation 60 completes cleanly.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut latest_gen = 0u64;
    while Instant::now() < deadline && latest_gen < 60 {
        if worker.wakeup_receiver().recv_timeout(Duration::from_millis(200)).is_ok() {
            if let Some(res) = worker.take_result() {
                latest_gen = res.generation;
            }
        }
    }
    assert_eq!(latest_gen, 60, "latest generation must eventually complete");
}

#[test]
fn loader_disconnect_degrades_to_syntax_only_without_busy_spin() {
    let dir = TempDir::new().expect("tempdir");
    let main_path = dir.path().join("main.zhang");
    let text = "1970-01-01 open Assets:Cash\n";
    std::fs::write(&main_path, text).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("uri");

    let failing_worker = ReloadWorker::spawn_failing_for_test().expect("spawn failing worker");
    let mut client = MemoryClient::start_with_worker(default_opts(Some(dir.path().to_path_buf()), None), failing_worker);
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, text);
    std::thread::sleep(Duration::from_millis(50));

    // Server must remain responsive for foreground syntax features after worker disconnects.
    let tokens = client
        .request::<SemanticTokensFullRequest>(SemanticTokensParams {
            text_document: TextDocumentIdentifier { uri: main_uri },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        })
        .expect("semantic tokens still work after worker disconnect");
    assert!(matches!(tokens, SemanticTokensResult::Tokens(t) if !t.data.is_empty()));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn completion_enforces_single_line_text_edit_for_multiline_payee_and_bom() {
    let ctx = LedgerContext {
        payees: vec!["FirstLine\nSecondMatch".to_owned(), "OtherPayee".to_owned()],
        accounts: vec![AccountSymbol {
            name: "Assets:Cash".to_owned(),
            status: AccountStatus::Open,
            ..AccountSymbol::default()
        }],
        ..LedgerContext::default()
    };

    // 1. Multi-line payee: cursor on line 1 inside the second line of an open quoted payee.
    let multiline = "2024-01-01 * \"FirstLine\nSecond";
    let doc = OpenDocument::new(multiline.to_owned(), 1, Dialect::Zhang);
    let pos = Position::new(1, 6);
    if let Some(CompletionResponse::List(list)) = completion(&doc, pos, &ctx) {
        for item in &list.items {
            let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
                panic!("expected text_edit");
            };
            assert_eq!((edit.range.start.line, edit.range.end.line), (pos.line, pos.line));
            assert!(edit.range.start.character <= pos.character && pos.character <= edit.range.end.character);
            assert!(!edit.new_text.contains('\n'), "single-line suffix expected: {:?}", edit);
        }
    }

    // 2. Cursor in the middle of an account word replaces [from, to] on that single line.
    let mid_word = "2024-01-01 * \"Shop\"\n  Assets:Ca\n";
    let doc2 = OpenDocument::new(mid_word.to_owned(), 1, Dialect::Zhang);
    let pos2 = Position::new(1, 7); // inside `Assets:Ca`
    let CompletionResponse::List(list2) = completion(&doc2, pos2, &ctx).expect("mid-word completion") else {
        panic!("expected list");
    };
    let Some(CompletionTextEdit::Edit(edit2)) = &list2.items[0].text_edit else {
        panic!("expected text_edit");
    };
    assert_eq!((edit2.range.start.line, edit2.range.end.line), (1, 1));
    assert!(edit2.range.start.character <= pos2.character && pos2.character <= edit2.range.end.character);

    // 3. Cursor at col 0 before UTF-8 BOM must not emit an invalid range starting after cursor.
    let bom_doc = OpenDocument::new("\u{feff}op".to_owned(), 1, Dialect::Zhang);
    if let Some(CompletionResponse::List(list3)) = completion(&bom_doc, Position::new(0, 0), &ctx) {
        for item in &list3.items {
            if let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit {
                assert!(edit.range.start.character == 0);
            }
        }
    }
}

#[test]
fn hover_escapes_markdown_special_chars_newlines_and_backticks() {
    let ctx = LedgerContext {
        accounts: vec![AccountSymbol {
            name: "Assets:Bank".to_owned(),
            status: AccountStatus::Open,
            alias: Some("**bold** [link](http://example)\nnext_line".to_owned()),
            ..AccountSymbol::default()
        }],
        commodities: vec![CommoditySymbol {
            name: "USD".to_owned(),
            precision: Some(2),
            ..CommoditySymbol::default()
        }],
        ..LedgerContext::default()
    };
    let doc = OpenDocument::new("2024-01-01 * \"x\"\n  Assets:Bank 1 USD\n".to_owned(), 1, Dialect::Zhang);

    let md_caps = NegotiatedCapabilities {
        is_hover_markdown: true,
        ..NegotiatedCapabilities::default()
    };
    let md_hover = md_caps.hover(&doc, Position::new(1, 5), &ctx).expect("md hover");
    let HoverContents::Markup(md) = md_hover.contents else {
        panic!("expected markup");
    };
    assert_eq!(md.kind, MarkupKind::Markdown);
    assert!(md.value.contains("\\*\\*bold\\*\\*"), "markdown stars must be escaped: {}", md.value);
    assert!(
        md.value.contains("\\[link\\]\\(http://example\\)"),
        "markdown link must be escaped: {}",
        md.value
    );
    assert!(!md.value.contains("\nnext_line"), "alias newline must be normalized: {}", md.value);

    let plain_hover = NegotiatedCapabilities::default().hover(&doc, Position::new(1, 5), &ctx).expect("plain hover");
    let HoverContents::Markup(plain) = plain_hover.contents else {
        panic!("expected markup");
    };
    assert_eq!(plain.kind, MarkupKind::PlainText);
    assert!(plain.value.contains("Account Assets:Bank"));
}

#[test]
fn line_map_handles_lf_crlf_and_bare_cr_without_mid_crlf_positions() {
    // Bare CR splits lines cleanly so (1, 0) lands on 'b', not EOF.
    let cr = "a\rb";
    let cr_map = LspLineMap::new(cr);
    assert_eq!(cr_map.lines().len(), 2);
    assert_eq!(cr_map.position_to_byte(cr, Position::new(1, 0)), 2);
    let mut doc = OpenDocument::new(cr.to_owned(), 1, Dialect::Zhang);
    doc.apply_changes(
        2,
        vec![TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(1, 0), Position::new(1, 0))),
            range_length: None,
            text: "X".to_owned(),
        }],
    );
    assert_eq!(doc.text.as_ref(), "a\rXb");

    // Reverse conversions never land between \r and \n.
    let crlf = "a\r\nb";
    let crlf_map = LspLineMap::new(crlf);
    assert_eq!(crlf_map.byte_to_position(crlf, 1), Position::new(0, 1));
    assert_eq!(crlf_map.byte_to_position(crlf, 2), Position::new(0, 1));
    assert_eq!(crlf_map.byte_to_position(crlf, 3), Position::new(1, 0));
    assert_eq!(crlf_map.utf16_to_position(1), Position::new(0, 1));
    assert_eq!(crlf_map.utf16_to_position(2), Position::new(0, 1));
    assert_eq!(crlf_map.utf16_to_position(3), Position::new(1, 0));

    // Non-BMP surrogate-pair interior UTF-16 offsets floor to character start and roundtrip cleanly.
    let emoji = "a😀b";
    let emoji_map = LspLineMap::new(emoji);
    let inner_pos = emoji_map.utf16_to_position(2);
    assert_eq!(inner_pos, Position::new(0, 1));
    let inner_byte = emoji_map.position_to_byte(emoji, inner_pos);
    assert_eq!(inner_byte, 1);
    assert_eq!(emoji_map.byte_to_position(emoji, inner_byte), inner_pos);
    assert_eq!(emoji_map.utf16_to_position(3), Position::new(0, 3));

    let single_emoji = "😀";
    let single_map = LspLineMap::new(single_emoji);
    assert_eq!(single_map.utf16_to_position(1), Position::new(0, 0));
    assert_eq!(single_map.position_to_byte(single_emoji, Position::new(0, 1)), 0);
}

#[test]
fn explicit_config_failure_does_not_silently_switch_and_rejects_unknown_ext() {
    let dir = TempDir::new().expect("tempdir");
    let other_dir = TempDir::new().expect("other dir");
    std::fs::write(other_dir.path().join("main.zhang"), "1970-01-01 open Assets:Other\n").expect("write other");
    let other_uri = path_to_uri(&other_dir.path().join("main.zhang")).expect("other uri");

    // 1. Explicit invalid extension (`main.TXT`) fails and refuses to switch on didOpen.
    let mut ws_bad_ext = Workspace::new(Some(dir.path().to_path_buf()), Some("main.TXT".to_owned()));
    ws_bad_ext.configure(Vec::new(), None);
    assert!(ws_bad_ext.config_error().is_some());
    assert!(!ws_bad_ext.ensure_target_for_uri(&other_uri));
    assert!(ws_bad_ext.target().is_none());

    // 2. Explicit escaping entry (`../escape.zhang`) fails and refuses to switch.
    let mut ws_escape = Workspace::new(Some(dir.path().to_path_buf()), Some("../escape.zhang".to_owned()));
    ws_escape.configure(Vec::new(), None);
    assert!(ws_escape.config_error().is_some());
    assert!(!ws_escape.ensure_target_for_uri(&other_uri));

    // 3. Explicit --root without main.* ignores files opened outside that root, accepts files inside it.
    let mut ws_root = Workspace::new(Some(dir.path().to_path_buf()), None);
    ws_root.configure(Vec::new(), None);
    assert!(!ws_root.ensure_target_for_uri(&other_uri));
    let inside = dir.path().join("book.zhang");
    std::fs::write(&inside, "1970-01-01 open Assets:Inside\n").expect("write inside");
    assert!(ws_root.ensure_target_for_uri(&path_to_uri(&inside).expect("inside uri")));
    assert_eq!(ws_root.target().expect("inside target").entry, "book.zhang");
}

#[test]
fn bom_crlf_semantic_diagnostics_and_clearing_on_fix() {
    let dir = TempDir::new().expect("tempdir");
    let broken =
        "\u{feff}1970-01-01 open Assets:Cash\r\n1970-01-01 open Expenses:Food\r\n2024-01-01 * \"Shop\"\r\n  Expenses:Food 10 CNY\r\n  Assets:Cash -5 CNY\r\n";
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&main_path, broken).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("uri");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, broken);

    let sem = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    let unbalanced = sem
        .diagnostics
        .iter()
        .find(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
        .expect("semantic diagnostic");
    assert_eq!(
        unbalanced.range.start,
        Position::new(2, 0),
        "BOM offset must align line 2 col 0: {:?}",
        unbalanced
    );
    assert_eq!(unbalanced.message, "Transaction is Unbalanced");

    client.change_range(&main_uri, 2, Range::new(Position::new(4, 14), Position::new(4, 16)), "-10");
    let cleared = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && !p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    assert!(cleared.diagnostics.is_empty(), "fixed error must clear: {:?}", cleared);
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn multiline_semantic_tokens_are_split_per_line_with_utf16_emoji() {
    let source = "2024-01-01 * \"星巴克😀\n第二行\r\n第三行\" \"narration\"\r\n  Assets:Cash -10 CNY\r\n  Expenses:Food 10 CNY\r\n";
    let doc = OpenDocument::new(source.to_owned(), 1, Dialect::Zhang);
    let SemanticTokensResult::Tokens(tokens) = semantic_tokens_full(&doc) else {
        panic!("expected full tokens");
    };
    assert!(!tokens.data.is_empty());

    let mut line = 0u32;
    let mut col = 0u32;
    let mut multiline_string_lines = Vec::new();
    for tok in &tokens.data {
        line += tok.delta_line;
        col = if tok.delta_line == 0 { col + tok.delta_start } else { tok.delta_start };
        let line_len = doc.line_map.line_content_utf16_len(line as usize);
        assert!(tok.length > 0 && col + tok.length <= line_len);
        if tok.token_type == zhang_syntax::TokenKind::Payee as u32 {
            multiline_string_lines.push(line);
        }
    }
    assert_eq!(multiline_string_lines, vec![0, 1, 2]);
}

#[test]
fn malformed_uri_out_of_bounds_positions_and_errors_never_panic() {
    let dir = TempDir::new().expect("tempdir");
    std::fs::write(dir.path().join("main.zhang"), "1970-01-01 open Assets:Cash\n").expect("write main");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(None, None);

    let untitled = Url::parse("untitled:Untitled-1").expect("untitled uri");
    client.open_doc(&untitled, "zhang", 1, "2024-01-01 * \"😀\"\n");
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

    let unknown_uri = Url::parse("file:///nonexistent/nowhere.zhang").expect("uri");
    assert!(client
        .request::<Formatting>(DocumentFormattingParams {
            text_document: TextDocumentIdentifier { uri: unknown_uri },
            options: FormattingOptions::default(),
            work_done_progress_params: WorkDoneProgressParams::default(),
        })
        .is_none());
    assert!(client.request_raw(HoverRequest::METHOD, json!({"bad": true})).error.is_some());
    assert!(client.request_raw("zhang/doesNotExist", Value::Null).error.is_some());
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn entry_discovery_priority_and_standalone_fallback() {
    let dir = TempDir::new().expect("tempdir");
    let sub = dir.path().join("books/2026");
    std::fs::create_dir_all(&sub).expect("mkdir");
    std::fs::write(dir.path().join("main.zhang"), "1970-01-01 open Assets:Cash\n").expect("write main");
    std::fs::write(dir.path().join("custom.bean"), "1970-01-01 open Assets:Bean\n").expect("write custom");
    let sub_file = sub.join("04.zhang");
    std::fs::write(&sub_file, "2026-04-01 * \"Tea\"\n  Assets:Cash -5 CNY\n").expect("write sub");

    let mut ws_cli = Workspace::new(Some(dir.path().to_path_buf()), Some("custom.bean".to_owned()));
    ws_cli.configure(vec![dir.path().to_path_buf()], Some("main.zhang".to_owned()));
    assert_eq!(ws_cli.target().expect("cli").dialect, CoreDialect::Beancount);

    let mut ws_init = Workspace::new(None, None);
    ws_init.configure(vec![dir.path().to_path_buf()], Some("custom.bean".to_owned()));
    assert_eq!(ws_init.target().expect("init").entry, "custom.bean");

    let mut ws_root = Workspace::new(None, None);
    ws_root.configure(vec![dir.path().to_path_buf()], None);
    assert_eq!(ws_root.target().expect("root").entry, "main.zhang");

    let mut ws_upward = Workspace::new(None, None);
    ws_upward.configure(Vec::new(), None);
    assert!(ws_upward.ensure_target_for_uri(&path_to_uri(&sub_file).expect("sub uri")));
    assert_eq!(ws_upward.target().expect("upward").entry, "main.zhang");

    let solo_dir = TempDir::new().expect("solo dir");
    let solo_path = solo_dir.path().join("scratch.bean");
    std::fs::write(&solo_path, "1970-01-01 open Assets:Solo\n").expect("write solo");
    let mut ws_solo = Workspace::new(None, None);
    ws_solo.configure(Vec::new(), None);
    assert!(ws_solo.ensure_target_for_uri(&path_to_uri(&solo_path).expect("solo uri")));
    assert_eq!(ws_solo.target().expect("solo").dialect, CoreDialect::Beancount);
}

#[test]
fn overlay_data_source_supports_wildcard_include_and_is_read_only() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir");
    std::fs::write(dir.path().join("main.zhang"), "include \"data/*.zhang\"\n").expect("write main");
    std::fs::write(data_dir.join("01.zhang"), "1970-01-01 open Assets:Disk\n").expect("write 01");

    let target = LedgerTarget::new(dir.path().to_path_buf(), "main.zhang".to_owned(), CoreDialect::Zhang);
    let mut overlays = HashMap::new();
    overlays.insert("data/02.zhang".to_owned(), Arc::from("1970-01-01 open Assets:MemoryOnly\n"));
    let source = Arc::new(OverlayDataSource::new(target.clone(), overlays));
    let ledger = Ledger::load(target.root, "main.zhang".to_owned(), source.clone()).expect("load overlay");

    let accounts: Vec<&str> = ledger
        .directives
        .iter()
        .filter_map(|d| match &d.data {
            zhang_ast::Directive::Open(open) => Some(open.account.name()),
            _ => None,
        })
        .collect();
    assert!(accounts.contains(&"Assets:Disk") && accounts.contains(&"Assets:MemoryOnly"));
    assert!(source.save(&ledger, "main.zhang".to_owned(), b"").is_err());
}

#[test]
fn cli_opts_amount_column_clamping_and_plugin_modes() {
    let clamped = LspOpts {
        root: None,
        entry: None,
        amount_column: 9_999,
        plugins: LspPluginMode::Read,
    };
    assert_eq!(clamped.format_options().amount_column, MAX_AMOUNT_COLUMN);
    let read = LspPluginMode::Read.into_policy();
    assert_eq!(
        (read.level, read.remote_hosts, read.allowed_hosts.is_empty()),
        (PluginLevel::Read, RemoteHostsPolicy::None, true)
    );
    let off = LspPluginMode::Off.into_policy();
    assert_eq!((off.level, off.remote_hosts), (PluginLevel::Off, RemoteHostsPolicy::None));
    let all = LspPluginMode::All.into_policy();
    assert_eq!(
        (all.level, all.remote_hosts, all.allowed_hosts.is_empty()),
        (PluginLevel::Write, RemoteHostsPolicy::Any, true)
    );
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
    client.open_doc(&main_uri, "zhang", 1, text);

    let HoverContents::Markup(comm_md) = client.wait_hover(&main_uri, Position::new(1, 22)).contents else {
        panic!("expected markdown");
    };
    assert!(comm_md.value.contains("**Commodity** `USD`") && comm_md.value.contains("7.25 CNY"));

    let HoverContents::Markup(dir_md) = client.wait_hover(&main_uri, Position::new(4, 12)).contents else {
        panic!("expected markdown");
    };
    assert!(dir_md.value.contains("**Directive** `open`"));

    let HoverContents::Markup(opt_md) = client.wait_hover(&main_uri, Position::new(0, 10)).contents else {
        panic!("expected markdown");
    };
    assert!(opt_md.value.contains("**Option** `operating_currency`"));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn formatting_roundtrip_preserves_bom_crlf_cjk_and_emoji() {
    let source = "\u{feff}1970-01-01   open   Assets:银行卡\r\n2024-01-01 * \"星巴克😀\" \"拿铁\"\r\n  Assets:银行卡 -10 CNY\r\n  Expenses:餐饮 10 CNY\r\n";
    let doc = OpenDocument::new(source.to_owned(), 1, Dialect::Zhang);
    let edits = format_document(&doc, FormatOptions::default());
    assert!(!edits.is_empty());
    let applied = apply_text_edits(source, &edits);
    assert_eq!(applied, zhang_syntax::format(source, Dialect::Zhang, FormatOptions::default()));
    assert!(applied.starts_with('\u{feff}') && applied.contains("\r\n"));
    let clean_doc = OpenDocument::new(applied, 2, Dialect::Zhang);
    assert!(format_document(&clean_doc, FormatOptions::default()).is_empty());
}

fn generate_ten_thousand_line_ledger() -> String {
    let mut source = String::with_capacity(600_000);
    source.push_str("option \"operating_currency\" \"CNY\"\n");
    source.push_str("1970-01-01 open Assets:银行卡 CNY\n");
    source.push_str("1970-01-01 open Expenses:餐饮 CNY\n");
    source.push_str("1970-01-01 open Expenses:交通 CNY\n");
    source.push_str("1970-01-01 commodity USD\n\n");
    for idx in 0..2_500usize {
        let (month, day, amount) = ((idx % 12) + 1, (idx % 28) + 1, (idx % 900) + 10);
        source.push_str(&format!(
            "2024-{month:02}-{day:02} * \"商户{idx}\" \"消费记录 #{idx}\"\n  Expenses:餐饮 {amount}.00 CNY\n  Assets:银行卡 -{amount}.00 CNY\n\n"
        ));
    }
    source
}

/// 10,000-line synthetic ledger incremental edit + completion/hover/rangeFormatting latency benchmark.
#[test]
fn ten_thousand_line_incremental_latency_benchmark() {
    let source = generate_ten_thousand_line_ledger();
    let line_count = source.lines().count();
    assert!(line_count >= 10_000, "expected >= 10,000 lines, got {}", line_count);

    let dir = TempDir::new().expect("tempdir");
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&main_path, &source).expect("write 10k ledger");
    let main_uri = path_to_uri(&main_path).expect("uri");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(200));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, &source);
    let _ = client.wait_hover(&main_uri, Position::new(7, 5));

    let [(ed_p50, ed_p95, ed_max), (co_p50, co_p95, co_max), (ho_p50, ho_p95, ho_max), (rf_p50, rf_p95, rf_max)] = client.measure_incremental_ops(
        &main_uri,
        BenchSpec {
            edit_line: 5_000,
            query_line: 7,
            iters: 30,
        },
    );

    eprintln!("10k-line benchmark ({line_count} lines, 30 iters):");
    eprintln!("  didChange+diag : p50={ed_p50:.2}ms p95={ed_p95:.2}ms max={ed_max:.2}ms");
    eprintln!("  completion     : p50={co_p50:.2}ms p95={co_p95:.2}ms max={co_max:.2}ms");
    eprintln!("  hover          : p50={ho_p50:.2}ms p95={ho_p95:.2}ms max={ho_max:.2}ms");
    eprintln!("  rangeFormatting: p50={rf_p50:.2}ms p95={rf_p95:.2}ms max={rf_max:.2}ms");

    let limit_ms = if cfg!(debug_assertions) { 1000.0 } else { 30.0 };
    assert!(ed_p95 < limit_ms, "didChange+diag p95 {:.2}ms exceeded {}ms", ed_p95, limit_ms);
    assert!(co_p95 < limit_ms, "completion p95 {:.2}ms exceeded {}ms", co_p95, limit_ms);
    assert!(ho_p95 < limit_ms, "hover p95 {:.2}ms exceeded {}ms", ho_p95, limit_ms);
    assert!(rf_p95 < limit_ms, "rangeFormatting p95 {:.2}ms exceeded {}ms", rf_p95, limit_ms);
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

/// Multi-file incremental latency benchmark verifying cached URI index avoids per-keystroke disk overhead.
#[test]
fn multi_file_incremental_latency_benchmark() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("months");
    std::fs::create_dir_all(&data_dir).expect("mkdir months");

    let mut main = String::from("option \"operating_currency\" \"CNY\"\n1970-01-01 open Assets:银行卡 CNY\n1970-01-01 open Expenses:餐饮 CNY\n");
    let mut open_files = Vec::new();
    for m in 1..=20usize {
        let rel = format!("months/m{m:02}.zhang");
        main.push_str(&format!("include \"{rel}\"\n"));
        let mut body = String::new();
        for idx in 0..50usize {
            let day = (idx % 28) + 1;
            body.push_str(&format!(
                "2024-01-{day:02} * \"Shop{m}_{idx}\"\n  Expenses:餐饮 10.00 CNY\n  Assets:银行卡 -10.00 CNY\n\n"
            ));
        }
        let path = dir.path().join(&rel);
        std::fs::write(&path, &body).expect("write month file");
        open_files.push((path_to_uri(&path).expect("uri"), body));
    }
    std::fs::write(dir.path().join("main.zhang"), &main).expect("write main");

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(200));
    client.initialize(Some(dir.path()), None);
    for (uri, body) in &open_files {
        client.open_doc(uri, "zhang", 1, body);
    }
    let target_uri = open_files[0].0.clone();
    let _ = client.wait_hover(&target_uri, Position::new(1, 5));

    let [(ed_p50, ed_p95, ed_max), (co_p50, co_p95, co_max), (ho_p50, ho_p95, ho_max), (rf_p50, rf_p95, rf_max)] = client.measure_incremental_ops(
        &target_uri,
        BenchSpec {
            edit_line: 100,
            query_line: 1,
            iters: 25,
        },
    );

    eprintln!("multi-file benchmark (20 open files, 25 iters):");
    eprintln!("  didChange+diag : p50={ed_p50:.2}ms p95={ed_p95:.2}ms max={ed_max:.2}ms");
    eprintln!("  completion     : p50={co_p50:.2}ms p95={co_p95:.2}ms max={co_max:.2}ms");
    eprintln!("  hover          : p50={ho_p50:.2}ms p95={ho_p95:.2}ms max={ho_max:.2}ms");
    eprintln!("  rangeFormatting: p50={rf_p50:.2}ms p95={rf_p95:.2}ms max={rf_max:.2}ms");

    let limit_ms = if cfg!(debug_assertions) { 500.0 } else { 15.0 };
    assert!(ed_p95 < limit_ms, "multi-file didChange+diag p95 {:.2}ms exceeded {}ms", ed_p95, limit_ms);
    assert!(co_p95 < limit_ms, "multi-file completion p95 {:.2}ms exceeded {}ms", co_p95, limit_ms);
    assert!(ho_p95 < limit_ms, "multi-file hover p95 {:.2}ms exceeded {}ms", ho_p95, limit_ms);
    assert!(rf_p95 < limit_ms, "multi-file rangeFormatting p95 {:.2}ms exceeded {}ms", rf_p95, limit_ms);
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[cfg(unix)]
#[test]
fn wildcard_and_direct_symlink_include_deduplicates_transactions_balance_and_errors() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");

    let real_path = data_dir.join("real.zhang");
    let alias_path = dir.path().join("alias.zhang");
    std::fs::write(&real_path, "").expect("write empty real");
    std::os::unix::fs::symlink(&real_path, &alias_path).expect("symlink alias");
    let main_text = concat!(
        "option \"operating_currency\" \"CNY\"\n",
        "1970-01-01 open Assets:Cash CNY\n",
        "1970-01-01 open Expenses:Food\n",
        "include \"data/real.zhang\"\n",
        "include \"*.zhang\"\n",
    );
    std::fs::write(dir.path().join("main.zhang"), main_text).expect("write main");

    let overlay_text = concat!(
        "2024-01-01 * \"Cafe\"\n  Expenses:Food 10 CNY\n  Assets:Cash -10 CNY\n",
        "2024-01-02 * \"Broken\"\n  Expenses:Food 10 CNY\n  Assets:Cash -5 CNY\n",
    );
    let target = LedgerTarget::new(dir.path().to_path_buf(), "main.zhang".to_owned(), CoreDialect::Zhang);
    let mut overlays = HashMap::new();
    overlays.insert("data/real.zhang".to_owned(), Arc::from(overlay_text));
    let source = Arc::new(OverlayDataSource::new(target.clone(), overlays));
    let ledger = Ledger::load(target.root.clone(), "main.zhang".to_owned(), source).expect("load ledger");

    let txn_count = ledger
        .directives
        .iter()
        .filter(|d| matches!(d.data, zhang_ast::Directive::Transaction(_)))
        .count();
    assert_eq!(txn_count, 2, "duplicate include via alias must not double-load transactions");
    assert_eq!(ledger.errors.len(), 1, "unbalanced transaction must be reported exactly once");

    // Verify end-to-end LSP hover shows single -10 CNY balance (not -20 CNY) and single diagnostic.
    let alias_uri = path_to_uri(&alias_path).expect("alias uri");
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    let clean_tx = "2024-01-01 * \"Cafe\"\n  Expenses:Food 10 CNY\n  Assets:Cash -10 CNY\n";
    client.open_doc(&alias_uri, "zhang", 1, clean_tx);
    let HoverContents::Markup(md) = client.wait_hover(&alias_uri, Position::new(2, 5)).contents else {
        panic!("expected markup hover");
    };
    assert!(
        md.value.contains("-10 CNY") && !md.value.contains("-20 CNY"),
        "hover balance doubled: {}",
        md.value
    );
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[cfg(unix)]
#[test]
fn dual_uri_alias_buffers_keep_deterministic_owner_and_isolated_diagnostics() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");

    let real_path = data_dir.join("real.zhang");
    let alias_path = dir.path().join("alias.zhang");
    std::fs::write(&real_path, "1970-01-01 open Assets:Cash CNY\n").expect("write real");
    std::os::unix::fs::symlink(&real_path, &alias_path).expect("symlink alias");
    let main_path = dir.path().join("main.zhang");
    let main_text = "1970-01-01 open Expenses:Food\ninclude \"data/real.zhang\"\n2024-01-01 * \"Use\"\n  Expenses:Food 5 CNY\n  Assets:Cash -5 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (real_uri, alias_uri, main_uri) = (
        path_to_uri(&real_path).expect("real uri"),
        path_to_uri(&alias_path).expect("alias uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let broken_long = concat!(
        "1970-01-01 open Assets:Cash CNY\n; pad1\n; pad2\n; pad3\n; pad4\n",
        "2024-01-02 * \"Broken\"\n  Expenses:Food 10 CNY\n  Assets:Cash -4 CNY\n",
    );
    let clean_short = "1970-01-01 open Assets:Cash CNY\n";

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    client.open_doc(&real_uri, "zhang", 1, broken_long);
    client.open_doc(&alias_uri, "zhang", 1, clean_short);
    let _ = client.wait_hover(&main_uri, Position::new(4, 5));
    let _ = client.drain_publish_diagnostics(Duration::from_millis(60));

    // Edit A -> A becomes owner; collect EVERY notification across the cycle and prove B never got A's semantic error.
    client.change_range(&real_uri, 2, Range::new(Position::new(1, 0), Position::new(1, 0)), "; edited\n");
    let (a_diag, mut cycle) = client.wait_diagnostics_collecting(Duration::from_secs(5), |p| {
        p.uri == real_uri && p.version == Some(2) && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    assert!(a_diag.diagnostics.iter().any(|d| d.message == "Transaction is Unbalanced"));
    cycle.extend(client.drain_publish_diagnostics(Duration::from_millis(100)));
    assert!(
        !cycle
            .iter()
            .any(|p| p.uri == alias_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))),
        "mismatched alias buffer B must never receive A's semantic errors: {:?}",
        cycle
    );

    let def = client.goto_definition(&main_uri, Position::new(4, 5)).expect("definition");
    assert!(matches!(def, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == real_uri));

    // Close active owner A -> falls back deterministically to remaining alias B.
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: real_uri },
    });
    let _ = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == alias_uri && p.diagnostics.is_empty());
    let def_after = client.goto_definition(&main_uri, Position::new(4, 5)).expect("definition after close");
    assert!(matches!(def_after, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == alias_uri));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[cfg(unix)]
#[test]
fn symlink_repoint_and_atomic_replace_refresh_uri_index_and_diagnostics() {
    let dir = TempDir::new().expect("tempdir");
    let (a_path, b_path, alias_path, main_path) = (
        dir.path().join("a.zhang"),
        dir.path().join("b.zhang"),
        dir.path().join("alias.zhang"),
        dir.path().join("main.zhang"),
    );
    std::fs::write(&a_path, "1970-01-01 open Assets:FromA CNY\n").expect("write a");
    std::fs::write(&b_path, "1970-01-01 open Assets:FromB CNY\n").expect("write b");
    std::os::unix::fs::symlink(&a_path, &alias_path).expect("symlink a");
    let main_text =
        "include \"a.zhang\"\ninclude \"b.zhang\"\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Probe\"\n  Assets:FromA 0 CNY\n  Assets:FromB 0 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (alias_uri, main_uri) = (path_to_uri(&alias_path).expect("alias uri"), path_to_uri(&main_path).expect("main uri"));
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    let broken = "1970-01-01 open Assets:FromOverlay CNY\n2024-01-01 * \"Bad\"\n  Expenses:Food 9 CNY\n  Assets:FromOverlay -2 CNY\n";
    client.open_doc(&alias_uri, "zhang", 1, broken);
    let _ = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == alias_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });

    // 1. Repoint alias.zhang -> b.zhang: a.zhang reverts to disk (`Assets:FromA`), b.zhang takes alias overlay (`Assets:NowInB`).
    std::fs::remove_file(&alias_path).expect("rm alias");
    std::os::unix::fs::symlink(&b_path, &alias_path).expect("repoint alias to b");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: alias_uri.clone(),
            typ: FileChangeType::CHANGED,
        }],
    });
    client.change_range(
        &alias_uri,
        2,
        Range::new(Position::new(0, 0), Position::new(4, 0)),
        "1970-01-01 open Assets:NowInB CNY\n",
    );
    let _ = client.wait_hover_matching(&alias_uri, Position::new(0, 20), |s| s.contains("Assets:NowInB"));
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("opened `1970-01-01`"));
    let def_a = client
        .goto_definition(&main_uri, Position::new(4, 5))
        .expect("Assets:FromA resolves to a.zhang");
    assert!(matches!(def_a, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == path_to_uri(&a_path).expect("a uri")));
    assert!(
        client.goto_definition(&main_uri, Position::new(5, 5)).is_none(),
        "Assets:FromB definition must disappear while overlaid by Assets:NowInB"
    );

    // 2. Atomically replace alias.zhang with regular file (not included) + didSave; wait for new-generation Assets:FromB open date.
    let tmp_path = dir.path().join("alias.zhang.tmp");
    let atomic_text = "1970-01-01 open Assets:RegularOnly CNY\n2024-01-02 * \"Unbal\"\n  Expenses:Food 8 CNY\n  Assets:RegularOnly -1 CNY\n";
    std::fs::write(&tmp_path, atomic_text).expect("write tmp");
    std::fs::rename(&tmp_path, &alias_path).expect("atomic rename");
    let _ = client.drain_publish_diagnostics(Duration::from_millis(50));
    client.notify::<DidSaveTextDocument>(DidSaveTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: alias_uri.clone() },
        text: Some(atomic_text.to_owned()),
    });
    let _ = client.wait_hover_matching(&main_uri, Position::new(5, 5), |s| s.contains("opened `1970-01-01`"));
    let def_b_restored = client
        .goto_definition(&main_uri, Position::new(5, 5))
        .expect("Assets:FromB resolves to b.zhang");
    assert!(matches!(def_b_restored, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == path_to_uri(&b_path).expect("b uri")));
    let after = client.drain_publish_diagnostics(Duration::from_millis(80));
    assert!(!after
        .iter()
        .any(|p| p.uri == alias_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[cfg(unix)]
#[test]
fn symlink_entry_keeps_identical_dialect_and_include_base_across_all_discovery_modes() {
    let dir = TempDir::new().expect("tempdir");
    let ledger_dir = dir.path().join("ledger");
    let data_dir = ledger_dir.join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");

    // Target has `.zhang` suffix in `data/`, but logical entry is `main.bean` at root.
    let book_path = data_dir.join("book.zhang");
    let entry_link = ledger_dir.join("main.bean");
    let book_text = "option \"operating_currency\" \"USD\"\ninclude \"sub.bean\"\n1970-01-01 open Expenses:Food\n2024-01-01 txn \"Market\"\n  Expenses:Food 10 USD\n  Assets:RootSub -10 USD\n";
    std::fs::write(&book_path, book_text).expect("write book");
    std::os::unix::fs::symlink(&book_path, &entry_link).expect("symlink main.bean");
    std::fs::write(ledger_dir.join("sub.bean"), "1970-01-01 open Assets:RootSub USD\n").expect("write root sub");
    std::fs::write(data_dir.join("sub.bean"), "1970-01-01 open Assets:DataSub USD\n").expect("write data sub");

    let configs = [
        (Workspace::new(None, None), vec![ledger_dir.clone()], None),
        (Workspace::new(Some(ledger_dir.clone()), None), Vec::new(), None),
        (Workspace::new(Some(ledger_dir.clone()), Some("main.bean".to_owned())), Vec::new(), None),
        (Workspace::new(None, Some(entry_link.to_string_lossy().into_owned())), Vec::new(), None),
        (Workspace::new(None, None), vec![ledger_dir.clone()], Some("main.bean".to_owned())),
    ];

    for (mut ws, roots, init_entry) in configs {
        ws.configure(roots, init_entry);
        let target = ws.target().expect("configured target").clone();
        assert_eq!(target.entry, "main.bean");
        assert_eq!(target.dialect, CoreDialect::Beancount);
        assert_eq!(target.canonical_entry_key(), "data/book.zhang");

        let mut overlays = HashMap::new();
        overlays.insert("data/book.zhang".to_owned(), Arc::from(book_text));
        let source = Arc::new(OverlayDataSource::new(target.clone(), overlays));
        let ledger = Ledger::load(target.root.clone(), target.entry.clone(), source).expect("load symlink entry");
        assert!(ledger.errors.is_empty(), "expected zero errors: {:?}", ledger.errors);
        let accounts: Vec<&str> = ledger
            .directives
            .iter()
            .filter_map(|d| match &d.data {
                zhang_ast::Directive::Open(open) => Some(open.account.name()),
                _ => None,
            })
            .collect();
        assert!(accounts.contains(&"Assets:RootSub") && !accounts.contains(&"Assets:DataSub"));
    }
}

#[test]
fn shutdown_response_suppresses_late_background_diagnostics_until_exit() {
    let dir = TempDir::new().expect("tempdir");
    let text = "1970-01-01 open Assets:Cash\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Bad\"\n  Expenses:Food 10 CNY\n  Assets:Cash -2 CNY\n";
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&main_path, text).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("main uri");

    let slow_worker = ReloadWorker::spawn_with_delay(Arc::new(PluginPolicy::default()), Duration::ZERO, Duration::from_millis(200)).expect("spawn slow worker");
    let mut client = MemoryClient::start_with_worker(default_opts(Some(dir.path().to_path_buf()), None), slow_worker);
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, text);
    // Drain immediate syntax diagnostics from didOpen.
    let _ = client.wait_diagnostics(Duration::from_secs(2), |p| p.uri == main_uri);

    // Request shutdown while slow background load is in flight.
    let resp = client.request_raw(Shutdown::METHOD, Value::Null);
    assert!(resp.error.is_none());

    // Wait longer than the worker delay before sending exit: zero diagnostics may arrive after shutdown response.
    let post_shutdown = client.drain_publish_diagnostics(Duration::from_millis(320));
    assert!(
        post_shutdown.is_empty(),
        "no publishDiagnostics allowed after shutdown response: {:?}",
        post_shutdown
    );

    client.notify::<Exit>(());
    assert_eq!(client.finish_without_shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn bare_cr_document_aligns_incremental_edits_symbols_formatting_and_diagnostics() {
    let source = "; note\r1970-01-01   open   Assets:Cash\r2024-01-01 * \"Shop\"\r  Assets:Cash -10 CNY\r  Expenses:Food 10 CNY\r";
    let mut doc = OpenDocument::new(source.to_owned(), 1, Dialect::Zhang);
    let uri = Url::parse("file:///bare-cr.zhang").expect("uri");

    let caps = NegotiatedCapabilities {
        has_hierarchical_document_symbol_support: true,
        ..NegotiatedCapabilities::default()
    };
    let crate::lsp::convert::WireDocumentSymbols::Nested(syms) = caps.document_symbols(&doc, &uri) else {
        panic!("expected nested symbols");
    };
    assert!(
        syms.iter().any(|s| s.name == "Assets:Cash" && s.range.start.line == 1),
        "line 1 open symbol must be recognized across bare CR: {:?}",
        syms
    );
    assert!(syms.iter().any(|s| s.range.start.line == 2));

    let range_edits = format_document_range(&doc, Range::new(Position::new(1, 0), Position::new(2, 0)), FormatOptions::default());
    assert_eq!(range_edits.len(), 1);
    assert_eq!((range_edits[0].range.start.line, range_edits[0].range.end.line), (1, 1));
    let applied = apply_text_edits(source, &range_edits);
    assert!(applied.starts_with("; note\r1970-01-01 open Assets:Cash\r2024-01-01"));

    // Incremental edit introducing syntax error on line 1 reports diagnostics on line 1 (not line 0).
    doc.apply_changes(
        2,
        vec![TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(1, 0), Position::new(1, 10))),
            range_length: None,
            text: "2024-99-99".to_owned(),
        }],
    );
    let diags = syntax_diagnostics(&doc);
    assert!(diags.iter().any(|d| d.range.start.line == 1), "bare CR diagnostic line mismatch: {:?}", diags);
}

#[test]
fn capability_negotiation_respects_hover_format_order_and_related_info_fallback() {
    let dir = TempDir::new().expect("tempdir");
    let text = concat!(
        "1970-01-01 open Assets:Known CNY\n",
        "2024-01-01 * \"Shop\"\n",
        "  Expenses:MissingOne 10 CNY\n",
        "  Assets:MissingTwo -10 CNY\n",
    );
    let main_path = dir.path().join("main.zhang");
    std::fs::write(&main_path, text).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("uri");

    // Client prefers PlainText over Markdown and does NOT declare publishDiagnostics.relatedInformation.
    let caps = json!({
        "textDocument": {
            "hover": { "contentFormat": ["plaintext", "markdown"] },
            "publishDiagnostics": { "relatedInformation": false }
        }
    });
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize_with_caps(Some(dir.path()), None, caps);
    client.open_doc(&main_uri, "zhang", 1, text);

    let diags = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    let missing: Vec<_> = diags.diagnostics.iter().filter(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE)).collect();
    assert_eq!(
        missing.len(),
        2,
        "both missing accounts must stay distinct without relatedInformation: {:?}",
        missing
    );
    assert!(missing.iter().all(|d| d.related_information.is_none()));
    assert!(missing.iter().any(|d| d.message.contains("Account: Expenses:MissingOne")));
    assert!(missing.iter().any(|d| d.message.contains("Account: Assets:MissingTwo")));

    let HoverContents::Markup(markup) = client.wait_hover(&main_uri, Position::new(0, 20)).contents else {
        panic!("expected markup hover");
    };
    assert_eq!(markup.kind, MarkupKind::PlainText, "client listed plaintext first");
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[cfg(unix)]
#[test]
fn multi_hop_symlink_chain_atomic_replace_refreshes_indirect_alias() {
    let dir = TempDir::new().expect("tempdir");
    let (a_path, via_path, alias_path, main_path) = (
        dir.path().join("a.zhang"),
        dir.path().join("via.zhang"),
        dir.path().join("alias.zhang"),
        dir.path().join("main.zhang"),
    );
    std::fs::write(&a_path, "1970-01-01 open Assets:DiskA CNY\n").expect("write a");
    std::os::unix::fs::symlink(&a_path, &via_path).expect("via -> a");
    std::os::unix::fs::symlink(&via_path, &alias_path).expect("alias -> via");
    let main_text = "include \"via.zhang\"\ninclude \"a.zhang\"\n2024-01-01 * \"Probe\"\n  Assets:DiskA 0 CNY\n  Assets:UnsavedVia 0 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (via_uri, alias_uri, main_uri) = (
        path_to_uri(&via_path).expect("via uri"),
        path_to_uri(&alias_path).expect("alias uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    client.open_doc(&alias_uri, "zhang", 1, "1970-01-01 open Assets:InitialAlias CNY\n");
    let _ = client.wait_hover_matching(&alias_uri, Position::new(0, 20), |s| s.contains("Assets:InitialAlias"));

    // Atomically replace intermediate symlink `via.zhang` with a regular file and report only `via.zhang` CHANGED.
    let tmp = dir.path().join("via.zhang.tmp");
    std::fs::write(&tmp, "1970-01-01 open Assets:DiskVia CNY\n").expect("write tmp");
    std::fs::rename(&tmp, &via_path).expect("atomic replace via");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: via_uri,
            typ: FileChangeType::CHANGED,
        }],
    });
    client.change_range(
        &alias_uri,
        2,
        Range::new(Position::new(0, 0), Position::new(1, 0)),
        "1970-01-01 open Assets:UnsavedVia CNY\n",
    );

    // `a.zhang` serves disk `Assets:DiskA` while `via.zhang` serves indirect `alias.zhang` overlay `Assets:UnsavedVia`.
    let _ = client.wait_hover_matching(&main_uri, Position::new(3, 5), |s| s.contains("Assets:DiskA"));
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("Assets:UnsavedVia"));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[cfg(unix)]
#[test]
fn definition_stays_consistent_with_last_successful_snapshot_on_failed_owner() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");
    let (real_path, alias_path, main_path) = (data_dir.join("real.zhang"), dir.path().join("alias.zhang"), dir.path().join("main.zhang"));
    std::fs::write(&real_path, "1970-01-01 open Assets:Cash CNY\n").expect("write real");
    std::os::unix::fs::symlink(&real_path, &alias_path).expect("symlink alias");
    let main_text = "include \"data/real.zhang\"\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Use\"\n  Expenses:Food 5 CNY\n  Assets:Cash -5 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (real_uri, alias_uri, main_uri) = (
        path_to_uri(&real_path).expect("real uri"),
        path_to_uri(&alias_path).expect("alias uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    client.open_doc(&real_uri, "zhang", 1, "1970-01-01 open Assets:Cash CNY\n");
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("Assets:Cash"));

    // Open alias B with invalid line 0 -> B becomes owner and reload fails; definition must still resolve to matching A, NOT B.
    client.open_doc(&alias_uri, "zhang", 1, "BROKEN LINE ZERO !!!\n");
    let _ = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == alias_uri && !p.diagnostics.is_empty());
    let def1 = client.goto_definition(&main_uri, Position::new(4, 5)).expect("def still points to A");
    assert!(matches!(def1, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == real_uri));

    // Close A while B stays broken -> no open buffer matches last valid snapshot -> definition must return None.
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: real_uri },
    });
    let _ = client.drain_publish_diagnostics(Duration::from_millis(80));
    assert!(client.goto_definition(&main_uri, Position::new(4, 5)).is_none(), "must not jump to broken B");

    // Fix B -> reload succeeds -> definition jumps cleanly to B.
    client.change_range(
        &alias_uri,
        2,
        Range::new(Position::new(0, 0), Position::new(1, 0)),
        "1970-01-01 open Assets:Cash CNY\n",
    );
    let _ = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == alias_uri && p.version == Some(2) && p.diagnostics.is_empty()
    });
    let def2 = client.goto_definition(&main_uri, Position::new(4, 5)).expect("def points to fixed B");
    assert!(matches!(def2, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == alias_uri));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[cfg(unix)]
#[test]
fn symlinked_parent_directory_entry_resolves_identical_relative_includes() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().join("ledger");
    let nested = root.join("data/2024");
    std::fs::create_dir_all(&nested).expect("mkdir nested");
    std::os::unix::fs::symlink(&nested, root.join("views")).expect("views -> data/2024");

    let book_text = "option \"operating_currency\" \"USD\"\ninclude \"../shared.bean\"\n1970-01-01 open Expenses:Food\n2024-01-01 txn \"Lunch\"\n  Expenses:Food 5 USD\n  Assets:RootShared -5 USD\n";
    std::fs::write(nested.join("book.bean"), book_text).expect("write book");
    std::fs::write(root.join("shared.bean"), "1970-01-01 open Assets:RootShared USD\n").expect("write root shared");
    std::fs::write(root.join("data/shared.bean"), "1970-01-01 open Assets:DataShared USD\n").expect("write data shared");
    let abs_logical_entry = root.join("views/book.bean").to_string_lossy().into_owned();

    let cases = [
        (Workspace::new(Some(root.clone()), Some("views/book.bean".to_owned())), Vec::new(), None),
        (Workspace::new(Some(root.clone()), Some(abs_logical_entry.clone())), Vec::new(), None),
        (Workspace::new(None, None), vec![root.clone()], Some("views/book.bean".to_owned())),
        (Workspace::new(None, None), vec![root.clone()], Some(abs_logical_entry)),
    ];
    for (mut ws, roots, entry_file) in cases {
        ws.configure(roots, entry_file);
        let target = ws.target().expect("configured target").clone();
        assert_eq!((target.entry.as_str(), target.dialect), ("views/book.bean", CoreDialect::Beancount));
        let source = Arc::new(OverlayDataSource::new(target.clone(), HashMap::new()));
        let ledger = Ledger::load(target.root, target.entry, source).expect("load ledger");
        assert!(ledger.errors.is_empty(), "unexpected errors: {:?}", ledger.errors);
        let opens: Vec<&str> = ledger
            .directives
            .iter()
            .filter_map(|d| match &d.data {
                zhang_ast::Directive::Open(open) => Some(open.account.name()),
                _ => None,
            })
            .collect();
        assert!(opens.contains(&"Assets:RootShared") && !opens.contains(&"Assets:DataShared"));
    }
}

#[test]
fn duplicate_missing_includes_report_both_locations_and_clear_on_creation() {
    let dir = TempDir::new().expect("tempdir");
    let (a_path, b_path, missing_path, main_path) = (
        dir.path().join("a.zhang"),
        dir.path().join("b.zhang"),
        dir.path().join("missing.zhang"),
        dir.path().join("main.zhang"),
    );
    std::fs::write(&a_path, "include \"missing.zhang\"\n").expect("write a");
    std::fs::write(&b_path, "include \"missing.zhang\"\n").expect("write b");
    std::fs::write(
        &main_path,
        "option \"operating_currency\" \"CNY\"\n1970-01-01 open Assets:Cash CNY\n1970-01-01 open Expenses:Food\ninclude \"a.zhang\"\ninclude \"b.zhang\"\n",
    )
    .expect("write main");

    let target = LedgerTarget::new(dir.path().to_path_buf(), "main.zhang".to_owned(), CoreDialect::Zhang);
    let src1 = Arc::new(OverlayDataSource::new(target.clone(), HashMap::new()));
    let l1 = Ledger::load(target.root.clone(), target.entry.clone(), src1).expect("load missing");
    assert_eq!(l1.errors.len(), 2, "both a.zhang and b.zhang must report MissingInclude: {:?}", l1.errors);

    // Creating missing.zhang clears both errors and loads its transaction exactly once.
    std::fs::write(&missing_path, "2024-01-01 * \"Once\"\n  Expenses:Food 10 CNY\n  Assets:Cash -10 CNY\n").expect("write missing");
    let src2 = Arc::new(OverlayDataSource::new(target.clone(), HashMap::new()));
    let l2 = Ledger::load(target.root, target.entry, src2).expect("load present");
    assert!(l2.errors.is_empty(), "missing include errors must clear: {:?}", l2.errors);
    let tx_count = l2.directives.iter().filter(|d| matches!(d.data, zhang_ast::Directive::Transaction(_))).count();
    assert_eq!(tx_count, 1, "created file included twice must still load once");
}

#[test]
fn bare_cr_backend_load_updates_hover_definition_and_semantic_diagnostics() {
    let dir = TempDir::new().expect("tempdir");
    let accounts_path = dir.path().join("accounts.zhang");
    let main_path = dir.path().join("main.zhang");
    // Unopened disk file and opened main file both use classic bare-CR line endings.
    std::fs::write(&accounts_path, "; header\r1970-01-01 open Assets:Cash CNY\r1970-01-01 open Expenses:Food\r").expect("write accounts");
    let main_text = "option \"operating_currency\" \"CNY\"\rinclude \"accounts.zhang\"\r2024-01-01 * \"Shop\"\r  Expenses:Food 10 CNY\r  Assets:Cash -4 CNY\r";
    std::fs::write(&main_path, main_text).expect("write main");
    let (main_uri, accounts_uri) = (path_to_uri(&main_path).expect("main uri"), path_to_uri(&accounts_path).expect("acc uri"));

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);

    let sem = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    assert!(sem
        .diagnostics
        .iter()
        .any(|d| d.message == "Transaction is Unbalanced" && d.range.start.line == 2));
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("Assets:Cash"));
    let def = client
        .goto_definition(&main_uri, Position::new(4, 5))
        .expect("definition into unopened bare-CR file");
    assert!(matches!(def, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == accounts_uri && l[0].target_range.start.line == 1));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn long_cjk_line_with_many_tags_semantic_tokens_stay_linear() {
    let mut line = String::from("2024-01-01 * \"星巴克😀长中文说明\" \"拿铁测试\"");
    for i in 0..500usize {
        line.push_str(&format!(" #标签{i}"));
    }
    line.push('\n');
    let doc = OpenDocument::new(line, 1, Dialect::Zhang);
    let t0 = Instant::now();
    let SemanticTokensResult::Tokens(tokens) = semantic_tokens_full(&doc) else {
        panic!("expected tokens");
    };
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(tokens.data.len() >= 500, "expected >= 500 tokens, got {}", tokens.data.len());
    let limit_ms = if cfg!(debug_assertions) { 500.0 } else { 15.0 };
    assert!(
        elapsed_ms < limit_ms,
        "long CJK line semantic tokens took {:.2}ms (limit {}ms)",
        elapsed_ms,
        limit_ms
    );
}
