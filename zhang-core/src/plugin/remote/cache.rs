//! Content-addressed persistent disk cache for pinned remote HTTPS plugins.
//!
//! Cached modules live under `<cache_root>/remote/<sha256>.<ext>`, a sibling of `zhang-wasmtime-cache/` so
//! wasmtime's background cleanup never touches downloaded plugins.
//!
//! **Integrity.** Every cache hit re-hashes the bytes on disk and verifies both size and SHA-256 against the
//! directive's pinned digest. A mismatch, symlink, or oversized file refuses loading and names the path without
//! deleting the file.
//!
//! **Container friendliness.** When `ZHANG_PLUGIN_CACHE_DIR` is explicitly set (for example, a mounted or read-only
//! container volume), reads do not fail on directory mode or UID differences because every read is cryptographically
//! verified. Only newly created default user cache directories (`$XDG_CACHE_HOME/zhang`, `$HOME/.cache/zhang`) are
//! restricted to mode `0o700` on Unix. If the cache directory is read-only or unavailable during a write, a warning is
//! logged and loading continues from the verified in-memory bytes.

use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use log::warn;

use super::{RemoteModuleKind, RemotePluginError, Sha256Digest};
use crate::plugin::disk_cache::{directory, overlapping, CACHE_DIR_ENV};
use crate::plugin_policy::MIB;

/// Sibling directory under the plugin cache root that stores downloaded remote plugins.
pub const REMOTE_CACHE_SUBDIR: &str = "remote";

/// Maximum total size of cached remote plugin files before oldest entries are evicted by mtime.
pub const MAX_CACHE_BYTES: u64 = 128 * MIB;

/// Maximum number of cached remote plugin files before oldest entries are evicted by mtime.
pub const MAX_CACHE_FILES: usize = 64;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Capacity limits enforced on `<cache_root>/remote/` after writing a new entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheLimits {
    pub max_bytes: u64,
    pub max_files: usize,
}

impl Default for CacheLimits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_CACHE_BYTES,
            max_files: MAX_CACHE_FILES,
        }
    }
}

/// Resolved state of the remote plugin cache directory.
#[derive(Debug, Clone)]
enum CacheRoot {
    /// Usable cache root directory and whether it came from an explicit `ZHANG_PLUGIN_CACHE_DIR`.
    Ready { root: PathBuf, explicit_env: bool },
    /// Explicitly turned off (`ZHANG_PLUGIN_CACHE_DIR=""`).
    Disabled,
    /// Could not be resolved or overlapped the ledger directory; carries the reason for a warning.
    Unavailable(String),
}

/// Content-addressed disk cache under `<cache_root>/remote/`.
#[derive(Debug, Clone)]
pub(crate) struct RemoteCache {
    root: CacheRoot,
    ledger_root: Option<PathBuf>,
    limits: CacheLimits,
}

impl RemoteCache {
    /// Resolve the cache location from the process environment (or active test hooks in test builds).
    pub(crate) fn from_env(ledger_root: Option<&Path>) -> Self {
        #[cfg(any(test, feature = "test_remote_hooks"))]
        if let Some(hooks) = super::hooks::active_hooks() {
            let limits = hooks.cache_limits.unwrap_or_default();
            if let Some(override_dir) = hooks.cache_dir {
                let root = match override_dir {
                    super::hooks::CacheDirOverride::Disabled => CacheRoot::Disabled,
                    super::hooks::CacheDirOverride::Explicit(path) => Self::validate_root(path, true, ledger_root),
                    super::hooks::CacheDirOverride::DefaultRoot(path) => Self::validate_root(path, false, ledger_root),
                };
                return Self {
                    root,
                    ledger_root: ledger_root.map(Path::to_path_buf),
                    limits,
                };
            }
            return Self::from_inputs(
                std::env::var_os(CACHE_DIR_ENV),
                std::env::var_os("XDG_CACHE_HOME"),
                std::env::var_os("HOME"),
                ledger_root,
                limits,
            );
        }

        Self::from_inputs(
            std::env::var_os(CACHE_DIR_ENV),
            std::env::var_os("XDG_CACHE_HOME"),
            std::env::var_os("HOME"),
            ledger_root,
            CacheLimits::default(),
        )
    }

    /// Resolve the cache location from explicit environment-like inputs.
    pub(crate) fn from_inputs(
        cache_dir: Option<OsString>, xdg_cache_home: Option<OsString>, home: Option<OsString>, ledger_root: Option<&Path>, limits: CacheLimits,
    ) -> Self {
        let explicit_env = cache_dir.is_some();
        let root = match directory(cache_dir, xdg_cache_home, home) {
            Ok(Some(path)) => Self::validate_root(path, explicit_env, ledger_root),
            Ok(None) => CacheRoot::Disabled,
            Err(reason) => CacheRoot::Unavailable(reason),
        };
        Self {
            root,
            ledger_root: ledger_root.map(Path::to_path_buf),
            limits,
        }
    }

    fn validate_root(path: PathBuf, explicit_env: bool, ledger_root: Option<&Path>) -> CacheRoot {
        let abs = std::path::absolute(&path).unwrap_or(path);
        if let Err(reason) = check_overlap(&abs.join(REMOTE_CACHE_SUBDIR), ledger_root) {
            return CacheRoot::Unavailable(reason);
        }
        if let Ok(real_root) = abs.canonicalize() {
            if let Err(reason) = check_overlap(&real_root.join(REMOTE_CACHE_SUBDIR), ledger_root) {
                return CacheRoot::Unavailable(reason);
            }
        }
        CacheRoot::Ready { root: abs, explicit_env }
    }

    /// Path of `<cache_root>/remote/<sha256>.<ext>` when a cache root is configured.
    #[cfg(test)]
    pub(crate) fn entry_path(&self, digest: &Sha256Digest, kind: RemoteModuleKind) -> Option<PathBuf> {
        let CacheRoot::Ready { root, .. } = &self.root else {
            return None;
        };
        Some(root.join(REMOTE_CACHE_SUBDIR).join(format!("{digest}.{}", kind.extension())))
    }

    /// Read a cached module and verify its size and SHA-256 against `digest`.
    ///
    /// Returns `Ok(Some(bytes))` on a verified hit, `Ok(None)` on a miss (or disabled/unavailable cache), and
    /// `Err(RemotePluginError::CacheCorrupted)` if an entry exists on disk but fails integrity checks.
    pub(crate) fn read_verified(&self, digest: &Sha256Digest, kind: RemoteModuleKind) -> Result<Option<Vec<u8>>, RemotePluginError> {
        Ok(self.read_verified_with_path(digest, kind)?.map(|(_, bytes)| bytes))
    }

    /// Read a cached module, verify its size and SHA-256 against `digest`, and return its path alongside the bytes.
    pub(crate) fn read_verified_with_path(&self, digest: &Sha256Digest, kind: RemoteModuleKind) -> Result<Option<(PathBuf, Vec<u8>)>, RemotePluginError> {
        let CacheRoot::Ready { root, .. } = &self.root else {
            return Ok(None);
        };
        let resolved_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let remote_dir = resolved_root.join(REMOTE_CACHE_SUBDIR);
        let dir_meta = match std::fs::symlink_metadata(&remote_dir) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                warn!("cannot inspect remote plugin cache directory {}: {e}", remote_dir.display());
                return Ok(None);
            }
        };
        if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
            return Err(RemotePluginError::CacheCorrupted {
                path: remote_dir,
                detail: "cache subdirectory is a symbolic link or not a directory".to_owned(),
            });
        }
        let path = remote_dir.join(format!("{digest}.{}", kind.extension()));
        let file_meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(RemotePluginError::CacheCorrupted {
                    path,
                    detail: format!("cannot inspect cached file: {e}"),
                });
            }
        };
        if file_meta.file_type().is_symlink() || !file_meta.is_file() {
            return Err(RemotePluginError::CacheCorrupted {
                path,
                detail: "cached entry is a symbolic link or not a regular file".to_owned(),
            });
        }
        let max_bytes = kind.max_bytes();
        let file = OpenOptions::new().read(true).open(&path).map_err(|e| RemotePluginError::CacheCorrupted {
            path: path.clone(),
            detail: format!("cannot read cached file: {e}"),
        })?;
        let mut bytes = Vec::new();
        file.take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| RemotePluginError::CacheCorrupted {
                path: path.clone(),
                detail: format!("cannot read cached file: {e}"),
            })?;
        if bytes.len() as u64 > max_bytes {
            return Err(RemotePluginError::CacheCorrupted {
                path,
                detail: format!("cached file exceeds maximum size of {max_bytes} bytes"),
            });
        }
        let actual = Sha256Digest::from_bytes(&bytes);
        if actual != *digest {
            return Err(RemotePluginError::CacheCorrupted {
                path,
                detail: format!("SHA-256 mismatch (expected {digest}, found {actual})"),
            });
        }
        Ok(Some((path, bytes)))
    }

    /// Atomically persist verified bytes into `<cache_root>/remote/<sha256>.<ext>` and enforce capacity limits.
    ///
    /// Cache write failures are logged as warnings and do not fail loading, so read-only containers can still run
    /// verified in-memory bytes.
    pub(crate) fn write_and_evict(&self, digest: &Sha256Digest, kind: RemoteModuleKind, bytes: &[u8]) {
        match &self.root {
            CacheRoot::Disabled => {
                warn!("remote plugin cache is disabled ({CACHE_DIR_ENV} is empty); continuing with verified in-memory module");
            }
            CacheRoot::Unavailable(reason) => {
                warn!("remote plugin cache is unavailable ({reason}); continuing with verified in-memory module");
            }
            CacheRoot::Ready { root, explicit_env } => {
                if let Err(reason) = self.write_entry(root, *explicit_env, digest, kind, bytes) {
                    warn!("cannot persist remote plugin to cache ({reason}); continuing with verified in-memory module");
                }
            }
        }
    }

    /// Atomically persist verified bytes into `<cache_root>/remote/<sha256>.<ext>` and fail if the cache is
    /// disabled, unavailable, or unwritable (for explicit CLI install/fetch commands).
    pub(crate) fn write_and_evict_strict(&self, digest: &Sha256Digest, kind: RemoteModuleKind, bytes: &[u8]) -> Result<PathBuf, RemotePluginError> {
        match &self.root {
            CacheRoot::Disabled => Err(RemotePluginError::CacheWriteFailed {
                detail: format!("remote plugin cache is disabled ({CACHE_DIR_ENV} is empty)"),
            }),
            CacheRoot::Unavailable(reason) => Err(RemotePluginError::CacheWriteFailed {
                detail: format!("remote plugin cache is unavailable: {reason}"),
            }),
            CacheRoot::Ready { root, explicit_env } => self
                .write_entry(root, *explicit_env, digest, kind, bytes)
                .map_err(|detail| RemotePluginError::CacheWriteFailed { detail }),
        }
    }

    fn write_entry(&self, root: &Path, explicit_env: bool, digest: &Sha256Digest, kind: RemoteModuleKind, bytes: &[u8]) -> Result<PathBuf, String> {
        let remote_dir = self.ensure_remote_dir(root, explicit_env)?;
        let final_path = remote_dir.join(format!("{digest}.{}", kind.extension()));
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".tmp-{digest}-{}-{seq}", std::process::id());
        let tmp_path = remote_dir.join(tmp_name);

        let write_result = (|| -> std::io::Result<()> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            if !explicit_env {
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            }
            let mut file = options.open(&tmp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            std::fs::rename(&tmp_path, &final_path)?;
            Ok(())
        })();

        if let Err(error) = write_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("{}: {error}", final_path.display()));
        }

        if let Err(reason) = evict_oldest(&remote_dir, &final_path, self.limits) {
            warn!("remote plugin cache eviction in {} failed: {reason}", remote_dir.display());
        }
        Ok(final_path)
    }

    fn ensure_remote_dir(&self, root: &Path, explicit_env: bool) -> Result<PathBuf, String> {
        check_overlap(&root.join(REMOTE_CACHE_SUBDIR), self.ledger_root.as_deref())?;
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        if !explicit_env {
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        }
        builder.create(root).map_err(|e| format!("{} cannot be created: {e}", root.display()))?;
        let real_root = root.canonicalize().map_err(|e| format!("{} cannot be read: {e}", root.display()))?;
        let remote_dir = real_root.join(REMOTE_CACHE_SUBDIR);
        check_overlap(&remote_dir, self.ledger_root.as_deref())?;

        builder.recursive(false);
        match builder.create(&remote_dir) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => {
                return Err(format!("{} cannot be created: {e}", remote_dir.display()));
            }
            _ => {}
        }
        let meta = std::fs::symlink_metadata(&remote_dir).map_err(|e| format!("{} cannot be read: {e}", remote_dir.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!("{} is a symbolic link or not a directory", remote_dir.display()));
        }
        Ok(remote_dir)
    }
}

/// Check that `remote_dir` neither sits inside nor contains `ledger_root`.
fn check_overlap(remote_dir: &Path, ledger_root: Option<&Path>) -> Result<(), String> {
    let Some(ledger_root) = ledger_root else {
        return Ok(());
    };
    let given = std::path::absolute(ledger_root).unwrap_or_else(|_| ledger_root.to_path_buf());
    overlapping(remote_dir, &given)?;
    if let Ok(real) = ledger_root.canonicalize() {
        overlapping(remote_dir, &real)?;
    }
    Ok(())
}

/// Whether `name` matches `<64-lower-hex>.lua` or `<64-lower-hex>.wasm`, the exact filenames created by this cache.
/// Any other file inside `remote/` is neither counted toward capacity limits nor deleted during eviction.
fn is_cache_filename(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(ext, "lua" | "wasm") && stem.len() == 64 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Evict the oldest cached files by mtime until total bytes and file count fit within `limits`,
/// never evicting `keep` and never touching files whose names do not match [`is_cache_filename`].
fn evict_oldest(remote_dir: &Path, keep: &Path, limits: CacheLimits) -> Result<(), String> {
    struct Entry {
        path: PathBuf,
        name: OsString,
        len: u64,
        modified: SystemTime,
        is_keep: bool,
    }

    let entries = std::fs::read_dir(remote_dir).map_err(|e| format!("cannot read cache dir: {e}"))?;
    let mut files = Vec::new();
    let mut total_bytes: u64 = 0;

    for item in entries {
        let Ok(item) = item else { continue };
        let name = item.file_name();
        if !is_cache_filename(&name) {
            continue;
        }
        let path = item.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        total_bytes = total_bytes.saturating_add(len);
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let is_keep = keep.file_name().is_some_and(|keep_name| keep_name == name);
        files.push(Entry {
            path,
            name,
            len,
            modified,
            is_keep,
        });
    }

    let mut total_files = files.len();
    if total_bytes <= limits.max_bytes && total_files <= limits.max_files {
        return Ok(());
    }

    files.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.name.cmp(&b.name)));
    for entry in files {
        if total_bytes <= limits.max_bytes && total_files <= limits.max_files {
            break;
        }
        if entry.is_keep {
            continue;
        }
        if std::fs::remove_file(&entry.path).is_ok() {
            total_bytes = total_bytes.saturating_sub(entry.len);
            total_files = total_files.saturating_sub(1);
        }
    }
    Ok(())
}
