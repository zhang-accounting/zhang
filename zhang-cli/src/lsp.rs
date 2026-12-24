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

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, ValueEnum};
use lsp_server::Connection;
use thiserror::Error;
use zhang_core::plugin_policy::{PluginLevel, PluginPolicy, RemoteHostsPolicy};
use zhang_syntax::FormatOptions;

/// Environment variable that makes Extism inherit host stdout/stderr for WASI plugins.
const EXTISM_WASI_OUTPUT_ENV: &str = "EXTISM_ENABLE_WASI_OUTPUT";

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

    /// Plugin execution policy: `off` (disabled), `read` (local read-only, offline, no disk writes; default),
    /// or `all` (enables Write plugin level and pinned remote plugin downloads; runtime plugin network hosts remain disabled)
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
    /// Run local and pre-cached plugins read-only with remote downloads and compiled-code disk persistence disabled (default).
    #[default]
    Read,
    /// Enable Write plugin level and pinned remote plugin downloads; runtime plugin network hosts remain disabled.
    All,
}

impl LspPluginMode {
    /// Build the [`PluginPolicy`] enforced by `zhang lsp`.
    ///
    /// - `Off`: disables all plugins, remote downloads, and runtime network access.
    /// - `Read`: runs plugins read-only (`PluginLevel::Read`), keeps `allowed_hosts` empty,
    ///   and disables remote downloads (`RemoteHostsPolicy::None`) so local editing has zero
    ///   network or disk write side effects.
    /// - `All`: grants `PluginLevel::Write` and allows pinned remote downloads
    ///   (`RemoteHostsPolicy::Any`) while keeping runtime plugin `allowed_hosts` empty.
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

/// Outcome of an LSP session determining the process exit code per LSP 3.17 §exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitOutcome {
    /// Client completed `shutdown` followed by `exit` (exit code 0).
    CleanAfterExit,
    /// Input stream reached EOF before any `shutdown` request (exit code 0).
    CleanAfterEof,
    /// Client sent `exit` without a preceding `shutdown` request (exit code 1).
    ExitWithoutShutdown,
    /// Client sent `shutdown` and then closed stdin without sending `exit` (exit code 1).
    ShutdownWithoutExit,
}

impl ExitOutcome {
    pub(crate) fn exit_code(self) -> ExitCode {
        match self {
            Self::CleanAfterExit | Self::CleanAfterEof => ExitCode::SUCCESS,
            Self::ExitWithoutShutdown | Self::ShutdownWithoutExit => ExitCode::FAILURE,
        }
    }

    fn should_join_io_threads(self) -> bool {
        // `lsp-server`'s reader exits immediately on both EOF and an `"exit"` notification,
        // so joining all clean/expected exit outcomes never blocks on an open stdin pipe.
        matches!(
            self,
            Self::CleanAfterExit | Self::CleanAfterEof | Self::ExitWithoutShutdown | Self::ShutdownWithoutExit
        )
    }
}

/// Errors returned by the stdio LSP server.
#[derive(Debug, Error)]
pub enum LspError {
    #[error(
        "{EXTISM_WASI_OUTPUT_ENV} is set while plugins are enabled: WASI stdout inheritance can corrupt LSP JSON-RPC frames. Unset {EXTISM_WASI_OUTPUT_ENV} or pass --plugins off"
    )]
    UnsafeWasiOutput,

    #[error("LSP protocol error: {0}")]
    Protocol(#[from] lsp_server::ProtocolError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("LSP I/O thread failed: {0}")]
    IoThreads(String),

    #[error("background ledger loader terminated abnormally: {0}")]
    LoaderDisconnected(String),
}

/// Reject unsafe stdio environment combinations before spawning any threads.
fn check_stdio_safety(opts: &LspOpts) -> Result<(), LspError> {
    if opts.plugins != LspPluginMode::Off && std::env::var_os(EXTISM_WASI_OUTPUT_ENV).is_some() {
        return Err(LspError::UnsafeWasiOutput);
    }
    Ok(())
}

/// Run the zhang language server over standard input and standard output.
pub fn run_stdio(opts: LspOpts) -> Result<ExitCode, LspError> {
    check_stdio_safety(&opts)?;
    if opts.plugins != LspPluginMode::All {
        zhang_core::plugin::disk_cache::disable_shared();
    }

    let (connection, io_threads) = Connection::stdio();
    let run_result = server::LspServer::run(connection, opts);
    match run_result {
        Ok(outcome) => {
            if outcome.should_join_io_threads() {
                io_threads.join().map_err(|err| LspError::IoThreads(err.to_string()))?;
            }
            Ok(outcome.exit_code())
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_config;
#[cfg(all(test, unix))]
mod tests_symlink;
