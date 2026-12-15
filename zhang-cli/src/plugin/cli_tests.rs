//! Unit and offline loopback-TLS + remote OpenDAL tests for `zhang plugin install` and `zhang plugin fetch`.

use std::path::PathBuf;

use clap::Parser;
use tempfile::tempdir;

use super::PluginRunner;
use crate::plugin::{FetchOpts, InstallOpts, PluginCliError, PluginCommand, PluginOpts};
use crate::{FileSystem, Opts};

fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name: &str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned())
}

#[test]
fn clap_parses_plugin_install_and_fetch_flags_and_rejects_conflicting_modes() {
    let parsed = Opts::try_parse_from([
        "zhang",
        "plugin",
        "install",
        "https://example.com/zhang-mcp-0.4.0.lua",
        "/tmp/ledger",
        "-e",
        "main.bean",
        "--source",
        "s3",
        "--sha256",
        "abcd",
        "--checksums",
        "https://example.com/SHA256SUMS",
    ])
    .expect("valid plugin install args");

    match parsed {
        Opts::Plugin(PluginOpts {
            command: PluginCommand::Install(opts),
        }) => {
            assert_eq!(opts.url, "https://example.com/zhang-mcp-0.4.0.lua");
            assert_eq!(opts.path, Some(PathBuf::from("/tmp/ledger")));
            assert_eq!(opts.endpoint, "main.bean");
            assert_eq!(opts.source, Some(FileSystem::S3));
            assert_eq!(opts.sha256.as_deref(), Some("abcd"));
            assert_eq!(opts.checksums.as_deref(), Some("https://example.com/SHA256SUMS"));
        }
        other => panic!("unexpected parsed command: {:?}", other),
    }

    let parsed_fetch = Opts::try_parse_from(["zhang", "plugin", "fetch", "--offline", "--source", "web-dav"]).expect("valid plugin fetch");
    match parsed_fetch {
        Opts::Plugin(PluginOpts {
            command: PluginCommand::Fetch(opts),
        }) => {
            assert_eq!(opts.path, None);
            assert_eq!(opts.endpoint, "main.zhang");
            assert_eq!(opts.source, Some(FileSystem::WebDav));
            assert!(opts.offline);
            assert!(!opts.force);
        }
        other => panic!("unexpected parsed command: {:?}", other),
    }

    // --offline and --force are mutually exclusive
    assert!(Opts::try_parse_from(["zhang", "plugin", "fetch", "--offline", "--force"]).is_err());
    // removed commands / flags are not accepted
    assert!(Opts::try_parse_from(["zhang", "plugin", "update"]).is_err());
    assert!(Opts::try_parse_from(["zhang", "plugin", "install", "--vendor", "https://example.com/a.lua"]).is_err());
    assert!(Opts::try_parse_from(["zhang", "plugin", "install", "--print", "https://example.com/a.lua"]).is_err());
}

fn install_opts(url: impl Into<String>, path: Option<PathBuf>) -> InstallOpts {
    InstallOpts {
        url: url.into(),
        path,
        endpoint: "main.zhang".to_owned(),
        source: None,
        sha256: None,
        checksums: None,
    }
}

fn fetch_opts(path: Option<PathBuf>, offline: bool, force: bool) -> FetchOpts {
    FetchOpts {
        path,
        endpoint: "main.zhang".to_owned(),
        source: None,
        offline,
        force,
    }
}

#[test]
fn install_and_fetch_fail_fast_on_bad_url_sha256_missing_entry_or_missing_remote_env() {
    let runner = PluginRunner::with_env(env_from(&[]));

    // Non-HTTPS URL rejected before network
    let err = runner.install(&install_opts("http://example.com/a.lua", None)).unwrap_err();
    assert!(err.to_string().contains("https://"), "{}", err);

    // URLs containing whitespace or control characters are rejected before network
    for bad_url in [
        " https://example.com/a.lua",
        "https://example.com/a.lua\nplugin \"evil\"",
        "https://example.com/a\tb.lua",
    ] {
        let err = runner.install(&install_opts(bad_url, None)).unwrap_err();
        assert!(err.to_string().contains("whitespace or control"), "{}: {}", bad_url, err);
    }

    // Malformed --sha256 rejected before network
    let err = runner
        .install(&InstallOpts {
            sha256: Some("not-hex".to_owned()),
            ..install_opts("https://example.com/a.lua", None)
        })
        .unwrap_err();
    assert!(err.to_string().contains("sha256"), "{}", err);

    // Missing entry file on fetch returns EntryFileNotFound
    let dir = tempdir().expect("tempdir");
    let err = runner
        .fetch(&FetchOpts {
            endpoint: "missing.zhang".to_owned(),
            source: Some(FileSystem::Fs),
            ..fetch_opts(Some(dir.path().to_path_buf()), true, false)
        })
        .unwrap_err();
    assert!(matches!(err, PluginCliError::EntryFileNotFound { .. }), "{}", err);

    // Missing remote storage env vars return clean errors (never panic)
    let err = runner
        .fetch(&FetchOpts {
            source: Some(FileSystem::WebDav),
            ..fetch_opts(None, true, false)
        })
        .unwrap_err();
    assert!(err.to_string().contains("ZHANG_WEBDAV_ENDPOINT"), "{}", err);

    let err = runner
        .fetch(&FetchOpts {
            source: Some(FileSystem::S3),
            ..fetch_opts(None, true, false)
        })
        .unwrap_err();
    assert!(err.to_string().contains("ZHANG_S3_BUCKET"), "{}", err);
}

#[cfg(feature = "test_remote_hooks")]
mod with_hooks {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::{BufRead, BufReader};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, RwLock};

    use axum::body::Body;
    use axum::extract::Request;
    use axum::response::Response;
    use axum::Router;
    use http::{Method, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::{json, Value};
    use tempfile::{tempdir, TempDir};
    use zhang_core::plugin::remote::test_hooks::{set_thread_hooks, CacheDirOverride, RemoteTestHooks};
    use zhang_core::plugin::remote::{RemotePluginError, Sha256Digest, REMOTE_CACHE_SUBDIR};

    use super::{env_from, fetch_opts, install_opts, PluginRunner};
    use crate::plugin::directive::EditOutcome;
    use crate::plugin::{FetchOpts, InstallOpts, PluginCliError};
    use crate::FileSystem;

    const TLS_SERVER_SCRIPT: &str = r#"
import base64, http.server, json, ssl, sys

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
        status = spec.get("status", 200)
        self.send_response(status)
        if "location" in spec:
            loc = spec["location"].replace("{port}", str(self.server.server_port))
            self.send_header("Location", loc)
        if "body_b64" in spec:
            body = base64.b64decode(spec["body_b64"])
        else:
            body = spec.get("body", "").encode("utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        if body:
            self.wfile.write(body)
            self.wfile.flush()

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
             subjectAltName=DNS:localhost,DNS:origin.example.test,DNS:cdn.example.test,IP:127.0.0.1\n",
        )
        .expect("write ext");

        let run_openssl = |args: &[&str]| {
            let status = Command::new("openssl")
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("openssl required");
            assert!(status.success(), "openssl failed: {:?}", args);
        };
        fn s(p: &Path) -> &str {
            p.to_str().expect("utf-8 path")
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
            "/CN=Zhang CLI Test Root CA",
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
        let cert_der = std::fs::read(&ca_der).expect("read ca der");
        (cert_pem, cert_key, cert_der)
    }

    impl TestHttpsServer {
        fn start(routes: Value) -> Self {
            let dir = tempdir().expect("tls server tempdir");
            let routes_path = dir.path().join("routes.json");
            let log_path = dir.path().join("requests.log");
            let (cert_pem, cert_key, cert_der) = generate_test_ca_and_cert(dir.path());
            std::fs::write(&routes_path, routes.to_string()).expect("write routes");
            std::fs::write(&log_path, "").expect("init log");

            let mut child = Command::new("python3")
                .args(["-c", TLS_SERVER_SCRIPT])
                .arg(&cert_pem)
                .arg(&cert_key)
                .arg(&routes_path)
                .arg(&log_path)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("python3 required");

            let stdout = child.stdout.take().expect("stdout");
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            reader.read_line(&mut line).expect("read port");
            let port: u16 = line
                .trim()
                .strip_prefix("PORT=")
                .unwrap_or_else(|| panic!("unexpected server startup: {:?}", line))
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

        fn loopback_hooks(&self, cache_dir: CacheDirOverride) -> RemoteTestHooks {
            let port = self.port;
            RemoteTestHooks {
                root_certs_der: vec![self.cert_der.clone()],
                address_allowed: Some(|ip| ip.is_loopback()),
                resolver: Some(Arc::new(move |_host, _req_port| {
                    Ok(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)])
                })),
                cache_dir: Some(cache_dir),
                ..RemoteTestHooks::default()
            }
        }

        fn requests(&self) -> Vec<String> {
            std::fs::read_to_string(&self.log_path).unwrap_or_default().lines().map(str::to_owned).collect()
        }

        fn stop(&mut self) {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    impl Drop for TestHttpsServer {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// Minimal in-memory WebDAV HTTP server for testing `OpendalDataSource` with `FileSystem::WebDav`.
    struct MockWebDavServer {
        endpoint: String,
        files: Arc<RwLock<BTreeMap<String, Vec<u8>>>>,
        shutdown: Option<tokio::sync::oneshot::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl MockWebDavServer {
        fn start(initial: &[(&str, &str)]) -> Self {
            let mut map = BTreeMap::new();
            for (path, content) in initial {
                let normalized = format!("/{}", path.trim_start_matches('/'));
                map.insert(normalized, content.as_bytes().to_vec());
            }
            let files = Arc::new(RwLock::new(map));
            let files_for_router = files.clone();

            let (port_tx, port_rx) = std::sync::mpsc::channel();
            let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

            let thread = std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("mock webdav runtime");
                rt.block_on(async move {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind webdav");
                    let port = listener.local_addr().expect("local addr").port();
                    let _ = port_tx.send(port);
                    let app = Router::new().fallback(move |req: Request| {
                        let store = files_for_router.clone();
                        async move { handle_webdav_request(req, store).await }
                    });
                    let _ = axum::serve(listener, app)
                        .with_graceful_shutdown(async {
                            let _ = shutdown_rx.await;
                        })
                        .await;
                });
            });

            let port = port_rx.recv().expect("webdav port");
            Self {
                endpoint: format!("http://127.0.0.1:{}/dav", port),
                files,
                shutdown: Some(shutdown_tx),
                thread: Some(thread),
            }
        }

        fn read_text(&self, path: &str) -> String {
            let key = format!("/{}", path.trim_start_matches('/'));
            let guard = self.files.read().expect("read store");
            String::from_utf8(guard.get(&key).cloned().unwrap_or_default()).expect("utf8")
        }
    }

    impl Drop for MockWebDavServer {
        fn drop(&mut self) {
            if let Some(tx) = self.shutdown.take() {
                let _ = tx.send(());
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    async fn handle_webdav_request(req: Request, store: Arc<RwLock<BTreeMap<String, Vec<u8>>>>) -> Response {
        let method = req.method().clone();
        let raw_path = req.uri().path().to_owned();
        let rel = raw_path.strip_prefix("/dav").unwrap_or(&raw_path);
        let rel = if rel.is_empty() { "/" } else { rel };
        let depth = req.headers().get("depth").and_then(|v| v.to_str().ok()).unwrap_or("0").to_owned();

        match method.as_str() {
            "GET" => {
                let guard = store.read().expect("read");
                match guard.get(rel) {
                    Some(bytes) => Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Length", bytes.len().to_string())
                        .body(Body::from(bytes.clone()))
                        .expect("response"),
                    None => Response::builder().status(StatusCode::NOT_FOUND).body(Body::empty()).expect("404"),
                }
            }
            "PUT" => {
                let body = req.into_body().collect().await.expect("body").to_bytes().to_vec();
                store.write().expect("write").insert(rel.to_owned(), body);
                Response::builder().status(StatusCode::CREATED).body(Body::empty()).expect("201")
            }
            "MKCOL" => Response::builder().status(StatusCode::CREATED).body(Body::empty()).expect("201"),
            "PROPFIND" => {
                let guard = store.read().expect("read");
                if let Some(bytes) = guard.get(rel) {
                    let xml = webdav_multistatus(&[(raw_path, false, bytes.len())]);
                    return Response::builder()
                        .status(StatusCode::MULTI_STATUS)
                        .header("Content-Type", "application/xml")
                        .body(Body::from(xml))
                        .expect("207");
                }
                let dir_prefix = format!("{}/", rel.trim_end_matches('/'));
                let mut entries: Vec<(String, bool, usize)> = Vec::new();
                let mut child_dirs: BTreeSet<String> = BTreeSet::new();
                let mut found_dir = rel == "/" || rel == "/ledger" || rel == "/ledger/";
                for (path, bytes) in guard.iter() {
                    if let Some(rest) = path.strip_prefix(&dir_prefix) {
                        found_dir = true;
                        if depth != "0" {
                            if let Some((subdir, _)) = rest.split_once('/') {
                                child_dirs.insert(format!("/dav{}{}/", dir_prefix, subdir));
                            } else if !rest.is_empty() {
                                entries.push((format!("/dav{}{}", dir_prefix, rest), false, bytes.len()));
                            }
                        }
                    }
                }
                if !found_dir {
                    return Response::builder().status(StatusCode::NOT_FOUND).body(Body::empty()).expect("404");
                }
                let self_href = format!("/dav{}", dir_prefix);
                let mut responses = vec![(self_href, true, 0)];
                for dir_href in child_dirs {
                    responses.push((dir_href, true, 0));
                }
                responses.extend(entries);
                let xml = webdav_multistatus(&responses);
                Response::builder()
                    .status(StatusCode::MULTI_STATUS)
                    .header("Content-Type", "application/xml")
                    .body(Body::from(xml))
                    .expect("207")
            }
            _ if method == Method::HEAD => {
                let guard = store.read().expect("read");
                match guard.get(rel) {
                    Some(bytes) => Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Length", bytes.len().to_string())
                        .body(Body::empty())
                        .expect("200"),
                    None => Response::builder().status(StatusCode::NOT_FOUND).body(Body::empty()).expect("404"),
                }
            }
            _ => Response::builder().status(StatusCode::METHOD_NOT_ALLOWED).body(Body::empty()).expect("405"),
        }
    }

    fn webdav_multistatus(items: &[(String, bool, usize)]) -> String {
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">");
        for (href, is_dir, len) in items {
            xml.push_str("<D:response><D:href>");
            xml.push_str(href);
            xml.push_str("</D:href><D:propstat><D:prop>");
            if *is_dir {
                xml.push_str("<D:resourcetype><D:collection/></D:resourcetype><D:getlastmodified>Tue, 15 Dec 2026 00:00:00 GMT</D:getlastmodified>");
            } else {
                xml.push_str(&format!(
                    "<D:getcontentlength>{}</D:getcontentlength><D:getlastmodified>Tue, 15 Dec 2026 00:00:00 GMT</D:getlastmodified><D:resourcetype/>",
                    len
                ));
            }
            xml.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
        }
        xml.push_str("</D:multistatus>");
        xml
    }

    fn sample_lua(ver: &str) -> String {
        format!("local M = {{ name = \"demo\", version = \"{}\", types = {{ \"Router\" }} }}\nreturn M\n", ver)
    }

    #[test]
    fn install_without_path_downloads_via_302_warms_cache_and_validates_format() {
        let lua = sample_lua("0.4.0");
        let lua_sha = Sha256Digest::from_bytes(lua.as_bytes());
        // Minimal valid WebAssembly binary header (`\0asm` + version 1)
        let wasm_bytes = b"\0asm\x01\0\0\0";
        let wasm_sha = Sha256Digest::from_bytes(wasm_bytes);
        // base64 of `\0asm\x01\0\0\0` is "AGFzbQEAAAA="
        // base64 of `[0xff, 0xfe]` is "//4="
        let server = TestHttpsServer::start(json!({
            "/releases/zhang-mcp-0.4.0.lua": { "status": 302, "location": "https://cdn.example.test:{port}/assets/zhang-mcp-0.4.0.lua" },
            "/assets/zhang-mcp-0.4.0.lua": { "status": 200, "body": lua },
            "/valid.wasm": { "status": 200, "body_b64": "AGFzbQEAAAA=" },
            "/bad-utf8.lua": { "status": 200, "body_b64": "//4=" },
            "/bad-magic.wasm": { "status": 200, "body": "not wasm" }
        }));

        let cache = tempdir().expect("cache dir");
        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));
        let port = server.port;

        // 1. Lua plugin via 302 redirect without [PATH]
        let lua_url = format!("https://origin.example.test:{}/releases/zhang-mcp-0.4.0.lua", port);
        let report = runner.install(&install_opts(&lua_url, None)).expect("install lua");
        assert_eq!(report.sha256, lua_sha);
        assert_eq!(report.edit, None);
        assert_eq!(report.edited_file, None);
        assert_eq!(report.snippet, format!("plugin \"{}\"\n  sha256: \"{}\"", lua_url, lua_sha));
        assert_eq!(std::fs::read(&report.cache_path).unwrap(), lua.as_bytes());

        // 2. Wasm plugin checks \0asm magic without instantiating
        let wasm_url = format!("https://origin.example.test:{}/valid.wasm", port);
        let wasm_report = runner.install(&install_opts(wasm_url, None)).expect("install wasm");
        assert_eq!(wasm_report.sha256, wasm_sha);
        assert_eq!(std::fs::read(&wasm_report.cache_path).unwrap(), wasm_bytes);

        // 3. Invalid UTF-8 .lua and bad-magic .wasm fail without writing cache
        let bad_lua_sha = Sha256Digest::from_bytes(&[0xff, 0xfe]);
        let bad_lua_err = runner
            .install(&install_opts(format!("https://origin.example.test:{}/bad-utf8.lua", port), None))
            .unwrap_err();
        assert!(
            matches!(bad_lua_err, PluginCliError::Remote(RemotePluginError::InvalidModule { .. })),
            "{}",
            bad_lua_err
        );
        assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).join(format!("{}.lua", bad_lua_sha)).exists());

        let bad_wasm_sha = Sha256Digest::from_bytes(b"not wasm");
        let bad_wasm_err = runner
            .install(&install_opts(format!("https://origin.example.test:{}/bad-magic.wasm", port), None))
            .unwrap_err();
        assert!(
            matches!(bad_wasm_err, PluginCliError::Remote(RemotePluginError::InvalidModule { .. })),
            "{}",
            bad_wasm_err
        );
        assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).join(format!("{}.wasm", bad_wasm_sha)).exists());
    }

    #[test]
    fn install_with_path_appends_upgrades_preserving_meta_and_rejects_ambiguity() {
        let v1 = sample_lua("0.4.0");
        let v2 = sample_lua("0.4.1");
        let sha1 = Sha256Digest::from_bytes(v1.as_bytes());
        let sha2 = Sha256Digest::from_bytes(v2.as_bytes());
        let server = TestHttpsServer::start(json!({
            "/mcp-v0.4.0/zhang-mcp-0.4.0.lua": { "status": 200, "body": v1 },
            "/mcp-v0.4.1/zhang-mcp-0.4.1.lua": { "status": 200, "body": v2 }
        }));
        let cache = tempdir().expect("cache");
        let ledger = tempdir().expect("ledger");
        std::fs::write(ledger.path().join("main.zhang"), "; my ledger\noption \"features.plugin\" \"true\"\n").unwrap();

        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));
        let port = server.port;
        let url_v1 = format!("https://origin.example.test:{}/mcp-v0.4.0/zhang-mcp-0.4.0.lua", port);
        let url_v2 = format!("https://origin.example.test:{}/mcp-v0.4.1/zhang-mcp-0.4.1.lua", port);

        let first = runner
            .install(&install_opts(&url_v1, Some(ledger.path().to_path_buf())))
            .expect("first install");
        assert_eq!(first.edit, Some(EditOutcome::Appended));
        assert_eq!(first.edited_file.as_deref(), Some("main.zhang"));

        let customized = format!(
            "; my ledger\noption \"features.plugin\" \"true\"\n\n\
             plugin \"{}\" ; MCP\n  sha256: \"{}\"\n  timeout: \"20s\"\n  allowed_origins: \"https://app.example.com\"\n  allowed_writes: \"transaction\"\n",
            url_v1, sha1
        );
        std::fs::write(ledger.path().join("main.zhang"), &customized).unwrap();

        let upgraded = runner
            .install(&install_opts(&url_v2, Some(ledger.path().to_path_buf())))
            .expect("upgrade install");
        assert_eq!(upgraded.edit, Some(EditOutcome::Updated { previous_url: url_v1.clone() }));
        let after = std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap();
        assert_eq!(
            after,
            format!(
                "; my ledger\noption \"features.plugin\" \"true\"\n\n\
                 plugin \"{}\" ; MCP\n  sha256: \"{}\"\n  timeout: \"20s\"\n  allowed_origins: \"https://app.example.com\"\n  allowed_writes: \"transaction\"\n",
                url_v2, sha2
            )
        );

        let dup = format!("{}\nplugin \"{}\"\n  sha256: \"{}\"\n", after, url_v1, sha1);
        std::fs::write(ledger.path().join("main.zhang"), &dup).unwrap();
        let reqs_before = server.requests().len();
        let ambig = runner.install(&install_opts(&url_v2, Some(ledger.path().to_path_buf()))).unwrap_err();
        assert!(matches!(ambig, PluginCliError::AmbiguousPluginDirective { count: 2, .. }), "{}", ambig);
        assert_eq!(server.requests().len(), reqs_before, "ambiguity must fail before downloading");
        assert_eq!(std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap(), dup);
    }

    #[test]
    fn install_refuses_cross_host_and_cross_repo_capability_inheritance() {
        let legit = sample_lua("1.0.0");
        let other_host = sample_lua("1.0.1");
        let other_owner = sample_lua("1.0.2");
        let legit_sha = Sha256Digest::from_bytes(legit.as_bytes());
        let server = TestHttpsServer::start(json!({
            "/alice/repo/v1.0.0/demo-1.0.0.lua": { "status": 200, "body": legit },
            "/alice/repo/v1.0.1/demo-1.0.1.lua": { "status": 200, "body": other_host },
            "/bob/repo/v1.0.2/demo-1.0.2.lua": { "status": 200, "body": other_owner }
        }));
        let cache = tempdir().expect("cache");
        let ledger = tempdir().expect("ledger");
        let port = server.port;
        let orig_url = format!("https://origin.example.test:{}/alice/repo/v1.0.0/demo-1.0.0.lua", port);
        let initial = format!(
            "option \"features.plugin\" \"true\"\nplugin \"{}\"\n  sha256: \"{}\"\n  allowed_writes: \"transaction\"\n  allowed_hosts: \"api.example.com\"\n",
            orig_url, legit_sha
        );
        std::fs::write(ledger.path().join("main.zhang"), &initial).unwrap();

        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));

        // Same path and stem on a different host must append, never overwrite or inherit capabilities
        let cdn_url = format!("https://cdn.example.test:{}/alice/repo/v1.0.1/demo-1.0.1.lua", port);
        let r1 = runner
            .install(&install_opts(&cdn_url, Some(ledger.path().to_path_buf())))
            .expect("cross-host install");
        assert_eq!(r1.edit, Some(EditOutcome::Appended));

        // Same host and stem under a different owner/repo must also append
        let bob_url = format!("https://origin.example.test:{}/bob/repo/v1.0.2/demo-1.0.2.lua", port);
        let r2 = runner
            .install(&install_opts(&bob_url, Some(ledger.path().to_path_buf())))
            .expect("cross-repo install");
        assert_eq!(r2.edit, Some(EditOutcome::Appended));

        let final_text = std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap();
        assert!(
            final_text.starts_with(&initial),
            "original directive and its capabilities must stay intact:\n{}",
            final_text
        );
        assert!(final_text.contains(&cdn_url));
        assert!(final_text.contains(&bob_url));
    }

    #[test]
    fn install_scans_included_files_upgrades_subfile_and_rejects_cross_file_ambiguity() {
        let v1 = sample_lua("0.4.0");
        let v2 = sample_lua("0.4.1");
        let v3 = sample_lua("0.4.2");
        let sha1 = Sha256Digest::from_bytes(v1.as_bytes());
        let sha2 = Sha256Digest::from_bytes(v2.as_bytes());
        let server = TestHttpsServer::start(json!({
            "/mcp-v0.4.1/zhang-mcp-0.4.1.lua": { "status": 200, "body": v2 },
            "/mcp-v0.4.2/zhang-mcp-0.4.2.lua": { "status": 200, "body": v3 }
        }));
        let cache = tempdir().expect("cache");
        let ledger = tempdir().expect("ledger");
        let port = server.port;
        let url_v1 = format!("https://origin.example.test:{}/mcp-v0.4.0/zhang-mcp-0.4.0.lua", port);
        let url_v2 = format!("https://origin.example.test:{}/mcp-v0.4.1/zhang-mcp-0.4.1.lua", port);
        let url_v3 = format!("https://origin.example.test:{}/mcp-v0.4.2/zhang-mcp-0.4.2.lua", port);

        std::fs::create_dir_all(ledger.path().join("plugins")).unwrap();
        let main_initial = "option \"features.plugin\" \"true\"\ninclude \"plugins/mcp.zhang\"\n";
        std::fs::write(ledger.path().join("main.zhang"), main_initial).unwrap();
        std::fs::write(
            ledger.path().join("plugins/mcp.zhang"),
            format!("; mcp subfile\nplugin \"{}\"\n  sha256: \"{}\"\n  timeout: \"20s\"\n", url_v1, sha1),
        )
        .unwrap();

        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));

        // Unique match inside included subfile is upgraded in place; main.zhang stays untouched
        let upgraded = runner
            .install(&install_opts(&url_v2, Some(ledger.path().to_path_buf())))
            .expect("upgrade included file");
        assert_eq!(upgraded.edit, Some(EditOutcome::Updated { previous_url: url_v1.clone() }));
        assert_eq!(upgraded.edited_file.as_deref(), Some("plugins/mcp.zhang"));
        assert_eq!(std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap(), main_initial);
        let subfile_after = std::fs::read_to_string(ledger.path().join("plugins/mcp.zhang")).unwrap();
        assert_eq!(
            subfile_after,
            format!("; mcp subfile\nplugin \"{}\"\n  sha256: \"{}\"\n  timeout: \"20s\"\n", url_v2, sha2)
        );

        // Adding a second matching directive in main.zhang triggers cross-file ambiguity before downloading
        let main_with_dup = format!("{}plugin \"{}\"\n  sha256: \"{}\"\n", main_initial, url_v1, sha1);
        std::fs::write(ledger.path().join("main.zhang"), &main_with_dup).unwrap();
        let reqs_before = server.requests().len();
        let err = runner.install(&install_opts(&url_v3, Some(ledger.path().to_path_buf()))).unwrap_err();
        assert!(matches!(err, PluginCliError::AmbiguousPluginDirective { count: 2, .. }), "{}", err);
        assert_eq!(server.requests().len(), reqs_before, "cross-file ambiguity must refuse before network");
        assert_eq!(std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap(), main_with_dup);
        assert_eq!(std::fs::read_to_string(ledger.path().join("plugins/mcp.zhang")).unwrap(), subfile_after);
    }

    #[test]
    fn install_fails_closed_before_downloading_when_entry_file_missing() {
        let lua = sample_lua("1.0.0");
        let https = TestHttpsServer::start(json!({ "/demo-1.0.0.lua": { "status": 200, "body": lua } }));
        let cache = tempdir().expect("cache");
        let empty_dir = tempdir().expect("empty ledger");
        let _guard = set_thread_hooks(https.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let url = format!("https://origin.example.test:{}/demo-1.0.0.lua", https.port);

        // Local fs: missing main.zhang fails before downloading, writes no cache, creates no file
        let fs_runner = PluginRunner::with_env(env_from(&[]));
        let err = fs_runner.install(&install_opts(&url, Some(empty_dir.path().to_path_buf()))).unwrap_err();
        assert!(matches!(err, PluginCliError::EntryFileNotFound { .. }), "{}", err);
        assert!(https.requests().is_empty(), "must not download when entry file is missing");
        assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).exists());
        assert!(!empty_dir.path().join("main.zhang").exists());

        // Remote WebDAV: missing /ledger/main.zhang also fails closed before downloading
        let webdav = MockWebDavServer::start(&[]);
        let endpoint = webdav.endpoint.clone();
        let env_pairs = [
            ("ZHANG_DATA_SOURCE", "web-dav"),
            ("ZHANG_WEBDAV_ENDPOINT", endpoint.as_str()),
            ("ZHANG_WEBDAV_ROOT", "/ledger"),
        ];
        let dav_runner = PluginRunner::with_env(env_from(&env_pairs));
        let err = dav_runner.install(&install_opts(&url, Some(PathBuf::from(".")))).unwrap_err();
        assert!(matches!(err, PluginCliError::EntryFileNotFound { .. }), "{}", err);
        assert!(https.requests().is_empty(), "must not download when remote entry file is missing");
        assert!(webdav.files.read().unwrap().is_empty());
    }

    #[test]
    fn install_upgrades_beancount_ledger_in_place() {
        let v1 = sample_lua("0.4.0");
        let v2 = sample_lua("0.4.1");
        let sha1 = Sha256Digest::from_bytes(v1.as_bytes());
        let sha2 = Sha256Digest::from_bytes(v2.as_bytes());
        let server = TestHttpsServer::start(json!({
            "/v0.4.1/zhang-mcp-0.4.1.lua": { "status": 200, "body": v2 }
        }));
        let cache = tempdir().expect("cache");
        let ledger = tempdir().expect("ledger");
        let port = server.port;
        let url_v1 = format!("https://origin.example.test:{}/v0.4.0/zhang-mcp-0.4.0.lua", port);
        let url_v2 = format!("https://origin.example.test:{}/v0.4.1/zhang-mcp-0.4.1.lua", port);

        std::fs::write(
            ledger.path().join("main.bean"),
            format!(
                "; bean ledger\noption \"features.plugin\" \"true\"\n\nplugin \"{}\"\n  sha256: \"{}\"\n  timeout: \"10s\"\n",
                url_v1, sha1
            ),
        )
        .unwrap();

        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));
        let upgraded = runner
            .install(&InstallOpts {
                endpoint: "main.bean".to_owned(),
                ..install_opts(&url_v2, Some(ledger.path().to_path_buf()))
            })
            .expect("upgrade main.bean");
        assert_eq!(upgraded.edit, Some(EditOutcome::Updated { previous_url: url_v1 }));
        assert_eq!(upgraded.edited_file.as_deref(), Some("main.bean"));
        let after = std::fs::read_to_string(ledger.path().join("main.bean")).unwrap();
        assert_eq!(
            after,
            format!(
                "; bean ledger\noption \"features.plugin\" \"true\"\n\nplugin \"{}\"\n  sha256: \"{}\"\n  timeout: \"10s\"\n",
                url_v2, sha2
            )
        );
    }

    #[test]
    fn install_verifies_sha256_and_checksums_without_mutating_on_mismatch() {
        let lua = sample_lua("1.0.0");
        let good_sha = Sha256Digest::from_bytes(lua.as_bytes());
        let wrong_sha = Sha256Digest::from_bytes(b"wrong");
        let server = TestHttpsServer::start(json!({
            "/demo-1.0.0.lua": { "status": 200, "body": lua },
            "/SHA256SUMS": { "status": 302, "location": "https://cdn.example.test:{port}/real/SHA256SUMS" },
            "/real/SHA256SUMS": { "status": 200, "body": format!("{}  demo-1.0.0.lua\n", good_sha) },
            "/BAD_SUMS": { "status": 200, "body": format!("{}  demo-1.0.0.lua\n", wrong_sha) }
        }));

        let cache = tempdir().expect("cache");
        let ledger = tempdir().expect("ledger");
        let initial_ledger = "option \"features.plugin\" \"true\"\n";
        std::fs::write(ledger.path().join("main.zhang"), initial_ledger).unwrap();

        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));
        let port = server.port;
        let plugin_url = format!("https://origin.example.test:{}/demo-1.0.0.lua", port);

        // Mismatched --sha256 writes neither cache nor ledger
        let err = runner
            .install(&InstallOpts {
                sha256: Some(wrong_sha.to_hex()),
                ..install_opts(&plugin_url, Some(ledger.path().to_path_buf()))
            })
            .unwrap_err();
        assert!(matches!(err, PluginCliError::Remote(RemotePluginError::HashMismatch { .. })), "{}", err);
        assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).exists(), "failed install must not write cache");
        assert_eq!(std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap(), initial_ledger);

        // Mismatched --checksums writes neither cache nor ledger
        let err = runner
            .install(&InstallOpts {
                checksums: Some(format!("https://origin.example.test:{}/BAD_SUMS", port)),
                ..install_opts(&plugin_url, Some(ledger.path().to_path_buf()))
            })
            .unwrap_err();
        assert!(matches!(err, PluginCliError::Remote(RemotePluginError::HashMismatch { .. })), "{}", err);
        assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).exists());
        assert_eq!(std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap(), initial_ledger);

        // Matching --sha256 AND --checksums (with 302) succeeds, caches, and updates ledger
        let ok = runner
            .install(&InstallOpts {
                sha256: Some(format!("sha256:{}", good_sha.to_hex().to_uppercase())),
                checksums: Some(format!("https://origin.example.test:{}/SHA256SUMS", port)),
                ..install_opts(&plugin_url, Some(ledger.path().to_path_buf()))
            })
            .expect("matching checksums must succeed");
        assert_eq!(ok.sha256, good_sha);
        assert!(ok.cache_path.exists());
    }

    #[test]
    fn install_checksums_enforces_https_ssrf_and_remote_hosts_allowlist() {
        let lua = sample_lua("1.0.0");
        let good_sha = Sha256Digest::from_bytes(lua.as_bytes());
        let server = TestHttpsServer::start(json!({
            "/demo-1.0.0.lua": { "status": 200, "body": lua },
            "/SHA256SUMS": { "status": 302, "location": "https://cdn.example.test:{port}/real/SHA256SUMS" },
            "/real/SHA256SUMS": { "status": 200, "body": format!("{}  demo-1.0.0.lua\n", good_sha) },
            "/ssrf-sums": { "status": 302, "location": "https://10.0.0.1/SHA256SUMS" }
        }));

        let cache = tempdir().expect("cache");
        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));
        let port = server.port;
        let plugin_url = format!("https://origin.example.test:{}/demo-1.0.0.lua", port);

        let http_sums = runner
            .install(&InstallOpts {
                checksums: Some("http://origin.example.test/SHA256SUMS".to_owned()),
                ..install_opts(&plugin_url, None)
            })
            .unwrap_err();
        assert!(
            matches!(http_sums, PluginCliError::Remote(RemotePluginError::UnsupportedScheme { .. })),
            "{}",
            http_sums
        );

        let ssrf_sums = runner
            .install(&InstallOpts {
                checksums: Some(format!("https://origin.example.test:{}/ssrf-sums", port)),
                ..install_opts(&plugin_url, None)
            })
            .unwrap_err();
        assert!(
            matches!(ssrf_sums, PluginCliError::Remote(RemotePluginError::NonPublicAddress { .. })),
            "{}",
            ssrf_sums
        );

        let restricted = PluginRunner::with_env(env_from(&[("ZHANG_PLUGIN_REMOTE_HOSTS", "origin.example.test")]));
        let denied = restricted
            .install(&InstallOpts {
                checksums: Some(format!("https://origin.example.test:{}/SHA256SUMS", port)),
                ..install_opts(&plugin_url, None)
            })
            .unwrap_err();
        assert!(
            matches!(
                denied,
                PluginCliError::Remote(RemotePluginError::RemoteHostDenied { redirect_hop: Some(1), .. })
            ),
            "{}",
            denied
        );
    }

    #[test]
    fn fetch_scans_included_files_and_supports_offline_and_cache_reuse() {
        let p1 = sample_lua("1.0.0");
        let p2 = sample_lua("2.0.0");
        let sha1 = Sha256Digest::from_bytes(p1.as_bytes());
        let sha2 = Sha256Digest::from_bytes(p2.as_bytes());

        let mut server = TestHttpsServer::start(json!({
            "/p1.lua": { "status": 200, "body": p1 },
            "/p2.lua": { "status": 302, "location": "https://cdn.example.test:{port}/real/p2.lua" },
            "/real/p2.lua": { "status": 200, "body": p2 }
        }));

        let cache = tempdir().expect("cache");
        let ledger = tempdir().expect("ledger");
        let port = server.port;
        std::fs::create_dir_all(ledger.path().join("plugins")).unwrap();
        std::fs::write(
            ledger.path().join("main.zhang"),
            format!(
                "option \"features.plugin\" \"true\"\ninclude \"plugins/*.zhang\"\nplugin \"https://origin.example.test:{}/p1.lua\"\n  sha256: \"{}\"\n",
                port, sha1
            ),
        )
        .unwrap();
        std::fs::write(
            ledger.path().join("plugins/extra.zhang"),
            format!("plugin \"https://origin.example.test:{}/p2.lua\"\n  sha256: \"{}\"\n", port, sha2),
        )
        .unwrap();

        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));
        let path = Some(ledger.path().to_path_buf());

        // 1. --offline fails before cache is populated (zero network requests)
        let missing = runner.fetch(&fetch_opts(path.clone(), true, false)).unwrap_err();
        assert!(matches!(missing, PluginCliError::OfflineMissing { .. }), "{}", missing);
        assert_eq!(server.requests().len(), 0);

        // 2. Default fetch downloads both plugins (main + included file)
        let first = runner.fetch(&fetch_opts(path.clone(), false, false)).expect("first fetch");
        assert_eq!((first.total, first.cached, first.downloaded), (2, 0, 2));
        let reqs_after_first = server.requests().len();

        // 3. Re-running default fetch reuses verified cache with zero network requests
        let second = runner.fetch(&fetch_opts(path.clone(), false, false)).expect("cached fetch");
        assert_eq!((second.total, second.cached, second.downloaded), (2, 2, 0));
        assert_eq!(server.requests().len(), reqs_after_first);

        // 4. Stopping the HTTPS server: --offline still passes with zero plugin network calls
        server.stop();
        let offline_ok = runner.fetch(&fetch_opts(path, true, false)).expect("offline fetch");
        assert_eq!((offline_ok.total, offline_ok.cached, offline_ok.downloaded), (2, 2, 0));
    }

    #[test]
    fn fetch_detects_corrupted_cache_and_force_repairs_or_preserves_on_hash_mismatch() {
        let p1 = sample_lua("1.0.0");
        let sha1 = Sha256Digest::from_bytes(p1.as_bytes());
        let wrong_body = sample_lua("9.9.9");

        let server = TestHttpsServer::start(json!({
            "/p1.lua": { "status": 200, "body": p1 },
            "/drifted.lua": { "status": 200, "body": wrong_body }
        }));

        let cache = tempdir().expect("cache");
        let ledger = tempdir().expect("ledger");
        let port = server.port;
        std::fs::write(
            ledger.path().join("main.zhang"),
            format!(
                "option \"features.plugin\" \"true\"\nplugin \"https://origin.example.test:{}/p1.lua\"\n  sha256: \"{}\"\n",
                port, sha1
            ),
        )
        .unwrap();

        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));
        let path = Some(ledger.path().to_path_buf());

        runner.fetch(&fetch_opts(path.clone(), false, false)).expect("initial fetch");
        let p1_cache = cache.path().join(REMOTE_CACHE_SUBDIR).join(format!("{}.lua", sha1));
        std::fs::write(&p1_cache, b"-- tampered").unwrap();

        // Normal and --offline both fail closed without deleting corrupted cache
        let normal_corrupt = runner.fetch(&fetch_opts(path.clone(), false, false)).unwrap_err();
        assert!(matches!(normal_corrupt, PluginCliError::CacheCorruptedHint { .. }), "{}", normal_corrupt);
        assert!(p1_cache.exists());

        let offline_corrupt = runner.fetch(&fetch_opts(path.clone(), true, false)).unwrap_err();
        assert!(matches!(offline_corrupt, PluginCliError::CacheCorruptedHint { .. }), "{}", offline_corrupt);
        assert!(p1_cache.exists());

        // --force re-downloads and atomically repairs the corrupted cache
        let repaired = runner.fetch(&fetch_opts(path.clone(), false, true)).expect("force repair");
        assert_eq!((repaired.total, repaired.cached, repaired.downloaded), (1, 0, 1));
        assert_eq!(std::fs::read(&p1_cache).unwrap(), p1.as_bytes());

        // --force when upstream serves mismatched bytes fails with HashMismatch and preserves existing cache
        std::fs::write(
            ledger.path().join("main.zhang"),
            format!(
                "option \"features.plugin\" \"true\"\nplugin \"https://origin.example.test:{}/drifted.lua\"\n  sha256: \"{}\"\n",
                port, sha1
            ),
        )
        .unwrap();
        let mismatch = runner.fetch(&fetch_opts(path, false, true)).unwrap_err();
        assert!(
            matches!(mismatch, PluginCliError::Remote(RemotePluginError::HashMismatch { .. })),
            "{}",
            mismatch
        );
        assert_eq!(
            std::fs::read(&p1_cache).unwrap(),
            p1.as_bytes(),
            "failed --force must not overwrite valid cache"
        );
    }

    #[test]
    fn install_and_fetch_work_end_to_end_against_remote_webdav_opendal_storage() {
        let mcp_v1 = sample_lua("0.4.0");
        let mcp_v2 = sample_lua("0.4.1");
        let extra = sample_lua("1.0.0");
        let sha_v1 = Sha256Digest::from_bytes(mcp_v1.as_bytes());
        let sha_v2 = Sha256Digest::from_bytes(mcp_v2.as_bytes());
        let sha_extra = Sha256Digest::from_bytes(extra.as_bytes());

        let mut https = TestHttpsServer::start(json!({
            "/zhang-mcp-0.4.0.lua": { "status": 200, "body": mcp_v1 },
            "/zhang-mcp-0.4.1.lua": { "status": 200, "body": mcp_v2 },
            "/extra-1.0.0.lua": { "status": 200, "body": extra }
        }));
        let port = https.port;

        let webdav = MockWebDavServer::start(&[
            (
                "/ledger/main.zhang",
                "; remote webdav ledger\noption \"features.plugin\" \"true\"\ninclude \"extra.zhang\"\n",
            ),
            (
                "/ledger/extra.zhang",
                &format!("plugin \"https://origin.example.test:{}/extra-1.0.0.lua\"\n  sha256: \"{}\"\n", port, sha_extra),
            ),
        ]);

        let cache = tempdir().expect("cache");
        let _guard = set_thread_hooks(https.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));

        let endpoint = webdav.endpoint.clone();
        let env_pairs = [
            ("ZHANG_DATA_SOURCE", "web-dav"),
            ("ZHANG_WEBDAV_ENDPOINT", endpoint.as_str()),
            ("ZHANG_WEBDAV_ROOT", "/ledger"),
        ];
        let runner = PluginRunner::with_env(env_from(&env_pairs));

        // 1. Install v0.4.0 directly into remote WebDAV ledger
        let url_v1 = format!("https://origin.example.test:{}/zhang-mcp-0.4.0.lua", port);
        let url_v2 = format!("https://origin.example.test:{}/zhang-mcp-0.4.1.lua", port);
        let first = runner.install(&install_opts(&url_v1, Some(PathBuf::from(".")))).expect("webdav first install");
        assert_eq!(first.edit, Some(EditOutcome::Appended));
        let main_after_v1 = webdav.read_text("/ledger/main.zhang");
        assert!(main_after_v1.contains(&url_v1), "{}", main_after_v1);
        assert!(main_after_v1.contains(&sha_v1.to_hex()), "{}", main_after_v1);

        // Add custom metadata directly on remote WebDAV file, then upgrade in-place to v0.4.1
        webdav
            .files
            .write()
            .unwrap()
            .insert("/ledger/main.zhang".to_owned(), format!("{}  timeout: \"25s\"\n", main_after_v1).into_bytes());

        let upgraded = runner
            .install(&InstallOpts {
                source: Some(FileSystem::WebDav),
                ..install_opts(&url_v2, Some(PathBuf::from(".")))
            })
            .expect("webdav upgrade install");
        assert_eq!(upgraded.edit, Some(EditOutcome::Updated { previous_url: url_v1 }));
        let main_after_v2 = webdav.read_text("/ledger/main.zhang");
        assert!(main_after_v2.contains(&url_v2), "{}", main_after_v2);
        assert!(main_after_v2.contains(&sha_v2.to_hex()), "{}", main_after_v2);
        assert!(main_after_v2.contains("timeout: \"25s\""), "{}", main_after_v2);

        // 2. Fetch over WebDAV scans main.zhang AND included extra.zhang (v2 already cached, extra downloaded)
        let fetched = runner.fetch(&fetch_opts(None, false, false)).expect("webdav fetch");
        assert_eq!((fetched.total, fetched.cached, fetched.downloaded), (2, 1, 1));

        // 3. Stop HTTPS plugin server; --offline against WebDAV ledger passes with zero plugin downloads
        https.stop();
        let offline = runner
            .fetch(&FetchOpts {
                source: Some(FileSystem::WebDav),
                ..fetch_opts(None, true, false)
            })
            .expect("webdav offline fetch");
        assert_eq!((offline.total, offline.cached, offline.downloaded), (2, 2, 0));
    }
}
