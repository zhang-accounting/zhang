//! Comprehensive unit and loopback-TLS tests for secure remote HTTPS plugin loading and persistent caching.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};
use url::Url;
use zhang_ast::{Meta, Plugin, ZhangString};

use super::cache::{CacheLimits, RemoteCache, MAX_CACHE_BYTES, MAX_CACHE_FILES, REMOTE_CACHE_SUBDIR};
use super::hooks::{set_thread_hooks, CacheDirOverride, RemoteTestHooks};
use super::{
    fetch_remote_bytes, fetch_remote_plugin, load_verified_bytes, persist_remote_plugin, redact_raw_url, redact_url, validate_module_bytes,
    verify_cached_plugin, RemoteModuleKind, RemotePluginError, RemotePluginSpec, Sha256Digest, MAX_REMOTE_LUA_BYTES, MAX_REMOTE_WASM_BYTES,
};
use crate::clock::Clock;
use crate::data_source::LocalFileSystemDataSource;
use crate::data_type::text::ZhangDataType;
use crate::ledger::Ledger;
use crate::plugin::capabilities::plugin_seed;
use crate::plugin::disk_cache::SUBDIRECTORY as WASMTIME_SUBDIR;
use crate::plugin::net;
use crate::plugin_policy::{PluginLevel, PluginPolicy, RemoteHostsPolicy, MIB};

/// Python 3 stdlib loopback HTTPS server driven by a JSON route table for offline TLS + 302 tests.
const TLS_SERVER_SCRIPT: &str = r#"
import http.server, json, ssl, sys, time

cert_path, key_path, routes_path, log_path = sys.argv[1:5]
with open(routes_path, "r", encoding="utf-8") as f:
    ROUTES = json.load(f)

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, fmt, *args):
        pass
    def do_GET(self):
        path = self.path.split("?", 1)[0]
        with open(log_path, "a", encoding="utf-8") as lf:
            lf.write(f"{self.headers.get('Host', '')}|{self.path}\n")
        spec = ROUTES.get(path)
        if spec is None:
            body = b"not found"
            self.send_response(404)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(body)
            return
        delay_ms = spec.get("delay_ms", 0)
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        status = spec.get("status", 200)
        self.send_response(status)
        if "location" in spec:
            loc = spec["location"].replace("{port}", str(self.server.server_port))
            self.send_header("Location", loc)
        body = spec.get("body", "").encode("utf-8")
        if "repeat_byte" in spec:
            body = bytes([spec["repeat_byte"]]) * spec["repeat_len"]
        if "content_length" in spec:
            self.send_header("Content-Length", str(spec["content_length"]))
        elif not spec.get("omit_content_length", False):
            self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        if body:
            try:
                self.wfile.write(body)
                self.wfile.flush()
            except BrokenPipeError:
                pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(certfile=cert_path, keyfile=key_path)
server.socket = ctx.wrap_socket(server.socket, server_side=True)
print(f"PORT={server.server_port}", flush=True)
server.serve_forever()
"#;

struct TestHttpsServer {
    _dir: TempDir,
    child: Option<Child>,
    port: u16,
    cert_der: Vec<u8>,
    log_path: PathBuf,
}

fn generate_test_ca_and_cert(dir: &Path) -> (PathBuf, PathBuf, Vec<u8>) {
    let ca_key = dir.join("ca.key");
    let ca_pem = dir.join("ca.pem");
    let ca_der = dir.join("ca.der");
    let cert_key = dir.join("server.key");
    let cert_csr = dir.join("server.csr");
    let cert_pem = dir.join("server.pem");
    let ext_file = dir.join("ext.cnf");

    std::fs::write(
        &ext_file,
        "basicConstraints=critical,CA:FALSE\n\
         keyUsage=critical,digitalSignature\n\
         extendedKeyUsage=serverAuth\n\
         subjectAltName=DNS:localhost,DNS:origin.example.test,DNS:cdn.example.test,DNS:blocked.example.test,IP:127.0.0.1\n",
    )
    .expect("write openssl ext");

    let run_openssl = |args: &[&str]| {
        let status = Command::new("openssl")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("openssl must be installed for TLS tests");
        assert!(status.success(), "openssl failed: {args:?}");
    };
    fn s(p: &Path) -> &str {
        p.to_str().expect("utf-8 temp path")
    }
    run_openssl(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-keyout",
        s(&ca_key),
        "-out",
        s(&ca_pem),
        "-days",
        "1",
        "-subj",
        "/CN=Zhang Test Root CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
    ]);
    run_openssl(&["x509", "-in", s(&ca_pem), "-outform", "DER", "-out", s(&ca_der)]);
    run_openssl(&[
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-keyout",
        s(&cert_key),
        "-out",
        s(&cert_csr),
        "-subj",
        "/CN=localhost",
    ]);
    run_openssl(&[
        "x509",
        "-req",
        "-in",
        s(&cert_csr),
        "-CA",
        s(&ca_pem),
        "-CAkey",
        s(&ca_key),
        "-CAcreateserial",
        "-out",
        s(&cert_pem),
        "-days",
        "1",
        "-extfile",
        s(&ext_file),
    ]);

    let cert_der = std::fs::read(&ca_der).expect("read CA DER");
    (cert_pem, cert_key, cert_der)
}

impl TestHttpsServer {
    fn start(routes: Value) -> Self {
        let dir = tempdir().expect("tempdir for TLS server");
        let routes_path = dir.path().join("routes.json");
        let log_path = dir.path().join("requests.log");
        let (cert_pem, cert_key, cert_der) = generate_test_ca_and_cert(dir.path());
        std::fs::write(&routes_path, routes.to_string()).expect("write routes");
        std::fs::write(&log_path, "").expect("init request log");

        let mut child = Command::new("python3")
            .args(["-c", TLS_SERVER_SCRIPT])
            .arg(&cert_pem)
            .arg(&cert_key)
            .arg(&routes_path)
            .arg(&log_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("python3 must be installed for TLS tests");

        let stdout = child.stdout.take().expect("captured stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read server port line");
        let port: u16 = line
            .trim()
            .strip_prefix("PORT=")
            .unwrap_or_else(|| panic!("unexpected server startup output: {line:?}"))
            .parse()
            .expect("valid port");

        Self {
            _dir: dir,
            child: Some(child),
            port,
            cert_der,
            log_path,
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn requests(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log_path).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn loopback_hooks(&self, cache_dir: CacheDirOverride) -> RemoteTestHooks {
        let port = self.port;
        RemoteTestHooks {
            root_certs_der: vec![self.cert_der.clone()],
            address_allowed: Some(allow_any_ip),
            resolver: Some(Arc::new(move |host, req_port| match host {
                "origin.example.test" | "cdn.example.test" | "blocked.example.test" | "localhost" => {
                    let target_port = if req_port == 443 { port } else { req_port };
                    Ok(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), target_port)])
                }
                other => Err(format!("unexpected host in test resolver: {other}")),
            })),
            timeout: Some(Duration::from_secs(5)),
            cache_dir: Some(cache_dir),
            cache_limits: None,
        }
    }
}

impl Drop for TestHttpsServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn allow_any_ip(_: IpAddr) -> bool {
    true
}

fn directive(url: &str, sha256_values: &[&str]) -> Plugin {
    let mut meta = Meta::default();
    for val in sha256_values {
        meta.insert("sha256".to_owned(), ZhangString::quote(*val));
    }
    Plugin {
        module: ZhangString::quote(url),
        value: vec![],
        meta,
    }
}

fn minimal_lua(name: &str, body: &str) -> String {
    format!(
        "local M = {{ name = \"{name}\", version = \"1.0.0\", types = {{ \"Router\" }} }}\n\
         function M.router(_req) return {{ status = 200, body = \"{body}\" }} end\n\
         return M\n"
    )
}

#[test]
fn sha256_parser_normalizes_prefix_case_and_rejects_invalid_values() {
    let raw = "AB".repeat(32);
    let expected = "ab".repeat(32);
    assert_eq!(Sha256Digest::parse(&raw).unwrap().to_hex(), expected);
    assert_eq!(Sha256Digest::parse(&format!("  SHA256:{raw}  ")).unwrap().to_hex(), expected);
    assert_eq!(Sha256Digest::parse(&format!("sha256:{expected}")).unwrap().to_hex(), expected);

    for bad in ["", "sha256:", &"a".repeat(63), &"a".repeat(65), &"g".repeat(64), "sha256: nothex"] {
        assert!(matches!(Sha256Digest::parse(bad), Err(RemotePluginError::InvalidSha256 { .. })), "{bad:?}");
    }
}

#[test]
fn directive_validation_enforces_https_no_credentials_extension_and_single_sha256() {
    let valid_sha = "0123456789abcdef".repeat(4);

    let spec = RemotePluginSpec::from_directive(&directive(
        "https://example.com/releases/plugin.LUA?token=secret#frag",
        &[&format!("SHA256:{valid_sha}")],
    ))
    .unwrap();
    assert_eq!(spec.kind, RemoteModuleKind::Lua);
    assert_eq!(spec.sha256.to_hex(), valid_sha);
    assert_eq!(spec.raw_url, "https://example.com/releases/plugin.LUA?token=secret#frag");

    let wasm_spec = RemotePluginSpec::from_directive(&directive("https://example.com/mod.Wasm?v=1", &[&valid_sha])).unwrap();
    assert_eq!(wasm_spec.kind, RemoteModuleKind::Wasm);
    assert_eq!(wasm_spec.kind.max_bytes(), MAX_REMOTE_WASM_BYTES);
    assert_eq!(RemoteModuleKind::Lua.max_bytes(), MAX_REMOTE_LUA_BYTES);

    assert!(matches!(
        RemotePluginSpec::from_directive(&directive("https://example.com/a.lua", &[])),
        Err(RemotePluginError::MissingSha256 { .. })
    ));
    assert!(matches!(
        RemotePluginSpec::from_directive(&directive("https://example.com/a.lua", &[&valid_sha, &valid_sha])),
        Err(RemotePluginError::DuplicateSha256 { .. })
    ));
    for url in ["http://example.com/a.lua", "file:///etc/passwd.lua", "s3://bucket/a.wasm"] {
        assert!(matches!(
            RemotePluginSpec::from_directive(&directive(url, &[&valid_sha])),
            Err(RemotePluginError::UnsupportedScheme { .. })
        ));
    }
    let cred_err = RemotePluginSpec::from_directive(&directive("https://alice:hunter2@example.com/a.lua?sig=xyz", &[&valid_sha])).unwrap_err();
    assert!(matches!(cred_err, RemotePluginError::CredentialsForbidden { .. }));
    assert!(!cred_err.to_string().contains("hunter2"));
    assert!(!cred_err.to_string().contains("xyz"));

    for bad_ext in [
        "https://example.com/plugin.wat",
        "https://example.com/plugin",
        "https://example.com/plugin.txt",
        "https://example.com/plugin.lua.bak",
    ] {
        assert!(
            matches!(
                RemotePluginSpec::from_directive(&directive(bad_ext, &[&valid_sha])),
                Err(RemotePluginError::UnsupportedExtension { .. })
            ),
            "{bad_ext}"
        );
    }

    let parsed = Url::parse("https://user:pass@example.com/a.lua?sig=secret#part").unwrap();
    assert_eq!(redact_url(&parsed), "https://example.com/a.lua");
    assert_eq!(redact_raw_url("https://user:pass@bad host/a.lua?sig=secret"), "https://bad host/a.lua");

    for bad_ws in [
        " https://example.com/a.lua",
        "https://example.com/a.lua ",
        "https://example.com/a\tb.lua",
        "https://example.com/a\nb.lua",
        "https://example.com/a\x00b.lua",
    ] {
        assert!(
            matches!(RemotePluginSpec::validate_url(bad_ws), Err(RemotePluginError::InvalidUrl { .. })),
            "URL with whitespace or control chars must be rejected: {bad_ws:?}"
        );
    }
}

#[test]
fn loopback_tls_302_downloads_persists_cache_and_reloads_offline_after_server_stop() {
    let script_v1 = minimal_lua("remote-echo", "v1");
    let script_v2 = minimal_lua("remote-echo", "v2");
    let sha_v1 = Sha256Digest::from_bytes(script_v1.as_bytes());
    let sha_v2 = Sha256Digest::from_bytes(script_v2.as_bytes());

    let mut server = TestHttpsServer::start(json!({
        "/releases/v1/echo.lua": {
            "status": 302,
            "location": "https://cdn.example.test:{port}/assets/blob-v1?X-Amz-Signature=supersecret"
        },
        "/assets/blob-v1": { "status": 200, "body": script_v1 },
        "/releases/v2/echo.lua": { "status": 200, "body": script_v2 }
    }));

    let cache = tempdir().unwrap();
    let ledger_dir = tempdir().unwrap();
    let url_v1 = format!("https://origin.example.test:{}/releases/v1/echo.lua?ref=1", server.port);
    let url_v2 = format!("https://origin.example.test:{}/releases/v2/echo.lua", server.port);

    let main_v1 = format!("option \"features.plugin\" \"true\"\nplugin \"{url_v1}\"\n  sha256: \"{sha_v1}\"\n");
    std::fs::write(ledger_dir.path().join("main.zhang"), &main_v1).unwrap();

    let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
    let source = Arc::new(LocalFileSystemDataSource::new(ZhangDataType {}));

    // 1. Initial load fetches across TLS + 302 redirect and persists under <cache>/remote/<sha256>.lua
    let ledger1 = Ledger::load_with_policy(
        ledger_dir.path().to_path_buf(),
        "main.zhang".to_owned(),
        source.clone(),
        Clock::System,
        Arc::new(PluginPolicy::default()),
    )
    .expect("initial remote plugin load");

    assert_eq!(server.requests().len(), 2, "expected origin 302 + cdn 200");
    let cached_file = cache.path().join(REMOTE_CACHE_SUBDIR).join(format!("{sha_v1}.lua"));
    assert!(cached_file.is_file(), "cached file must exist at {}", cached_file.display());
    assert!(!cache.path().join(WASMTIME_SUBDIR).join(format!("{sha_v1}.lua")).exists());

    let plugin1 = ledger1.plugins.router("remote-echo").expect("router registered");
    let redacted_v1 = format!("https://origin.example.test:{}/releases/v1/echo.lua", server.port);
    assert_eq!(plugin1.module(), url_v1);
    assert_eq!(plugin1.script().map(|s| s.name.as_str()), Some(redacted_v1.as_str()));
    assert_eq!(plugin_seed(plugin1.module(), 0, None), plugin_seed(&url_v1, 0, None));
    assert!(ledger1.extra_inputs.is_empty(), "remote module must not enter local extra_inputs");

    // 2. Updating URL + sha256 loads v2 and changes RegisteredPlugin::hash_code (advancing ledger_fingerprint)
    let main_v2 = format!("option \"features.plugin\" \"true\"\nplugin \"{url_v2}\"\n  sha256: \"{sha_v2}\"\n");
    std::fs::write(ledger_dir.path().join("main.zhang"), &main_v2).unwrap();
    let ledger2 = Ledger::load_with_policy(
        ledger_dir.path().to_path_buf(),
        "main.zhang".to_owned(),
        source.clone(),
        Clock::System,
        Arc::new(PluginPolicy::default()),
    )
    .expect("updated remote plugin load");

    let hash_of = |ledger: &Ledger| {
        let mut h = DefaultHasher::new();
        ledger.plugins.router("remote-echo").unwrap().hash_code(&mut h);
        h.finish()
    };
    assert_ne!(hash_of(&ledger1), hash_of(&ledger2));

    // 3. Stop server completely: reload of v1 succeeds from cache with zero network even under RemoteHostsPolicy::None
    server.stop();
    std::fs::write(ledger_dir.path().join("main.zhang"), &main_v1).unwrap();
    let offline_policy = PluginPolicy {
        remote_hosts: RemoteHostsPolicy::None,
        ..PluginPolicy::default()
    };
    let ledger_offline = Ledger::load_with_policy(
        ledger_dir.path().to_path_buf(),
        "main.zhang".to_owned(),
        source,
        Clock::System,
        Arc::new(offline_policy),
    )
    .expect("cached remote plugin must load offline after server stops");
    assert_eq!(ledger_offline.plugins.router("remote-echo").unwrap().module(), url_v1);
}

#[test]
fn tampered_symlink_or_oversized_cache_file_refuses_load_without_deleting_file() {
    let script = minimal_lua("tamper", "ok");
    let sha = Sha256Digest::from_bytes(script.as_bytes());
    let cache = tempdir().unwrap();
    let remote_dir = cache.path().join(REMOTE_CACHE_SUBDIR);
    std::fs::create_dir_all(&remote_dir).unwrap();
    let entry = remote_dir.join(format!("{sha}.lua"));
    std::fs::write(&entry, b"-- tampered bytes").unwrap();

    let _guard = set_thread_hooks(RemoteTestHooks {
        cache_dir: Some(CacheDirOverride::Explicit(cache.path().to_path_buf())),
        ..RemoteTestHooks::default()
    });

    let spec = RemotePluginSpec::from_directive(&directive("https://example.com/tamper.lua", &[&sha.to_hex()])).unwrap();
    let err = load_verified_bytes(&spec, &RemoteHostsPolicy::Any, None).unwrap_err();
    assert!(matches!(err, RemotePluginError::CacheCorrupted { .. }), "{err}");
    assert!(err.to_string().contains(&entry.display().to_string()), "{err}");
    assert!(entry.exists(), "corrupted cache file must NOT be silently deleted");

    // Oversized cached file is also refused without deletion
    std::fs::write(&entry, vec![b'x'; MAX_REMOTE_LUA_BYTES as usize + 1]).unwrap();
    let oversized_err = load_verified_bytes(&spec, &RemoteHostsPolicy::Any, None).unwrap_err();
    assert!(matches!(oversized_err, RemotePluginError::CacheCorrupted { .. }), "{oversized_err}");
    assert!(entry.exists());

    // Symlink in place of cached file is refused without deletion
    #[cfg(unix)]
    {
        let target = cache.path().join("elsewhere.lua");
        std::fs::write(&target, &script).unwrap();
        std::fs::remove_file(&entry).unwrap();
        std::os::unix::fs::symlink(&target, &entry).unwrap();
        let link_err = load_verified_bytes(&spec, &RemoteHostsPolicy::Any, None).unwrap_err();
        assert!(matches!(link_err, RemotePluginError::CacheCorrupted { .. }), "{link_err}");
        assert!(std::fs::symlink_metadata(&entry).is_ok());
    }
}

#[test]
fn ssrf_blocks_private_loopback_mapped_nat64_mixed_dns_and_private_redirect() {
    let sha = Sha256Digest::from_bytes(b"return {}");

    // Direct IP literals blocked by real net::is_public
    for host in [
        "127.0.0.1",
        "10.0.0.1",
        "169.254.169.254",
        "100.64.0.1",
        "[::1]",
        "[::ffff:127.0.0.1]",
        "[::ffff:169.254.169.254]",
        "[64:ff9b::7f00:1]",
        "[fc00::1]",
        "[fe80::1]",
    ] {
        let url = format!("https://{host}/plugin.lua");
        let err = fetch_remote_plugin(&url, &RemoteHostsPolicy::Any, Some(&sha)).unwrap_err();
        assert!(matches!(err, RemotePluginError::NonPublicAddress { .. }), "{url}: {err}");
    }

    // Mixed DNS returning one public IP and one loopback/private IP must reject the entire hop
    let cache = tempdir().unwrap();
    let _guard = set_thread_hooks(RemoteTestHooks {
        address_allowed: Some(net::is_public),
        resolver: Some(Arc::new(|_host, port| {
            Ok(vec![
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), port),
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
            ])
        })),
        cache_dir: Some(CacheDirOverride::Explicit(cache.path().to_path_buf())),
        ..RemoteTestHooks::default()
    });
    let err = fetch_remote_plugin("https://mixed.example.test/p.lua", &RemoteHostsPolicy::Any, Some(&sha)).unwrap_err();
    assert!(matches!(err, RemotePluginError::NonPublicAddress { .. }), "{err}");

    // Mixed IPv6 NAT64 embedding private IPv4
    let _guard_v6 = set_thread_hooks(RemoteTestHooks {
        address_allowed: Some(net::is_public),
        resolver: Some(Arc::new(|_host, port| {
            let nat64_private: Ipv6Addr = "64:ff9b::a9fe:a9fe".parse().unwrap();
            Ok(vec![SocketAddr::new(IpAddr::V6(nat64_private), port)])
        })),
        cache_dir: Some(CacheDirOverride::Explicit(cache.path().to_path_buf())),
        ..RemoteTestHooks::default()
    });
    let err_v6 = fetch_remote_plugin("https://nat64.example.test/p.lua", &RemoteHostsPolicy::Any, Some(&sha)).unwrap_err();
    assert!(matches!(err_v6, RemotePluginError::NonPublicAddress { .. }), "{err_v6}");
}

#[test]
fn redirects_enforce_https_host_allowlist_ssrf_and_max_five_hops() {
    let body = minimal_lua("redir", "ok");
    let sha = Sha256Digest::from_bytes(body.as_bytes());
    let server = TestHttpsServer::start(json!({
        "/downgrade.lua": { "status": 302, "location": "http://cdn.example.test:{port}/final.lua" },
        "/to-cdn.lua": { "status": 302, "location": "https://cdn.example.test:{port}/final.lua" },
        "/to-private.lua": { "status": 302, "location": "https://10.0.0.1/final.lua" },
        "/hop0.lua": { "status": 302, "location": "https://origin.example.test:{port}/hop1" },
        "/hop1": { "status": 302, "location": "https://origin.example.test:{port}/hop2" },
        "/hop2": { "status": 302, "location": "https://origin.example.test:{port}/hop3" },
        "/hop3": { "status": 302, "location": "https://origin.example.test:{port}/hop4" },
        "/hop4": { "status": 302, "location": "https://origin.example.test:{port}/hop5" },
        "/hop5": { "status": 200, "body": body },
        "/loop0.lua": { "status": 302, "location": "https://origin.example.test:{port}/loop1" },
        "/loop1": { "status": 302, "location": "https://origin.example.test:{port}/loop2" },
        "/loop2": { "status": 302, "location": "https://origin.example.test:{port}/loop3" },
        "/loop3": { "status": 302, "location": "https://origin.example.test:{port}/loop4" },
        "/loop4": { "status": 302, "location": "https://origin.example.test:{port}/loop5" },
        "/loop5": { "status": 302, "location": "https://origin.example.test:{port}/final.lua" },
        "/final.lua": { "status": 200, "body": body }
    }));

    let cache = tempdir().unwrap();
    let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
    let port = server.port;

    // 302 downgrade to http:// is rejected
    let downgrade = fetch_remote_plugin(
        &format!("https://origin.example.test:{port}/downgrade.lua"),
        &RemoteHostsPolicy::Any,
        Some(&sha),
    )
    .unwrap_err();
    assert!(matches!(downgrade, RemotePluginError::UnsupportedScheme { .. }), "{downgrade}");

    // 302 redirect target disallowed by ZHANG_PLUGIN_REMOTE_HOSTS allowlist
    let only_origin = RemoteHostsPolicy::AllowList(vec!["origin.example.test".to_owned()]);
    let denied = fetch_remote_plugin(&format!("https://origin.example.test:{port}/to-cdn.lua"), &only_origin, Some(&sha)).unwrap_err();
    assert!(matches!(denied, RemotePluginError::RemoteHostDenied { redirect_hop: Some(1), .. }), "{denied}");

    // Allowlist covering both origin and wildcard CDN succeeds
    let both = RemoteHostsPolicy::AllowList(vec!["origin.example.test".to_owned(), "*.example.test".to_owned()]);
    assert!(fetch_remote_plugin(&format!("https://origin.example.test:{port}/to-cdn.lua"), &both, Some(&sha)).is_ok());

    // Exactly 5 redirects succeeds
    assert!(fetch_remote_plugin(&format!("https://origin.example.test:{port}/hop0.lua"), &RemoteHostsPolicy::Any, Some(&sha)).is_ok());

    // 6 redirects fails with TooManyRedirects
    let too_many = fetch_remote_plugin(&format!("https://origin.example.test:{port}/loop0.lua"), &RemoteHostsPolicy::Any, Some(&sha)).unwrap_err();
    assert!(matches!(too_many, RemotePluginError::TooManyRedirects { max_redirects: 5, .. }), "{too_many}");

    // Redirect to private IP fails when only loopback is exempted for test server
    let mut strict_hooks = server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf()));
    strict_hooks.address_allowed = Some(|ip| ip.is_loopback() || net::is_public(ip));
    let _strict_guard = set_thread_hooks(strict_hooks);
    let ssrf_redir = fetch_remote_plugin(
        &format!("https://origin.example.test:{port}/to-private.lua"),
        &RemoteHostsPolicy::Any,
        Some(&sha),
    )
    .unwrap_err();
    assert!(matches!(ssrf_redir, RemotePluginError::NonPublicAddress { .. }), "{ssrf_redir}");
}

#[test]
fn download_enforces_hash_match_size_limits_timeout_and_query_redaction() {
    let good = minimal_lua("check", "good");
    let bad_lua = "local x = (";
    let bad_lua_sha = Sha256Digest::from_bytes(bad_lua.as_bytes());
    let wrong_sha = Sha256Digest::from_bytes(b"other content");
    let good_sha = Sha256Digest::from_bytes(good.as_bytes());
    let server = TestHttpsServer::start(json!({
        "/good.lua": { "status": 200, "body": good },
        "/broken.lua": { "status": 200, "body": bad_lua },
        "/declared-huge.lua": { "status": 200, "body": "tiny", "content_length": (MAX_REMOTE_LUA_BYTES + 1) },
        "/stream-huge.lua": { "status": 200, "repeat_byte": 97, "repeat_len": (MAX_REMOTE_LUA_BYTES + 10), "omit_content_length": true },
        "/slow.lua": { "status": 200, "body": good, "delay_ms": 1500 }
    }));
    let cache = tempdir().unwrap();
    let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
    let port = server.port;

    // Hash mismatch must fail, redact ?query, and leave cache empty
    let mismatch_url = format!("https://origin.example.test:{port}/good.lua?secret_sig=topsecret");
    let spec = RemotePluginSpec::from_directive(&directive(&mismatch_url, &[&wrong_sha.to_hex()])).unwrap();
    let err = load_verified_bytes(&spec, &RemoteHostsPolicy::Any, None).unwrap_err();
    assert!(matches!(err, RemotePluginError::HashMismatch { .. }), "{err}");
    assert!(!err.to_string().contains("topsecret"), "query secret leaked: {err}");
    assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).exists(), "mismatched bytes must never be cached");

    // Lua syntax error on a signed URL must also strip ?query from script name / error text
    let ledger_dir = tempdir().unwrap();
    let broken_url = format!("https://origin.example.test:{port}/broken.lua?token=leaked-token");
    std::fs::write(
        ledger_dir.path().join("main.zhang"),
        format!("option \"features.plugin\" \"true\"\nplugin \"{broken_url}\"\n  sha256: \"{bad_lua_sha}\"\n"),
    )
    .unwrap();
    let source = Arc::new(LocalFileSystemDataSource::new(ZhangDataType {}));
    let lua_err = Ledger::load_with_policy(
        ledger_dir.path().to_path_buf(),
        "main.zhang".to_owned(),
        source,
        Clock::System,
        Arc::new(PluginPolicy::default()),
    )
    .err()
    .expect("broken Lua script must fail")
    .to_string();
    assert!(!lua_err.contains("leaked-token"), "Lua load error leaked query string: {lua_err}");

    // Content-Length pre-check rejects oversized response
    let declared = fetch_remote_plugin(
        &format!("https://origin.example.test:{port}/declared-huge.lua"),
        &RemoteHostsPolicy::Any,
        Some(&good_sha),
    )
    .unwrap_err();
    assert!(matches!(declared, RemotePluginError::TooLarge { .. }), "{declared}");

    // Streaming limit rejects oversized body without Content-Length (generous 5s timeout avoids CI flake)
    let streamed = fetch_remote_plugin(
        &format!("https://origin.example.test:{port}/stream-huge.lua"),
        &RemoteHostsPolicy::Any,
        Some(&good_sha),
    )
    .unwrap_err();
    assert!(matches!(streamed, RemotePluginError::TooLarge { .. }), "{streamed}");

    // Dedicated short timeout scope for slow response
    let mut slow_hooks = server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf()));
    slow_hooks.timeout = Some(Duration::from_millis(400));
    let _slow_guard = set_thread_hooks(slow_hooks);
    let timed_out = fetch_remote_plugin(
        &format!("https://origin.example.test:{port}/slow.lua"),
        &RemoteHostsPolicy::Any,
        Some(&good_sha),
    )
    .unwrap_err();
    assert!(matches!(timed_out, RemotePluginError::Timeout { .. }), "{timed_out}");
}

#[test]
fn cache_handles_container_permissions_readonly_fallback_disabled_and_ledger_overlap() {
    let script = minimal_lua("container", "ok");
    let sha = Sha256Digest::from_bytes(script.as_bytes());
    let server = TestHttpsServer::start(json!({
        "/p.lua": { "status": 200, "body": script }
    }));
    let port = server.port;
    let url = format!("https://origin.example.test:{port}/p.lua");
    let spec = RemotePluginSpec::from_directive(&directive(&url, &[&sha.to_hex()])).unwrap();

    // 1. Explicit cache dir with 0o755 / read-only pre-baked entry loads cleanly offline
    let prebaked = tempdir().unwrap();
    let remote_dir = prebaked.path().join(REMOTE_CACHE_SUBDIR);
    std::fs::create_dir_all(&remote_dir).unwrap();
    let entry = remote_dir.join(format!("{sha}.lua"));
    std::fs::write(&entry, &script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(prebaked.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&remote_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    {
        let _guard = set_thread_hooks(RemoteTestHooks {
            cache_dir: Some(CacheDirOverride::Explicit(prebaked.path().to_path_buf())),
            ..RemoteTestHooks::default()
        });
        let loaded = load_verified_bytes(&spec, &RemoteHostsPolicy::None, None).expect("pre-baked 0o555 volume must load");
        assert_eq!(loaded, script.as_bytes());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&remote_dir, std::fs::Permissions::from_mode(0o755));
    }

    // 2. Disabled cache downloads and returns verified bytes without writing disk
    {
        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Disabled));
        let loaded = load_verified_bytes(&spec, &RemoteHostsPolicy::Any, None).expect("disabled cache falls back to memory");
        assert_eq!(loaded, script.as_bytes());
    }

    // 3. Cache overlapping ledger_root writes nothing into ledger dir and falls back to memory
    let ledger_dir = tempdir().unwrap();
    {
        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(ledger_dir.path().join("cache"))));
        let loaded = load_verified_bytes(&spec, &RemoteHostsPolicy::Any, Some(ledger_dir.path())).expect("overlap falls back to memory");
        assert_eq!(loaded, script.as_bytes());
        assert!(!ledger_dir.path().join("cache").exists(), "nothing may be created inside ledger dir");
    }

    // 4. Default user cache root creates directories with 0o700 on Unix
    let default_root = tempdir().unwrap();
    let default_cache = default_root.path().join("zhang-default");
    {
        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::DefaultRoot(default_cache.clone())));
        let loaded = load_verified_bytes(&spec, &RemoteHostsPolicy::Any, None).expect("default root caches");
        assert_eq!(loaded, script.as_bytes());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let root_mode = std::fs::symlink_metadata(&default_cache).unwrap().permissions().mode() & 0o777;
        let remote_mode = std::fs::symlink_metadata(default_cache.join(REMOTE_CACHE_SUBDIR)).unwrap().permissions().mode() & 0o777;
        assert_eq!(root_mode, 0o700);
        assert_eq!(remote_mode, 0o700);
    }

    // 5. Unwritable cache path (a file blocking the cache directory) warns and still loads verified bytes
    {
        let blocked_root = tempdir().unwrap();
        let file_in_way = blocked_root.path().join("not-a-dir");
        std::fs::write(&file_in_way, b"blocking file").unwrap();
        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(file_in_way)));
        let loaded = load_verified_bytes(&spec, &RemoteHostsPolicy::Any, None).expect("unwritable cache must fall back to memory");
        assert_eq!(loaded, script.as_bytes());
    }
}

#[test]
fn cache_evicts_oldest_entries_by_mtime_for_file_count_and_byte_limits_while_keeping_current() {
    assert_eq!(MAX_CACHE_BYTES, 128 * MIB);
    assert_eq!(MAX_CACHE_FILES, 64);

    // 1. File-count cap (64 files): pre-populate 64 files with distinct mtimes, then write a 65th
    let count_dir = tempdir().unwrap();
    let count_cache = RemoteCache::from_inputs(Some(count_dir.path().as_os_str().to_os_string()), None, None, None, CacheLimits::default());
    let remote_dir = count_dir.path().join(REMOTE_CACHE_SUBDIR);
    std::fs::create_dir_all(&remote_dir).unwrap();

    let base_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut created_paths = Vec::new();
    for i in 0..MAX_CACHE_FILES {
        let payload = format!("-- plugin {i}");
        let digest = Sha256Digest::from_bytes(payload.as_bytes());
        let path = remote_dir.join(format!("{digest}.lua"));
        std::fs::write(&path, &payload).unwrap();
        set_mtime(&path, base_time + Duration::from_secs(i as u64 * 10));
        created_paths.push(path);
    }

    let newest_payload = b"-- plugin 64 newest";
    let newest_digest = Sha256Digest::from_bytes(newest_payload);
    count_cache.write_and_evict(&newest_digest, RemoteModuleKind::Lua, newest_payload);

    let remaining: Vec<PathBuf> = std::fs::read_dir(&remote_dir).unwrap().filter_map(|e| e.ok().map(|it| it.path())).collect();
    assert_eq!(remaining.len(), MAX_CACHE_FILES);
    assert!(!created_paths[0].exists(), "oldest entry must be evicted");
    assert!(created_paths[1].exists(), "second-oldest entry must remain");
    assert!(count_cache.entry_path(&newest_digest, RemoteModuleKind::Lua).unwrap().exists());

    // 2. Byte cap: evicts oldest entries until <= max_bytes, never evicting the newly written entry
    let byte_dir = tempdir().unwrap();
    let limits = CacheLimits { max_bytes: 100, max_files: 64 };
    let byte_cache = RemoteCache::from_inputs(Some(byte_dir.path().as_os_str().to_os_string()), None, None, None, limits);
    let byte_remote = byte_dir.path().join(REMOTE_CACHE_SUBDIR);
    std::fs::create_dir_all(&byte_remote).unwrap();

    let old1 = vec![b'a'; 60];
    let old2 = vec![b'b'; 60];
    let current = vec![b'c'; 80];
    let d_old1 = Sha256Digest::from_bytes(&old1);
    let d_old2 = Sha256Digest::from_bytes(&old2);
    let d_curr = Sha256Digest::from_bytes(&current);

    let p_old1 = byte_remote.join(format!("{d_old1}.wasm"));
    let p_old2 = byte_remote.join(format!("{d_old2}.wasm"));
    std::fs::write(&p_old1, &old1).unwrap();
    set_mtime(&p_old1, base_time + Duration::from_secs(10));
    std::fs::write(&p_old2, &old2).unwrap();
    set_mtime(&p_old2, base_time + Duration::from_secs(20));

    byte_cache.write_and_evict(&d_curr, RemoteModuleKind::Wasm, &current);
    assert!(!p_old1.exists(), "oldest entry must be evicted");
    assert!(!p_old2.exists(), "second entry must be evicted so total <= 100 bytes");
    let p_curr = byte_cache.entry_path(&d_curr, RemoteModuleKind::Wasm).unwrap();
    assert!(p_curr.exists(), "newly written entry must never be evicted");
    assert_eq!(std::fs::read(&p_curr).unwrap(), current);
}

#[test]
fn plugins_off_short_circuits_remote_plugin_without_network() {
    let server = TestHttpsServer::start(json!({
        "/p.lua": { "status": 200, "body": minimal_lua("off", "ok") }
    }));
    let cache = tempdir().unwrap();
    let ledger_dir = tempdir().unwrap();
    let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
    let url = format!("https://origin.example.test:{}/p.lua", server.port);
    let sha = Sha256Digest::from_bytes(minimal_lua("off", "ok").as_bytes());
    std::fs::write(
        ledger_dir.path().join("main.zhang"),
        format!("option \"features.plugin\" \"true\"\nplugin \"{url}\"\n  sha256: \"{sha}\"\n"),
    )
    .unwrap();

    let policy = PluginPolicy {
        level: PluginLevel::Off,
        ..PluginPolicy::default()
    };
    let source = Arc::new(LocalFileSystemDataSource::new(ZhangDataType {}));
    let ledger = Ledger::load_with_policy(
        ledger_dir.path().to_path_buf(),
        "main.zhang".to_owned(),
        source,
        Clock::System,
        Arc::new(policy),
    )
    .expect("ledger loads with PluginsDisabled");
    assert_eq!(server.requests().len(), 0, "ZHANG_PLUGINS=off must make zero network requests");
    assert!(ledger.plugins.router("off").is_none());
}

fn set_mtime(path: &Path, time: SystemTime) {
    let file = std::fs::OpenOptions::new().write(true).open(path).expect("open for mtime");
    file.set_modified(time).expect("set_modified");
}

#[test]
fn eviction_ignores_and_preserves_non_cache_files_in_remote_dir() {
    let dir = tempdir().unwrap();
    let limits = CacheLimits { max_bytes: 100, max_files: 2 };
    let cache = RemoteCache::from_inputs(Some(dir.path().as_os_str().to_os_string()), None, None, None, limits);
    let remote_dir = dir.path().join(REMOTE_CACHE_SUBDIR);
    std::fs::create_dir_all(&remote_dir).unwrap();

    let ancient = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let mut non_cache_paths = Vec::new();
    for i in 0..70 {
        let path = remote_dir.join(format!("operator-note-{i:02}.txt"));
        std::fs::write(&path, format!("important user file {i}")).unwrap();
        set_mtime(&path, ancient + Duration::from_secs(i));
        non_cache_paths.push(path);
    }
    for (name, bytes) in [
        ("custom.lua", vec![b'x'; 500]),
        (&format!("{}.lua", "A".repeat(64)), vec![b'y'; 500]),
        (&format!("{}.wat", "a".repeat(64)), vec![b'z'; 500]),
        (&format!("{}.lua", "a".repeat(63)), vec![b'w'; 500]),
    ] {
        let path = remote_dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        set_mtime(&path, ancient);
        non_cache_paths.push(path);
    }

    // Write two valid cached entries totaling 80 bytes (<= max_bytes 100 and <= max_files 2):
    // neither should be evicted because the 74 non-cache files must not count toward either limit.
    let e1 = vec![b'1'; 40];
    let e2 = vec![b'2'; 40];
    let d1 = Sha256Digest::from_bytes(&e1);
    let d2 = Sha256Digest::from_bytes(&e2);
    cache.write_and_evict(&d1, RemoteModuleKind::Lua, &e1);
    set_mtime(&cache.entry_path(&d1, RemoteModuleKind::Lua).unwrap(), ancient + Duration::from_secs(1000));
    cache.write_and_evict(&d2, RemoteModuleKind::Wasm, &e2);
    set_mtime(&cache.entry_path(&d2, RemoteModuleKind::Wasm).unwrap(), ancient + Duration::from_secs(2000));

    assert!(
        cache.entry_path(&d1, RemoteModuleKind::Lua).unwrap().exists(),
        "non-cache files must not consume quota"
    );
    assert!(cache.entry_path(&d2, RemoteModuleKind::Wasm).unwrap().exists());

    // Writing a 3rd cache entry triggers eviction of d1 only, leaving every non-cache file untouched.
    let e3 = vec![b'3'; 40];
    let d3 = Sha256Digest::from_bytes(&e3);
    cache.write_and_evict(&d3, RemoteModuleKind::Lua, &e3);

    assert!(!cache.entry_path(&d1, RemoteModuleKind::Lua).unwrap().exists(), "oldest cache file evicted");
    assert!(cache.entry_path(&d2, RemoteModuleKind::Wasm).unwrap().exists());
    assert!(cache.entry_path(&d3, RemoteModuleKind::Lua).unwrap().exists());
    for path in &non_cache_paths {
        assert!(path.exists(), "non-cache file {} must never be deleted", path.display());
    }
}

#[test]
fn edge_cases_initial_host_denied_empty_dns_sni_mismatch_and_shared_redirect_timeout() {
    let body = minimal_lua("edge", "ok");
    let sha = Sha256Digest::from_bytes(body.as_bytes());
    let server = TestHttpsServer::start(json!({
        "/good.lua": { "status": 200, "body": body },
        "/slow-hop0.lua": { "status": 302, "delay_ms": 300, "location": "https://origin.example.test:{port}/slow-hop1" },
        "/slow-hop1": { "status": 302, "delay_ms": 300, "location": "https://origin.example.test:{port}/slow-hop2" },
        "/slow-hop2": { "status": 200, "delay_ms": 300, "body": body }
    }));
    let cache = tempdir().unwrap();
    let port = server.port;

    // 1. Hop 0 (initial URL) denied by ZHANG_PLUGIN_REMOTE_HOSTS allowlist without contacting server
    {
        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let allow_only_cdn = RemoteHostsPolicy::AllowList(vec!["cdn.example.test".to_owned()]);
        let err = fetch_remote_plugin(&format!("https://origin.example.test:{port}/good.lua"), &allow_only_cdn, Some(&sha)).unwrap_err();
        assert!(
            matches!(err, RemotePluginError::RemoteHostDenied { ref host, redirect_hop: None, .. } if host == "origin.example.test"),
            "{err}"
        );
        assert_eq!(server.requests().len(), 0, "hop 0 denial must not touch the network");
    }

    // 2. Empty DNS resolution fails closed with DnsFailed
    {
        let mut hooks = server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf()));
        hooks.resolver = Some(Arc::new(|_, _| Ok(vec![])));
        let _guard = set_thread_hooks(hooks);
        let err = fetch_remote_plugin(&format!("https://origin.example.test:{port}/good.lua"), &RemoteHostsPolicy::Any, Some(&sha)).unwrap_err();
        assert!(matches!(err, RemotePluginError::DnsFailed { .. }), "{err}");
        assert!(err.to_string().contains("no addresses"), "{err}");
    }

    // 3. TLS certificate hostname mismatch is rejected even when Checked binds to server IP
    {
        let mut hooks = server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf()));
        hooks.resolver = Some(Arc::new(move |_host, _req_port| {
            Ok(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)])
        }));
        let _guard = set_thread_hooks(hooks);
        let err = fetch_remote_plugin(&format!("https://wrong-host.example.test:{port}/good.lua"), &RemoteHostsPolicy::Any, Some(&sha)).unwrap_err();
        assert!(matches!(err, RemotePluginError::Network { .. }), "{err}");
        let msg = err.to_string();
        assert!(
            msg.contains("certificate") && (msg.contains("not valid for name") || msg.contains("NotValidForName")),
            "expected TLS certificate hostname mismatch error, got: {msg}"
        );
    }

    // 4. Shared total timeout budget exhausted across multiple redirect hops (each hop 300ms < 500ms, total 900ms > 500ms)
    {
        let mut hooks = server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf()));
        hooks.timeout = Some(Duration::from_millis(500));
        let _guard = set_thread_hooks(hooks);
        let err = fetch_remote_plugin(
            &format!("https://origin.example.test:{port}/slow-hop0.lua"),
            &RemoteHostsPolicy::Any,
            Some(&sha),
        )
        .unwrap_err();
        assert!(matches!(err, RemotePluginError::Timeout { .. }), "{err}");
    }
}

#[test]
fn redirect_errors_and_hash_mismatch_preserve_original_redacted_directive_url() {
    let body = minimal_lua("redir-err", "ok");
    let wrong_sha = Sha256Digest::from_bytes(b"different");
    let server = TestHttpsServer::start(json!({
        "/orig-mismatch.lua": { "status": 302, "location": "https://cdn.example.test:{port}/asset.lua?sig=cdn-secret" },
        "/asset.lua": { "status": 200, "body": body },
        "/orig-denied.lua": { "status": 302, "location": "https://cdn.example.test:{port}/asset.lua?sig=cdn-secret" },
        "/orig-http.lua": { "status": 302, "location": "http://cdn.example.test:{port}/asset.lua" },
        "/orig-404.lua": { "status": 302, "location": "https://cdn.example.test:{port}/missing.lua?sig=cdn-secret" }
    }));
    let cache = tempdir().unwrap();
    let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
    let port = server.port;

    // Hash mismatch after 302 keeps original redacted directive URL and strips query secrets on both hops
    let orig_mismatch = format!("https://origin.example.test:{port}/orig-mismatch.lua");
    let err = fetch_remote_plugin(&format!("{orig_mismatch}?tok=orig-secret"), &RemoteHostsPolicy::Any, Some(&wrong_sha)).unwrap_err();
    assert!(matches!(err, RemotePluginError::HashMismatch { .. }), "{err}");
    let msg = err.to_string();
    assert!(msg.contains(&orig_mismatch), "must keep original directive URL: {msg}");
    assert!(msg.contains("cdn.example.test"), "must mention redirect target: {msg}");
    assert!(!msg.contains("orig-secret") && !msg.contains("cdn-secret"), "query leaked: {msg}");

    // RemoteHostDenied on redirect hop preserves original redacted directive URL
    let orig_denied = format!("https://origin.example.test:{port}/orig-denied.lua");
    let only_origin = RemoteHostsPolicy::AllowList(vec!["origin.example.test".to_owned()]);
    let denied = fetch_remote_plugin(&format!("{orig_denied}?tok=orig-secret"), &only_origin, Some(&wrong_sha)).unwrap_err();
    assert!(matches!(denied, RemotePluginError::RemoteHostDenied { redirect_hop: Some(1), .. }), "{denied}");
    let denied_msg = denied.to_string();
    assert!(denied_msg.contains(&orig_denied), "must keep original directive URL: {denied_msg}");
    assert!(
        !denied_msg.contains("orig-secret") && !denied_msg.contains("cdn-secret"),
        "query leaked: {denied_msg}"
    );

    // Scheme downgrade on redirect hop preserves original redacted directive URL
    let orig_http = format!("https://origin.example.test:{port}/orig-http.lua");
    let downgrade = fetch_remote_plugin(&orig_http, &RemoteHostsPolicy::Any, Some(&wrong_sha)).unwrap_err();
    assert!(matches!(downgrade, RemotePluginError::UnsupportedScheme { .. }), "{downgrade}");
    assert!(downgrade.to_string().contains(&orig_http), "{downgrade}");

    // Non-200 HTTP status on redirect hop preserves original redacted directive URL
    let orig_404 = format!("https://origin.example.test:{port}/orig-404.lua");
    let not_found = fetch_remote_plugin(&orig_404, &RemoteHostsPolicy::Any, Some(&wrong_sha)).unwrap_err();
    assert!(matches!(not_found, RemotePluginError::HttpStatus { status: 404, .. }), "{not_found}");
    assert!(not_found.to_string().contains(&orig_404), "{not_found}");
}

#[test]
fn validate_module_bytes_fetch_remote_bytes_and_strict_cache_persistence() {
    let lua_url = Url::parse("https://example.com/demo.lua").unwrap();
    let wasm_url = Url::parse("https://example.com/demo.wasm").unwrap();

    // Lua: valid UTF-8 accepted, invalid UTF-8 and oversized rejected
    assert!(validate_module_bytes(RemoteModuleKind::Lua, &lua_url, b"return {}").is_ok());
    let bad_utf8 = validate_module_bytes(RemoteModuleKind::Lua, &lua_url, &[0xff, 0xfe]).unwrap_err();
    assert!(matches!(bad_utf8, RemotePluginError::InvalidModule { .. }), "{bad_utf8}");
    let huge_lua = vec![b' '; MAX_REMOTE_LUA_BYTES as usize + 1];
    assert!(matches!(
        validate_module_bytes(RemoteModuleKind::Lua, &lua_url, &huge_lua),
        Err(RemotePluginError::TooLarge { .. })
    ));

    // Wasm: `\0asm` magic accepted without instantiation, non-wasm bytes rejected
    assert!(validate_module_bytes(RemoteModuleKind::Wasm, &wasm_url, b"\0asm\x01\0\0\0").is_ok());
    let bad_wasm = validate_module_bytes(RemoteModuleKind::Wasm, &wasm_url, b"(module)").unwrap_err();
    assert!(matches!(bad_wasm, RemotePluginError::InvalidModule { .. }), "{bad_wasm}");

    // fetch_remote_bytes enforces HTTPS + SSRF for non-.lua/.wasm files such as SHA256SUMS
    let server = TestHttpsServer::start(json!({
        "/SHA256SUMS": { "status": 200, "body": "0123  demo.lua\n" }
    }));
    let cache = tempdir().unwrap();
    let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
    let (bytes, _) = fetch_remote_bytes(
        &format!("https://origin.example.test:{}/SHA256SUMS", server.port),
        &RemoteHostsPolicy::Any,
        1024,
    )
    .expect("fetch SHA256SUMS");
    assert_eq!(bytes, b"0123  demo.lua\n");
    assert!(matches!(
        fetch_remote_bytes("http://origin.example.test/SHA256SUMS", &RemoteHostsPolicy::Any, 1024),
        Err(RemotePluginError::UnsupportedScheme { .. })
    ));

    // verify_cached_plugin & persist_remote_plugin: repair corrupted cache entry atomically
    let content = b"return { name = 'repaired' }";
    let digest = Sha256Digest::from_bytes(content);
    let spec = RemotePluginSpec::from_directive(&directive("https://origin.example.test/repaired.lua", &[&digest.to_hex()])).unwrap();
    assert_eq!(verify_cached_plugin(&spec, None).unwrap(), None);

    let remote_dir = cache.path().join(REMOTE_CACHE_SUBDIR);
    std::fs::create_dir_all(&remote_dir).unwrap();
    let entry = remote_dir.join(format!("{digest}.lua"));
    std::fs::write(&entry, b"corrupted").unwrap();
    assert!(matches!(verify_cached_plugin(&spec, None), Err(RemotePluginError::CacheCorrupted { .. })));

    let written = persist_remote_plugin(&digest, RemoteModuleKind::Lua, content, None).expect("atomic overwrite repairs cache");
    let canonical_entry = entry.canonicalize().expect("canonicalize cache entry");
    assert_eq!(written.canonicalize().expect("canonicalize written"), canonical_entry);
    assert_eq!(
        verify_cached_plugin(&spec, None)
            .unwrap()
            .map(|p| p.canonicalize().expect("canonicalize verified")),
        Some(canonical_entry)
    );

    // Disabled cache fails persist_remote_plugin explicitly
    let _disabled = set_thread_hooks(RemoteTestHooks {
        cache_dir: Some(CacheDirOverride::Disabled),
        ..RemoteTestHooks::default()
    });
    assert!(matches!(
        persist_remote_plugin(&digest, RemoteModuleKind::Lua, content, None),
        Err(RemotePluginError::CacheWriteFailed { .. })
    ));
}
