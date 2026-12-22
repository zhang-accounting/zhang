//! Integration tests verifying that `zhang-server` serves embedded `.wasm` frontend assets
//! with `Content-Type: application/wasm`, valid WebAssembly bytes, and no `.wasm.gz` duplicates.

#![cfg(feature = "frontend")]

use std::path::Path;

use axum::http::{header, Method, StatusCode, Uri};
use http_body_util::BodyExt;
use zhang_server::routes::common::fallback;

fn dist_wasm_assets() -> Vec<String> {
    let assets_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../frontend/dist/assets");
    let Ok(entries) = std::fs::read_dir(&assets_dir) else {
        return Vec::new();
    };
    let mut wasm_paths = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        assert!(
            !name.ends_with(".wasm.gz"),
            "precompressed .wasm.gz must not exist in frontend/dist/assets: {name}"
        );
        if name.ends_with(".wasm") {
            wasm_paths.push(format!("assets/{name}"));
        }
    }
    wasm_paths
}

#[tokio::test]
async fn embedded_frontend_serves_wasm_with_application_wasm_mime_and_no_double_gzip() {
    let wasm_paths = dist_wasm_assets();
    let require_wasm = std::env::var_os("ZHANG_EXPECT_FRONTEND_WASM").is_some();
    if require_wasm {
        assert!(!wasm_paths.is_empty(), "expected at least one .wasm asset in frontend/dist/assets");
    }

    for asset_path in wasm_paths {
        let uri: Uri = format!("/{asset_path}").parse().expect("asset path must be a valid URI");
        let response = fallback(Method::GET, uri).await;
        assert_eq!(response.status(), StatusCode::OK, "expected 200 OK for /{asset_path}");
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()),
            Some("application/wasm"),
            "expected application/wasm content-type for /{asset_path}"
        );
        let body = response.into_body().collect().await.expect("body should read").to_bytes();
        assert!(
            body.starts_with(b"\0asm"),
            "embedded asset /{asset_path} must start with WebAssembly magic bytes"
        );
    }

    // Missing .wasm files must return 404 rather than falling back to index.html.
    let missing_uri: Uri = "/assets/does-not-exist.wasm".parse().expect("valid URI");
    let missing_response = fallback(Method::GET, missing_uri).await;
    assert_eq!(missing_response.status(), StatusCode::NOT_FOUND);
}
