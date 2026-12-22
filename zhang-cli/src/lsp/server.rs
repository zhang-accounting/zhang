//! Main LSP server event loop coordinating foreground requests and background ledger reloads.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::select;
use log::{debug, info, warn};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument, Notification as LspNotification,
    PublishDiagnostics,
};
use lsp_types::request::{
    Completion, DocumentSymbolRequest, FoldingRangeRequest, Formatting, GotoDefinition, HoverRequest, RangeFormatting, Request as LspRequest,
    SemanticTokensFullRequest,
};
use lsp_types::{
    DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    InitializeResult, PublishDiagnosticsParams, ServerInfo, WorkspaceFolder,
};
use serde::Deserialize;
use url::Url;
use zhang_lsp::LedgerContext;
use zhang_syntax::FormatOptions;

use crate::lsp::diagnostics::{merge_diagnostics, syntax_diagnostics};
use crate::lsp::document::OpenDocument;
use crate::lsp::overlay::{LedgerSnapshot, ReloadJob, ReloadResult, ReloadWorker, RELOAD_DEBOUNCE};
use crate::lsp::workspace::{uri_to_path, Workspace};
use crate::lsp::{convert, LspError, LspOpts};

/// Subset of LSP `InitializeParams` decoded directly to support both `workspaceFolders`
/// and legacy `rootUri`/`rootPath` without referencing deprecated `lsp-types` fields.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientInitParams {
    #[serde(default)]
    workspace_folders: Option<Vec<WorkspaceFolder>>,
    #[serde(default)]
    root_uri: Option<Url>,
    #[serde(default)]
    root_path: Option<String>,
    #[serde(default)]
    initialization_options: Option<serde_json::Value>,
}

impl ClientInitParams {
    fn workspace_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(folders) = &self.workspace_folders {
            for folder in folders {
                if let Some(path) = uri_to_path(&folder.uri) {
                    roots.push(path);
                }
            }
        }
        if roots.is_empty() {
            if let Some(uri) = &self.root_uri {
                if let Some(path) = uri_to_path(uri) {
                    roots.push(path);
                }
            }
        }
        if roots.is_empty() {
            if let Some(path) = &self.root_path {
                if !path.trim().is_empty() {
                    roots.push(PathBuf::from(path));
                }
            }
        }
        roots
    }

    fn entry_file(&self) -> Option<String> {
        self.initialization_options.as_ref()?.get("entryFile")?.as_str().map(str::to_owned)
    }
}

/// Stateful Language Server Protocol handler.
pub(crate) struct LspServer {
    connection: Connection,
    workspace: Workspace,
    format_options: FormatOptions,
    documents: HashMap<Url, OpenDocument>,
    context: Arc<LedgerContext>,
    semantic_diagnostics: HashMap<Url, Vec<lsp_types::Diagnostic>>,
    published_uris: HashSet<Url>,
    generation: u64,
    loader: ReloadWorker,
}

impl LspServer {
    /// Initialize and run the LSP server on `connection` using production debounce settings.
    pub(crate) fn run(connection: Connection, opts: LspOpts) -> Result<(), LspError> {
        Self::run_with_debounce(connection, opts, RELOAD_DEBOUNCE)
    }

    /// Initialize and run the LSP server with a custom debounce interval (used by tests).
    pub(crate) fn run_with_debounce(connection: Connection, opts: LspOpts, debounce: Duration) -> Result<(), LspError> {
        let (init_id, init_params_raw) = connection.initialize_start()?;
        let init_params: ClientInitParams = serde_json::from_value(init_params_raw).unwrap_or_default();

        let init_result = InitializeResult {
            capabilities: convert::server_capabilities(),
            server_info: Some(ServerInfo {
                name: "zhang-lsp".to_owned(),
                version: Some(env!("ZHANG_BUILD_VERSION").to_owned()),
            }),
        };
        connection.initialize_finish(init_id, serde_json::to_value(init_result)?)?;

        let mut workspace = Workspace::new(opts.root.clone(), opts.entry.clone());
        workspace.configure(init_params.workspace_roots(), init_params.entry_file());

        let policy = Arc::new(opts.plugin_policy());
        let loader = ReloadWorker::spawn(policy, debounce)?;
        let format_options = opts.format_options();

        let mut server = Self {
            connection,
            workspace,
            format_options,
            documents: HashMap::new(),
            context: Arc::new(LedgerContext::default()),
            semantic_diagnostics: HashMap::new(),
            published_uris: HashSet::new(),
            generation: 0,
            loader,
        };

        if server.workspace.target().is_some() {
            server.schedule_reload(true);
        }

        info!("zhang-lsp initialized");
        let loop_result = server.event_loop();
        server.loader.shutdown();
        loop_result
    }

    fn event_loop(&mut self) -> Result<(), LspError> {
        loop {
            let lsp_rx = self.connection.receiver.clone();
            let reload_rx = self.loader.receiver().clone();
            select! {
                recv(lsp_rx) -> msg => {
                    match msg {
                        Ok(Message::Request(req)) => {
                            if self.connection.handle_shutdown(&req)? {
                                debug!("zhang-lsp received shutdown request");
                                break;
                            }
                            self.handle_request(req)?;
                        }
                        Ok(Message::Notification(notif)) => {
                            self.handle_notification(notif)?;
                        }
                        Ok(Message::Response(_)) => {}
                        Err(_) => {
                            debug!("zhang-lsp input stream closed");
                            break;
                        }
                    }
                }
                recv(reload_rx) -> result => {
                    if let Ok(result) = result {
                        self.handle_reload_result(result)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn handle_request(&mut self, req: Request) -> Result<(), LspError> {
        let id = req.id.clone();
        let response = match req.method.as_str() {
            SemanticTokensFullRequest::METHOD => self.on_semantic_tokens_full(req),
            Formatting::METHOD => self.on_formatting(req),
            RangeFormatting::METHOD => self.on_range_formatting(req),
            Completion::METHOD => self.on_completion(req),
            HoverRequest::METHOD => self.on_hover(req),
            GotoDefinition::METHOD => self.on_definition(req),
            FoldingRangeRequest::METHOD => self.on_folding_range(req),
            DocumentSymbolRequest::METHOD => self.on_document_symbol(req),
            other => {
                debug!("unsupported LSP request method: {other}");
                Response::new_err(id, ErrorCode::MethodNotFound as i32, format!("method not found: {other}"))
            }
        };
        self.send_message(Message::Response(response))
    }

    fn handle_notification(&mut self, notif: Notification) -> Result<(), LspError> {
        match notif.method.as_str() {
            DidOpenTextDocument::METHOD => {
                if let Ok(params) = serde_json::from_value::<DidOpenTextDocumentParams>(notif.params) {
                    self.on_did_open(params)?;
                }
            }
            DidChangeTextDocument::METHOD => {
                if let Ok(params) = serde_json::from_value::<DidChangeTextDocumentParams>(notif.params) {
                    self.on_did_change(params)?;
                }
            }
            DidSaveTextDocument::METHOD => {
                if let Ok(params) = serde_json::from_value::<DidSaveTextDocumentParams>(notif.params) {
                    self.on_did_save(params);
                }
            }
            DidCloseTextDocument::METHOD => {
                if let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(notif.params) {
                    self.on_did_close(params)?;
                }
            }
            DidChangeWatchedFiles::METHOD => {
                if let Ok(params) = serde_json::from_value::<DidChangeWatchedFilesParams>(notif.params) {
                    self.on_did_change_watched_files(params);
                }
            }
            other => {
                debug!("ignoring LSP notification: {other}");
            }
        }
        Ok(())
    }

    fn on_did_open(&mut self, params: DidOpenTextDocumentParams) -> Result<(), LspError> {
        let uri = params.text_document.uri;
        let discovered = self.workspace.ensure_target_for_uri(&uri);
        let dialect = self.workspace.dialect_for_uri(&uri);
        let doc = OpenDocument::new(params.text_document.text, params.text_document.version, dialect);
        self.documents.insert(uri.clone(), doc);
        self.publish_for_uri(&uri)?;
        if discovered || self.workspace.relative_key_for_uri(&uri).is_some() {
            self.schedule_reload(discovered);
        }
        Ok(())
    }

    fn on_did_change(&mut self, params: DidChangeTextDocumentParams) -> Result<(), LspError> {
        let uri = params.text_document.uri;
        if let Some(doc) = self.documents.get_mut(&uri) {
            doc.apply_changes(params.text_document.version, params.content_changes);
            self.publish_for_uri(&uri)?;
            if self.workspace.relative_key_for_uri(&uri).is_some() {
                self.schedule_reload(false);
            }
        }
        Ok(())
    }

    fn on_did_save(&mut self, params: DidSaveTextDocumentParams) {
        let uri = params.text_document.uri;
        if let (Some(text), Some(doc)) = (params.text, self.documents.get_mut(&uri)) {
            let version = doc.version;
            doc.apply_changes(
                version,
                vec![lsp_types::TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text,
                }],
            );
        }
        if self.workspace.target().is_some() {
            self.schedule_reload(true);
        }
    }

    fn on_did_close(&mut self, params: DidCloseTextDocumentParams) -> Result<(), LspError> {
        let uri = params.text_document.uri;
        self.documents.remove(&uri);
        if self.workspace.relative_key_for_uri(&uri).is_some() {
            // Re-evaluate against disk now that the unsaved overlay is closed.
            self.schedule_reload(true);
        } else {
            self.semantic_diagnostics.remove(&uri);
            if self.published_uris.remove(&uri) {
                self.send_diagnostics(uri, Vec::new(), None)?;
            }
        }
        Ok(())
    }

    fn on_did_change_watched_files(&mut self, params: DidChangeWatchedFilesParams) {
        if !params.changes.is_empty() && self.workspace.target().is_some() {
            self.schedule_reload(false);
        }
    }

    fn on_semantic_tokens_full(&self, req: Request) -> Response {
        self.handle_typed::<SemanticTokensFullRequest, _>(req, |params| {
            let Some(doc) = self.documents.get(&params.text_document.uri) else {
                return Ok(None);
            };
            Ok(Some(convert::semantic_tokens_full(doc)))
        })
    }

    fn on_formatting(&self, req: Request) -> Response {
        self.handle_typed::<Formatting, _>(req, |params| {
            let Some(doc) = self.documents.get(&params.text_document.uri) else {
                return Ok(None);
            };
            let edits = convert::format_document(doc, self.format_options);
            Ok(Some(edits))
        })
    }

    fn on_range_formatting(&self, req: Request) -> Response {
        self.handle_typed::<RangeFormatting, _>(req, |params| {
            let Some(doc) = self.documents.get(&params.text_document.uri) else {
                return Ok(None);
            };
            let edits = convert::format_document_range(doc, params.range, self.format_options);
            Ok(Some(edits))
        })
    }

    fn on_completion(&self, req: Request) -> Response {
        self.handle_typed::<Completion, _>(req, |params| {
            let uri = &params.text_document_position.text_document.uri;
            let Some(doc) = self.documents.get(uri) else {
                return Ok(None);
            };
            let pos = params.text_document_position.position;
            Ok(convert::completion(doc, pos, &self.context))
        })
    }

    fn on_hover(&self, req: Request) -> Response {
        self.handle_typed::<HoverRequest, _>(req, |params| {
            let uri = &params.text_document_position_params.text_document.uri;
            let Some(doc) = self.documents.get(uri) else {
                return Ok(None);
            };
            let pos = params.text_document_position_params.position;
            Ok(convert::hover(doc, pos, &self.context))
        })
    }

    fn on_definition(&self, req: Request) -> Response {
        self.handle_typed::<GotoDefinition, _>(req, |params| {
            let uri = &params.text_document_position_params.text_document.uri;
            let Some(doc) = self.documents.get(uri) else {
                return Ok(None);
            };
            let pos = params.text_document_position_params.position;
            let mut result = convert::definition(doc, pos, &self.context, &self.workspace, |target, line| {
                self.open_uri_for_target(target)
                    .and_then(|uri| self.documents.get(&uri))
                    .map(|open| open.line_range(line))
            });
            // Prefer the client's open URI spelling when the definition target is open (e.g. symlinked root).
            if let Some(lsp_types::GotoDefinitionResponse::Link(ref mut links)) = result {
                for link in links {
                    if let Some(open_uri) = self.open_uri_for_target(&link.target_uri) {
                        link.target_uri = open_uri;
                    }
                }
            }
            Ok(result)
        })
    }

    fn on_folding_range(&self, req: Request) -> Response {
        self.handle_typed::<FoldingRangeRequest, _>(req, |params| {
            let Some(doc) = self.documents.get(&params.text_document.uri) else {
                return Ok(None);
            };
            Ok(Some(convert::folding_ranges(doc)))
        })
    }

    fn on_document_symbol(&self, req: Request) -> Response {
        let id = req.id.clone();
        let params: lsp_types::DocumentSymbolParams = match serde_json::from_value(req.params) {
            Ok(params) => params,
            Err(err) => return invalid_params(id, err),
        };
        let Some(doc) = self.documents.get(&params.text_document.uri) else {
            return Response::new_ok(id, serde_json::Value::Null);
        };
        let symbols = convert::document_symbols(doc);
        match serde_json::to_value(symbols) {
            Ok(value) => Response::new_ok(id, value),
            Err(err) => Response::new_err(id, ErrorCode::InternalError as i32, err.to_string()),
        }
    }

    fn handle_typed<R, F>(&self, req: Request, handler: F) -> Response
    where
        R: LspRequest,
        F: FnOnce(R::Params) -> Result<R::Result, String>,
    {
        let id = req.id.clone();
        let params: R::Params = match serde_json::from_value(req.params) {
            Ok(params) => params,
            Err(err) => return invalid_params(id, err),
        };
        match handler(params) {
            Ok(result) => match serde_json::to_value(result) {
                Ok(value) => Response::new_ok(id, value),
                Err(err) => Response::new_err(id, ErrorCode::InternalError as i32, err.to_string()),
            },
            Err(err) => Response::new_err(id, ErrorCode::InternalError as i32, err),
        }
    }

    fn schedule_reload(&mut self, immediate: bool) {
        let Some(target) = self.workspace.target().cloned() else {
            return;
        };
        self.generation = self.generation.saturating_add(1);
        let mut overlays = HashMap::new();
        for (uri, doc) in &self.documents {
            if let Some(rel) = self.workspace.relative_key_for_uri(uri) {
                overlays.insert(rel, doc.text.as_bytes().to_vec());
            }
        }
        self.loader.schedule(ReloadJob {
            generation: self.generation,
            root: target.root,
            entry: target.entry,
            dialect: target.dialect,
            overlays,
            immediate,
        });
    }

    fn handle_reload_result(&mut self, result: ReloadResult) -> Result<(), LspError> {
        if result.generation < self.generation {
            debug!("discarding stale ledger reload generation={} (latest={})", result.generation, self.generation);
            return Ok(());
        }
        match result.outcome {
            Ok(snapshot) => self.apply_snapshot(snapshot),
            Err(err) => {
                // Keep the previous valid `Arc<LedgerContext>` so completions and hover never go blank while typing.
                warn!("background ledger reload failed (retaining last valid context): {err}");
                Ok(())
            }
        }
    }

    fn apply_snapshot(&mut self, snapshot: LedgerSnapshot) -> Result<(), LspError> {
        self.context = snapshot.context;

        let mut next_semantic: HashMap<Url, Vec<lsp_types::Diagnostic>> = HashMap::new();
        for (rel_path, diags) in snapshot.diagnostics {
            if let Some(uri) = self.resolve_client_uri(&rel_path) {
                next_semantic.insert(uri, diags);
            }
        }

        let mut affected: HashSet<Url> = self.published_uris.clone();
        affected.extend(self.documents.keys().cloned());
        affected.extend(next_semantic.keys().cloned());
        for rel_path in &snapshot.visited_files {
            if let Some(uri) = self.resolve_client_uri(rel_path) {
                if self.published_uris.contains(&uri) {
                    affected.insert(uri);
                }
            }
        }

        self.semantic_diagnostics = next_semantic;
        for uri in affected {
            self.publish_for_uri(&uri)?;
        }
        Ok(())
    }

    /// Resolve a ledger-relative path to the client's open URI spelling when open,
    /// falling back to the canonical URI within the ledger root.
    fn resolve_client_uri(&self, rel_path: &str) -> Option<Url> {
        for open_uri in self.documents.keys() {
            if self.workspace.relative_key_for_uri(open_uri).as_deref() == Some(rel_path) {
                return Some(open_uri.clone());
            }
        }
        self.workspace.resolve_ledger_file_to_uri(rel_path)
    }

    fn open_uri_for_target(&self, canonical_target: &Url) -> Option<Url> {
        if self.documents.contains_key(canonical_target) {
            return Some(canonical_target.clone());
        }
        let rel = self.workspace.relative_key_for_uri(canonical_target)?;
        for open_uri in self.documents.keys() {
            if self.workspace.relative_key_for_uri(open_uri).as_deref() == Some(rel.as_str()) {
                return Some(open_uri.clone());
            }
        }
        None
    }

    fn publish_for_uri(&mut self, uri: &Url) -> Result<(), LspError> {
        let (syntax, version) = match self.documents.get(uri) {
            Some(doc) => (syntax_diagnostics(doc), Some(doc.version)),
            None => (Vec::new(), None),
        };
        let semantic = self.semantic_diagnostics.get(uri).map(Vec::as_slice);
        let merged = merge_diagnostics(syntax, semantic);

        if merged.is_empty() {
            if self.published_uris.remove(uri) || self.documents.contains_key(uri) {
                self.send_diagnostics(uri.clone(), merged, version)?;
            }
        } else {
            self.published_uris.insert(uri.clone());
            self.send_diagnostics(uri.clone(), merged, version)?;
        }
        Ok(())
    }

    fn send_diagnostics(&self, uri: Url, diagnostics: Vec<lsp_types::Diagnostic>, version: Option<i32>) -> Result<(), LspError> {
        let params = PublishDiagnosticsParams { uri, diagnostics, version };
        let notif = Notification::new(PublishDiagnostics::METHOD.to_owned(), params);
        self.send_message(Message::Notification(notif))
    }

    fn send_message(&self, msg: Message) -> Result<(), LspError> {
        self.connection
            .sender
            .send(msg)
            .map_err(|err| LspError::Io(std::io::Error::new(std::io::ErrorKind::BrokenPipe, err.to_string())))
    }
}

fn invalid_params(id: RequestId, err: serde_json::Error) -> Response {
    Response::new_err(id, ErrorCode::InvalidParams as i32, format!("invalid params: {err}"))
}
