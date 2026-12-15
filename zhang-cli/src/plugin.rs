//! CLI subcommands for installing and fetching SHA-256 pinned remote HTTPS plugins.

use std::path::PathBuf;

use clap::{Args, Subcommand};
use thiserror::Error;
use zhang_core::plugin::remote::RemotePluginError;
use zhang_core::ZhangError;

use crate::FileSystem;

pub mod checksums;
pub mod commands;
pub mod directive;

/// Manage pinned HTTPS remote plugins.
#[derive(Args, Debug)]
pub struct PluginOpts {
    #[clap(subcommand)]
    pub command: PluginCommand,
}

#[derive(Subcommand, Debug)]
pub enum PluginCommand {
    /// Download a remote HTTPS plugin, verify its SHA-256, warm the cache, and print or update the ledger directive
    Install(InstallOpts),

    /// Fetch and verify all remote HTTPS plugins declared in a ledger (including included files)
    Fetch(FetchOpts),
}

#[derive(Args, Debug)]
pub struct InstallOpts {
    /// HTTPS URL of a `.lua` or `.wasm` plugin
    pub url: String,

    /// Ledger directory (or placeholder such as `.` for remote data sources); omit to print the directive snippet
    pub path: Option<PathBuf>,

    /// Main ledger file relative to the ledger root
    #[clap(short, long, default_value = "main.zhang")]
    pub endpoint: String,

    /// Data source type, default is fs, or set via env ZHANG_DATA_SOURCE
    #[clap(long)]
    pub source: Option<FileSystem>,

    /// Expected SHA-256 hex digest (optional `sha256:` prefix); fails without caching or editing on mismatch
    #[clap(long, value_name = "HEX")]
    pub sha256: Option<String>,

    /// HTTPS URL of a `SHA256SUMS` file to verify the downloaded plugin against
    #[clap(long, value_name = "HTTPS-URL")]
    pub checksums: Option<String>,
}

#[derive(Args, Debug)]
pub struct FetchOpts {
    /// Ledger directory (defaults to `.`; ignored by remote sources that configure their own root)
    pub path: Option<PathBuf>,

    /// Main ledger file relative to the ledger root
    #[clap(short, long, default_value = "main.zhang")]
    pub endpoint: String,

    /// Data source type, default is fs, or set via env ZHANG_DATA_SOURCE
    #[clap(long)]
    pub source: Option<FileSystem>,

    /// Verify that every remote plugin is already cached with a matching SHA-256 without downloading remote plugins
    #[clap(long, conflicts_with = "force")]
    pub offline: bool,

    /// Re-download every remote plugin over HTTPS, verify its pinned SHA-256, and atomically overwrite the cache
    #[clap(long, conflicts_with = "offline")]
    pub force: bool,
}

/// Errors returned by `zhang plugin` subcommands.
#[derive(Debug, Error)]
pub enum PluginCliError {
    #[error("{0}")]
    Remote(#[from] RemotePluginError),

    #[error("{0}")]
    Storage(#[from] ZhangError),

    #[error("{0}")]
    Policy(String),

    #[error("cannot extract plugin filename from URL {url}")]
    MissingFilename { url: String },

    #[error("invalid checksums file from {url}: {detail}")]
    InvalidChecksums { url: String, detail: String },

    #[error("checksums file {url} does not contain an entry for `{filename}`")]
    ChecksumNotFound { url: String, filename: String },

    #[error("checksums file {url} contains {count} entries matching `{filename}`; refusing ambiguous match")]
    AmbiguousChecksum { url: String, filename: String, count: usize },

    #[error("--sha256 ({flag}) disagrees with {checksums_url} ({checksums}) for `{filename}`")]
    ConflictingChecksums {
        flag: String,
        checksums: String,
        checksums_url: String,
        filename: String,
    },

    #[error("ledger contains {count} matching remote plugin directives ({matches}); refusing to edit ambiguously")]
    AmbiguousPluginDirective { count: usize, matches: String },

    #[error("cannot safely edit plugin directive in `{endpoint}`: {detail}")]
    DirectiveEditFailed { endpoint: String, detail: String },

    #[error("ledger entry file `{endpoint}` was not found")]
    EntryFileNotFound { endpoint: String },

    #[error("failed to write output: {0}")]
    Io(#[from] std::io::Error),

    #[error("cannot specify both --offline and --force")]
    ConflictingFetchFlags,

    #[error("offline check failed: remote plugin {url} (sha256: {sha256}) is not present in the local cache")]
    OfflineMissing { url: String, sha256: String },

    #[error("remote plugin {url} failed cache verification: {detail}; run `zhang plugin fetch --force` to re-download and repair")]
    CacheCorruptedHint { url: String, detail: String },

    #[error("invalid remote plugin directive in {source_file}: {error}")]
    InvalidDirective { source_file: String, error: RemotePluginError },

    #[error("failed to execute plugin command: {0}")]
    TaskJoin(String),
}

/// Execute `zhang plugin <subcommand>` on a blocking worker thread so synchronous OpenDAL and HTTPS I/O never
/// block the tokio reactor.
pub async fn run(opts: PluginOpts) -> Result<(), PluginCliError> {
    tokio::task::spawn_blocking(move || commands::run_with_stdio(opts))
        .await
        .map_err(|e| PluginCliError::TaskJoin(e.to_string()))?
}
