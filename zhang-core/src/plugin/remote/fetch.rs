//! Secure per-hop HTTPS downloader for remote plugins with SSRF, DNS-rebinding, size, and timeout defenses.
//!
//! Automatic redirects in `ureq` are disabled (`max_redirects(0)`) together with environment proxies (`proxy(None)`).
//! Each hop (`0..=MAX_REDIRECTS`) shares a single total deadline and is independently validated before connecting:
//!
//! 1. Scheme must be `https` and URL must contain no credentials (userinfo).
//! 2. Host must satisfy the operator's [`RemoteHostsPolicy`].
//! 3. DNS resolution runs through [`crate::plugin::net::resolve`] (bounded by the global lookup quota), must return
//!    at least one address, and **every** resolved IP must be public ([`crate::plugin::net::is_public`]).
//! 4. A fresh per-hop [`Agent`] binds TCP connections to those checked addresses via [`Checked`], while preserving
//!    TLS SNI and X.509 hostname verification against the request URL's host.
//! 5. A `200` response pre-checks `Content-Length <= max_bytes` and streams at most `max_bytes + 1` bytes while
//!    computing SHA-256 incrementally; any overflow or hash mismatch drops the bytes immediately.

use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use ureq::unversioned::transport::DefaultConnector;
use ureq::Agent;
use url::{Host, Url};

use super::{redact_raw_url, redact_url, RemotePluginError, Sha256Digest};
use crate::plugin::net::{self, Checked};
use crate::plugin_policy::RemoteHostsPolicy;

/// Maximum number of HTTP redirects followed when fetching a remote plugin.
pub const MAX_REDIRECTS: usize = 5;

/// Shared total timeout budget across all DNS lookups, redirects, TLS handshakes, and body reads.
pub const DEFAULT_FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Chunk size used when streaming and hashing response bodies.
const STREAM_CHUNK_BYTES: usize = 16 * 1024;

/// Per-hop HTTPS downloader bound to an operator's [`RemoteHostsPolicy`].
pub(crate) struct RemoteFetcher<'a> {
    remote_hosts: &'a RemoteHostsPolicy,
    lookup_identity: String,
    timeout: Duration,
    address_allowed: fn(IpAddr) -> bool,
    #[cfg(any(test, feature = "test_remote_hooks"))]
    test_root_certs_der: Vec<Vec<u8>>,
    #[cfg(any(test, feature = "test_remote_hooks"))]
    test_resolver: Option<super::hooks::TestResolver>,
}

impl<'a> RemoteFetcher<'a> {
    /// Build a fetcher governed by `remote_hosts`. Production builds always enforce [`net::is_public`] and
    /// `webpki-roots`.
    pub(crate) fn new(remote_hosts: &'a RemoteHostsPolicy, initial_url: &Url) -> Self {
        let lookup_identity = format!("remote:{}", redact_url(initial_url));
        #[cfg(any(test, feature = "test_remote_hooks"))]
        if let Some(hooks) = super::hooks::active_hooks() {
            return Self {
                remote_hosts,
                lookup_identity,
                timeout: hooks.timeout.unwrap_or(DEFAULT_FETCH_TIMEOUT),
                address_allowed: hooks.address_allowed.unwrap_or(net::is_public),
                test_root_certs_der: hooks.root_certs_der,
                test_resolver: hooks.resolver,
            };
        }
        Self {
            remote_hosts,
            lookup_identity,
            timeout: DEFAULT_FETCH_TIMEOUT,
            address_allowed: net::is_public,
            #[cfg(any(test, feature = "test_remote_hooks"))]
            test_root_certs_der: Vec::new(),
            #[cfg(any(test, feature = "test_remote_hooks"))]
            test_resolver: None,
        }
    }

    /// Download `initial_url` following up to [`MAX_REDIRECTS`] verified HTTPS redirects, enforcing `max_bytes`
    /// and optional `expected` SHA-256 verification.
    pub(crate) fn fetch(&self, initial_url: &Url, max_bytes: u64, expected: Option<&Sha256Digest>) -> Result<(Vec<u8>, Sha256Digest), RemotePluginError> {
        let deadline = Instant::now() + self.timeout;
        let mut current = initial_url.clone();

        for hop in 0..=MAX_REDIRECTS {
            let url_label = hop_url_label(initial_url, &current, hop);
            let remaining = self.remaining_budget(deadline, &url_label)?;
            let port = self.validate_hop(&current, hop, &url_label)?;
            let checked = self.resolve_and_check(&current, port, remaining, &url_label)?;
            let remaining = self.remaining_budget(deadline, &url_label)?;
            let agent = self.build_agent(checked, remaining);

            let request = ureq::http::Request::builder()
                .method("GET")
                .uri(current.as_str())
                .header("Accept-Encoding", "identity")
                .header("User-Agent", concat!("zhang/", env!("CARGO_PKG_VERSION")))
                .body(())
                .map_err(|e| RemotePluginError::Network {
                    url: url_label.clone(),
                    detail: sanitize_error_text(&e.to_string()),
                })?;

            let response = match agent.run(request) {
                Ok(response) => response,
                Err(ureq::Error::Timeout(_)) => {
                    return Err(RemotePluginError::Timeout {
                        url: url_label,
                        timeout_secs: self.timeout.as_secs_f64(),
                    });
                }
                Err(error) => {
                    return Err(RemotePluginError::Network {
                        url: url_label,
                        detail: sanitize_error_text(&error.to_string()),
                    });
                }
            };

            let status = response.status().as_u16();
            match status {
                301 | 302 | 303 | 307 | 308 => {
                    if hop == MAX_REDIRECTS {
                        return Err(RemotePluginError::TooManyRedirects {
                            url: redact_url(initial_url),
                            max_redirects: MAX_REDIRECTS,
                        });
                    }
                    current = resolve_redirect_target(&current, &response, &url_label)?;
                }
                200 => {
                    return self.read_and_hash(response, &url_label, max_bytes, deadline, expected);
                }
                _ => {
                    return Err(RemotePluginError::HttpStatus { url: url_label, status });
                }
            }
        }

        Err(RemotePluginError::TooManyRedirects {
            url: redact_url(initial_url),
            max_redirects: MAX_REDIRECTS,
        })
    }

    fn remaining_budget(&self, deadline: Instant, url_label: &str) -> Result<Duration, RemotePluginError> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(RemotePluginError::Timeout {
                url: url_label.to_owned(),
                timeout_secs: self.timeout.as_secs_f64(),
            });
        }
        Ok(remaining)
    }

    fn validate_hop(&self, url: &Url, hop: usize, url_label: &str) -> Result<u16, RemotePluginError> {
        if url.scheme() != "https" {
            return Err(RemotePluginError::UnsupportedScheme {
                url: url_label.to_owned(),
                scheme: url.scheme().to_owned(),
            });
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(RemotePluginError::CredentialsForbidden { url: url_label.to_owned() });
        }
        let host = url.host_str().ok_or_else(|| RemotePluginError::InvalidUrl {
            url: url_label.to_owned(),
            detail: "URL has no host".to_owned(),
        })?;
        if self.remote_hosts.is_offline() {
            return Err(RemotePluginError::OfflineCacheMiss { url: url_label.to_owned() });
        }
        if !self.remote_hosts.allows_host(host) {
            return Err(RemotePluginError::RemoteHostDenied {
                url: url_label.to_owned(),
                host: host.to_owned(),
                redirect_hop: (hop > 0).then_some(hop),
            });
        }
        url.port_or_known_default().ok_or_else(|| RemotePluginError::InvalidUrl {
            url: url_label.to_owned(),
            detail: "URL has no port".to_owned(),
        })
    }

    fn resolve_and_check(&self, url: &Url, port: u16, remaining: Duration, url_label: &str) -> Result<Vec<SocketAddr>, RemotePluginError> {
        let host_str = url.host_str().unwrap_or_default();
        let (resolved, named) = match url.host() {
            Some(Host::Ipv4(ip)) => (vec![SocketAddr::new(IpAddr::V4(ip), port)], false),
            Some(Host::Ipv6(ip)) => (vec![SocketAddr::new(IpAddr::V6(ip), port)], false),
            Some(Host::Domain(domain)) => (self.resolve_domain(domain, port, remaining, url_label)?, true),
            None => {
                return Err(RemotePluginError::InvalidUrl {
                    url: url_label.to_owned(),
                    detail: "URL has no host".to_owned(),
                });
            }
        };

        if resolved.is_empty() {
            return Err(RemotePluginError::DnsFailed {
                url: url_label.to_owned(),
                detail: format!("{host_str} resolved to no addresses"),
            });
        }

        let blocked: Vec<String> = resolved
            .iter()
            .filter(|addr| !(self.address_allowed)(addr.ip()))
            .map(|addr| addr.ip().to_string())
            .collect();
        if !blocked.is_empty() {
            let detail = match named {
                true => format!("{host_str} resolves to non-public address(es): {}", blocked.join(", ")),
                false => format!("{host_str} is not a public address"),
            };
            return Err(RemotePluginError::NonPublicAddress {
                url: url_label.to_owned(),
                detail,
            });
        }
        Ok(resolved)
    }

    fn resolve_domain(&self, domain: &str, port: u16, remaining: Duration, url_label: &str) -> Result<Vec<SocketAddr>, RemotePluginError> {
        #[cfg(any(test, feature = "test_remote_hooks"))]
        if let Some(resolver) = &self.test_resolver {
            return resolver(domain, port).map_err(|detail| RemotePluginError::DnsFailed {
                url: url_label.to_owned(),
                detail,
            });
        }
        net::resolve(domain, port, Some(remaining), &self.lookup_identity).map_err(|detail| {
            if detail == "timeout" {
                RemotePluginError::Timeout {
                    url: url_label.to_owned(),
                    timeout_secs: self.timeout.as_secs_f64(),
                }
            } else {
                RemotePluginError::DnsFailed {
                    url: url_label.to_owned(),
                    detail,
                }
            }
        })
    }

    fn build_agent(&self, checked: Vec<SocketAddr>, remaining: Duration) -> Agent {
        let builder = Agent::config_builder()
            .max_redirects(0)
            .proxy(None)
            .http_status_as_error(false)
            .timeout_global(Some(remaining));

        #[cfg(any(test, feature = "test_remote_hooks"))]
        let builder = if !self.test_root_certs_der.is_empty() {
            use ureq::tls::{Certificate, RootCerts, TlsConfig};
            let certs: Vec<Certificate<'static>> = self.test_root_certs_der.iter().map(|der| Certificate::from_der(der).to_owned()).collect();
            builder.tls_config(TlsConfig::builder().root_certs(RootCerts::new_with_certs(&certs)).build())
        } else {
            builder
        };

        Agent::with_parts(builder.build(), DefaultConnector::new(), Checked(checked))
    }

    fn read_and_hash(
        &self, response: ureq::http::Response<ureq::Body>, url_label: &str, max_bytes: u64, deadline: Instant, expected: Option<&Sha256Digest>,
    ) -> Result<(Vec<u8>, Sha256Digest), RemotePluginError> {
        if let Some(declared) = response
            .headers()
            .get(ureq::http::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
        {
            if declared > max_bytes {
                return Err(RemotePluginError::TooLarge {
                    url: url_label.to_owned(),
                    max_bytes,
                });
            }
        }

        let mut reader = response.into_body().into_reader().take(max_bytes.saturating_add(1));
        let mut bytes = Vec::new();
        let mut hasher = Sha256::new();
        let mut chunk = [0u8; STREAM_CHUNK_BYTES];

        loop {
            if Instant::now() > deadline {
                return Err(RemotePluginError::Timeout {
                    url: url_label.to_owned(),
                    timeout_secs: self.timeout.as_secs_f64(),
                });
            }
            let read = match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => n,
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    return Err(RemotePluginError::Timeout {
                        url: url_label.to_owned(),
                        timeout_secs: self.timeout.as_secs_f64(),
                    });
                }
                Err(error) => {
                    return Err(RemotePluginError::Network {
                        url: url_label.to_owned(),
                        detail: sanitize_error_text(&error.to_string()),
                    });
                }
            };
            if (bytes.len() as u64).saturating_add(read as u64) > max_bytes {
                return Err(RemotePluginError::TooLarge {
                    url: url_label.to_owned(),
                    max_bytes,
                });
            }
            let slice = &chunk[..read];
            hasher.update(slice);
            bytes.extend_from_slice(slice);
        }

        let digest_bytes: [u8; 32] = hasher.finalize().into();
        let actual = Sha256Digest::from_raw(digest_bytes);
        if let Some(expected) = expected {
            if actual != *expected {
                return Err(RemotePluginError::HashMismatch {
                    url: url_label.to_owned(),
                    expected: expected.to_hex(),
                    actual: actual.to_hex(),
                });
            }
        }
        Ok((bytes, actual))
    }
}

/// Format a redacted URL label that preserves the original directive URL across redirects.
fn hop_url_label(initial_url: &Url, current: &Url, hop: usize) -> String {
    let initial = redact_url(initial_url);
    if hop == 0 {
        return initial;
    }
    let target = redact_url(current);
    if initial == target {
        initial
    } else {
        format!("{initial} (redirected to {target})")
    }
}

fn resolve_redirect_target(current: &Url, response: &ureq::http::Response<ureq::Body>, url_label: &str) -> Result<Url, RemotePluginError> {
    let location = response
        .headers()
        .get(ureq::http::header::LOCATION)
        .ok_or_else(|| RemotePluginError::InvalidRedirect {
            url: url_label.to_owned(),
            detail: "redirect response is missing a Location header".to_owned(),
        })?
        .to_str()
        .map_err(|_| RemotePluginError::InvalidRedirect {
            url: url_label.to_owned(),
            detail: "Location header is not valid ASCII/UTF-8".to_owned(),
        })?
        .trim();

    if location.is_empty() {
        return Err(RemotePluginError::InvalidRedirect {
            url: url_label.to_owned(),
            detail: "Location header is empty".to_owned(),
        });
    }

    current.join(location).map_err(|e| RemotePluginError::InvalidRedirect {
        url: url_label.to_owned(),
        detail: format!("cannot resolve Location {}: {e}", redact_raw_url(location)),
    })
}

/// Strip any `?query` or `#fragment` tokens that might appear inside an underlying transport error string.
fn sanitize_error_text(text: &str) -> String {
    let mut sanitized = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("://") {
        // Keep everything up to `://`
        let end_scheme = idx + 3;
        sanitized.push_str(&rest[..end_scheme]);
        rest = &rest[end_scheme..];
        let token_end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>'))
            .unwrap_or(rest.len());
        let url_part = &rest[..token_end];
        let cut = url_part.find(['?', '#']).unwrap_or(url_part.len());
        sanitized.push_str(&url_part[..cut]);
        rest = &rest[token_end..];
    }
    sanitized.push_str(rest);
    sanitized
}
