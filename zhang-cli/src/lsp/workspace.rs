//! Ledger root/entry discovery, dialect selection, and canonical root-bounded file identity.

use std::path::{Path, PathBuf};

use log::warn;
use url::Url;
use zhang_core::data_source::{normalize_relative, path_in_ledger, slashed};
use zhang_core::data_type::Dialect as CoreDialect;
use zhang_syntax::Dialect as SyntaxDialect;

/// Candidate main entry file names probed in priority order.
const MAIN_CANDIDATES: [&str; 4] = ["main.zhang", "main.bean", "main.beancount", "main.bc"];

/// Maximum parent directories traversed upward when searching for a main entry file.
const MAX_UPWARD_DEPTH: usize = 16;

/// Resolved ledger target: canonical directory root, logical relative entry path, and dialect.
///
/// `entry` preserves the logical ledger-relative path so dialect selection and relative `include`
/// base directories stay identical across auto-discovery, `--entry`, and `entryFile` even when
/// `entry` is a symlink inside `root`. Canonical file identity is resolved via [`Self::resolve_within_root`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LedgerTarget {
    pub(crate) root: PathBuf,
    pub(crate) entry: String,
    pub(crate) dialect: CoreDialect,
}

impl LedgerTarget {
    /// Construct a new target, normalizing `root` to its canonical on-disk spelling.
    pub(crate) fn new(root: PathBuf, entry: String, dialect: CoreDialect) -> Self {
        let canonical = canonicalize_best_effort(&root);
        Self {
            root: canonical,
            entry,
            dialect,
        }
    }

    /// Canonical ledger-relative `slashed` key of the main entry file.
    pub(crate) fn canonical_entry_key(&self) -> String {
        self.resolve_within_root(&self.entry)
            .map(|(canon, _)| canon)
            .unwrap_or_else(|| self.entry.clone())
    }

    /// Syntax dialect matching the main ledger file.
    pub(crate) fn syntax_dialect(&self) -> SyntaxDialect {
        core_to_syntax_dialect(self.dialect)
    }

    /// Map a local disk path to its canonical ledger-relative `slashed` identity key
    /// if and only if its canonical target resides strictly within `self.root`.
    ///
    /// Symlinks pointing inside `self.root` collapse to the same canonical key as their target,
    /// case-insensitive aliases collapse to the on-disk canonical spelling, and symlinks
    /// pointing outside `self.root` are rejected (`None`).
    pub(crate) fn canonical_relative_key(&self, disk_path: &Path) -> Option<String> {
        let canonical = canonicalize_best_effort(disk_path);
        let rel = path_in_ledger(&self.root, &canonical)?;
        if rel.as_os_str().is_empty() {
            return None;
        }
        Some(slashed(&rel))
    }

    /// Resolve a ledger-relative path (`slashed` or OS-separated) into `(canonical_key, canonical_disk_path)`.
    ///
    /// Rejects absolute paths, `..` traversal, empty paths, and symlinks escaping `self.root`.
    pub(crate) fn resolve_within_root(&self, ledger_relative: &str) -> Option<(String, PathBuf)> {
        let normalized = normalize_relative(Path::new(ledger_relative))?;
        if normalized.as_os_str().is_empty() {
            return None;
        }
        let joined = self.root.join(&normalized);
        let canonical = canonicalize_best_effort(&joined);
        let rel = path_in_ledger(&self.root, &canonical)?;
        if rel.as_os_str().is_empty() {
            return None;
        }
        Some((slashed(&rel), canonical))
    }

    /// Resolve a ledger-relative directory path (empty for root) into a canonical directory strictly within `self.root`.
    pub(crate) fn resolve_dir_within_root(&self, rel_dir: &Path) -> Option<(String, PathBuf)> {
        let normalized = normalize_relative(rel_dir)?;
        let joined = self.root.join(&normalized);
        let canonical = canonicalize_best_effort(&joined);
        let rel = path_in_ledger(&self.root, &canonical)?;
        Some((slashed(&rel), canonical))
    }

    /// Resolve a ledger-relative path back to a `file://` URI strictly within `self.root`.
    pub(crate) fn resolve_file_to_uri(&self, ledger_relative: &str) -> Option<Url> {
        let (_, canonical) = self.resolve_within_root(ledger_relative)?;
        path_to_uri(&canonical)
    }
}

/// Resolution state of the workspace's ledger target.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WorkspaceState {
    /// No explicit `--root`/`--entry`/`entryFile` configured; open files may trigger discovery.
    Unconfigured,
    /// Explicit `--root` was provided without `--entry` and no `main.*` exists yet in that root.
    /// Subsequent `didOpen` may only bind a ledger file strictly inside this root.
    ExplicitRootOnly(PathBuf),
    /// Explicit `--root`, `--entry`, or `initializationOptions.entryFile` configuration failed;
    /// never silently switch to another directory on `didOpen`.
    ExplicitFailed(String),
    /// Active ledger target.
    Configured(LedgerTarget),
}

/// Outcome of re-probing an explicit configuration after filesystem or document events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExplicitRetryOutcome {
    /// Not in `ExplicitFailed`, or still failing with the exact same error message.
    Unchanged,
    /// Still in `ExplicitFailed`, but the error message changed and open diagnostics should refresh.
    ErrorChanged,
    /// Transitioned out of `ExplicitFailed` into a valid workspace state.
    Recovered,
}

/// Workspace configuration and ledger target discovery state.
#[derive(Debug, Clone)]
pub(crate) struct Workspace {
    cli_root: Option<PathBuf>,
    cli_entry: Option<String>,
    init_entry_file: Option<String>,
    workspace_roots: Vec<PathBuf>,
    state: WorkspaceState,
}

impl Workspace {
    /// Create workspace state from CLI `--root` / `--entry` flags.
    pub(crate) fn new(cli_root: Option<PathBuf>, cli_entry: Option<String>) -> Self {
        Self {
            cli_root,
            cli_entry,
            init_entry_file: None,
            workspace_roots: Vec::new(),
            state: WorkspaceState::Unconfigured,
        }
    }

    /// Apply LSP `initialize` workspace roots and optional `initializationOptions.entryFile`.
    pub(crate) fn configure(&mut self, workspace_roots: Vec<PathBuf>, init_entry_file: Option<String>) {
        self.workspace_roots = workspace_roots.into_iter().map(|p| canonicalize_best_effort(&p)).collect();
        self.init_entry_file = init_entry_file;
        self.state = self.discover_initial_state(self.init_entry_file.clone());
        if let WorkspaceState::ExplicitFailed(reason) = &self.state {
            warn!("explicit ledger configuration rejected: {reason}");
        }
    }

    /// Re-probe explicit `--root` / `--entry` / `initializationOptions.entryFile` configuration
    /// when currently in `ExplicitFailed` (e.g. a configured file or directory was just created).
    pub(crate) fn retry_explicit_config(&mut self) -> ExplicitRetryOutcome {
        let WorkspaceState::ExplicitFailed(prev_reason) = &self.state else {
            return ExplicitRetryOutcome::Unchanged;
        };
        let next = self.discover_initial_state(self.init_entry_file.clone());
        match &next {
            WorkspaceState::ExplicitFailed(next_reason) if next_reason == prev_reason => ExplicitRetryOutcome::Unchanged,
            WorkspaceState::ExplicitFailed(next_reason) => {
                warn!("explicit ledger configuration still rejected: {next_reason}");
                self.state = next;
                ExplicitRetryOutcome::ErrorChanged
            }
            _ => {
                self.state = next;
                ExplicitRetryOutcome::Recovered
            }
        }
    }

    /// Active ledger target, if discovered.
    pub(crate) fn target(&self) -> Option<&LedgerTarget> {
        match &self.state {
            WorkspaceState::Configured(target) => Some(target),
            _ => None,
        }
    }

    /// Explicit configuration failure message, if `--root`/`--entry`/`entryFile` was invalid.
    pub(crate) fn config_error(&self) -> Option<&str> {
        match &self.state {
            WorkspaceState::ExplicitFailed(msg) => Some(msg.as_str()),
            _ => None,
        }
    }

    /// Discover a ledger target when a document is opened and no target is configured yet.
    ///
    /// Returns `true` if a new ledger target was established.
    /// Does nothing when explicit configuration failed, and restricts discovery to the
    /// explicit root when `--root` was given without an existing `main.*`.
    pub(crate) fn ensure_target_for_uri(&mut self, uri: &Url) -> bool {
        let explicit_root = match &self.state {
            WorkspaceState::Configured(_) | WorkspaceState::ExplicitFailed(_) => return false,
            WorkspaceState::ExplicitRootOnly(root) => Some(root.clone()),
            WorkspaceState::Unconfigured => None,
        };

        let Some(path) = uri_to_path(uri) else {
            return false;
        };
        let logical_abs = canonicalize_parent_keep_leaf(&path);
        let canonical = canonicalize_best_effort(&path);

        if let Some(root) = explicit_root {
            let Some(logical_rel) = logical_relative_to_root(&root, &root, &path) else {
                return false;
            };
            if path_in_ledger(&root, &canonical).filter(|p| !p.as_os_str().is_empty()).is_none() {
                return false;
            }
            let entry = slashed(&logical_rel);
            let Ok(dialect) = CoreDialect::of(&entry) else {
                warn!("ignoring opened file with unrecognized ledger extension: {entry}");
                return false;
            };
            self.state = WorkspaceState::Configured(LedgerTarget::new(root, entry, dialect));
            return true;
        }

        let Some(logical_parent) = logical_abs.parent() else {
            return false;
        };

        // 1. Walk upward from the opened file's directory looking for a `main.*` file.
        if let Some((dir, main_name, dialect)) = find_main_upward(logical_parent, &self.workspace_roots) {
            self.state = WorkspaceState::Configured(LedgerTarget::new(dir, main_name, dialect));
            return true;
        }

        // 2. Fall back to treating the single opened file as an independent ledger root.
        let (root_dir, entry_name) = if path_in_ledger(logical_parent, &canonical).is_some() {
            let Some(file_name) = logical_abs.file_name().and_then(|n| n.to_str()) else {
                return false;
            };
            (logical_parent.to_path_buf(), file_name.to_owned())
        } else {
            let (Some(parent), Some(file_name)) = (canonical.parent(), canonical.file_name().and_then(|n| n.to_str())) else {
                return false;
            };
            (parent.to_path_buf(), file_name.to_owned())
        };
        let Ok(dialect) = CoreDialect::of(&entry_name) else {
            warn!("standalone file has unrecognized ledger extension: {entry_name}");
            return false;
        };
        self.state = WorkspaceState::Configured(LedgerTarget::new(root_dir, entry_name, dialect));
        true
    }

    /// Determine the syntax dialect for `uri`.
    ///
    /// Files belonging to the active ledger inherit the main entry file's dialect;
    /// standalone files outside the ledger root follow their own file extension.
    pub(crate) fn dialect_for_uri(&self, uri: &Url) -> SyntaxDialect {
        let Some(path) = uri_to_path(uri) else {
            return SyntaxDialect::Zhang;
        };
        if let Some(target) = self.target() {
            if target.canonical_relative_key(&path).is_some() {
                return target.syntax_dialect();
            }
        }
        CoreDialect::of(&path).map(core_to_syntax_dialect).unwrap_or(SyntaxDialect::Zhang)
    }

    /// Map a `file://` URI to its canonical ledger-relative `slashed` key if it belongs to the active ledger.
    pub(crate) fn relative_key_for_uri(&self, uri: &Url) -> Option<String> {
        let target = self.target()?;
        let path = uri_to_path(uri)?;
        target.canonical_relative_key(&path)
    }

    /// Resolve a ledger-relative path back to a `file://` URI strictly within the active ledger root.
    pub(crate) fn resolve_ledger_file_to_uri(&self, ledger_relative: &str) -> Option<Url> {
        self.target()?.resolve_file_to_uri(ledger_relative)
    }

    /// Resolve a recorded canonical ledger key back to a `file://` URI only if it still
    /// resolves to the exact same canonical key within the active ledger root.
    pub(crate) fn resolve_canonical_key_to_uri(&self, canonical_key: &str) -> Option<Url> {
        let (resolved_key, canonical_path) = self.target()?.resolve_within_root(canonical_key)?;
        if resolved_key != canonical_key {
            return None;
        }
        path_to_uri(&canonical_path)
    }

    fn discover_initial_state(&self, init_entry_file: Option<String>) -> WorkspaceState {
        // Priority 1: CLI --root / --entry
        if self.cli_root.is_some() || self.cli_entry.is_some() {
            return self.resolve_explicit_state(self.cli_root.as_deref(), self.cli_entry.as_deref());
        }

        // Priority 2: initializationOptions.entryFile
        if let Some(entry_file) = init_entry_file.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let base = self.workspace_roots.first().map(PathBuf::as_path);
            return self.resolve_explicit_state(base, Some(entry_file));
        }

        // Priority 3: workspace root containing main.{zhang,bean,beancount,bc}
        for root in &self.workspace_roots {
            if let Some((entry, dialect)) = probe_main_in_dir(root) {
                return WorkspaceState::Configured(LedgerTarget::new(root.clone(), entry, dialect));
            }
        }

        WorkspaceState::Unconfigured
    }

    fn resolve_explicit_state(&self, explicit_root: Option<&Path>, explicit_entry: Option<&str>) -> WorkspaceState {
        match (explicit_root, explicit_entry) {
            (Some(root), Some(entry)) => resolve_explicit_pair(root, entry),
            (Some(root), None) => {
                let canonical_root = canonicalize_best_effort(root);
                if !canonical_root.is_dir() {
                    return WorkspaceState::ExplicitFailed(format!("explicit root `{}` does not exist or is not a directory", root.display()));
                }
                if let Some((entry, dialect)) = probe_main_in_dir(&canonical_root) {
                    WorkspaceState::Configured(LedgerTarget::new(canonical_root, entry, dialect))
                } else {
                    WorkspaceState::ExplicitRootOnly(canonical_root)
                }
            }
            (None, Some(entry)) => {
                let entry_path = Path::new(entry);
                if let Some(ws_root) = self.workspace_roots.first() {
                    if !entry_path.is_absolute() || logical_relative_to_root(ws_root, ws_root, entry_path).is_some() {
                        return resolve_explicit_pair(ws_root, entry);
                    }
                }
                let abs_entry = make_absolute(entry_path);
                let logical_abs = canonicalize_parent_keep_leaf(&abs_entry);
                let Some(logical_root) = logical_abs.parent() else {
                    return WorkspaceState::ExplicitFailed(format!("entry `{entry}` has no parent directory"));
                };
                let Some(file_name) = logical_abs.file_name().and_then(|n| n.to_str()) else {
                    return WorkspaceState::ExplicitFailed(format!("entry `{entry}` has no valid file name"));
                };
                let canonical_target = canonicalize_best_effort(&logical_abs);
                if path_in_ledger(logical_root, &canonical_target).filter(|p| !p.as_os_str().is_empty()).is_none() {
                    return WorkspaceState::ExplicitFailed(format!("entry `{entry}` escapes root `{}`", logical_root.display()));
                }
                let dialect = match CoreDialect::of(file_name) {
                    Ok(dialect) => dialect,
                    Err(err) => return WorkspaceState::ExplicitFailed(err.to_string()),
                };
                if !canonical_target.is_file() {
                    return WorkspaceState::ExplicitFailed(format!("explicit entry `{entry}` does not exist or is not a file"));
                }
                WorkspaceState::Configured(LedgerTarget::new(logical_root.to_path_buf(), file_name.to_owned(), dialect))
            }
            (None, None) => WorkspaceState::Unconfigured,
        }
    }
}

fn resolve_explicit_pair(root: &Path, entry: &str) -> WorkspaceState {
    let canonical_root = canonicalize_best_effort(root);
    if !canonical_root.is_dir() {
        return WorkspaceState::ExplicitFailed(format!("explicit root `{}` does not exist or is not a directory", root.display()));
    }
    let entry_path = Path::new(entry);
    let logical_rel = if entry_path.is_absolute() {
        let Some(rel) = logical_relative_to_root(root, &canonical_root, entry_path) else {
            return WorkspaceState::ExplicitFailed(format!("entry `{entry}` is outside root `{}`", canonical_root.display()));
        };
        rel
    } else {
        let Some(norm) = normalize_relative(entry_path).filter(|p| !p.as_os_str().is_empty()) else {
            return WorkspaceState::ExplicitFailed(format!("entry path escapes root: {entry}"));
        };
        norm
    };

    let logical_abs = canonical_root.join(&logical_rel);
    let canonical_target = canonicalize_best_effort(&logical_abs);
    if path_in_ledger(&canonical_root, &canonical_target)
        .filter(|p| !p.as_os_str().is_empty())
        .is_none()
    {
        return WorkspaceState::ExplicitFailed(format!("entry `{entry}` is outside root `{}`", canonical_root.display()));
    }
    let logical_entry = slashed(&logical_rel);
    let dialect = match CoreDialect::of(&logical_entry) {
        Ok(dialect) => dialect,
        Err(err) => return WorkspaceState::ExplicitFailed(err.to_string()),
    };
    if !canonical_target.is_file() {
        return WorkspaceState::ExplicitFailed(format!(
            "explicit entry `{entry}` does not exist or is not a file under `{}`",
            canonical_root.display()
        ));
    }
    WorkspaceState::Configured(LedgerTarget::new(canonical_root, logical_entry, dialect))
}

/// Strip `raw_root`, `canonical_root`, or any ancestor resolving to `canonical_root` from an
/// absolute path while preserving all logical directory segments inside the ledger root.
fn logical_relative_to_root(raw_root: &Path, canonical_root: &Path, abs_path: &Path) -> Option<PathBuf> {
    let abs_root = make_absolute(raw_root);
    if let Ok(rel) = abs_path.strip_prefix(&abs_root) {
        return normalize_relative(rel).filter(|p| !p.as_os_str().is_empty());
    }
    if let Ok(rel) = abs_path.strip_prefix(canonical_root) {
        return normalize_relative(rel).filter(|p| !p.as_os_str().is_empty());
    }
    let mut ancestor = abs_path.parent();
    while let Some(dir) = ancestor {
        if canonicalize_best_effort(dir) == canonical_root {
            let rel = abs_path.strip_prefix(dir).ok()?;
            return normalize_relative(rel).filter(|p| !p.as_os_str().is_empty());
        }
        ancestor = dir.parent();
    }
    None
}

/// Convert a `zhang_core` dialect into a `zhang_syntax` dialect.
pub(crate) fn core_to_syntax_dialect(dialect: CoreDialect) -> SyntaxDialect {
    match dialect {
        CoreDialect::Zhang => SyntaxDialect::Zhang,
        CoreDialect::Beancount => SyntaxDialect::Beancount,
    }
}

/// Safely decode a `file://` URI into a local filesystem path (handles percent-encoded CJK and spaces).
pub(crate) fn uri_to_path(uri: &Url) -> Option<PathBuf> {
    if uri.scheme() != "file" {
        return None;
    }
    uri.to_file_path().ok()
}

/// Safely encode an absolute local filesystem path into a `file://` URI.
pub(crate) fn path_to_uri(path: &Path) -> Option<Url> {
    Url::from_file_path(path).ok()
}

/// Canonicalize the parent directory of `path` while preserving the leaf file name
/// without dereferencing a symlink at the leaf itself.
fn canonicalize_parent_keep_leaf(path: &Path) -> PathBuf {
    let abs = make_absolute(path);
    match (abs.parent(), abs.file_name()) {
        (Some(parent), Some(leaf)) => canonicalize_best_effort(parent).join(leaf),
        _ => canonicalize_best_effort(&abs),
    }
}

/// Canonicalize `path` when it exists, or canonicalize its deepest existing ancestor
/// and append the remaining normalized path segments (handles unsaved files under symlinked roots).
fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let abs = make_absolute(path);
    if let Ok(canon) = abs.canonicalize() {
        return canon;
    }
    let mut missing = Vec::new();
    let mut current = abs.as_path();
    while let Some(parent) = current.parent() {
        if let Some(name) = current.file_name() {
            missing.push(name.to_os_string());
        }
        if let Ok(mut canon) = parent.canonicalize() {
            for part in missing.into_iter().rev() {
                canon.push(part);
            }
            return canon;
        }
        current = parent;
    }
    abs
}

fn make_absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    }
}

fn probe_main_in_dir(dir: &Path) -> Option<(String, CoreDialect)> {
    for candidate in MAIN_CANDIDATES {
        let candidate_path = dir.join(candidate);
        if candidate_path.is_file() {
            // Ensure a symlinked main.* cannot point outside `dir`.
            let canonical_dir = canonicalize_best_effort(dir);
            let canonical_candidate = canonicalize_best_effort(&candidate_path);
            if path_in_ledger(&canonical_dir, &canonical_candidate).is_none() {
                continue;
            }
            if let Ok(dialect) = CoreDialect::of(candidate) {
                return Some((candidate.to_owned(), dialect));
            }
        }
    }
    None
}

fn find_main_upward(start_dir: &Path, workspace_roots: &[PathBuf]) -> Option<(PathBuf, String, CoreDialect)> {
    let stop_at = workspace_roots
        .iter()
        .find(|root| path_in_ledger(root, start_dir).is_some())
        .map(PathBuf::as_path);

    let mut current = Some(start_dir);
    for _ in 0..MAX_UPWARD_DEPTH {
        let Some(dir) = current else { break };
        if let Some((entry, dialect)) = probe_main_in_dir(dir) {
            return Some((dir.to_path_buf(), entry, dialect));
        }
        if stop_at.is_some_and(|root| root == dir) {
            break;
        }
        current = dir.parent();
    }
    None
}
