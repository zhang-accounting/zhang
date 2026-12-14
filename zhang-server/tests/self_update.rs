//! Guards that standalone MCP plugin releases (`mcp-v*`) published in `zhang-accounting/zhang` never trick
//! `self_update` into reporting a false Zhang update or failing `zhang update`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use self_update::version::bump_is_greater;
use self_update::{UpdateStrategy, VersionStatus};
use serde_json::{json, Value};

struct MockGitHubApi {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockGitHubApi {
    fn start(releases: Value, latest: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock GitHub API listener");
        listener.set_nonblocking(true).expect("set nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let releases_body = releases.to_string();
        let latest_body = latest.to_string();

        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // On macOS/BSD an accepted socket inherits O_NONBLOCK from a non-blocking listener; switch it
                        // back to blocking before reading so an immediate `WouldBlock` cannot turn into a spurious 404.
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut request_bytes = Vec::new();
                        let mut chunk = [0u8; 1024];
                        while request_bytes.len() < 8192 {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(n) => {
                                    request_bytes.extend_from_slice(&chunk[..n]);
                                    if request_bytes.windows(4).any(|window| window == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                                Err(_) => break,
                            }
                        }
                        let request = String::from_utf8_lossy(&request_bytes);
                        let path = request.lines().next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or("");
                        let (status, body) = if path.starts_with("/repos/zhang-accounting/zhang/releases/latest") {
                            ("200 OK", latest_body.as_str())
                        } else if path.starts_with("/repos/zhang-accounting/zhang/releases") {
                            ("200 OK", releases_body.as_str())
                        } else {
                            ("404 Not Found", r#"{"message":"not found"}"#)
                        };
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockGitHubApi {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn release_json(tag: &str, assets: &[(&str, &str)]) -> Value {
    let asset_list: Vec<Value> = assets.iter().map(|(name, url)| json!({ "name": name, "url": url })).collect();
    json!({
        "tag_name": tag,
        "name": tag,
        "created_at": "2026-12-14T00:00:00Z",
        "body": format!("Release notes for {tag}"),
        "html_url": format!("https://github.com/zhang-accounting/zhang/releases/tag/{tag}"),
        "assets": asset_list
    })
}

fn sample_releases() -> Value {
    json!([
        release_json(
            "mcp-v9.9.9",
            &[
                ("zhang-mcp-9.9.9.lua", "https://example.test/zhang-mcp-9.9.9.lua"),
                ("SHA256SUMS", "https://example.test/SHA256SUMS"),
            ]
        ),
        release_json(
            "mcp-v0.4.0",
            &[
                ("zhang-mcp-0.4.0.lua", "https://example.test/zhang-mcp-0.4.0.lua"),
                ("SHA256SUMS", "https://example.test/SHA256SUMS"),
            ]
        ),
        release_json("v0.3.1", &[("zhang-0.3.1-x86_64-unknown-linux-gnu", "https://example.test/zhang-0.3.1")]),
        release_json("v0.3.0", &[("zhang-0.3.0-x86_64-unknown-linux-gnu", "https://example.test/zhang-0.3.0")]),
    ])
}

#[test]
fn release_list_skips_standalone_mcp_tags() {
    let latest = release_json("v0.3.1", &[]);
    let api = MockGitHubApi::start(sample_releases(), latest);

    let releases = self_update::backends::github::ReleaseList::configure()
        .repo_owner("zhang-accounting")
        .repo_name("zhang")
        .api_base_url(&api.base_url)
        .build()
        .expect("build release list")
        .fetch()
        .expect("fetch releases without failing on mcp-v* tags");

    let versions: Vec<&str> = releases.all().iter().map(|release| release.version()).collect();
    assert_eq!(versions, vec!["0.3.1", "0.3.0"]);
}

#[test]
fn cli_update_and_server_update_checker_ignore_standalone_mcp_tags() {
    let latest_v031 = release_json("v0.3.1", &[("zhang-0.3.1-x86_64-unknown-linux-gnu", "https://example.test/zhang-0.3.1")]);
    let api = MockGitHubApi::start(sample_releases(), latest_v031);

    // Mirrors `zhang update` in `zhang-cli/src/main.rs`: on 0.3.1, mcp-v0.4.0 and mcp-v9.9.9 must not trigger an update.
    let updater_031 = self_update::backends::github::Update::configure()
        .repo_owner("zhang-accounting")
        .repo_name("zhang")
        .bin_name("zhang")
        .current_version("0.3.1")
        .update_strategy(UpdateStrategy::Latest)
        .show_output(false)
        .no_confirm(true)
        .api_base_url(&api.base_url)
        .build()
        .expect("build updater for 0.3.1");

    let newer = updater_031.get_newer_releases().expect("list newer releases");
    assert!(newer.all().is_empty(), "mcp-v* tags must be skipped, got: {:?}", newer.all());
    assert!(newer.latest().is_none());

    let status = updater_031.update().expect("update check should report up to date");
    assert!(
        matches!(status, VersionStatus::UpToDate(ref version) if version == "0.3.1"),
        "expected UpToDate(0.3.1), got: {status:?}"
    );

    // From an older core version (0.3.0), only v0.3.1 is eligible — never mcp-v0.4.0 or mcp-v9.9.9.
    let updater_030 = self_update::backends::github::Update::configure()
        .repo_owner("zhang-accounting")
        .repo_name("zhang")
        .bin_name("zhang")
        .current_version("0.3.0")
        .update_strategy(UpdateStrategy::Latest)
        .show_output(false)
        .no_confirm(true)
        .api_base_url(&api.base_url)
        .build()
        .expect("build updater for 0.3.0");

    let newer_from_030 = updater_030.get_newer_releases().expect("list newer releases from 0.3.0");
    assert_eq!(
        newer_from_030.latest().map(|release| release.version()),
        Some("0.3.1"),
        "must pick v0.3.1 and ignore mcp-v0.4.0 / mcp-v9.9.9"
    );

    // Mirrors `update_checker` in `zhang-server/src/lib.rs`: with `make_latest: false` on mcp-v*, `/releases/latest`
    // stays at v0.3.1 so no false update notification is broadcast.
    let latest = updater_031.get_latest_release().expect("fetch latest release");
    let latest_version = latest.latest().map(|release| release.version().to_owned());
    assert_eq!(latest_version.as_deref(), Some("0.3.1"));
    assert!(!bump_is_greater("0.3.1", latest_version.as_deref().unwrap()).unwrap_or(false));
}

#[test]
fn latest_endpoint_returning_mcp_tag_is_rejected_not_misread_as_zhang_version() {
    // Even if `/releases/latest` were ever misconfigured to point at an `mcp-v*` tag, `self_update` rejects it as
    // non-semver instead of parsing `0.4.0` as a new Zhang core release.
    let misconfigured_latest = release_json("mcp-v0.4.0", &[("zhang-mcp-0.4.0.lua", "https://example.test/zhang-mcp-0.4.0.lua")]);
    let api = MockGitHubApi::start(sample_releases(), misconfigured_latest);

    let updater = self_update::backends::github::Update::configure()
        .repo_owner("zhang-accounting")
        .repo_name("zhang")
        .bin_name("zhang")
        .current_version("0.3.1")
        .api_base_url(&api.base_url)
        .build()
        .expect("build updater");

    assert!(
        updater.get_latest_release().is_err(),
        "mcp-v* tag on /releases/latest must not parse as a Zhang core version"
    );
}
