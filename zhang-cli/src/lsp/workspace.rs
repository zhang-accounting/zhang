//! Ledger root/entry discovery, dialect selection, and safe `file://` URI path resolution.

use std::path::{Path, PathBuf};

use url::Url;
use zhang_core::data_source::{normalize_relative, path_in_ledger, slashed};
use zhang_core::data_type::Dialect as CoreDialect;
use zhang_server::watch::watch_roots;
use zhang_syntax::Dialect as SyntaxDialect;

/// Candidate main entry file names probed in priority order.
pub(crate) const MAIN_CANDIDATES: [&str; 4] = ["main.zhang", "main.bean", "main.beancount", "main.bc"];

/// Maximum parent directories traversed upward when searching for a main entry file.
const MAX_UPWARD_DEPTH: usize = 16;

/// Resolved ledger target: directory root, relative entry filename, and dialect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LedgerTarget {
    pub(crate) root: PathBuf,
    pub(crate) entry: String,
    pub(crate) dialect: CoreDialect,
    /// Canonical and non-canonical spellings of `root` (handles macOS `/var` -> `/private/var`).
    roots: Vec<PathBuf>,
}

impl LedgerTarget {
    /// Construct a new target, normalizing `root` and precomputing root spellings.
    pub(crate) fn new(root: PathBuf, entry: String, dialect: CoreDialect) -> Self {
        let canonical = canonicalize_best_effort(&root);
        let roots = watch_roots(&canonical);
        Self {
            root: canonical,
            entry,
            dialect,
            roots,
        }
    }

    /// Syntax dialect matching the main ledger file.
    pub(crate) fn syntax_dialect(&self) -> SyntaxDialect {
        core_to_syntax_dialect(self.dialect)
    }

    /// Map a local disk path to a ledger-relative `slashed` path if it resides within `self.root`.
    pub(crate) fn relative_key(&self, disk_path: &Path) -> Option<String> {
        let canonical = canonicalize_best_effort(disk_path);
        for candidate in [&canonical, disk_path] {
            for root in &self.roots {
                if let Some(rel) = path_in_ledger(root, candidate) {
                    if !rel.as_os_str().is_empty() {
                        return Some(slashed(&rel));
                    }
                }
            }
        }
        None
    }

    /// Resolve a ledger-relative path (`slashed`) back to a `file://` URI, rejecting
    /// absolute paths, `..` traversal, and symlinks that escape the ledger root.
    pub(crate) fn resolve_file_to_uri(&self, ledger_relative: &str) -> Option<Url> {
        let normalized = normalize_relative(Path::new(ledger_relative))?;
        if normalized.as_os_str().is_empty() {
            return None;
        }
        let joined = self.root.join(&normalized);
        let canonical = canonicalize_best_effort(&joined);
        // Ensure symlinks cannot escape the ledger root.
        if !self.is_within_root(&canonical) {
            return None;
        }
        path_to_uri(&canonical)
    }

    fn is_within_root(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path_in_ledger(root, path).is_some())
    }
}

/// Workspace configuration and ledger target discovery state.
#[derive(Debug, Clone)]
pub(crate) struct Workspace {
    cli_root: Option<PathBuf>,
    cli_entry: Option<String>,
    workspace_roots: Vec<PathBuf>,
    target: Option<LedgerTarget>,
}

impl Workspace {
    /// Create workspace state from CLI `--root` / `--entry` flags.
    pub(crate) fn new(cli_root: Option<PathBuf>, cli_entry: Option<String>) -> Self {
        Self {
            cli_root,
            cli_entry,
            workspace_roots: Vec::new(),
            target: None,
        }
    }

    /// Apply LSP `initialize` workspace roots and optional `initializationOptions.entryFile`.
    pub(crate) fn configure(&mut self, workspace_roots: Vec<PathBuf>, init_entry_file: Option<String>) {
        self.workspace_roots = workspace_roots.into_iter().map(|p| canonicalize_best_effort(&p)).collect();
        self.target = self.discover_initial_target(init_entry_file);
    }

    /// Active ledger target, if discovered.
    pub(crate) fn target(&self) -> Option<&LedgerTarget> {
        self.target.as_ref()
    }

    /// Discover a ledger target when a document is opened and no target is configured yet.
    ///
    /// Returns `true` if a new ledger target was established.
    pub(crate) fn ensure_target_for_uri(&mut self, uri: &Url) -> bool {
        if self.target.is_some() {
            return false;
        }
        let Some(path) = uri_to_path(uri) else {
            return false;
        };
        let canonical = canonicalize_best_effort(&path);
        let Some(parent) = canonical.parent() else {
            return false;
        };

        // 1. Walk upward from the opened file's directory looking for a `main.*` file.
        if let Some((dir, main_name, dialect)) = find_main_upward(parent, &self.workspace_roots) {
            self.target = Some(LedgerTarget::new(dir, main_name, dialect));
            return true;
        }

        // 2. Fall back to treating the single opened file as an independent ledger root.
        let Some(file_name) = canonical.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let dialect = CoreDialect::of(file_name).unwrap_or(CoreDialect::Zhang);
        self.target = Some(LedgerTarget::new(parent.to_path_buf(), file_name.to_owned(), dialect));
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
        if let Some(target) = &self.target {
            if target.relative_key(&path).is_some() {
                return target.syntax_dialect();
            }
        }
        CoreDialect::of(&path).map(core_to_syntax_dialect).unwrap_or(SyntaxDialect::Zhang)
    }

    /// Map a `file://` URI to its ledger-relative `slashed` path if it belongs to the active ledger.
    pub(crate) fn relative_key_for_uri(&self, uri: &Url) -> Option<String> {
        let target = self.target.as_ref()?;
        let path = uri_to_path(uri)?;
        target.relative_key(&path)
    }

    /// Resolve a ledger-relative path back to a `file://` URI within the active ledger root.
    pub(crate) fn resolve_ledger_file_to_uri(&self, ledger_relative: &str) -> Option<Url> {
        self.target.as_ref()?.resolve_file_to_uri(ledger_relative)
    }

    fn discover_initial_target(&self, init_entry_file: Option<String>) -> Option<LedgerTarget> {
        // Priority 1: CLI --root / --entry
        if self.cli_root.is_some() || self.cli_entry.is_some() {
            return self.resolve_explicit_target(self.cli_root.as_deref(), self.cli_entry.as_deref());
        }

        // Priority 2: initializationOptions.entryFile
        if let Some(entry_file) = init_entry_file.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let base = self.workspace_roots.first().map(PathBuf::as_path);
            if let Some(target) = self.resolve_explicit_target(base, Some(entry_file)) {
                return Some(target);
            }
        }

        // Priority 3: workspace root containing main.{zhang,bean,beancount,bc}
        for root in &self.workspace_roots {
            if let Some((entry, dialect)) = probe_main_in_dir(root) {
                return Some(LedgerTarget::new(root.clone(), entry, dialect));
            }
        }

        None
    }

    fn resolve_explicit_target(&self, explicit_root: Option<&Path>, explicit_entry: Option<&str>) -> Option<LedgerTarget> {
        match (explicit_root, explicit_entry) {
            (Some(root), Some(entry)) => {
                let root_abs = make_absolute(root);
                let entry_path = Path::new(entry);
                let rel_entry = if entry_path.is_absolute() {
                    let canonical_root = canonicalize_best_effort(&root_abs);
                    let canonical_entry = canonicalize_best_effort(entry_path);
                    path_in_ledger(&canonical_root, &canonical_entry).map(|p| slashed(&p))?
                } else {
                    let norm = normalize_relative(entry_path)?;
                    slashed(&norm)
                };
                if rel_entry.is_empty() {
                    return None;
                }
                let dialect = CoreDialect::of(&rel_entry).unwrap_or(CoreDialect::Zhang);
                Some(LedgerTarget::new(root_abs, rel_entry, dialect))
            }
            (Some(root), None) => {
                let root_abs = make_absolute(root);
                let (entry, dialect) = probe_main_in_dir(&root_abs)?;
                Some(LedgerTarget::new(root_abs, entry, dialect))
            }
            (None, Some(entry)) => {
                let entry_path = Path::new(entry);
                let abs_entry = make_absolute(entry_path);
                let parent = abs_entry.parent()?.to_path_buf();
                let file_name = abs_entry.file_name()?.to_str()?.to_owned();
                let dialect = CoreDialect::of(&file_name).unwrap_or(CoreDialect::Zhang);
                Some(LedgerTarget::new(parent, file_name, dialect))
            }
            (None, None) => None,
        }
    }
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

/// Canonicalize `path` when it exists, or canonicalize its deepest existing ancestor
/// and append the remaining path segments (handles unsaved files under symlinked roots).
pub(crate) fn canonicalize_best_effort(path: &Path) -> PathBuf {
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
        if dir.join(candidate).is_file() {
            let dialect = CoreDialect::of(candidate).unwrap_or(CoreDialect::Zhang);
            return Some((candidate.to_owned(), dialect));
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
