//! In-memory unsaved buffer overlay [`DataSource`] and bounded debounced background ledger loader.
//!
//! File reads, directory listings, overlay lookups, and post-load diagnostic span resolution all
//! share [`LedgerTarget`]'s canonical root-bounded identity checks: symlinks escaping the ledger
//! root are never read or enumerated, while root-internal symlink aliases and case-insensitive
//! spellings hit the same in-memory overlay buffer.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::TryFrom;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use beancount::Beancount;
use crossbeam_channel::{Receiver, Sender};
use log::{debug, warn};
use lsp_types::{Diagnostic, DiagnosticSeverity, Position, Range};
use thiserror::Error;
use url::Url;
use zhang_ast::{Directive, SpanInfo, Spanned};
use zhang_core::clock::Clock;
use zhang_core::data_source::{DataSource, LedgerFiles, LoadResult, SourceEntry};
use zhang_core::data_type::text::ZhangDataType;
use zhang_core::data_type::{DataType, Dialect as CoreDialect};
use zhang_core::error::{storage_error, Access, IoErrorIntoZhangError};
use zhang_core::ledger::Ledger;
use zhang_core::plugin_policy::PluginPolicy;
use zhang_core::{ZhangError, ZhangResult};
use zhang_lsp::LedgerContext;
use zhang_server::analysis::load_options;
use zhang_server::editor_context::EditorContextEntity;
use zhang_server::error::ServerError;

use crate::lsp::diagnostics::{syntax_diagnostics_for_text, SemanticCollector, SemanticFileDiagnostics, SEMANTIC_SOURCE};
use crate::lsp::document::{normalize_bare_cr, LspLineMap};
use crate::lsp::workspace::{core_to_syntax_dialect, LedgerTarget};
use crate::lsp::LspError;

/// Default debounce window for background ledger reloads (150–300 ms target).
pub(crate) const RELOAD_DEBOUNCE: Duration = Duration::from_millis(200);

/// Maximum time to wait for the background loader thread during server shutdown before detaching.
const WORKER_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);

/// Structured errors raised during background ledger loading.
#[derive(Debug, Error)]
pub(crate) enum LoadError {
    #[error("failed to load ledger: {0}")]
    Ledger(#[from] ZhangError),

    #[error("failed to extract editor context: {0}")]
    EditorContext(#[from] ServerError),
}

/// Structured failure outcome returned from a background reload, preserving any
/// parse/UTF-8 diagnostics discovered on unopened or included files.
#[derive(Debug)]
pub(crate) struct ReloadFailure {
    pub(crate) error: LoadError,
    pub(crate) diagnostics: SemanticFileDiagnostics,
}

/// Read-only [`DataSource`] overlaying shared immutable LSP document buffers over the local filesystem.
///
/// Every path is canonicalized and verified to stay strictly within `target.root`.
/// Captured file texts from the load are retained in `captured` so diagnostic mapping
/// reuses the exact same-generation content without re-reading disk.
pub(crate) struct OverlayDataSource {
    target: LedgerTarget,
    data_type: Box<dyn DataType<Carrier = String> + Send + Sync>,
    overlays: HashMap<String, Arc<str>>,
    captured: Mutex<HashMap<String, Arc<str>>>,
    logical_keys: Mutex<HashMap<String, String>>,
}

impl OverlayDataSource {
    pub(crate) fn new(target: LedgerTarget, overlays: HashMap<String, Arc<str>>) -> Self {
        let data_type: Box<dyn DataType<Carrier = String> + Send + Sync> = match target.dialect {
            CoreDialect::Zhang => Box::new(ZhangDataType {}),
            CoreDialect::Beancount => Box::new(Beancount::default()),
        };
        Self {
            target,
            data_type,
            overlays,
            captured: Mutex::new(HashMap::new()),
            logical_keys: Mutex::new(HashMap::new()),
        }
    }

    /// Clone the captured file texts actually read during the load (keyed by canonical relative path).
    pub(crate) fn captured_texts(&self) -> HashMap<String, Arc<str>> {
        self.captured.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Clone the logical-path -> canonical-key map recorded for files actually loaded in this run.
    pub(crate) fn loaded_logical_keys(&self) -> HashMap<String, String> {
        self.logical_keys.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    fn record_text(&self, key: &str, text: Arc<str>) {
        self.captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key.to_owned(), text);
    }

    fn record_logical_key(&self, logical_path: String, canonical_key: String) {
        self.logical_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(logical_path, canonical_key);
    }

    /// List entries of `rel_dir` (relative to `target.root`), skipping symlinks that escape the root
    /// and merging any unsaved overlay files under that directory.
    fn list_dir(&self, rel_dir: &Path) -> ZhangResult<Vec<SourceEntry>> {
        let Some((canon_dir_key, disk_dir)) = self.target.resolve_dir_within_root(rel_dir) else {
            return Ok(Vec::new());
        };
        let mut merged: BTreeMap<String, bool> = BTreeMap::new();
        match std::fs::read_dir(&disk_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.with_path(&disk_dir)?;
                    let entry_path = entry.path();
                    let is_dir = entry_path.is_dir();
                    // Never enumerate symlinks whose canonical target escapes the ledger root.
                    let within = if is_dir {
                        let candidate = rel_dir.join(entry.file_name());
                        self.target.resolve_dir_within_root(&candidate).is_some()
                    } else {
                        self.target.canonical_relative_key(&entry_path).is_some()
                    };
                    if !within {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    merged.insert(name, is_dir);
                }
            }
            Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
            Err(err) => return Err(err).with_path(&disk_dir),
        }

        // Merge unsaved overlay files residing under `canon_dir_key` so wildcard `include` sees them.
        for key in self.overlays.keys() {
            let remainder = if canon_dir_key.is_empty() {
                Some(key.as_str())
            } else {
                key.strip_prefix(&canon_dir_key).and_then(|rest| rest.strip_prefix('/'))
            };
            if let Some(rest) = remainder {
                if let Some((child_dir, _)) = rest.split_once('/') {
                    if !child_dir.is_empty() {
                        merged.entry(child_dir.to_owned()).or_insert(true);
                    }
                } else if !rest.is_empty() {
                    merged.insert(rest.to_owned(), false);
                }
            }
        }

        Ok(merged.into_iter().map(|(name, is_dir)| SourceEntry { name, is_dir }).collect())
    }

    fn read_resolved_bytes(&self, req_path: &str, canon_key: &str, disk_path: &Path) -> ZhangResult<Vec<u8>> {
        if let Some(text) = self.overlays.get(canon_key) {
            self.record_text(canon_key, Arc::clone(text));
            return Ok(text.as_bytes().to_vec());
        }
        let bytes = std::fs::read(disk_path).map_err(|err| storage_error(req_path, Access::Read, err.kind().into(), err))?;
        if let Ok(text) = std::str::from_utf8(&bytes) {
            self.record_text(canon_key, Arc::from(text));
        }
        Ok(bytes)
    }
}

impl DataSource for OverlayDataSource {
    fn export(&self, directive: Directive) -> ZhangResult<Vec<u8>> {
        Ok(self.data_type.export(Spanned::new(directive, SpanInfo::default())).into_bytes())
    }

    fn get(&self, path: String) -> ZhangResult<Vec<u8>> {
        let Some((canon_key, disk_path)) = self.target.resolve_within_root(&path) else {
            return Err(ZhangError::FileNotFound);
        };
        self.read_resolved_bytes(&path, &canon_key, &disk_path)
    }

    fn local_root(&self, entry: &Path) -> Option<PathBuf> {
        Some(entry.to_path_buf())
    }

    fn list(&self, path: String, max_entries: usize) -> ZhangResult<Vec<SourceEntry>> {
        let entries = self.list_dir(Path::new(&path))?;
        if entries.len() > max_entries {
            return Err(ZhangError::TooLarge(format!("directory {path:?} has more than {max_entries} entries")));
        }
        Ok(entries)
    }

    fn load(&self, _entry: String, endpoint: String) -> ZhangResult<LoadResult> {
        let root = self.target.root.clone();
        let mut files = LedgerFiles::new(root, &endpoint);
        let mut seen_canonical: HashSet<String> = HashSet::new();
        while let Some(file) = files.next(|dir| self.list_dir(dir))? {
            let logical_path = file.path();
            let resolved = self.target.resolve_within_root(&logical_path);
            if let Some((key, _)) = &resolved {
                if seen_canonical.contains(key) {
                    continue;
                }
            }
            let content = match &resolved {
                Some((key, disk_path)) => self.read_resolved_bytes(&logical_path, key, disk_path),
                None => Err(ZhangError::FileNotFound),
            };
            let is_loaded = content.is_ok();
            let ledger_content = content.map(normalize_ledger_bytes_bare_cr);
            files.read(file, ledger_content, &*self.data_type)?;
            if is_loaded {
                if let Some((key, _)) = resolved {
                    seen_canonical.insert(key.clone());
                    self.record_logical_key(logical_path, key);
                }
            }
        }
        Ok(files.finish())
    }

    fn save(&self, _ledger: &Ledger, _path: String, _content: &[u8]) -> ZhangResult<()> {
        Err(ZhangError::Unsupported("LSP overlay data source is read-only".to_owned()))
    }
}

/// Normalize bare `\r` to `\n` only on valid UTF-8 ledger text passed into `LedgerFiles::read`,
/// keeping raw binary reads (such as local `.wasm` plugins) via [`DataSource::get`] untouched.
fn normalize_ledger_bytes_bare_cr(bytes: Vec<u8>) -> Vec<u8> {
    if let Ok(text) = std::str::from_utf8(&bytes) {
        if let Cow::Owned(normalized) = normalize_bare_cr(text) {
            return normalized.into_bytes();
        }
    }
    bytes
}

/// Active open buffer snapshot chosen deterministically as the owner of one canonical ledger key.
#[derive(Debug, Clone)]
pub(crate) struct OverlayEntry {
    pub(crate) owner_uri: Url,
    pub(crate) version: i32,
    pub(crate) text: Arc<str>,
}

/// Request queued from the LSP foreground loop to the background loader thread.
pub(crate) struct ReloadJob {
    pub(crate) generation: u64,
    pub(crate) target: LedgerTarget,
    pub(crate) overlays: HashMap<String, OverlayEntry>,
    pub(crate) is_immediate: bool,
}

/// Loaded ledger snapshot returned by the background worker.
pub(crate) struct LedgerSnapshot {
    pub(crate) context: Arc<LedgerContext>,
    pub(crate) diagnostics: SemanticFileDiagnostics,
    pub(crate) captured_texts: HashMap<String, Arc<str>>,
    pub(crate) logical_to_canonical: HashMap<String, String>,
}

/// Result posted back from the background loader thread.
pub(crate) struct ReloadResult {
    pub(crate) generation: u64,
    pub(crate) analyzed_overlays: HashMap<String, OverlayEntry>,
    pub(crate) outcome: Result<LedgerSnapshot, ReloadFailure>,
}

/// Single-slot mailbox keeping only the most recent pending [`ReloadJob`].
struct PendingSlot {
    state: Mutex<PendingState>,
    notify: Condvar,
}

struct PendingState {
    job: Option<ReloadJob>,
    is_closed: bool,
}

impl PendingSlot {
    fn new() -> Self {
        Self {
            state: Mutex::new(PendingState { job: None, is_closed: false }),
            notify: Condvar::new(),
        }
    }

    /// Overwrite any superseded pending job with `job` in O(1) memory.
    fn put(&self, job: ReloadJob) {
        let mut guard = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.is_closed {
            guard.job = Some(job);
            self.notify.notify_one();
        }
    }

    /// Mark closed, discard any unstarted pending job, and wake the worker immediately.
    fn close(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.is_closed = true;
        guard.job = None;
        self.notify.notify_all();
    }

    /// Wait for the next job, coalescing bursts for `debounce` unless an immediate job arrives.
    fn take_debounced(&self, debounce: Duration) -> Option<ReloadJob> {
        let mut guard = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if guard.is_closed {
                return None;
            }
            if guard.job.is_some() {
                break;
            }
            guard = self.notify.wait(guard).unwrap_or_else(|poisoned| poisoned.into_inner());
        }

        let mut latest = guard.job.take()?;
        if latest.is_immediate || debounce.is_zero() {
            return Some(latest);
        }

        let mut deadline = Instant::now() + debounce;
        loop {
            if guard.is_closed {
                return None;
            }
            if let Some(newer) = guard.job.take() {
                let immediate = newer.is_immediate;
                latest = newer;
                if immediate {
                    return Some(latest);
                }
                deadline = Instant::now() + debounce;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Some(latest);
            }
            let (next_guard, timeout) = self.notify.wait_timeout(guard, remaining).unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next_guard;
            if timeout.timed_out() && guard.job.is_none() {
                return (!guard.is_closed).then_some(latest);
            }
        }
    }
}

/// Bounded single-slot result handoff from the background worker to the foreground loop.
struct ResultSlot {
    latest: Mutex<Option<ReloadResult>>,
}

impl ResultSlot {
    fn new() -> Self {
        Self { latest: Mutex::new(None) }
    }

    fn store(&self, result: ReloadResult) {
        *self.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(result);
    }

    fn take(&self) -> Option<ReloadResult> {
        self.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take()
    }
}

/// Background thread runner executing debounced ledger loads.
struct LoaderRunner {
    pending: Arc<PendingSlot>,
    result_slot: Arc<ResultSlot>,
    wakeup_tx: Sender<()>,
    plugin_policy: Arc<PluginPolicy>,
    debounce: Duration,
    #[cfg(test)]
    extra_delay: Duration,
}

impl LoaderRunner {
    fn run(self) {
        while let Some(job) = self.pending.take_debounced(self.debounce) {
            #[cfg(test)]
            if !self.extra_delay.is_zero() {
                std::thread::sleep(self.extra_delay);
            }
            let generation = job.generation;
            let analyzed_overlays = job.overlays.clone();
            let outcome = self.execute(job);
            self.result_slot.store(ReloadResult {
                generation,
                analyzed_overlays,
                outcome,
            });
            // Bounded(1) wakeup: if a notification is already queued, the slot already holds the latest result.
            match self.wakeup_tx.try_send(()) {
                Ok(()) | Err(crossbeam_channel::TrySendError::Full(())) => {}
                Err(crossbeam_channel::TrySendError::Disconnected(())) => break,
            }
        }
    }

    fn execute(&self, job: ReloadJob) -> Result<LedgerSnapshot, ReloadFailure> {
        debug!(
            "reloading ledger generation={} root={} entry={}",
            job.generation,
            job.target.root.display(),
            job.target.entry
        );
        let target = job.target;
        let overlay_texts = job.overlays.into_iter().map(|(key, entry)| (key, entry.text)).collect();
        let source = Arc::new(OverlayDataSource::new(target.clone(), overlay_texts));
        let options = load_options(Arc::clone(&self.plugin_policy));

        let ledger = match Ledger::load_with_options(target.root.clone(), target.entry.clone(), source.clone(), Clock::System, options) {
            Ok(ledger) => ledger,
            Err(err) => {
                let captured = source.captured_texts();
                let diagnostics = failure_diagnostics(&err, &target, &captured);
                return Err(ReloadFailure {
                    error: LoadError::Ledger(err),
                    diagnostics,
                });
            }
        };

        let entity = EditorContextEntity::of(&ledger).map_err(|err| {
            let captured = source.captured_texts();
            let diagnostics = entry_load_error_diagnostics(&target, &captured, &err.to_string());
            ReloadFailure {
                error: LoadError::EditorContext(err),
                diagnostics,
            }
        })?;
        let context = Arc::new(LedgerContext::from(entity));

        let captured_texts = source.captured_texts();
        let logical_to_canonical = source.loaded_logical_keys();
        let diagnostics = SemanticCollector::new(&ledger, &target, &captured_texts).collect();
        if !ledger.errors.is_empty() {
            warn!("ledger load generation={} produced {} semantic error(s)", job.generation, ledger.errors.len());
        }

        Ok(LedgerSnapshot {
            context,
            diagnostics,
            captured_texts,
            logical_to_canonical,
        })
    }
}

/// Derive file diagnostics when `Ledger::load_with_options` fails with a parse or UTF-8 error,
/// ensuring unopened included files still surface actionable diagnostics to the client.
fn failure_diagnostics(err: &ZhangError, target: &LedgerTarget, captured: &HashMap<String, Arc<str>>) -> SemanticFileDiagnostics {
    let mut out = SemanticFileDiagnostics::new();
    match err {
        ZhangError::PestError { path, msg } => {
            let rel_path = resolve_error_path(path, target);
            let mut diags = captured
                .get(&rel_path)
                .map(|text| {
                    let line_map = LspLineMap::new(text);
                    syntax_diagnostics_for_text(text, core_to_syntax_dialect(target.dialect), &line_map)
                })
                .unwrap_or_default();
            if diags.is_empty() {
                diags.push(Diagnostic {
                    range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                    severity: Some(DiagnosticSeverity::ERROR),
                    code: Some(lsp_types::NumberOrString::String("ParseError".to_owned())),
                    source: Some(SEMANTIC_SOURCE.to_owned()),
                    message: msg.clone(),
                    ..Diagnostic::default()
                });
            }
            out.insert(rel_path, diags);
        }
        ZhangError::InvalidUtf8 { path, line } => {
            let rel_path = resolve_error_path(path, target);
            let zero_line = u32::try_from(line.saturating_sub(1)).unwrap_or(0);
            let pos = Position::new(zero_line, 0);
            out.insert(
                rel_path,
                vec![Diagnostic {
                    range: Range::new(pos, pos),
                    severity: Some(DiagnosticSeverity::ERROR),
                    code: Some(lsp_types::NumberOrString::String("InvalidUtf8".to_owned())),
                    source: Some(SEMANTIC_SOURCE.to_owned()),
                    message: err.to_string(),
                    ..Diagnostic::default()
                }],
            );
        }
        _ => {
            let message = format_load_error_message(err);
            return entry_load_error_diagnostics(target, captured, &message);
        }
    }
    out
}

fn format_load_error_message(err: &ZhangError) -> String {
    match err {
        ZhangError::CustomError(msg) => msg.clone(),
        other => other.to_string(),
    }
}

fn entry_load_error_diagnostics(target: &LedgerTarget, captured: &HashMap<String, Arc<str>>, message: &str) -> SemanticFileDiagnostics {
    let entry_key = target.canonical_entry_key();
    let range = locate_load_error_range(captured.get(&entry_key), message);
    let mut out = SemanticFileDiagnostics::new();
    out.insert(
        entry_key,
        vec![Diagnostic {
            range,
            severity: Some(DiagnosticSeverity::ERROR),
            code: Some(lsp_types::NumberOrString::String("LoadError".to_owned())),
            source: Some(SEMANTIC_SOURCE.to_owned()),
            message: message.to_owned(),
            ..Diagnostic::default()
        }],
    );
    out
}

fn locate_load_error_range(entry_text: Option<&Arc<str>>, message: &str) -> Range {
    let Some(text) = entry_text else {
        return Range::new(Position::new(0, 0), Position::new(0, 0));
    };
    let extracted_target = extract_error_target(message);
    let normalized = normalize_bare_cr(text);
    let mut best_fallback: Option<(usize, Range)> = None;

    for (idx, raw_line) in normalized.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim_start_matches('\u{feff}').trim_start();
        if !is_directive_keyword(trimmed, "plugin") && !is_directive_keyword(trimmed, "include") {
            continue;
        }
        let Some(arg) = first_quoted_arg(trimmed).filter(|s| !s.is_empty()) else {
            continue;
        };
        if let Some(target) = extracted_target {
            if arg == target {
                return line_full_range(idx, line);
            }
        } else if message_mentions_exact_path(message, arg) {
            let is_longer = best_fallback.as_ref().is_none_or(|(len, _)| arg.len() > *len);
            if is_longer {
                best_fallback = Some((arg.len(), line_full_range(idx, line)));
            }
        }
    }
    best_fallback.map_or_else(|| Range::new(Position::new(0, 0), Position::new(0, 0)), |(_, range)| range)
}

/// Extract the exact failing module/include target from structured `zhang-core` error messages
/// so spaces or shared suffixes (e.g. `"x.lua"` vs `"my x.lua"` or `"sub/x.lua"`) match verbatim.
fn extract_error_target(message: &str) -> Option<&str> {
    if let Some(rest) = message.strip_prefix("plugin module not found: ") {
        return Some(rest.trim()).filter(|s| !s.is_empty());
    }
    if let Some(rest) = message.strip_prefix("plugin module ") {
        return rest.split(" is ").next().filter(|s| !s.is_empty());
    }
    if let Some(rest) = message.strip_prefix("plugin script ") {
        return split_before_any(rest, &[" cannot be loaded:", " is "]);
    }
    if let Some(rest) = message.strip_prefix("plugin ") {
        return split_before_any(rest, &[" cannot be loaded:", " declares ", " failed ", " timed out", " exceeded"]);
    }
    if let Some(rest) = message.strip_prefix("cannot load plugin ") {
        return rest.split(": ").next().filter(|s| !s.is_empty());
    }
    if let Some(rest) = message.strip_prefix("invalid remote plugin URL ") {
        return rest.split(": ").next().filter(|s| !s.is_empty());
    }
    if let Some(rest) = message.strip_prefix("remote plugin ") {
        if rest.starts_with("host ") || rest.starts_with("redirect hop ") {
            if let Some(inner) = rest.strip_suffix(')').and_then(|s| s.rsplit_once('(')).map(|(_, u)| u) {
                return Some(inner).filter(|s| !s.is_empty());
            }
        }
        return rest.split_whitespace().next().filter(|s| !s.is_empty());
    }
    if let Some(rest) = message.strip_prefix("cannot read ") {
        return rest.split(": ").next().filter(|s| !s.is_empty());
    }
    if let Some(rest) = message.strip_prefix("the storage refused to read ") {
        return Some(rest.trim()).filter(|s| !s.is_empty());
    }
    None
}

fn split_before_any<'a>(text: &'a str, delimiters: &[&str]) -> Option<&'a str> {
    delimiters
        .iter()
        .filter_map(|delim| text.find(delim))
        .min()
        .and_then(|idx| text.get(..idx))
        .filter(|s| !s.is_empty())
}

fn message_mentions_exact_path(message: &str, candidate: &str) -> bool {
    let mut offset = 0;
    while let Some(rel) = message[offset..].find(candidate) {
        let start = offset + rel;
        let end = start + candidate.len();
        let prev = message[..start].chars().next_back();
        let next = message[end..].chars().next();
        if is_left_path_boundary(prev) && is_right_path_boundary(next) {
            return true;
        }
        offset = start + candidate.chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn is_left_path_boundary(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\'' | '`' | ',' | ';'),
    }
}

fn is_right_path_boundary(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, ':' | ')' | ']' | '}' | '"' | '\'' | '`' | ',' | ';'),
    }
}

fn is_directive_keyword(trimmed: &str, keyword: &str) -> bool {
    trimmed.strip_prefix(keyword).is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

fn first_quoted_arg(line: &str) -> Option<&str> {
    let start = line.find('"')? + 1;
    let rest = line.get(start..)?;
    let end = rest.find('"')?;
    rest.get(..end)
}

fn line_full_range(line_idx: usize, line: &str) -> Range {
    let line_u32 = u32::try_from(line_idx).unwrap_or(0);
    let end_utf16 = u32::try_from(line.encode_utf16().count()).unwrap_or(0);
    Range::new(Position::new(line_u32, 0), Position::new(line_u32, end_utf16))
}

fn resolve_error_path(raw: &str, target: &LedgerTarget) -> String {
    target
        .resolve_within_root(raw)
        .map(|(canon, _)| canon)
        .or_else(|| target.canonical_relative_key(Path::new(raw)))
        .unwrap_or_else(|| target.canonical_entry_key())
}

/// Single-threaded bounded debounced background loader for `Ledger::load_with_options`.
pub(crate) struct ReloadWorker {
    pending: Arc<PendingSlot>,
    result_slot: Arc<ResultSlot>,
    wakeup_rx: Receiver<()>,
    done_rx: Receiver<()>,
    handle: Option<JoinHandle<()>>,
}

impl ReloadWorker {
    /// Spawn the background loader thread with `plugin_policy` and `debounce` delay.
    pub(crate) fn spawn(plugin_policy: Arc<PluginPolicy>, debounce: Duration) -> std::io::Result<Self> {
        Self::spawn_inner(plugin_policy, debounce, Duration::ZERO)
    }

    #[cfg(test)]
    pub(crate) fn spawn_with_delay(plugin_policy: Arc<PluginPolicy>, debounce: Duration, extra_delay: Duration) -> std::io::Result<Self> {
        Self::spawn_inner(plugin_policy, debounce, extra_delay)
    }

    #[cfg(test)]
    pub(crate) fn spawn_failing_for_test() -> std::io::Result<Self> {
        let pending = Arc::new(PendingSlot::new());
        let result_slot = Arc::new(ResultSlot::new());
        let (wakeup_tx, wakeup_rx) = crossbeam_channel::bounded::<()>(1);
        let (done_tx, done_rx) = crossbeam_channel::bounded::<()>(1);
        let handle = std::thread::Builder::new().name("zhang-lsp-loader-test-exit".to_owned()).spawn(move || {
            let _done = done_tx;
            drop(wakeup_tx);
        })?;
        Ok(Self {
            pending,
            result_slot,
            wakeup_rx,
            done_rx,
            handle: Some(handle),
        })
    }

    fn spawn_inner(plugin_policy: Arc<PluginPolicy>, debounce: Duration, extra_delay: Duration) -> std::io::Result<Self> {
        let pending = Arc::new(PendingSlot::new());
        let result_slot = Arc::new(ResultSlot::new());
        let (wakeup_tx, wakeup_rx) = crossbeam_channel::bounded::<()>(1);
        let (done_tx, done_rx) = crossbeam_channel::bounded::<()>(1);

        let runner = LoaderRunner {
            pending: Arc::clone(&pending),
            result_slot: Arc::clone(&result_slot),
            wakeup_tx,
            plugin_policy,
            debounce,
            #[cfg(test)]
            extra_delay,
        };
        #[cfg(not(test))]
        let _ = extra_delay;

        let handle = std::thread::Builder::new().name("zhang-lsp-loader".to_owned()).spawn(move || {
            let _done = done_tx;
            runner.run();
        })?;
        Ok(Self {
            pending,
            result_slot,
            wakeup_rx,
            done_rx,
            handle: Some(handle),
        })
    }

    /// Enqueue a reload job, replacing any unstarted older job in the single pending slot.
    pub(crate) fn schedule(&self, job: ReloadJob) {
        self.pending.put(job);
    }

    /// Bounded wakeup channel indicating that [`Self::take_result`] has a fresh result (or disconnected on worker exit).
    pub(crate) fn wakeup_receiver(&self) -> &Receiver<()> {
        &self.wakeup_rx
    }

    /// Take the latest completed reload result, if any.
    pub(crate) fn take_result(&self) -> Option<ReloadResult> {
        self.result_slot.take()
    }

    /// Stop accepting new jobs and drop any unstarted pending job without blocking on thread join.
    pub(crate) fn stop_accepting(&self) {
        self.pending.close();
    }

    /// Join the worker thread with a bounded shutdown timeout, detaching cleanly if a runaway plugin
    /// blocks exit while still propagating panics when the thread finishes in time.
    pub(crate) fn join(&mut self) -> Result<(), LspError> {
        self.join_with_timeout(WORKER_SHUTDOWN_TIMEOUT)
    }

    fn join_with_timeout(&mut self, timeout: Duration) -> Result<(), LspError> {
        self.pending.close();
        let Some(handle) = self.handle.take() else {
            return Ok(());
        };
        match self.done_rx.recv_timeout(timeout) {
            Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => handle
                .join()
                .map_err(|_| LspError::LoaderDisconnected("background loader thread panicked".to_owned())),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                warn!("background loader did not finish within {:?}; detaching for immediate exit", timeout);
                drop(handle);
                Ok(())
            }
        }
    }

    /// Number of queued pending jobs (`0` or `1` — guaranteed bounded).
    #[cfg(test)]
    pub(crate) fn pending_count(&self) -> usize {
        let guard = self.pending.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        usize::from(guard.job.is_some())
    }
}

impl Drop for ReloadWorker {
    fn drop(&mut self) {
        let _ = self.join_with_timeout(WORKER_SHUTDOWN_TIMEOUT);
    }
}
