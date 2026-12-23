//! Main LSP server event loop coordinating foreground requests and background ledger reloads.
//!
//! Enforces strict LSP 3.17 lifecycle exit codes, negotiates client capabilities, maintains a
//! bidirectional URI <-> canonical-key index to avoid per-keystroke disk `canonicalize()` calls,
//! invalidates stale semantic diagnostics independently from the retained symbol snapshot, and
//! gracefully degrades to syntax-only mode if the background worker disconnects unexpectedly.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::select;
use log::{debug, error, info, warn};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument, Exit, Initialized,
    Notification as LspNotification, PublishDiagnostics, ShowMessage,
};
use lsp_types::request::{
    Completion, DocumentSymbolRequest, FoldingRangeRequest, Formatting, GotoDefinition, HoverRequest, Initialize, RangeFormatting, Request as LspRequest,
    SemanticTokensFullRequest, Shutdown,
};
use lsp_types::{
    ClientCapabilities, DiagnosticSeverity, DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, DocumentSymbolParams, InitializeResult, MarkupKind, MessageType, NumberOrString, Position, PublishDiagnosticsParams, Range,
    ServerInfo, ShowMessageParams, TextDocumentContentChangeEvent, WorkspaceFolder,
};
use serde::Deserialize;
use url::Url;
use zhang_lsp::LedgerContext;
use zhang_syntax::FormatOptions;

use crate::lsp::convert::{self, DefinitionRequest, DefinitionTarget, NegotiatedCapabilities};
use crate::lsp::diagnostics::{
    adapt_for_client, dedup_diagnostics, merge_and_dedup, remap_related_uris, syntax_diagnostics, SemanticFileDiagnostics, SEMANTIC_SOURCE,
};
use crate::lsp::document::OpenDocument;
use crate::lsp::overlay::{LedgerSnapshot, OverlayEntry, ReloadFailure, ReloadJob, ReloadResult, ReloadWorker, RELOAD_DEBOUNCE};
use crate::lsp::workspace::{uri_to_path, ExplicitRetryOutcome, Workspace};
use crate::lsp::{ExitOutcome, LspError, LspOpts, LspPluginMode};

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
    #[serde(default)]
    capabilities: ClientCapabilities,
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

    fn negotiated_capabilities(&self) -> NegotiatedCapabilities {
        let text_doc = self.capabilities.text_document.as_ref();
        let has_definition_link_support = text_doc.and_then(|td| td.definition.as_ref()).and_then(|def| def.link_support).unwrap_or(false);
        let has_hierarchical_document_symbol_support = text_doc
            .and_then(|td| td.document_symbol.as_ref())
            .and_then(|sym| sym.hierarchical_document_symbol_support)
            .unwrap_or(false);
        let is_hover_markdown = text_doc
            .and_then(|td| td.hover.as_ref())
            .and_then(|hover| hover.content_format.as_ref())
            .and_then(|formats| formats.iter().find(|fmt| matches!(fmt, MarkupKind::Markdown | MarkupKind::PlainText)))
            .is_some_and(|fmt| *fmt == MarkupKind::Markdown);
        let has_diagnostic_related_info = text_doc
            .and_then(|td| td.publish_diagnostics.as_ref())
            .and_then(|pd| pd.related_information)
            .unwrap_or(false);
        NegotiatedCapabilities {
            has_definition_link_support,
            has_hierarchical_document_symbol_support,
            is_hover_markdown,
            has_diagnostic_related_info,
        }
    }
}

/// Bidirectional index between open client URIs and canonical ledger-relative keys,
/// tracking monotonic open/edit sequence numbers so alias ownership is deterministic.
#[derive(Debug, Default)]
struct UriIndex {
    uri_to_key: HashMap<Url, String>,
    key_to_uris: HashMap<String, Vec<Url>>,
    uri_seq: HashMap<Url, u64>,
    next_seq: u64,
}

impl UriIndex {
    fn bump_seq(&mut self, uri: &Url) {
        self.next_seq = self.next_seq.saturating_add(1);
        self.uri_seq.insert(uri.clone(), self.next_seq);
    }

    fn insert(&mut self, uri: Url, key: String) {
        self.bump_seq(&uri);
        self.update_key(&uri, Some(key));
    }

    fn touch(&mut self, uri: &Url) {
        self.bump_seq(uri);
    }

    /// Move `uri` to `new_key` (or unlink when `None`) while preserving its edit sequence.
    /// Returns `true` if the canonical key mapping actually changed.
    fn update_key(&mut self, uri: &Url, new_key: Option<String>) -> bool {
        if self.uri_to_key.get(uri) == new_key.as_ref() {
            return false;
        }
        if let Some(old_key) = self.uri_to_key.remove(uri) {
            if let Some(uris) = self.key_to_uris.get_mut(&old_key) {
                uris.retain(|existing| existing != uri);
                if uris.is_empty() {
                    self.key_to_uris.remove(&old_key);
                }
            }
        }
        if let Some(key) = new_key {
            self.uri_to_key.insert(uri.clone(), key.clone());
            self.key_to_uris.entry(key).or_default().push(uri.clone());
        }
        true
    }

    fn remove(&mut self, uri: &Url) {
        self.uri_seq.remove(uri);
        self.update_key(uri, None);
    }

    fn key_for(&self, uri: &Url) -> Option<&str> {
        self.uri_to_key.get(uri).map(String::as_str)
    }

    fn uris_for_key(&self, key: &str) -> &[Url] {
        self.key_to_uris.get(key).map_or(&[], Vec::as_slice)
    }

    /// Monotonic open/edit sequence number for deterministic ordering across open documents.
    fn seq_for(&self, uri: &Url) -> u64 {
        self.uri_seq.get(uri).copied().unwrap_or(u64::MAX)
    }

    /// Deterministically select the most recently opened or edited URI mapped to `key`.
    fn owner_for_key(&self, key: &str) -> Option<&Url> {
        self.key_to_uris.get(key)?.iter().max_by_key(|uri| self.uri_seq.get(*uri).copied().unwrap_or(0))
    }

    fn rebuild<'a>(&mut self, workspace: &Workspace, open_uris: impl Iterator<Item = &'a Url>) {
        self.uri_to_key.clear();
        self.key_to_uris.clear();
        for uri in open_uris {
            if let Some(key) = workspace.relative_key_for_uri(uri) {
                self.uri_to_key.insert(uri.clone(), key.clone());
                self.key_to_uris.entry(key).or_default().push(uri.clone());
            }
        }
    }
}

/// Published semantic diagnostics and active URI set tracked across reloads.
#[derive(Debug, Default)]
struct DiagnosticState {
    semantic: HashMap<Url, Vec<lsp_types::Diagnostic>>,
    published: HashSet<Url>,
}

/// Background reload coordination state.
struct LoaderState {
    generation: u64,
    worker: ReloadWorker,
    is_alive: bool,
}

/// Last successfully loaded ledger context paired with the exact file snapshots it was built from.
#[derive(Default)]
struct ActiveSnapshot {
    context: Arc<LedgerContext>,
    analyzed_overlays: HashMap<String, OverlayEntry>,
    captured_texts: HashMap<String, Arc<str>>,
    logical_to_canonical: HashMap<String, String>,
}

/// Stateful Language Server Protocol handler.
pub(crate) struct LspServer {
    connection: Connection,
    workspace: Workspace,
    format_options: FormatOptions,
    client_caps: NegotiatedCapabilities,
    documents: HashMap<Url, OpenDocument>,
    uri_index: UriIndex,
    snapshot: ActiveSnapshot,
    diagnostics: DiagnosticState,
    loader: LoaderState,
    is_shutdown_requested: bool,
}

impl LspServer {
    /// Initialize and run the LSP server on `connection` using production debounce settings.
    pub(crate) fn run(connection: Connection, opts: LspOpts) -> Result<ExitOutcome, LspError> {
        Self::run_with_debounce(connection, opts, RELOAD_DEBOUNCE)
    }

    /// Initialize and run the LSP server with a custom debounce interval (used by tests).
    pub(crate) fn run_with_debounce(connection: Connection, opts: LspOpts, debounce: Duration) -> Result<ExitOutcome, LspError> {
        if opts.plugins != LspPluginMode::All {
            zhang_core::plugin::disk_cache::disable_shared();
        }
        let policy = Arc::new(opts.plugin_policy());
        let loader = ReloadWorker::spawn(policy, debounce)?;
        Self::run_with_worker(connection, opts, loader)
    }

    /// Initialize and run the LSP server with an injected [`ReloadWorker`] (used by disconnect/delay tests).
    pub(crate) fn run_with_worker(connection: Connection, opts: LspOpts, loader: ReloadWorker) -> Result<ExitOutcome, LspError> {
        let Some((init_id, init_params)) = wait_for_initialize(&connection)? else {
            return Ok(ExitOutcome::ExitWithoutShutdown);
        };
        let Some(init_id) = init_id else {
            return Ok(ExitOutcome::CleanAfterEof);
        };

        let client_caps = init_params.negotiated_capabilities();
        let init_result = InitializeResult {
            capabilities: convert::server_capabilities(),
            server_info: Some(ServerInfo {
                name: "zhang-lsp".to_owned(),
                version: Some(env!("ZHANG_BUILD_VERSION").to_owned()),
            }),
        };
        let init_response = Response::new_ok(init_id, serde_json::to_value(init_result)?);
        send_on(&connection, Message::Response(init_response))?;

        let mut workspace = Workspace::new(opts.root.clone(), opts.entry.clone());
        workspace.configure(init_params.workspace_roots(), init_params.entry_file());

        let mut server = Self {
            connection,
            workspace,
            format_options: opts.format_options(),
            client_caps,
            documents: HashMap::new(),
            uri_index: UriIndex::default(),
            snapshot: ActiveSnapshot::default(),
            diagnostics: DiagnosticState::default(),
            loader: LoaderState {
                generation: 0,
                worker: loader,
                is_alive: true,
            },
            is_shutdown_requested: false,
        };

        if let Some(reason) = server.workspace.config_error().map(str::to_owned) {
            server.send_show_message(MessageType::WARNING, format!("zhang-lsp: {reason}"))?;
        } else if server.workspace.target().is_some() {
            server.schedule_reload(true);
        }

        info!("zhang-lsp initialized");
        let loop_result = server.event_loop();
        let join_result = server.loader.worker.join();
        drop(server.connection);

        let outcome = loop_result?;
        if let Err(err) = join_result {
            warn!("background loader exited with error: {err}");
        }
        Ok(outcome)
    }

    fn event_loop(&mut self) -> Result<ExitOutcome, LspError> {
        loop {
            if !self.loader.is_alive || self.is_shutdown_requested {
                match self.connection.receiver.recv() {
                    Ok(msg) => {
                        if let Some(outcome) = self.handle_message(msg)? {
                            return Ok(outcome);
                        }
                    }
                    Err(_) => return Ok(self.eof_outcome()),
                }
                continue;
            }

            let lsp_rx = self.connection.receiver.clone();
            let wakeup_rx = self.loader.worker.wakeup_receiver().clone();
            select! {
                recv(lsp_rx) -> msg => {
                    match msg {
                        Ok(msg) => {
                            if let Some(outcome) = self.handle_message(msg)? {
                                return Ok(outcome);
                            }
                        }
                        Err(_) => return Ok(self.eof_outcome()),
                    }
                }
                recv(wakeup_rx) -> wakeup => {
                    match wakeup {
                        Ok(()) => {
                            if !self.is_shutdown_requested {
                                if let Some(result) = self.loader.worker.take_result() {
                                    self.handle_reload_result(result)?;
                                }
                            }
                        }
                        Err(_) => {
                            error!("background ledger loader disconnected unexpectedly; switching to syntax-only mode");
                            self.loader.is_alive = false;
                            if let Err(err) = self.loader.worker.join() {
                                error!("background ledger loader join error: {err}");
                            }
                        }
                    }
                }
            }
        }
    }

    fn eof_outcome(&self) -> ExitOutcome {
        if self.is_shutdown_requested {
            ExitOutcome::ShutdownWithoutExit
        } else {
            ExitOutcome::CleanAfterEof
        }
    }

    fn handle_message(&mut self, msg: Message) -> Result<Option<ExitOutcome>, LspError> {
        match msg {
            Message::Request(req) => self.handle_request(req).map(|()| None),
            Message::Notification(notif) => self.handle_notification(notif),
            Message::Response(_) => Ok(None),
        }
    }

    fn handle_request(&mut self, req: Request) -> Result<(), LspError> {
        if self.is_shutdown_requested {
            let resp = Response::new_err(req.id, ErrorCode::InvalidRequest as i32, "server is shutting down".to_owned());
            return self.send_message(Message::Response(resp));
        }

        if req.method == Shutdown::METHOD {
            self.is_shutdown_requested = true;
            self.loader.worker.stop_accepting();
            debug!("zhang-lsp received shutdown request");
            return self.send_message(Message::Response(Response::new_ok(req.id, serde_json::Value::Null)));
        }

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

    fn handle_notification(&mut self, notif: Notification) -> Result<Option<ExitOutcome>, LspError> {
        if notif.method == Exit::METHOD {
            return Ok(Some(if self.is_shutdown_requested {
                ExitOutcome::CleanAfterExit
            } else {
                ExitOutcome::ExitWithoutShutdown
            }));
        }
        if self.is_shutdown_requested || notif.method == Initialized::METHOD {
            return Ok(None);
        }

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
                    self.on_did_save(params)?;
                }
            }
            DidCloseTextDocument::METHOD => {
                if let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(notif.params) {
                    self.on_did_close(params)?;
                }
            }
            DidChangeWatchedFiles::METHOD => {
                if let Ok(params) = serde_json::from_value::<DidChangeWatchedFilesParams>(notif.params) {
                    self.on_did_change_watched_files(params)?;
                }
            }
            other => {
                debug!("ignoring LSP notification: {other}");
            }
        }
        Ok(None)
    }

    fn on_did_open(&mut self, params: DidOpenTextDocumentParams) -> Result<(), LspError> {
        let uri = params.text_document.uri;
        let recovered = self.recover_explicit_config()?;
        let discovered = self.workspace.ensure_target_for_uri(&uri);
        if discovered {
            self.uri_index.rebuild(&self.workspace, self.documents.keys());
        }
        let dialect = self.workspace.dialect_for_uri(&uri);
        let doc = OpenDocument::new(params.text_document.text, params.text_document.version, dialect);
        self.documents.insert(uri.clone(), doc);

        if let Some(key) = self.workspace.relative_key_for_uri(&uri) {
            self.uri_index.insert(uri.clone(), key);
        } else {
            self.uri_index.touch(&uri);
        }

        // Open starts with immediate syntax diagnostics; semantic diagnostics arrive from the matching reload generation.
        self.diagnostics.semantic.remove(&uri);
        self.publish_for_uri(&uri)?;
        if self.workspace.target().is_some() && (recovered || discovered || self.uri_index.key_for(&uri).is_some()) {
            self.schedule_reload(recovered || discovered);
        }
        Ok(())
    }

    fn on_did_change(&mut self, params: DidChangeTextDocumentParams) -> Result<(), LspError> {
        let uri = params.text_document.uri;
        if let Some(doc) = self.documents.get_mut(&uri) {
            doc.apply_changes(params.text_document.version, params.content_changes);
            self.uri_index.touch(&uri);
            // Invalidate previous-version semantic diagnostics so stale errors are never stamped with the new version.
            self.diagnostics.semantic.remove(&uri);
            self.publish_for_uri(&uri)?;
            if self.uri_index.key_for(&uri).is_some() {
                self.schedule_reload(false);
            }
        }
        Ok(())
    }

    fn on_did_save(&mut self, params: DidSaveTextDocumentParams) -> Result<(), LspError> {
        let uri = params.text_document.uri;
        let _ = self.recover_explicit_config()?;
        let mut published_uri = None;
        if let (Some(text), Some(doc)) = (params.text, self.documents.get_mut(&uri)) {
            let version = doc.version;
            doc.apply_changes(
                version,
                vec![TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text,
                }],
            );
            self.diagnostics.semantic.remove(&uri);
            self.publish_for_uri(&uri)?;
            published_uri = Some(uri.clone());
        }
        if self.documents.contains_key(&uri) {
            self.uri_index.touch(&uri);
        }
        self.refresh_all_open_uris(published_uri.as_ref())?;
        if self.workspace.target().is_some() {
            self.schedule_reload(true);
        }
        Ok(())
    }

    fn on_did_close(&mut self, params: DidCloseTextDocumentParams) -> Result<(), LspError> {
        let uri = params.text_document.uri;
        let was_in_ledger = self.uri_index.key_for(&uri).is_some();
        self.documents.remove(&uri);
        self.uri_index.remove(&uri);
        self.diagnostics.semantic.remove(&uri);

        // Immediately clear any published diagnostics for the closed buffer; if it belongs to the ledger,
        // the subsequent reload will re-analyze the remaining alias owner or on-disk file.
        if self.diagnostics.published.remove(&uri) {
            self.send_diagnostics(uri, Vec::new(), None)?;
        }
        if was_in_ledger {
            self.schedule_reload(true);
        }
        Ok(())
    }

    fn on_did_change_watched_files(&mut self, params: DidChangeWatchedFilesParams) -> Result<(), LspError> {
        if params.changes.is_empty() {
            return Ok(());
        }
        let recovered = self.recover_explicit_config()?;
        if self.workspace.target().is_none() {
            return Ok(());
        }
        if !recovered {
            self.refresh_all_open_uris(None)?;
        }
        self.schedule_reload(recovered);
        Ok(())
    }

    /// Re-probe a failed explicit configuration (e.g. after the configured root/entry is created),
    /// refreshing changed `ConfigError` messages or clearing them and rebuilding URI mappings on recovery.
    fn recover_explicit_config(&mut self) -> Result<bool, LspError> {
        match self.workspace.retry_explicit_config() {
            ExplicitRetryOutcome::Unchanged => Ok(false),
            ExplicitRetryOutcome::ErrorChanged => {
                let open_uris: Vec<Url> = self.documents.keys().cloned().collect();
                for uri in &open_uris {
                    self.publish_for_uri(uri)?;
                }
                Ok(false)
            }
            ExplicitRetryOutcome::Recovered => {
                let mut open_uris: Vec<Url> = self.documents.keys().cloned().collect();
                open_uris.sort_by(|a, b| {
                    let key_a = entry_recovery_priority(a, self.uri_index.seq_for(a));
                    let key_b = entry_recovery_priority(b, self.uri_index.seq_for(b));
                    key_a.cmp(&key_b)
                });
                if self.workspace.target().is_none() {
                    for uri in &open_uris {
                        if self.workspace.ensure_target_for_uri(uri) {
                            break;
                        }
                    }
                }
                for uri in &open_uris {
                    let _ = self.refresh_open_uri_mapping(uri);
                    self.publish_for_uri(uri)?;
                }
                Ok(true)
            }
        }
    }

    /// Re-resolve every open document's canonical mapping so multi-hop symlink edits or atomic
    /// replacements update indirect aliases consistently while keeping `didChange` disk-free.
    fn refresh_all_open_uris(&mut self, skip_publish_for: Option<&Url>) -> Result<(), LspError> {
        let open_uris: Vec<Url> = self.documents.keys().cloned().collect();
        for uri in open_uris {
            if self.refresh_open_uri_mapping(&uri) && skip_publish_for != Some(&uri) {
                self.publish_for_uri(&uri)?;
            }
        }
        Ok(())
    }

    /// Re-resolve one open URI's canonical ledger key and dialect after save or filesystem change.
    /// Clears stale semantic diagnostics and returns `true` when the canonical mapping changed.
    fn refresh_open_uri_mapping(&mut self, uri: &Url) -> bool {
        let new_key = self.workspace.relative_key_for_uri(uri);
        let new_dialect = self.workspace.dialect_for_uri(uri);
        if let Some(doc) = self.documents.get_mut(uri) {
            doc.dialect = new_dialect;
        }
        let changed = self.uri_index.update_key(uri, new_key);
        if changed {
            self.diagnostics.semantic.remove(uri);
        }
        changed
    }

    fn on_semantic_tokens_full(&self, req: Request) -> Response {
        self.handle_typed::<SemanticTokensFullRequest, _>(req, |params| {
            let doc = self.documents.get(&params.text_document.uri)?;
            Some(convert::semantic_tokens_full(doc))
        })
    }

    fn on_formatting(&self, req: Request) -> Response {
        self.handle_typed::<Formatting, _>(req, |params| {
            let doc = self.documents.get(&params.text_document.uri)?;
            Some(convert::format_document(doc, self.format_options))
        })
    }

    fn on_range_formatting(&self, req: Request) -> Response {
        self.handle_typed::<RangeFormatting, _>(req, |params| {
            let doc = self.documents.get(&params.text_document.uri)?;
            Some(convert::format_document_range(doc, params.range, self.format_options))
        })
    }

    fn on_completion(&self, req: Request) -> Response {
        self.handle_typed::<Completion, _>(req, |params| {
            let uri = &params.text_document_position.text_document.uri;
            let doc = self.documents.get(uri)?;
            convert::completion(doc, params.text_document_position.position, &self.snapshot.context)
        })
    }

    fn on_hover(&self, req: Request) -> Response {
        self.handle_typed::<HoverRequest, _>(req, |params| {
            let uri = &params.text_document_position_params.text_document.uri;
            let doc = self.documents.get(uri)?;
            self.client_caps
                .hover(doc, params.text_document_position_params.position, &self.snapshot.context)
        })
    }

    fn on_definition(&self, req: Request) -> Response {
        self.handle_typed::<GotoDefinition, _>(req, |params| {
            let uri = &params.text_document_position_params.text_document.uri;
            let doc = self.documents.get(uri)?;
            let def_req = DefinitionRequest {
                doc,
                position: params.text_document_position_params.position,
                context: &self.snapshot.context,
                caps: self.client_caps,
            };
            def_req.resolve(|rel_file, target_line| self.resolve_definition_target(rel_file, target_line))
        })
    }

    /// Resolve a definition location strictly via the last successful snapshot's
    /// `logical_to_canonical` map and analyzed file text so repointed symlinks or failed
    /// reloads never jump to a diverging buffer or newly pointed broken file.
    fn resolve_definition_target(&self, rel_file: &str, target_line: u32) -> DefinitionTarget {
        let Some(canon_key) = self.snapshot.logical_to_canonical.get(rel_file) else {
            return DefinitionTarget::Unavailable;
        };

        if let Some(analyzed) = self.snapshot.analyzed_overlays.get(canon_key) {
            if self.uri_index.key_for(&analyzed.owner_uri) == Some(canon_key.as_str()) {
                if let Some(doc) = self.documents.get(&analyzed.owner_uri) {
                    if texts_equal(&doc.text, &analyzed.text) {
                        return match doc.line_range(target_line) {
                            Some(range) => DefinitionTarget::Resolved(analyzed.owner_uri.clone(), range),
                            None => DefinitionTarget::Unavailable,
                        };
                    }
                }
            }
            return self.find_matching_open_target(canon_key, &analyzed.text, target_line);
        }

        let open_uris = self.uri_index.uris_for_key(canon_key);
        if !open_uris.is_empty() {
            let Some(captured) = self.snapshot.captured_texts.get(canon_key) else {
                return DefinitionTarget::Unavailable;
            };
            return self.find_matching_open_target(canon_key, captured, target_line);
        }

        match self.workspace.resolve_canonical_key_to_uri(canon_key) {
            Some(uri) => DefinitionTarget::Resolved(uri, Range::new(Position::new(target_line, 0), Position::new(target_line, 0))),
            None => DefinitionTarget::Unavailable,
        }
    }

    fn find_matching_open_target(&self, canon_key: &str, expected_text: &Arc<str>, target_line: u32) -> DefinitionTarget {
        if let Some(owner) = self.uri_index.owner_for_key(canon_key) {
            if let Some(doc) = self.documents.get(owner).filter(|doc| texts_equal(&doc.text, expected_text)) {
                return match doc.line_range(target_line) {
                    Some(range) => DefinitionTarget::Resolved(owner.clone(), range),
                    None => DefinitionTarget::Unavailable,
                };
            }
        }
        for open_uri in self.uri_index.uris_for_key(canon_key) {
            if let Some(doc) = self.documents.get(open_uri).filter(|doc| texts_equal(&doc.text, expected_text)) {
                return match doc.line_range(target_line) {
                    Some(range) => DefinitionTarget::Resolved(open_uri.clone(), range),
                    None => DefinitionTarget::Unavailable,
                };
            }
        }
        DefinitionTarget::Unavailable
    }

    fn on_folding_range(&self, req: Request) -> Response {
        self.handle_typed::<FoldingRangeRequest, _>(req, |params| {
            let doc = self.documents.get(&params.text_document.uri)?;
            Some(convert::folding_ranges(doc))
        })
    }

    fn on_document_symbol(&self, req: Request) -> Response {
        let id = req.id.clone();
        let params: DocumentSymbolParams = match serde_json::from_value(req.params) {
            Ok(params) => params,
            Err(err) => return invalid_params(id, err),
        };
        let Some(doc) = self.documents.get(&params.text_document.uri) else {
            return Response::new_ok(id, serde_json::Value::Null);
        };
        let symbols = self.client_caps.document_symbols(doc, &params.text_document.uri);
        match serde_json::to_value(symbols) {
            Ok(value) => Response::new_ok(id, value),
            Err(err) => Response::new_err(id, ErrorCode::InternalError as i32, err.to_string()),
        }
    }

    fn handle_typed<R, F>(&self, req: Request, handler: F) -> Response
    where
        R: LspRequest,
        F: FnOnce(R::Params) -> R::Result,
    {
        let id = req.id.clone();
        let params: R::Params = match serde_json::from_value(req.params) {
            Ok(params) => params,
            Err(err) => return invalid_params(id, err),
        };
        let result = handler(params);
        match serde_json::to_value(result) {
            Ok(value) => Response::new_ok(id, value),
            Err(err) => Response::new_err(id, ErrorCode::InternalError as i32, err.to_string()),
        }
    }

    fn schedule_reload(&mut self, is_immediate: bool) {
        if !self.loader.is_alive || self.is_shutdown_requested {
            return;
        }
        let Some(target) = self.workspace.target().cloned() else {
            return;
        };
        self.loader.generation = self.loader.generation.saturating_add(1);
        let mut overlays = HashMap::with_capacity(self.uri_index.key_to_uris.len());
        for key in self.uri_index.key_to_uris.keys() {
            if let Some(owner_uri) = self.uri_index.owner_for_key(key) {
                if let Some(doc) = self.documents.get(owner_uri) {
                    overlays.insert(
                        key.clone(),
                        OverlayEntry {
                            owner_uri: owner_uri.clone(),
                            version: doc.version,
                            text: Arc::clone(&doc.text),
                        },
                    );
                }
            }
        }
        self.loader.worker.schedule(ReloadJob {
            generation: self.loader.generation,
            target,
            overlays,
            is_immediate,
        });
    }

    fn handle_reload_result(&mut self, result: ReloadResult) -> Result<(), LspError> {
        if self.is_shutdown_requested {
            return Ok(());
        }
        if result.generation < self.loader.generation {
            debug!(
                "discarding stale ledger reload generation={} (latest={})",
                result.generation, self.loader.generation
            );
            return Ok(());
        }
        match result.outcome {
            Ok(snapshot) => self.apply_snapshot(snapshot, result.analyzed_overlays),
            Err(failure) => self.apply_failure(failure, &result.analyzed_overlays),
        }
    }

    fn apply_snapshot(&mut self, snapshot: LedgerSnapshot, analyzed: HashMap<String, OverlayEntry>) -> Result<(), LspError> {
        let LedgerSnapshot {
            context,
            diagnostics,
            captured_texts,
            logical_to_canonical,
        } = snapshot;
        let participating_overlays = analyzed
            .iter()
            .filter(|(key, _)| captured_texts.contains_key(*key))
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect();
        self.snapshot = ActiveSnapshot {
            context,
            analyzed_overlays: participating_overlays,
            captured_texts,
            logical_to_canonical,
        };
        self.replace_semantic_diagnostics(diagnostics, &analyzed)
    }

    fn apply_failure(&mut self, failure: ReloadFailure, analyzed: &HashMap<String, OverlayEntry>) -> Result<(), LspError> {
        // Keep the last valid snapshot (context + analyzed file identity) for completion/hover/definition,
        // while replacing stale semantic diagnostics with fresh failure diagnostics so fixed files clear immediately.
        warn!("background ledger reload failed (retaining last valid context): {}", failure.error);
        self.replace_semantic_diagnostics(failure.diagnostics, analyzed)
    }

    fn replace_semantic_diagnostics(&mut self, by_key: SemanticFileDiagnostics, analyzed: &HashMap<String, OverlayEntry>) -> Result<(), LspError> {
        let mut next_semantic: HashMap<Url, Vec<lsp_types::Diagnostic>> = HashMap::new();
        for (canon_key, mut diags) in by_key {
            adapt_for_client(&mut diags, self.client_caps.has_diagnostic_related_info);
            let canonical_uri = self.workspace.resolve_ledger_file_to_uri(&canon_key);
            let open_uris = self.uri_index.uris_for_key(&canon_key);
            if open_uris.is_empty() {
                if let Some(uri) = canonical_uri {
                    next_semantic.entry(uri).or_default().extend(diags);
                }
                continue;
            }
            let Some(entry) = analyzed.get(&canon_key) else {
                continue;
            };
            for open_uri in open_uris {
                let Some(doc) = self.documents.get(open_uri) else {
                    continue;
                };
                if !buffer_matches_analyzed(open_uri, doc, entry) {
                    continue;
                }
                let mut mapped = diags.clone();
                if let Some(canon_uri) = &canonical_uri {
                    remap_related_uris(&mut mapped, canon_uri, open_uri);
                }
                next_semantic.entry(open_uri.clone()).or_default().extend(mapped);
            }
        }
        for diags in next_semantic.values_mut() {
            dedup_diagnostics(diags);
        }

        let mut affected: HashSet<Url> = self.diagnostics.published.clone();
        affected.extend(self.documents.keys().cloned());
        affected.extend(next_semantic.keys().cloned());

        self.diagnostics.semantic = next_semantic;
        for uri in affected {
            self.publish_for_uri(&uri)?;
        }
        Ok(())
    }

    fn publish_for_uri(&mut self, uri: &Url) -> Result<(), LspError> {
        let (syntax, version) = match self.documents.get(uri) {
            Some(doc) => (syntax_diagnostics(doc), Some(doc.version)),
            None => (Vec::new(), None),
        };
        let mut extra_semantic = None;
        if self.documents.contains_key(uri) {
            if let Some(reason) = self.workspace.config_error() {
                let mut combined = self.diagnostics.semantic.get(uri).cloned().unwrap_or_default();
                combined.push(lsp_types::Diagnostic {
                    range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                    severity: Some(DiagnosticSeverity::WARNING),
                    code: Some(NumberOrString::String("ConfigError".to_owned())),
                    source: Some(SEMANTIC_SOURCE.to_owned()),
                    message: reason.to_owned(),
                    ..lsp_types::Diagnostic::default()
                });
                extra_semantic = Some(combined);
            }
        }
        let semantic = extra_semantic.as_deref().or_else(|| self.diagnostics.semantic.get(uri).map(Vec::as_slice));
        let merged = merge_and_dedup(syntax, semantic);

        if merged.is_empty() {
            if self.diagnostics.published.remove(uri) || self.documents.contains_key(uri) {
                self.send_diagnostics(uri.clone(), merged, version)?;
            }
        } else {
            self.diagnostics.published.insert(uri.clone());
            self.send_diagnostics(uri.clone(), merged, version)?;
        }
        Ok(())
    }

    fn send_show_message(&self, typ: MessageType, message: String) -> Result<(), LspError> {
        let notif = Notification::new(ShowMessage::METHOD.to_owned(), ShowMessageParams { typ, message });
        self.send_message(Message::Notification(notif))
    }

    fn send_diagnostics(&self, uri: Url, diagnostics: Vec<lsp_types::Diagnostic>, version: Option<i32>) -> Result<(), LspError> {
        let params = PublishDiagnosticsParams { uri, diagnostics, version };
        let notif = Notification::new(PublishDiagnostics::METHOD.to_owned(), params);
        self.send_message(Message::Notification(notif))
    }

    fn send_message(&self, msg: Message) -> Result<(), LspError> {
        send_on(&self.connection, msg)
    }
}

/// Wait for the LSP `initialize` request, rejecting pre-initialization requests per LSP 3.17
/// and returning `Ok(None)` if a bare `exit` notification arrives before initialization.
fn wait_for_initialize(connection: &Connection) -> Result<Option<(Option<RequestId>, ClientInitParams)>, LspError> {
    loop {
        let Ok(msg) = connection.receiver.recv() else {
            return Ok(Some((None, ClientInitParams::default())));
        };
        match msg {
            Message::Request(req) if req.method == Initialize::METHOD => {
                let params: ClientInitParams = serde_json::from_value(req.params).unwrap_or_default();
                return Ok(Some((Some(req.id), params)));
            }
            Message::Request(req) => {
                let resp = Response::new_err(req.id, ErrorCode::ServerNotInitialized as i32, "server not initialized".to_owned());
                send_on(connection, Message::Response(resp))?;
            }
            Message::Notification(notif) if notif.method == Exit::METHOD => {
                return Ok(None);
            }
            Message::Notification(_) | Message::Response(_) => {}
        }
    }
}

fn texts_equal(a: &Arc<str>, b: &Arc<str>) -> bool {
    Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref()
}

/// Deterministic ordering when choosing an entry among already-open buffers after `--root` recovery:
/// prefer `main.{zhang,bean,beancount,bc}` (shallower paths first), then earliest open sequence.
fn entry_recovery_priority(uri: &Url, seq: u64) -> (u8, usize, u64, &str) {
    let path = uri_to_path(uri);
    let main_rank = match path.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
        Some("main.zhang") => 0,
        Some("main.bean") => 1,
        Some("main.beancount") => 2,
        Some("main.bc") => 3,
        _ => 4,
    };
    let depth = path.as_ref().map_or(usize::MAX, |p| p.components().count());
    (main_rank, depth, seq, uri.as_str())
}

fn buffer_matches_analyzed(open_uri: &Url, doc: &OpenDocument, analyzed: &OverlayEntry) -> bool {
    let same_text = texts_equal(&doc.text, &analyzed.text);
    if open_uri == &analyzed.owner_uri {
        doc.version == analyzed.version && same_text
    } else {
        same_text
    }
}

fn send_on(connection: &Connection, msg: Message) -> Result<(), LspError> {
    connection
        .sender
        .send(msg)
        .map_err(|err| LspError::Io(std::io::Error::new(std::io::ErrorKind::BrokenPipe, err.to_string())))
}

fn invalid_params(id: RequestId, err: serde_json::Error) -> Response {
    Response::new_err(id, ErrorCode::InvalidParams as i32, format!("invalid params: {err}"))
}
