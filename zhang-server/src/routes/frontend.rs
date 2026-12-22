use std::path::Path;

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

pub async fn serve_frontend(uri: Uri) -> impl IntoResponse {
    let path = uri.path().trim_start_matches('/').to_string();
    if Path::new(&path).extension().is_some() {
        StaticFile(path)
    } else {
        StaticFile("index.html".to_string())
    }
}

#[derive(rust_embed::RustEmbed)]
#[folder = "../frontend/dist"]
struct Asset;

pub struct StaticFile<T>(pub T);

/// Returns all embedded frontend asset paths.
pub fn embedded_asset_paths() -> Vec<String> {
    Asset::iter().map(|path| path.into_owned()).collect()
}

/// Resolves the HTTP `Content-Type` header for an embedded frontend asset.
///
/// Explicitly returns `application/wasm` for `.wasm` modules so streaming WebAssembly
/// compilation works reliably regardless of platform MIME databases.
fn content_type_for_path(path: &str) -> HeaderValue {
    if Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wasm"))
    {
        return HeaderValue::from_static("application/wasm");
    }
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    HeaderValue::from_str(mime.as_ref()).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"))
}

impl<T> IntoResponse for StaticFile<T>
where
    T: Into<String>,
{
    fn into_response(self) -> Response {
        let path: String = self.0.into();

        match Asset::get(path.as_str()) {
            Some(content) => {
                let content_type = content_type_for_path(&path);
                let mut response = Body::from(content.data.into_owned()).into_response();
                response.headers_mut().insert(header::CONTENT_TYPE, content_type);
                response
            }
            None => {
                let mut response = Response::default();
                *response.status_mut() = StatusCode::NOT_FOUND;
                response
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::content_type_for_path;

    #[test]
    fn wasm_assets_always_use_application_wasm_mime() {
        assert_eq!(content_type_for_path("assets/zhang_editor_wasm_bg-abc123.wasm"), "application/wasm");
        assert_eq!(content_type_for_path("assets/MODULE.WASM"), "application/wasm");
        assert_eq!(content_type_for_path("index.html"), "text/html");
    }
}
