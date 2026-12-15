//! Secure HTTPS remote plugin loading with SHA-256 pinning and persistent content-addressed caching.
//!
//! A `plugin "https://..."` directive must carry a `sha256` metadata entry (64 hex characters, optional
//! case-insensitive `sha256:` prefix) and end with `.lua` (at most 1 MiB, UTF-8) or `.wasm` (at most 16 MiB)
//! in its URL path (ignoring `?query` and `#fragment`).
//!
//! Loading order:
//! 1. Fail-closed validation of URL (`https://`, no credentials), extension, and `sha256` metadata.
//! 2. Content-addressed cache lookup in `<cache_root>/remote/<sha256>.<ext>` with mandatory SHA-256 re-verification
//!    (cache hits perform zero network I/O; corrupted cache entries refuse loading without deleting the file).
//! 3. On cache miss, per-hop verified HTTPS download bounded by [`RemoteHostsPolicy`], [`crate::plugin::net::is_public`],
//!    up to [`MAX_REDIRECTS`] redirects, and [`DEFAULT_FETCH_TIMEOUT`].
//! 4. Atomic persistence into `<cache_root>/remote/` with mtime eviction to stay within [`MAX_CACHE_BYTES`] and
//!    [`MAX_CACHE_FILES`].

use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};

use log::info;
use sha2::{Digest, Sha256};
use thiserror::Error;
use zhang_ast::Plugin;

use crate::plugin::log_safe;
use crate::plugin::lua::{PluginModule, MAX_SCRIPT_LEN};
use crate::plugin_policy::{PluginPolicy, RemoteHostsPolicy, MIB, REMOTE_HOSTS_ENV};
use crate::{ZhangError, ZhangResult};

pub mod cache;
pub mod fetch;
#[cfg(any(test, feature = "test_remote_hooks"))]
mod hooks;

#[cfg(feature = "test_remote_hooks")]
pub mod test_hooks {
    //! Scoped test hooks exposed only when the `test_remote_hooks` feature is enabled.
    pub use super::cache::CacheLimits;
    pub use super::hooks::{set_global_hooks, set_thread_hooks, CacheDirOverride, GlobalHooksGuard, RemoteTestHooks, TestResolver, ThreadHooksGuard};
}

pub use cache::{CacheLimits, MAX_CACHE_BYTES, MAX_CACHE_FILES, REMOTE_CACHE_SUBDIR};
pub use fetch::{DEFAULT_FETCH_TIMEOUT, MAX_REDIRECTS};
pub use url::Url;

/// Metadata key pinning the expected SHA-256 digest of a remote plugin module.
pub const SHA256_META_KEY: &str = "sha256";

/// Maximum accepted byte size for a remote `.lua` plugin module (1 MiB).
pub const MAX_REMOTE_LUA_BYTES: u64 = MAX_SCRIPT_LEN as u64;

/// Maximum accepted byte size for a remote `.wasm` plugin module (16 MiB).
pub const MAX_REMOTE_WASM_BYTES: u64 = 16 * MIB;

/// A normalized 32-byte SHA-256 digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sha256Digest([u8; 32]);

impl Sha256Digest {
    /// Construct from raw digest bytes.
    pub fn from_raw(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Compute the SHA-256 digest of `bytes`.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let raw: [u8; 32] = Sha256::digest(bytes).into();
        Self(raw)
    }

    /// Parse a SHA-256 hex string: trims outer whitespace, accepts an optional case-insensitive `sha256:` prefix,
    /// and requires exactly 64 ASCII hex digits.
    pub fn parse(raw: &str) -> Result<Self, RemotePluginError> {
        let trimmed = raw.trim();
        let hex = match trimmed.get(..7) {
            Some(prefix) if prefix.eq_ignore_ascii_case("sha256:") => &trimmed[7..],
            _ => trimmed,
        };
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(RemotePluginError::InvalidSha256 {
                value: log_safe(trimmed).into_owned(),
            });
        }
        let mut out = [0u8; 32];
        for (i, pair) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let hi = hex_nibble(pair[0]).ok_or_else(|| RemotePluginError::InvalidSha256 {
                value: log_safe(trimmed).into_owned(),
            })?;
            let lo = hex_nibble(pair[1]).ok_or_else(|| RemotePluginError::InvalidSha256 {
                value: log_safe(trimmed).into_owned(),
            })?;
            out[i] = (hi << 4) | lo;
        }
        Ok(Self(out))
    }

    /// Lower-case 64-character hexadecimal representation.
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for &byte in &self.0 {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }

    /// Underlying 32-byte digest.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Display for Sha256Digest {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Allowed module kinds for remote HTTPS plugins (`.wat` and extensionless URLs are intentionally refused).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteModuleKind {
    Lua,
    Wasm,
}

impl RemoteModuleKind {
    /// Determine the module kind from the parsed URL path (ignoring query and fragment, case-insensitive).
    pub fn from_url(url: &Url) -> Result<Self, RemotePluginError> {
        let segment = url.path().rsplit('/').next().unwrap_or("");
        let ext = segment.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase());
        match ext.as_deref() {
            Some("lua") => Ok(Self::Lua),
            Some("wasm") => Ok(Self::Wasm),
            _ => Err(RemotePluginError::UnsupportedExtension { url: redact_url(url) }),
        }
    }

    /// Canonical lower-case file extension without leading dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Lua => "lua",
            Self::Wasm => "wasm",
        }
    }

    /// Maximum permitted download and cached file size for this module kind.
    pub fn max_bytes(self) -> u64 {
        match self {
            Self::Lua => MAX_REMOTE_LUA_BYTES,
            Self::Wasm => MAX_REMOTE_WASM_BYTES,
        }
    }

    /// Synthetic filename carrying the validated extension for [`PluginModule::parse_as`].
    fn parse_filename(self) -> &'static str {
        match self {
            Self::Lua => "remote.lua",
            Self::Wasm => "remote.wasm",
        }
    }
}

/// Validated specification of a pinned remote HTTPS plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePluginSpec {
    /// Original URL as written in the `plugin` directive (kept by the directive for `plugin_seed`).
    pub raw_url: String,
    /// Parsed HTTPS URL (no credentials, valid `.lua` or `.wasm` extension).
    pub url: Url,
    /// Module kind inferred from `url.path()`.
    pub kind: RemoteModuleKind,
    /// Pinned SHA-256 digest required by the directive.
    pub sha256: Sha256Digest,
}

/// Validate that `raw` is a credential-free `https://` URL with a host and no whitespace or control characters.
pub fn validate_https_url(raw: &str) -> Result<Url, RemotePluginError> {
    if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(RemotePluginError::InvalidUrl {
            url: redact_raw_url(raw),
            detail: "URL must not contain whitespace or control characters".to_owned(),
        });
    }
    let url = Url::parse(raw).map_err(|e| RemotePluginError::InvalidUrl {
        url: redact_raw_url(raw),
        detail: e.to_string(),
    })?;
    if url.scheme() != "https" {
        return Err(RemotePluginError::UnsupportedScheme {
            url: redact_url(&url),
            scheme: url.scheme().to_owned(),
        });
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RemotePluginError::CredentialsForbidden { url: redact_url(&url) });
    }
    if url.host().is_none() {
        return Err(RemotePluginError::InvalidUrl {
            url: redact_url(&url),
            detail: "URL has no host".to_owned(),
        });
    }
    Ok(url)
}

impl RemotePluginSpec {
    /// Validate a remote HTTPS plugin URL without a pinned hash (e.g. for CLI tooling).
    pub fn validate_url(raw: &str) -> Result<(Url, RemoteModuleKind), RemotePluginError> {
        let url = validate_https_url(raw)?;
        let kind = RemoteModuleKind::from_url(&url)?;
        Ok((url, kind))
    }

    /// Validate a `plugin "https://..."` directive before any cache read or network access.
    pub fn from_directive(plugin: &Plugin) -> Result<Self, RemotePluginError> {
        let raw_url = plugin.module.as_str();
        let (url, kind) = Self::validate_url(raw_url)?;
        let sha_values = plugin.meta.get_all(SHA256_META_KEY);
        let raw_sha = match sha_values.as_slice() {
            [] => return Err(RemotePluginError::MissingSha256 { url: redact_url(&url) }),
            [single] => single.as_str(),
            _ => return Err(RemotePluginError::DuplicateSha256 { url: redact_url(&url) }),
        };
        let sha256 = Sha256Digest::parse(raw_sha)?;
        Ok(Self {
            raw_url: raw_url.to_owned(),
            url,
            kind,
            sha256,
        })
    }
}

/// Structured errors returned when validating, reading from cache, or downloading a remote plugin.
#[derive(Debug, Error)]
pub enum RemotePluginError {
    #[error("invalid remote plugin URL {url}: {detail}")]
    InvalidUrl { url: String, detail: String },

    #[error("remote plugin {url} uses unsupported scheme `{scheme}`: only `https://` URLs are allowed")]
    UnsupportedScheme { url: String, scheme: String },

    #[error("remote plugin {url} must not contain embedded credentials (username or password)")]
    CredentialsForbidden { url: String },

    #[error("remote plugin {url} requires a `{SHA256_META_KEY}` metadata entry pinning its 64-character hex SHA-256 digest")]
    MissingSha256 { url: String },

    #[error("remote plugin {url} declares multiple `{SHA256_META_KEY}` metadata entries: specify exactly one")]
    DuplicateSha256 { url: String },

    #[error("invalid `{SHA256_META_KEY}` metadata value {value:?}: expected 64 hexadecimal characters (optional `sha256:` prefix)")]
    InvalidSha256 { value: String },

    #[error("remote plugin {url} must have a `.lua` or `.wasm` extension in its URL path")]
    UnsupportedExtension { url: String },

    #[error("remote plugin {url} is not in cache and network downloads are disabled ({REMOTE_HOSTS_ENV}=none)")]
    OfflineCacheMiss { url: String },

    #[error("remote plugin {}host `{host}` is not allowed by {REMOTE_HOSTS_ENV} ({url})", redirect_hop.map(|h| format!("redirect hop {h} ")).unwrap_or_default())]
    RemoteHostDenied { url: String, host: String, redirect_hop: Option<usize> },

    #[error("remote plugin {url} DNS lookup failed: {detail}")]
    DnsFailed { url: String, detail: String },

    #[error("remote plugin {url} refused: {detail}")]
    NonPublicAddress { url: String, detail: String },

    #[error("remote plugin {url} exceeded the maximum of {max_redirects} redirects")]
    TooManyRedirects { url: String, max_redirects: usize },

    #[error("remote plugin {url} returned an invalid redirect: {detail}")]
    InvalidRedirect { url: String, detail: String },

    #[error("remote plugin {url} returned unexpected HTTP status {status}")]
    HttpStatus { url: String, status: u16 },

    #[error("remote plugin {url} exceeds maximum allowed size of {max_bytes} bytes")]
    TooLarge { url: String, max_bytes: u64 },

    #[error("remote plugin {url} download timed out after {timeout_secs:.1}s")]
    Timeout { url: String, timeout_secs: f64 },

    #[error("remote plugin {url} SHA-256 mismatch: expected {expected}, got {actual}")]
    HashMismatch { url: String, expected: String, actual: String },

    #[error("cached remote plugin at {} failed integrity check ({detail}); refusing to load without modifying the file", path.display())]
    CacheCorrupted { path: PathBuf, detail: String },

    #[error("remote plugin {url} is not a valid module: {detail}")]
    InvalidModule { url: String, detail: String },

    #[error("cannot write remote plugin cache: {detail}")]
    CacheWriteFailed { detail: String },

    #[error("remote plugin {url} download failed: {detail}")]
    Network { url: String, detail: String },
}

impl From<RemotePluginError> for ZhangError {
    fn from(error: RemotePluginError) -> Self {
        ZhangError::CustomError(error.to_string())
    }
}

/// Whether `module` specifies a remote URI (contains `"://"`).
pub fn is_remote_module(module: &str) -> bool {
    module.contains("://")
}

/// Display name for a plugin module in logs and error messages: strips query, fragment, and credentials from remote
/// URIs while leaving local paths and `zhang:*` names unchanged.
pub(crate) fn display_module(module: &str) -> String {
    match is_remote_module(module) {
        true => redact_raw_url(module),
        false => module.to_owned(),
    }
}

/// Redact query string, fragment, and any credentials from a parsed URL for safe logging and error messages.
pub fn redact_url(url: &Url) -> String {
    let mut cleaned = url.clone();
    cleaned.set_query(None);
    cleaned.set_fragment(None);
    let _ = cleaned.set_username("");
    let _ = cleaned.set_password(None);
    log_safe(cleaned.as_str()).into_owned()
}

/// Redact query string, fragment, credentials, and control characters from an unparsed URL string.
pub fn redact_raw_url(raw: &str) -> String {
    let without_query = raw.split(['?', '#']).next().unwrap_or(raw);
    let cleaned = if let Some((scheme, rest)) = without_query.split_once("://") {
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let (authority, path) = rest.split_at(authority_end);
        match authority.rsplit_once('@') {
            Some((_, host_port)) => format!("{scheme}://{host_port}{path}"),
            None => without_query.to_owned(),
        }
    } else {
        without_query.to_owned()
    };
    log_safe(&cleaned).into_owned()
}

/// Load and parse a remote HTTPS `plugin` directive, using the verified local cache when available and falling
/// back to a per-hop SSRF-checked HTTPS download.
pub fn load_directive_module(plugin: &Plugin, policy: &PluginPolicy, ledger_root: Option<&Path>) -> ZhangResult<PluginModule> {
    let spec = RemotePluginSpec::from_directive(plugin)?;
    let bytes = load_verified_bytes(&spec, &policy.remote_hosts, ledger_root)?;
    let display_url = redact_url(&spec.url);
    PluginModule::parse_as(&display_url, spec.kind.parse_filename(), || Ok(bytes))
}

/// Load verified raw bytes for `spec` from the persistent cache or over HTTPS, persisting newly downloaded bytes
/// atomically into `<cache_root>/remote/`.
pub fn load_verified_bytes(spec: &RemotePluginSpec, remote_hosts: &RemoteHostsPolicy, ledger_root: Option<&Path>) -> Result<Vec<u8>, RemotePluginError> {
    let display_url = redact_url(&spec.url);
    let cache = cache::RemoteCache::from_env(ledger_root);
    if let Some(cached) = cache.read_verified(&spec.sha256, spec.kind)? {
        info!("loaded remote plugin {display_url} from cache (sha256: {})", spec.sha256);
        return Ok(cached);
    }
    if remote_hosts.is_offline() {
        return Err(RemotePluginError::OfflineCacheMiss { url: display_url });
    }
    let fetcher = fetch::RemoteFetcher::new(remote_hosts, &spec.url);
    let (bytes, _) = fetcher.fetch(&spec.url, spec.kind.max_bytes(), Some(&spec.sha256))?;
    info!("downloaded remote plugin {display_url} (sha256: {}, {} bytes)", spec.sha256, bytes.len());
    cache.write_and_evict(&spec.sha256, spec.kind, &bytes);
    Ok(bytes)
}

/// Validate basic module format without instantiating any WebAssembly or Lua runtime:
/// `.lua` must be at most 1 MiB and valid UTF-8; `.wasm` must be at most 16 MiB and start with `\0asm`.
pub fn validate_module_bytes(kind: RemoteModuleKind, url: &Url, bytes: &[u8]) -> Result<(), RemotePluginError> {
    let max_bytes = kind.max_bytes();
    if bytes.len() as u64 > max_bytes {
        return Err(RemotePluginError::TooLarge {
            url: redact_url(url),
            max_bytes,
        });
    }
    match kind {
        RemoteModuleKind::Lua => {
            if let Err(err) = std::str::from_utf8(bytes) {
                return Err(RemotePluginError::InvalidModule {
                    url: redact_url(url),
                    detail: format!("Lua script is not valid UTF-8 at byte offset {}", err.valid_up_to()),
                });
            }
        }
        RemoteModuleKind::Wasm => {
            if !bytes.starts_with(b"\0asm") {
                return Err(RemotePluginError::InvalidModule {
                    url: redact_url(url),
                    detail: "WebAssembly module is missing the `\\0asm` magic header".to_owned(),
                });
            }
        }
    }
    Ok(())
}

/// Fetch an arbitrary HTTPS resource (such as a `SHA256SUMS` file) through the same per-hop SSRF, redirect,
/// host-allowlist, timeout, and size-limit defenses used for remote plugins.
pub fn fetch_remote_bytes(raw_url: &str, remote_hosts: &RemoteHostsPolicy, max_bytes: u64) -> Result<(Vec<u8>, Sha256Digest), RemotePluginError> {
    let url = validate_https_url(raw_url)?;
    let fetcher = fetch::RemoteFetcher::new(remote_hosts, &url);
    fetcher.fetch(&url, max_bytes, None)
}

/// Verify whether `spec` is present and intact in the local persistent cache without touching the network.
///
/// Returns `Ok(Some(path))` on a verified cache hit, `Ok(None)` on a cache miss, and
/// `Err(RemotePluginError::CacheCorrupted)` if an on-disk entry fails integrity verification.
pub fn verify_cached_plugin(spec: &RemotePluginSpec, ledger_root: Option<&Path>) -> Result<Option<PathBuf>, RemotePluginError> {
    let cache = cache::RemoteCache::from_env(ledger_root);
    Ok(cache.read_verified_with_path(&spec.sha256, spec.kind)?.map(|(path, _)| path))
}

/// Atomically persist verified plugin bytes into `<cache_root>/remote/<sha256>.<ext>` and enforce capacity limits,
/// returning an error if the cache is disabled, unavailable, or unwritable.
pub fn persist_remote_plugin(digest: &Sha256Digest, kind: RemoteModuleKind, bytes: &[u8], ledger_root: Option<&Path>) -> Result<PathBuf, RemotePluginError> {
    let cache = cache::RemoteCache::from_env(ledger_root);
    cache.write_and_evict_strict(digest, kind, bytes)
}

/// Fetch a remote HTTPS plugin URL (validating scheme, credentials, extension, size, redirects, and SSRF) with an
/// optional expected SHA-256 digest. Useful for tooling that computes or checks digests before writing a directive.
pub fn fetch_remote_plugin(
    raw_url: &str, remote_hosts: &RemoteHostsPolicy, expected_sha256: Option<&Sha256Digest>,
) -> Result<(RemoteModuleKind, Vec<u8>, Sha256Digest), RemotePluginError> {
    let (url, kind) = RemotePluginSpec::validate_url(raw_url)?;
    let fetcher = fetch::RemoteFetcher::new(remote_hosts, &url);
    let (bytes, digest) = fetcher.fetch(&url, kind.max_bytes(), expected_sha256)?;
    Ok((kind, bytes, digest))
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
