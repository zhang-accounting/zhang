//! End-to-end subprocess tests for the `zhang plugin` CLI subcommands (local disk and WebDAV storage).

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::{Arc, RwLock};

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use axum::Router;
use http::StatusCode;
use tempfile::tempdir;
use zhang_core::plugin::disk_cache::CACHE_DIR_ENV;
use zhang_core::plugin::remote::{Sha256Digest, REMOTE_CACHE_SUBDIR};

fn zhang_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_zhang"))
}

#[test]
fn plugin_help_and_invalid_install_inputs_report_clean_errors() {
    let help = zhang_bin().args(["plugin", "--help"]).output().expect("run zhang plugin --help");
    assert!(help.status.success(), "{:?}", help.status);
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("install"), "{}", stdout);
    assert!(stdout.contains("fetch"), "{}", stdout);
    assert!(
        !stdout.lines().any(|line| line.trim_start().starts_with("update ")),
        "update subcommand must not exist: {}",
        stdout
    );

    let rejected_update = zhang_bin().args(["plugin", "update"]).output().expect("run zhang plugin update");
    assert!(!rejected_update.status.success(), "zhang plugin update must not exist");

    let bad = zhang_bin()
        .args(["plugin", "install", "http://example.com/plugin.lua"])
        .output()
        .expect("run invalid install");
    assert!(!bad.status.success(), "http:// URL must fail");
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(stderr.contains("https://"), "{}", stderr);
}

#[test]
fn plugin_fetch_offline_verifies_included_files_and_fails_closed_on_missing_or_tampered_cache() {
    let ledger_dir = tempdir().expect("ledger dir");
    let cache_dir = tempdir().expect("cache dir");

    let script_a = "return { name = 'a', version = '1.0.0', types = { 'Router' } }\n";
    let script_b = "return { name = 'b', version = '1.0.0', types = { 'Router' } }\n";
    let sha_a = Sha256Digest::from_bytes(script_a.as_bytes());
    let sha_b = Sha256Digest::from_bytes(script_b.as_bytes());

    std::fs::write(
        ledger_dir.path().join("main.zhang"),
        format!(
            "option \"features.plugin\" \"true\"\ninclude \"sub.zhang\"\nplugin \"https://example.com/a.lua\"\n  sha256: \"{}\"\n",
            sha_a
        ),
    )
    .unwrap();
    std::fs::write(
        ledger_dir.path().join("sub.zhang"),
        format!("plugin \"https://example.com/b.lua\"\n  sha256: \"{}\"\n", sha_b),
    )
    .unwrap();

    // Pre-populate cache with only `a.lua`: offline check must fail for missing `b.lua`
    let remote_dir = cache_dir.path().join(REMOTE_CACHE_SUBDIR);
    std::fs::create_dir_all(&remote_dir).unwrap();
    std::fs::write(remote_dir.join(format!("{}.lua", sha_a)), script_a).unwrap();

    let missing = zhang_bin()
        .args(["plugin", "fetch", "--offline"])
        .arg(ledger_dir.path())
        .env(CACHE_DIR_ENV, cache_dir.path())
        .output()
        .expect("run fetch --offline");
    assert!(!missing.status.success(), "missing b.lua must exit non-zero");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("b.lua"));

    // Populate `b.lua`: offline check must pass with exit code 0 and without "operation completed"
    let b_cache = remote_dir.join(format!("{}.lua", sha_b));
    std::fs::write(&b_cache, script_b).unwrap();
    let ok = zhang_bin()
        .args(["plugin", "fetch", "--offline"])
        .arg(ledger_dir.path())
        .env(CACHE_DIR_ENV, cache_dir.path())
        .output()
        .expect("run fetch --offline ok");
    assert!(ok.status.success(), "stderr: {}", String::from_utf8_lossy(&ok.stderr));
    let out = String::from_utf8_lossy(&ok.stdout);
    assert!(out.contains("verified 2 remote plugin(s)"), "{}", out);
    assert!(!out.contains("operation completed"), "{}", out);

    // Tamper with `b.lua` in cache: offline check must fail closed and leave the file in place
    std::fs::write(&b_cache, b"-- tampered").unwrap();
    let tampered = zhang_bin()
        .args(["plugin", "fetch", "--offline"])
        .arg(ledger_dir.path())
        .env(CACHE_DIR_ENV, cache_dir.path())
        .output()
        .expect("run fetch --offline tampered");
    assert!(!tampered.status.success(), "tampered cache must exit non-zero");
    let err = String::from_utf8_lossy(&tampered.stderr);
    assert!(err.contains("--force"), "{}", err);
    assert!(b_cache.exists(), "corrupted cache file must not be deleted");
}

#[test]
fn plugin_fetch_offline_reads_ledger_from_remote_webdav_env_configuration() {
    let cache_dir = tempdir().expect("cache dir");
    let script = "return { name = 'webdav-demo', version = '1.0.0', types = { 'Router' } }\n";
    let sha = Sha256Digest::from_bytes(script.as_bytes());

    let remote_dir = cache_dir.path().join(REMOTE_CACHE_SUBDIR);
    std::fs::create_dir_all(&remote_dir).unwrap();
    std::fs::write(remote_dir.join(format!("{}.lua", sha)), script).unwrap();

    let mut files = BTreeMap::new();
    files.insert(
        "/ledger/main.zhang".to_owned(),
        format!(
            "option \"features.plugin\" \"true\"\nplugin \"https://example.com/webdav-demo.lua\"\n  sha256: \"{}\"\n",
            sha
        )
        .into_bytes(),
    );
    let store = Arc::new(RwLock::new(files));
    let (port_tx, port_rx) = std::sync::mpsc::channel();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let server_thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let _ = port_tx.send(port);
            let app = Router::new().fallback(move |req: Request| {
                let store = store.clone();
                async move {
                    let raw_path = req.uri().path().to_owned();
                    let rel = raw_path.strip_prefix("/dav").unwrap_or(&raw_path);
                    let guard = store.read().unwrap();
                    match req.method().as_str() {
                        "GET" => match guard.get(rel) {
                            Some(bytes) => Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Length", bytes.len().to_string())
                                .body(Body::from(bytes.clone()))
                                .unwrap(),
                            None => Response::builder().status(StatusCode::NOT_FOUND).body(Body::empty()).unwrap(),
                        },
                        "PROPFIND" => match guard.get(rel) {
                            Some(bytes) => {
                                let xml = format!(
                                    "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">\
                                     <D:response><D:href>{}</D:href><D:propstat><D:prop>\
                                     <D:getcontentlength>{}</D:getcontentlength>\
                                     <D:getlastmodified>Tue, 15 Dec 2026 00:00:00 GMT</D:getlastmodified>\
                                     <D:resourcetype/></D:prop>\
                                     <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>",
                                    raw_path,
                                    bytes.len()
                                );
                                Response::builder()
                                    .status(StatusCode::MULTI_STATUS)
                                    .header("Content-Type", "application/xml")
                                    .body(Body::from(xml))
                                    .unwrap()
                            }
                            None => Response::builder().status(StatusCode::NOT_FOUND).body(Body::empty()).unwrap(),
                        },
                        _ => Response::builder().status(StatusCode::METHOD_NOT_ALLOWED).body(Body::empty()).unwrap(),
                    }
                }
            });
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown_rx.await;
                })
                .await;
        });
    });

    let port = port_rx.recv().expect("webdav port");
    let output = zhang_bin()
        .args(["plugin", "fetch", "--offline"])
        .env("ZHANG_DATA_SOURCE", "web-dav")
        .env("ZHANG_WEBDAV_ENDPOINT", format!("http://127.0.0.1:{}/dav", port))
        .env("ZHANG_WEBDAV_ROOT", "/ledger")
        .env(CACHE_DIR_ENV, cache_dir.path())
        .output()
        .expect("run webdav fetch --offline");

    let _ = shutdown_tx.send(());
    let _ = server_thread.join();

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("verified 1 remote plugin(s)"));
}
