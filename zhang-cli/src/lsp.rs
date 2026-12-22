//! Stdio Language Server Protocol (LSP) server for zhang and beancount ledgers.
//!
//! Reuses the zero-IO `zhang-syntax` and `zhang-lsp` cores for low-latency
//! foreground editing features and runs `zhang-core` ledger analysis on a
//! single debounced background thread over unsaved in-memory buffer overlays.

mod convert;
mod diagnostics;
mod document;
mod overlay;
mod server;
mod workspace;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use clap::{Args, ValueEnum};
use lsp_server::Connection;
use thiserror::Error;
use zhang_core::plugin_policy::{PluginLevel, PluginPolicy, RemoteHostsPolicy};
use zhang_syntax::FormatOptions;

/// Command-line options for `zhang lsp`.
#[derive(Args, Debug, Clone)]
pub struct LspOpts {
    /// Ledger root directory (overrides workspace root discovery)
    #[clap(long, value_name = "DIR")]
    pub root: Option<PathBuf>,

    /// Main ledger entry file relative to the ledger root (e.g. `main.zhang` or `main.bean`)
    #[clap(long, value_name = "FILE")]
    pub entry: Option<String>,

    /// Minimum display column for aligning posting amounts and commodities
    #[clap(long, default_value_t = 52, value_name = "N")]
    pub amount_column: usize,

    /// Plugin execution policy: `off` (disabled), `read` (local read-only, offline; default),
    /// or `all` (full capabilities including remote plugin downloads)
    #[clap(long, value_enum, default_value_t = LspPluginMode::Read, value_name = "off|read|all")]
    pub plugins: LspPluginMode,
}

impl LspOpts {
    /// Formatter options with `amount_column` safely clamped to the supported range.
    pub(crate) fn format_options(&self) -> FormatOptions {
        FormatOptions::default().with_amount_column(self.amount_column)
    }

    /// Plugin policy derived from `--plugins`.
    pub(crate) fn plugin_policy(&self) -> PluginPolicy {
        self.plugins.into_policy()
    }
}

/// Plugin execution level accepted by `zhang lsp --plugins`.
#[derive(ValueEnum, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LspPluginMode {
    /// Disable all plugins (including built-in extensions).
    Off,
    /// Run local/cached plugins read-only with remote downloads disabled (default).
    #[default]
    Read,
    /// Enable full plugin capabilities including pinned remote plugin downloads.
    All,
}

impl LspPluginMode {
    pub(crate) fn into_policy(self) -> PluginPolicy {
        match self {
            Self::Off => PluginPolicy {
                level: PluginLevel::Off,
                allowed_hosts: Vec::new(),
                remote_hosts: RemoteHostsPolicy::None,
                ..PluginPolicy::default()
            },
            Self::Read => PluginPolicy {
                level: PluginLevel::Read,
                allowed_hosts: Vec::new(),
                remote_hosts: RemoteHostsPolicy::None,
                ..PluginPolicy::default()
            },
            Self::All => PluginPolicy {
                level: PluginLevel::Write,
                allowed_hosts: Vec::new(),
                remote_hosts: RemoteHostsPolicy::Any,
                ..PluginPolicy::default()
            },
        }
    }
}

/// Errors returned by the stdio LSP server.
#[derive(Debug, Error)]
pub enum LspError {
    #[error("LSP protocol error: {0}")]
    Protocol(#[from] lsp_server::ProtocolError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("LSP I/O thread failed: {0}")]
    IoThreads(String),
}

/// Run the zhang language server over standard input and standard output.
pub fn run_stdio(opts: LspOpts) -> Result<(), LspError> {
    let (connection, io_threads) = Connection::stdio();
    let run_result = server::LspServer::run(connection, opts);
    let join_result = io_threads.join().map_err(|err| LspError::IoThreads(err.to_string()));
    run_result?;
    join_result
}
