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

#[test]
fn install_and_fetch_fail_fast_on_bad_url_sha256_missing_entry_or_missing_remote_env() {
    let runner = PluginRunner::with_env(env_from(&[]));

    // Non-HTTPS URL rejected before network
    let err = runner
        .install(&InstallOpts {
            url: "http://example.com/a.lua".to_owned(),
            path: None,
            endpoint: "main.zhang".to_owned(),
            source: None,
            sha256: None,
            checksums: None,
        })
        .unwrap_err();
    assert!(err.to_string().contains("https://"), "{}", err);

    // Malformed --sha256 rejected before network
    let err = runner
        .install(&InstallOpts {
            url: "https://example.com/a.lua".to_owned(),
            path: None,
            endpoint: "main.zhang".to_owned(),
            source: None,
            sha256: Some("not-hex".to_owned()),
            checksums: None,
        })
        .unwrap_err();
    assert!(err.to_string().contains("sha256"), "{}", err);

    // Missing entry file on fetch returns EntryFileNotFound
    let dir = tempdir().expect("tempdir");
    let err = runner
        .fetch(&FetchOpts {
            path: Some(dir.path().to_path_buf()),
            endpoint: "missing.zhang".to_owned(),
            source: Some(FileSystem::Fs),
            offline: true,
            force: false,
        })
        .unwrap_err();
    assert!(matches!(err, PluginCliError::EntryFileNotFound { .. }), "{}", err);

    // Missing remote storage env vars return clean errors (never panic)
    let err = runner
        .fetch(&FetchOpts {
            path: None,
            endpoint: "main.zhang".to_owned(),
            source: Some(FileSystem::WebDav),
            offline: true,
            force: false,
        })
        .unwrap_err();
    assert!(err.to_string().contains("ZHANG_WEBDAV_ENDPOINT"), "{}", err);

    let err = runner
        .fetch(&FetchOpts {
            path: None,
            endpoint: "main.zhang".to_owned(),
            source: Some(FileSystem::S3),
            offline: true,
            force: false,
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

    use super::{env_from, PluginRunner};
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
        let report = runner
            .install(&InstallOpts {
                url: lua_url.clone(),
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: None,
                sha256: None,
                checksums: None,
            })
            .expect("install lua");
        assert_eq!(report.sha256, lua_sha);
        assert_eq!(report.edit, None);
        assert_eq!(report.snippet, format!("plugin \"{}\"\n  sha256: \"{}\"", lua_url, lua_sha));
        assert_eq!(std::fs::read(&report.cache_path).unwrap(), lua.as_bytes());

        // 2. Wasm plugin checks \0asm magic without instantiating
        let wasm_url = format!("https://origin.example.test:{}/valid.wasm", port);
        let wasm_report = runner
            .install(&InstallOpts {
                url: wasm_url,
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: None,
                sha256: None,
                checksums: None,
            })
            .expect("install wasm");
        assert_eq!(wasm_report.sha256, wasm_sha);
        assert_eq!(std::fs::read(&wasm_report.cache_path).unwrap(), wasm_bytes);

        // 3. Invalid UTF-8 .lua and bad-magic .wasm fail without writing cache
        let bad_lua_sha = Sha256Digest::from_bytes(&[0xff, 0xfe]);
        let bad_lua_err = runner
            .install(&InstallOpts {
                url: format!("https://origin.example.test:{}/bad-utf8.lua", port),
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: None,
                sha256: None,
                checksums: None,
            })
            .unwrap_err();
        assert!(
            matches!(bad_lua_err, PluginCliError::Remote(RemotePluginError::InvalidModule { .. })),
            "{}",
            bad_lua_err
        );
        assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).join(format!("{}.lua", bad_lua_sha)).exists());

        let bad_wasm_sha = Sha256Digest::from_bytes(b"not wasm");
        let bad_wasm_err = runner
            .install(&InstallOpts {
                url: format!("https://origin.example.test:{}/bad-magic.wasm", port),
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: None,
                sha256: None,
                checksums: None,
            })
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

        // First install appends cleanly
        let first = runner
            .install(&InstallOpts {
                url: url_v1.clone(),
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                sha256: None,
                checksums: None,
            })
            .expect("first install");
        assert_eq!(first.edit, Some(EditOutcome::Appended));

        // Add user metadata & comments around the installed directive
        let customized = format!(
            "; my ledger\noption \"features.plugin\" \"true\"\n\n\
             plugin \"{}\" ; MCP\n  sha256: \"{}\"\n  timeout: \"20s\"\n  allowed_origins: \"https://app.example.com\"\n  allowed_writes: \"transaction\"\n",
            url_v1, sha1
        );
        std::fs::write(ledger.path().join("main.zhang"), &customized).unwrap();

        // Second install with v0.4.1 upgrades in place preserving all meta and comments
        let upgraded = runner
            .install(&InstallOpts {
                url: url_v2.clone(),
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                sha256: None,
                checksums: None,
            })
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

        // Two matching directives trigger ambiguity error without altering file
        let dup = format!("{}\nplugin \"{}\"\n  sha256: \"{}\"\n", after, url_v1, sha1);
        std::fs::write(ledger.path().join("main.zhang"), &dup).unwrap();
        let ambig = runner
            .install(&InstallOpts {
                url: url_v2,
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                sha256: None,
                checksums: None,
            })
            .unwrap_err();
        assert!(matches!(ambig, PluginCliError::AmbiguousPluginDirective { count: 2, .. }), "{}", ambig);
        assert_eq!(std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap(), dup);
    }

    #[test]
    fn install_verifies_sha256_and_checksums_and_enforces_ssrf_and_remote_hosts() {
        let lua = sample_lua("1.0.0");
        let good_sha = Sha256Digest::from_bytes(lua.as_bytes());
        let wrong_sha = Sha256Digest::from_bytes(b"wrong");
        let good_sums = format!("{}  demo-1.0.0.lua\n", good_sha);
        let bad_sums = format!("{}  demo-1.0.0.lua\n", wrong_sha);

        let server = TestHttpsServer::start(json!({
            "/demo-1.0.0.lua": { "status": 200, "body": lua },
            "/SHA256SUMS": { "status": 302, "location": "https://cdn.example.test:{port}/real/SHA256SUMS" },
            "/real/SHA256SUMS": { "status": 200, "body": good_sums },
            "/BAD_SUMS": { "status": 200, "body": bad_sums },
            "/ssrf-sums": { "status": 302, "location": "https://10.0.0.1/SHA256SUMS" }
        }));

        let cache = tempdir().expect("cache");
        let ledger = tempdir().expect("ledger");
        let initial_ledger = "option \"features.plugin\" \"true\"\n";
        std::fs::write(ledger.path().join("main.zhang"), initial_ledger).unwrap();

        let _guard = set_thread_hooks(server.loopback_hooks(CacheDirOverride::Explicit(cache.path().to_path_buf())));
        let runner = PluginRunner::with_env(env_from(&[]));
        let port = server.port;
        let plugin_url = format!("https://origin.example.test:{}/demo-1.0.0.lua", port);

        // 1. Mismatched --sha256 writes neither cache nor ledger
        let err = runner
            .install(&InstallOpts {
                url: plugin_url.clone(),
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                sha256: Some(wrong_sha.to_hex()),
                checksums: None,
            })
            .unwrap_err();
        assert!(matches!(err, PluginCliError::Remote(RemotePluginError::HashMismatch { .. })), "{}", err);
        assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).exists(), "failed install must not write cache");
        assert_eq!(std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap(), initial_ledger);

        // 2. Mismatched --checksums writes neither cache nor ledger
        let err = runner
            .install(&InstallOpts {
                url: plugin_url.clone(),
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                sha256: None,
                checksums: Some(format!("https://origin.example.test:{}/BAD_SUMS", port)),
            })
            .unwrap_err();
        assert!(matches!(err, PluginCliError::Remote(RemotePluginError::HashMismatch { .. })), "{}", err);
        assert!(!cache.path().join(REMOTE_CACHE_SUBDIR).exists());
        assert_eq!(std::fs::read_to_string(ledger.path().join("main.zhang")).unwrap(), initial_ledger);

        // 3. --checksums enforces HTTPS, SSRF, and ZHANG_PLUGIN_REMOTE_HOSTS
        let http_sums = runner
            .install(&InstallOpts {
                url: plugin_url.clone(),
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: None,
                sha256: None,
                checksums: Some("http://origin.example.test/SHA256SUMS".to_owned()),
            })
            .unwrap_err();
        assert!(
            matches!(http_sums, PluginCliError::Remote(RemotePluginError::UnsupportedScheme { .. })),
            "{}",
            http_sums
        );

        let ssrf_sums = runner
            .install(&InstallOpts {
                url: plugin_url.clone(),
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: None,
                sha256: None,
                checksums: Some(format!("https://origin.example.test:{}/ssrf-sums", port)),
            })
            .unwrap_err();
        assert!(
            matches!(ssrf_sums, PluginCliError::Remote(RemotePluginError::NonPublicAddress { .. })),
            "{}",
            ssrf_sums
        );

        // ZHANG_PLUGIN_REMOTE_HOSTS allowlist blocks redirect hop to cdn.example.test
        let restricted = PluginRunner::with_env(env_from(&[("ZHANG_PLUGIN_REMOTE_HOSTS", "origin.example.test")]));
        let denied = restricted
            .install(&InstallOpts {
                url: plugin_url.clone(),
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: None,
                sha256: None,
                checksums: Some(format!("https://origin.example.test:{}/SHA256SUMS", port)),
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

        // 4. Matching --sha256 AND --checksums (with 302) succeeds, caches, and updates ledger
        let ok = runner
            .install(&InstallOpts {
                url: plugin_url,
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                sha256: Some(format!("sha256:{}", good_sha.to_hex().to_uppercase())),
                checksums: Some(format!("https://origin.example.test:{}/SHA256SUMS", port)),
            })
            .expect("matching checksums must succeed");
        assert_eq!(ok.sha256, good_sha);
        assert!(ok.cache_path.exists());
    }

    #[test]
    fn fetch_scans_included_files_and_handles_normal_offline_and_force_repair() {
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

        // 1. --offline fails before cache is populated (zero network requests)
        let missing = runner
            .fetch(&FetchOpts {
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                offline: true,
                force: false,
            })
            .unwrap_err();
        assert!(matches!(missing, PluginCliError::OfflineMissing { .. }), "{}", missing);
        assert_eq!(server.requests().len(), 0);

        // 2. Default fetch downloads both plugins (main + included file)
        let first = runner
            .fetch(&FetchOpts {
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                offline: false,
                force: false,
            })
            .expect("first fetch");
        assert_eq!((first.total, first.cached, first.downloaded), (2, 0, 2));
        let reqs_after_first = server.requests().len();

        // 3. Re-running default fetch reuses verified cache with zero network requests
        let second = runner
            .fetch(&FetchOpts {
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                offline: false,
                force: false,
            })
            .expect("cached fetch");
        assert_eq!((second.total, second.cached, second.downloaded), (2, 2, 0));
        assert_eq!(server.requests().len(), reqs_after_first);

        // 4. Tamper with p2's cached file: normal fetch and --offline both fail closed without deleting it
        let p2_cache = cache.path().join(REMOTE_CACHE_SUBDIR).join(format!("{}.lua", sha2));
        std::fs::write(&p2_cache, b"-- tampered").unwrap();

        let normal_corrupt = runner
            .fetch(&FetchOpts {
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                offline: false,
                force: false,
            })
            .unwrap_err();
        assert!(matches!(normal_corrupt, PluginCliError::CacheCorruptedHint { .. }), "{}", normal_corrupt);
        assert!(p2_cache.exists(), "normal fetch must not delete corrupted cache");

        let offline_corrupt = runner
            .fetch(&FetchOpts {
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                offline: true,
                force: false,
            })
            .unwrap_err();
        assert!(matches!(offline_corrupt, PluginCliError::CacheCorruptedHint { .. }), "{}", offline_corrupt);
        assert!(p2_cache.exists());

        // 5. --force re-downloads and atomically repairs the corrupted cache
        let repaired = runner
            .fetch(&FetchOpts {
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                offline: false,
                force: true,
            })
            .expect("force repair");
        assert_eq!((repaired.total, repaired.cached, repaired.downloaded), (2, 0, 2));
        assert_eq!(std::fs::read(&p2_cache).unwrap(), p2.as_bytes());

        // 6. Stop HTTPS server completely: --offline passes with zero network
        server.stop();
        let offline_ok = runner
            .fetch(&FetchOpts {
                path: Some(ledger.path().to_path_buf()),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::Fs),
                offline: true,
                force: false,
            })
            .expect("offline after repair");
        assert_eq!((offline_ok.total, offline_ok.cached, offline_ok.downloaded), (2, 2, 0));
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
        let first = runner
            .install(&InstallOpts {
                url: url_v1.clone(),
                path: Some(PathBuf::from(".")),
                endpoint: "main.zhang".to_owned(),
                source: None, // picked up from ZHANG_DATA_SOURCE=web-dav
                sha256: None,
                checksums: None,
            })
            .expect("webdav first install");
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
                url: url_v2.clone(),
                path: Some(PathBuf::from(".")),
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::WebDav),
                sha256: None,
                checksums: None,
            })
            .expect("webdav upgrade install");
        assert_eq!(upgraded.edit, Some(EditOutcome::Updated { previous_url: url_v1 }));
        let main_after_v2 = webdav.read_text("/ledger/main.zhang");
        assert!(main_after_v2.contains(&url_v2), "{}", main_after_v2);
        assert!(main_after_v2.contains(&sha_v2.to_hex()), "{}", main_after_v2);
        assert!(main_after_v2.contains("timeout: \"25s\""), "{}", main_after_v2);

        // 2. Fetch over WebDAV scans main.zhang AND included extra.zhang (v2 already cached, extra downloaded)
        let fetched = runner
            .fetch(&FetchOpts {
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: None,
                offline: false,
                force: false,
            })
            .expect("webdav fetch");
        assert_eq!((fetched.total, fetched.cached, fetched.downloaded), (2, 1, 1));

        // 3. Stop HTTPS plugin server; --offline against WebDAV ledger passes with zero plugin network calls
        https.stop();
        let offline = runner
            .fetch(&FetchOpts {
                path: None,
                endpoint: "main.zhang".to_owned(),
                source: Some(FileSystem::WebDav),
                offline: true,
                force: false,
            })
            .expect("webdav offline fetch");
        assert_eq!((offline.total, offline.cached, offline.downloaded), (2, 2, 0));
    }
}
