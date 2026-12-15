//! Execution engine for `zhang plugin install` and `zhang plugin fetch` over local and remote OpenDAL storage.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use beancount::Beancount;
use log::{info, warn};
use zhang_ast::{Directive, Spanned};
use zhang_core::data_source::{DataSource, FileText};
use zhang_core::data_type::text::ZhangDataType;
use zhang_core::data_type::{DataType, Dialect};
use zhang_core::plugin::remote::{
    fetch_remote_bytes, fetch_remote_plugin, is_remote_module, persist_remote_plugin, redact_raw_url, redact_url, validate_https_url, validate_module_bytes,
    verify_cached_plugin, RemotePluginError, RemotePluginSpec, Sha256Digest, Url,
};
use zhang_core::plugin_policy::RemoteHostsPolicy;
use zhang_core::ZhangResult;

use crate::opendal::{LedgerSource, OpendalDataSource};
use crate::plugin::checksums::{lookup_sha256sum, url_filename, MAX_CHECKSUMS_BYTES};
use crate::plugin::directive::{apply_plugin_install, canonical_plugin_stem, find_matching_plugins, format_plugin_directive, EditOutcome};
use crate::plugin::{FetchOpts, InstallOpts, PluginCliError, PluginCommand, PluginOpts};
use crate::{resolve_remote_hosts, FileSystem};

/// Outcome of `zhang plugin install`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub sha256: Sha256Digest,
    pub cache_path: PathBuf,
    pub snippet: String,
    pub edited_file: Option<String>,
    pub edit: Option<EditOutcome>,
}

/// Outcome of `zhang plugin fetch`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchReport {
    pub total: usize,
    pub cached: usize,
    pub downloaded: usize,
}

/// Mode controlling how `zhang plugin fetch` handles cached and missing plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchMode {
    Normal,
    Offline,
    Force,
}

/// Executes `zhang plugin` subcommands using process environment variables and standard output.
pub fn run_with_stdio(opts: PluginOpts) -> Result<(), PluginCliError> {
    let mut stdout = std::io::stdout().lock();
    let runner = PluginRunner::from_process_env();
    match opts.command {
        PluginCommand::Install(install_opts) => {
            let report = runner.install(&install_opts)?;
            if install_opts.path.is_none() {
                writeln!(stdout, "{}", report.snippet)?;
            } else if let Some(edit) = &report.edit {
                let display_url = redact_raw_url(&install_opts.url);
                let target_file = report.edited_file.as_deref().unwrap_or(&install_opts.endpoint);
                match edit {
                    EditOutcome::Appended => {
                        writeln!(stdout, "installed {} into {} (sha256: {})", display_url, target_file, report.sha256)?;
                    }
                    EditOutcome::Updated { previous_url } => {
                        writeln!(
                            stdout,
                            "updated {} -> {} in {} (sha256: {})",
                            redact_raw_url(previous_url),
                            display_url,
                            target_file,
                            report.sha256
                        )?;
                    }
                }
            }
            Ok(())
        }
        PluginCommand::Fetch(fetch_opts) => {
            let report = runner.fetch(&fetch_opts)?;
            writeln!(
                stdout,
                "verified {} remote plugin(s) ({} from cache, {} downloaded)",
                report.total, report.cached, report.downloaded
            )?;
            Ok(())
        }
    }
}

/// Stateful runner resolving environment settings (`ZHANG_DATA_SOURCE`, `ZHANG_PLUGIN_REMOTE_HOSTS`,
/// and backend credentials) for `install` and `fetch`.
pub struct PluginRunner<E> {
    env: E,
}

impl PluginRunner<fn(&str) -> Option<String>> {
    /// Build a runner backed by the process environment.
    pub fn from_process_env() -> Self {
        Self { env: process_env }
    }
}

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

impl<E: Fn(&str) -> Option<String>> PluginRunner<E> {
    /// Build a runner backed by a custom environment lookup function (used in tests).
    pub fn with_env(env: E) -> Self {
        Self { env }
    }

    /// Execute `zhang plugin install`.
    pub fn install(&self, opts: &InstallOpts) -> Result<InstallReport, PluginCliError> {
        let (parsed_url, kind) = RemotePluginSpec::validate_url(&opts.url)?;
        let remote_hosts = resolve_remote_hosts(&self.env).map_err(PluginCliError::Policy)?;
        let flag_sha = match &opts.sha256 {
            Some(raw) => Some(Sha256Digest::parse(raw)?),
            None => None,
        };

        // When [PATH] is given, validate storage, confirm the entry file exists, and scan the full
        // ledger (including included files) for unique/ambiguous matches BEFORE any network download.
        let target = match &opts.path {
            Some(path) => Some(self.prepare_install_target(path, &opts.endpoint, opts.source.clone(), &opts.url)?),
            None => None,
        };

        let expected_sha = self.resolve_expected_sha(flag_sha, opts.checksums.as_deref(), &parsed_url, &remote_hosts)?;
        let (_, bytes, digest) = fetch_remote_plugin(&opts.url, &remote_hosts, expected_sha.as_ref())?;
        validate_module_bytes(kind, &parsed_url, &bytes)?;

        let ledger_root = target.as_ref().and_then(|t| t.ledger_root.as_deref());
        let cache_path = persist_remote_plugin(&digest, kind, &bytes, ledger_root)?;
        info!(
            "cached remote plugin {} at {} (sha256: {})",
            redact_url(&parsed_url),
            cache_path.display(),
            digest
        );

        let dialect = target.as_ref().map(|t| t.dialect).unwrap_or(Dialect::Zhang);
        let snippet = format_plugin_directive(&opts.url, &digest, dialect);

        let (edited_file, edit) = match target {
            Some(target) => {
                let outcome = edit_ledger_file(&target.data_source, &target.target_file, &opts.url, &digest, target.dialect)?;
                (Some(target.target_file), Some(outcome))
            }
            None => (None, None),
        };

        Ok(InstallReport {
            sha256: digest,
            cache_path,
            snippet,
            edited_file,
            edit,
        })
    }

    fn prepare_install_target(
        &self, path: &Path, endpoint: &str, explicit_source: Option<FileSystem>, target_url: &str,
    ) -> Result<InstallTarget, PluginCliError> {
        let (source, data_source, dialect) = self.open_source(path, endpoint, explicit_source)?;
        if data_source.get_existing(endpoint.to_owned())?.is_none() {
            return Err(PluginCliError::EntryFileNotFound { endpoint: endpoint.to_owned() });
        }
        let loaded = data_source.load(source.path.to_string_lossy().into_owned(), source.endpoint.clone())?;
        for missing in &loaded.missing_includes {
            warn!("missing include `{}` while scanning ledger for remote plugins", missing.path);
        }
        warn_if_bundled_mcp_conflicts(&loaded.directives, target_url);

        let matched = find_matching_plugins(&loaded.directives, endpoint, target_url);
        let target_file = match matched.as_slice() {
            [] => endpoint.to_owned(),
            [single] => single.file.clone(),
            many => {
                let formatted = many
                    .iter()
                    .map(|m| format!("{}: {}", m.file, redact_raw_url(&m.module)))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(PluginCliError::AmbiguousPluginDirective {
                    count: many.len(),
                    matches: formatted,
                });
            }
        };
        let ledger_root = data_source.local_root(&source.path);
        Ok(InstallTarget {
            data_source,
            dialect,
            ledger_root,
            target_file,
        })
    }

    /// Execute `zhang plugin fetch`.
    pub fn fetch(&self, opts: &FetchOpts) -> Result<FetchReport, PluginCliError> {
        let mode = match (opts.offline, opts.force) {
            (true, true) => return Err(PluginCliError::ConflictingFetchFlags),
            (true, false) => FetchMode::Offline,
            (false, true) => FetchMode::Force,
            (false, false) => FetchMode::Normal,
        };

        let path = opts.path.clone().unwrap_or_else(|| PathBuf::from("."));
        let (source, data_source, _) = self.open_source(&path, &opts.endpoint, opts.source.clone())?;
        if data_source.get_existing(opts.endpoint.clone())?.is_none() {
            return Err(PluginCliError::EntryFileNotFound {
                endpoint: opts.endpoint.clone(),
            });
        }

        let loaded = data_source.load(source.path.to_string_lossy().into_owned(), source.endpoint.clone())?;
        for missing in &loaded.missing_includes {
            warn!("missing include `{}` while scanning ledger for remote plugins", missing.path);
        }

        let specs = collect_remote_specs(&loaded.directives, &opts.endpoint)?;
        if specs.is_empty() {
            return Ok(FetchReport::default());
        }

        let remote_hosts = resolve_remote_hosts(&self.env).map_err(PluginCliError::Policy)?;
        let ledger_root = data_source.local_root(&source.path);
        fetch_specs(&specs, mode, &remote_hosts, ledger_root.as_deref())
    }

    fn open_source(
        &self, path: &Path, endpoint: &str, explicit_source: Option<FileSystem>,
    ) -> Result<(LedgerSource, OpendalDataSource, Dialect), PluginCliError> {
        let dialect = Dialect::of(endpoint)?;
        let file_system = FileSystem::resolve(explicit_source, &self.env);
        let mut location = LedgerSource {
            path: path.to_path_buf(),
            endpoint: endpoint.to_owned(),
            file_system,
        };
        let data_source = OpendalDataSource::open_with_env(&mut location, &self.env)?;
        Ok((location, data_source, dialect))
    }

    fn resolve_expected_sha(
        &self, flag_sha: Option<Sha256Digest>, checksums_url: Option<&str>, plugin_url: &Url, remote_hosts: &RemoteHostsPolicy,
    ) -> Result<Option<Sha256Digest>, PluginCliError> {
        let checksums_sha = match checksums_url {
            Some(checksums_url) => {
                let filename = url_filename(plugin_url.as_str()).ok_or_else(|| PluginCliError::MissingFilename { url: redact_url(plugin_url) })?;
                let parsed_checksums = validate_https_url(checksums_url)?;
                let checksums_label = redact_url(&parsed_checksums);
                let (bytes, _) = fetch_remote_bytes(checksums_url, remote_hosts, MAX_CHECKSUMS_BYTES)?;
                let text = String::from_utf8(bytes).map_err(|e| PluginCliError::InvalidChecksums {
                    url: checksums_label.clone(),
                    detail: format!("checksums file is not valid UTF-8 at byte offset {}", e.utf8_error().valid_up_to()),
                })?;
                let digest = lookup_sha256sum(&text, filename, &checksums_label)?;
                Some((digest, checksums_label, filename.to_owned()))
            }
            None => None,
        };

        match (flag_sha, checksums_sha) {
            (Some(flag), Some((from_file, checksums_url, filename))) if flag != from_file => Err(PluginCliError::ConflictingChecksums {
                flag: flag.to_hex(),
                checksums: from_file.to_hex(),
                checksums_url,
                filename,
            }),
            (Some(flag), _) => Ok(Some(flag)),
            (None, Some((from_file, _, _))) => Ok(Some(from_file)),
            (None, None) => Ok(None),
        }
    }
}

struct InstallTarget {
    data_source: OpendalDataSource,
    dialect: Dialect,
    ledger_root: Option<PathBuf>,
    target_file: String,
}

fn warn_if_bundled_mcp_conflicts(directives: &[Spanned<Directive>], target_url: &str) {
    let is_mcp = canonical_plugin_stem(target_url).is_some_and(|(stem, _)| stem == "zhang-mcp");
    if !is_mcp {
        return;
    }
    let has_bundled = directives
        .iter()
        .any(|spanned| matches!(&spanned.data, Directive::Plugin(p) if p.module.as_str() == "zhang:mcp"));
    if has_bundled {
        warn!("ledger already declares `plugin \"zhang:mcp\"`; remove it so the remote `zhang-mcp` plugin does not conflict on the same router name");
    }
}

fn parse_entry_file(text: String, endpoint: &str, dialect: Dialect) -> ZhangResult<Vec<Spanned<Directive>>> {
    match dialect {
        Dialect::Zhang => ZhangDataType {}.transform(text, Some(endpoint.to_owned())),
        Dialect::Beancount => Beancount {}.transform(text, Some(endpoint.to_owned())),
    }
}

fn edit_ledger_file(
    data_source: &OpendalDataSource, target_file: &str, new_url: &str, new_sha256: &Sha256Digest, dialect: Dialect,
) -> Result<EditOutcome, PluginCliError> {
    let existing_bytes = data_source
        .get_existing(target_file.to_owned())?
        .ok_or_else(|| PluginCliError::EntryFileNotFound {
            endpoint: target_file.to_owned(),
        })?;
    let existing = FileText::decode(existing_bytes, target_file)?;
    let directives = parse_entry_file(existing.text.clone(), target_file, dialect)?;
    let (updated, outcome) = apply_plugin_install(&existing, &directives, target_file, new_url, new_sha256, dialect)?;
    // Defense in depth: verify the rewritten file still parses cleanly before saving to storage.
    parse_entry_file(updated.text.clone(), target_file, dialect)?;
    data_source.write_file(target_file, &updated.into_bytes())?;
    Ok(outcome)
}

fn collect_remote_specs(directives: &[zhang_ast::Spanned<Directive>], default_file: &str) -> Result<Vec<RemotePluginSpec>, PluginCliError> {
    let mut specs = Vec::new();
    let mut seen = HashSet::new();

    for spanned in directives {
        let Directive::Plugin(plugin) = &spanned.data else {
            continue;
        };
        if !is_remote_module(plugin.module.as_str()) {
            continue;
        }
        let source_file = spanned
            .span
            .filename
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| default_file.to_owned());
        let spec = RemotePluginSpec::from_directive(plugin).map_err(|error| PluginCliError::InvalidDirective { source_file, error })?;
        if seen.insert((spec.raw_url.clone(), spec.sha256)) {
            specs.push(spec);
        }
    }
    Ok(specs)
}

fn fetch_specs(
    specs: &[RemotePluginSpec], mode: FetchMode, remote_hosts: &RemoteHostsPolicy, ledger_root: Option<&Path>,
) -> Result<FetchReport, PluginCliError> {
    let mut report = FetchReport {
        total: specs.len(),
        cached: 0,
        downloaded: 0,
    };

    for spec in specs {
        let display_url = redact_url(&spec.url);
        match mode {
            FetchMode::Offline => match verify_cached_plugin(spec, ledger_root) {
                Ok(Some(path)) => {
                    info!("verified cached remote plugin {} at {}", display_url, path.display());
                    report.cached += 1;
                }
                Ok(None) => {
                    return Err(PluginCliError::OfflineMissing {
                        url: display_url,
                        sha256: spec.sha256.to_hex(),
                    });
                }
                Err(RemotePluginError::CacheCorrupted { path, detail }) => {
                    return Err(PluginCliError::CacheCorruptedHint {
                        url: display_url,
                        detail: format!("{} ({})", path.display(), detail),
                    });
                }
                Err(error) => return Err(PluginCliError::Remote(error)),
            },
            FetchMode::Normal => match verify_cached_plugin(spec, ledger_root) {
                Ok(Some(path)) => {
                    info!("verified cached remote plugin {} at {}", display_url, path.display());
                    report.cached += 1;
                }
                Ok(None) => {
                    download_and_persist(spec, remote_hosts, ledger_root)?;
                    report.downloaded += 1;
                }
                Err(RemotePluginError::CacheCorrupted { path, detail }) => {
                    return Err(PluginCliError::CacheCorruptedHint {
                        url: display_url,
                        detail: format!("{} ({})", path.display(), detail),
                    });
                }
                Err(error) => return Err(PluginCliError::Remote(error)),
            },
            FetchMode::Force => {
                download_and_persist(spec, remote_hosts, ledger_root)?;
                report.downloaded += 1;
            }
        }
    }
    Ok(report)
}

fn download_and_persist(spec: &RemotePluginSpec, remote_hosts: &RemoteHostsPolicy, ledger_root: Option<&Path>) -> Result<(), PluginCliError> {
    let (_, bytes, _) = fetch_remote_plugin(&spec.raw_url, remote_hosts, Some(&spec.sha256))?;
    validate_module_bytes(spec.kind, &spec.url, &bytes)?;
    let path = persist_remote_plugin(&spec.sha256, spec.kind, &bytes, ledger_root)?;
    info!(
        "fetched remote plugin {} -> {} (sha256: {})",
        redact_url(&spec.url),
        path.display(),
        spec.sha256
    );
    Ok(())
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
