//! In-memory unsaved buffer overlay [`DataSource`] and debounced background ledger loader.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use beancount::Beancount;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use log::{debug, warn};
use zhang_ast::{Directive, SpanInfo, Spanned};
use zhang_core::clock::Clock;
use zhang_core::data_source::{normalize_relative, slashed, DataSource, LedgerFiles, LoadResult, SourceEntry};
use zhang_core::data_type::text::ZhangDataType;
use zhang_core::data_type::{DataType, Dialect as CoreDialect};
use zhang_core::error::{storage_error, Access, IoErrorIntoZhangError};
use zhang_core::ledger::Ledger;
use zhang_core::plugin_policy::PluginPolicy;
use zhang_core::{ZhangError, ZhangResult};
use zhang_lsp::LedgerContext;
use zhang_server::analysis::load_options;
use zhang_server::editor_context::EditorContextEntity;

use crate::lsp::diagnostics::{collect_semantic_diagnostics, SemanticFileDiagnostics};

/// Default debounce window for background ledger reloads (150–300 ms target).
pub(crate) const RELOAD_DEBOUNCE: Duration = Duration::from_millis(200);

/// Read-only [`DataSource`] overlaying unsaved LSP document buffers over the local filesystem.
///
/// Unsaved open files are served directly from memory keyed by their ledger-relative
/// `slashed` path; unopened files and wildcard `include` directory listings fall back
/// to the local disk while merging any unsaved overlay files into directory listings.
pub(crate) struct OverlayDataSource {
    root: PathBuf,
    data_type: Box<dyn DataType<Carrier = String> + Send + Sync>,
    overlays: HashMap<String, Vec<u8>>,
}

impl OverlayDataSource {
    pub(crate) fn new(root: PathBuf, dialect: CoreDialect, overlays: HashMap<String, Vec<u8>>) -> Self {
        let data_type: Box<dyn DataType<Carrier = String> + Send + Sync> = match dialect {
            CoreDialect::Zhang => Box::new(ZhangDataType {}),
            CoreDialect::Beancount => Box::new(Beancount::default()),
        };
        Self { root, data_type, overlays }
    }

    fn resolve_within_root(&self, path: &str) -> Option<(String, PathBuf)> {
        let normalized = normalize_relative(Path::new(path))?;
        let key = slashed(&normalized);
        let disk = self.root.join(&normalized);
        Some((key, disk))
    }

    /// List entries of `rel_dir` (relative to `root`), merging disk entries with overlay paths.
    fn list_dir(&self, root: &Path, rel_dir: &Path) -> ZhangResult<Vec<SourceEntry>> {
        let mut merged: BTreeMap<String, bool> = BTreeMap::new();
        let disk_dir = root.join(rel_dir);
        match std::fs::read_dir(&disk_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.with_path(&disk_dir)?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let is_dir = entry.path().is_dir();
                    merged.insert(name, is_dir);
                }
            }
            Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
            Err(err) => return Err(err).with_path(&disk_dir),
        }

        // Merge any unsaved overlay files residing under `rel_dir` so wildcard `include` sees them.
        let dir_prefix = slashed(rel_dir);
        for key in self.overlays.keys() {
            let remainder = if dir_prefix.is_empty() {
                Some(key.as_str())
            } else {
                key.strip_prefix(&dir_prefix).and_then(|rest| rest.strip_prefix('/'))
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
}

impl DataSource for OverlayDataSource {
    fn export(&self, directive: Directive) -> ZhangResult<Vec<u8>> {
        Ok(self.data_type.export(Spanned::new(directive, SpanInfo::default())).into_bytes())
    }

    fn get(&self, path: String) -> ZhangResult<Vec<u8>> {
        let Some((key, disk_path)) = self.resolve_within_root(&path) else {
            return Err(ZhangError::FileNotFound);
        };
        if let Some(bytes) = self.overlays.get(&key) {
            return Ok(bytes.clone());
        }
        std::fs::read(&disk_path).map_err(|err| storage_error(&path, Access::Read, err.kind().into(), err))
    }

    fn local_root(&self, entry: &Path) -> Option<PathBuf> {
        Some(entry.to_path_buf())
    }

    fn list(&self, path: String, max_entries: usize) -> ZhangResult<Vec<SourceEntry>> {
        let rel = normalize_relative(Path::new(&path)).ok_or(ZhangError::FileNotFound)?;
        let entries = self.list_dir(&self.root, &rel)?;
        if entries.len() > max_entries {
            return Err(ZhangError::TooLarge(format!("directory {path:?} has more than {max_entries} entries")));
        }
        Ok(entries)
    }

    fn load(&self, entry: String, endpoint: String) -> ZhangResult<LoadResult> {
        let root = PathBuf::from(entry);
        let mut files = LedgerFiles::new(root.clone(), &endpoint);
        while let Some(file) = files.next(|dir| self.list_dir(&root, dir))? {
            let content = self.get(file.path());
            files.read(file, content, &*self.data_type)?;
        }
        Ok(files.finish())
    }

    fn save(&self, _ledger: &Ledger, _path: String, _content: &[u8]) -> ZhangResult<()> {
        Err(ZhangError::Unsupported("LSP overlay data source is read-only".to_owned()))
    }
}

/// Request queued from the LSP foreground loop to the background loader thread.
pub(crate) struct ReloadJob {
    pub(crate) generation: u64,
    pub(crate) root: PathBuf,
    pub(crate) entry: String,
    pub(crate) dialect: CoreDialect,
    pub(crate) overlays: HashMap<String, Vec<u8>>,
    pub(crate) immediate: bool,
}

/// Loaded ledger snapshot returned by the background worker.
pub(crate) struct LedgerSnapshot {
    pub(crate) context: Arc<LedgerContext>,
    pub(crate) diagnostics: SemanticFileDiagnostics,
    pub(crate) visited_files: HashSet<String>,
}

/// Result posted back from the background loader thread.
pub(crate) struct ReloadResult {
    pub(crate) generation: u64,
    pub(crate) outcome: Result<LedgerSnapshot, String>,
}

/// Single-threaded debounced background loader for `Ledger::load_with_options`.
pub(crate) struct ReloadWorker {
    job_tx: Option<Sender<ReloadJob>>,
    result_rx: Receiver<ReloadResult>,
    handle: Option<JoinHandle<()>>,
}

impl ReloadWorker {
    /// Spawn the background loader thread with `plugin_policy` and `debounce` delay.
    pub(crate) fn spawn(plugin_policy: Arc<PluginPolicy>, debounce: Duration) -> std::io::Result<Self> {
        let (job_tx, job_rx) = crossbeam_channel::unbounded::<ReloadJob>();
        let (result_tx, result_rx) = crossbeam_channel::unbounded::<ReloadResult>();
        let handle = std::thread::Builder::new()
            .name("zhang-lsp-loader".to_owned())
            .spawn(move || worker_loop(job_rx, result_tx, plugin_policy, debounce))?;
        Ok(Self {
            job_tx: Some(job_tx),
            result_rx,
            handle: Some(handle),
        })
    }

    /// Enqueue a new reload job. Newer jobs supersede older pending jobs during debounce.
    pub(crate) fn schedule(&self, job: ReloadJob) {
        if let Some(tx) = &self.job_tx {
            let _ = tx.send(job);
        }
    }

    /// Channel receiving completed background reload results.
    pub(crate) fn receiver(&self) -> &Receiver<ReloadResult> {
        &self.result_rx
    }

    /// Stop the worker thread and wait for it to finish cleanly.
    pub(crate) fn shutdown(mut self) {
        drop(self.job_tx.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ReloadWorker {
    fn drop(&mut self) {
        drop(self.job_tx.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn worker_loop(job_rx: Receiver<ReloadJob>, result_tx: Sender<ReloadResult>, plugin_policy: Arc<PluginPolicy>, debounce: Duration) {
    while let Ok(mut pending) = job_rx.recv() {
        // Coalesce bursts of edits within the debounce window unless an immediate reload was requested.
        if !pending.immediate && !debounce.is_zero() {
            let mut deadline = Instant::now() + debounce;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match job_rx.recv_timeout(remaining) {
                    Ok(newer) => {
                        let immediate = newer.immediate;
                        pending = newer;
                        if immediate {
                            break;
                        }
                        deadline = Instant::now() + debounce;
                    }
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
        // Drain any already-queued newer jobs before starting the load.
        while let Ok(newer) = job_rx.try_recv() {
            pending = newer;
        }

        let generation = pending.generation;
        let outcome = execute_load(pending, &plugin_policy);
        if result_tx.send(ReloadResult { generation, outcome }).is_err() {
            break;
        }
    }
}

fn execute_load(job: ReloadJob, plugin_policy: &Arc<PluginPolicy>) -> Result<LedgerSnapshot, String> {
    debug!("reloading ledger generation={} root={} entry={}", job.generation, job.root.display(), job.entry);
    let overlays_for_diags = job.overlays.clone();
    let root = job.root.clone();
    let entry = job.entry.clone();
    let source = Arc::new(OverlayDataSource::new(root.clone(), job.dialect, job.overlays));
    let options = load_options(plugin_policy.clone());

    let ledger = Ledger::load_with_options(root.clone(), entry.clone(), source, Clock::System, options).map_err(|err| format!("ledger load failed: {err}"))?;
    let entity = EditorContextEntity::of(&ledger).map_err(|err| format!("editor context failed: {err}"))?;
    let context = Arc::new(LedgerContext::from(entity));

    let diagnostics = collect_semantic_diagnostics(&ledger, &root, &entry, &overlays_for_diags);
    let visited_files = ledger
        .visited_files
        .iter()
        .filter_map(|path| ledger.path_in_ledger(path))
        .map(|rel| slashed(&rel))
        .collect();

    if !ledger.errors.is_empty() {
        warn!("ledger load generation={} produced {} semantic error(s)", job.generation, ledger.errors.len());
    }

    Ok(LedgerSnapshot {
        context,
        diagnostics,
        visited_files,
    })
}
