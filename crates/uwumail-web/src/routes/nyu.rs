//! `/nyu/…`: Nyu's painted poses for the portal and the webmail (`loadNyuPoses("/nyu/")`).
//!
//! The pictures are private and never part of this source: only the officially built image copies
//! the Nyu repo's `assets/` (with `uwu.json`) into the folder. Without it every request is a 404
//! and the apps show no Nyu at all (docs/branding.md).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use axum::extract::Path as UrlPath;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Where the image puts the poses; `UWUMAIL_NYU_DIR` overrides it.
const DEFAULT_DIR: &str = "/usr/share/uwumail/nyu";

fn dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| std::env::var_os("UWUMAIL_NYU_DIR").map_or_else(|| DEFAULT_DIR.into(), PathBuf::from))
}

/// The type of a file the folder may hold, by its name; anything else is not served. One plain
/// name, no folders, so nothing outside the folder can be reached.
fn content_type(name: &str) -> Option<&'static str> {
    let plain = !name.is_empty()
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'-'));
    if !plain {
        return None;
    }
    let (_, extension) = name.rsplit_once('.')?;
    match extension {
        "webp" => Some("image/webp"),
        "png" => Some("image/png"),
        "json" => Some("application/json"),
        _ => None,
    }
}

pub async fn file(UrlPath(name): UrlPath<String>) -> Response {
    serve(dir(), &name).await
}

async fn serve(dir: &Path, name: &str) -> Response {
    let Some(content_type) = content_type(name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(bytes) = tokio::fs::read(dir.join(name)).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // The list may change with an update; the pictures keep their names, so a day is fine.
    let cache = if content_type == "application/json" { "no-cache" } else { "public, max-age=86400" };
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (header::CACHE_CONTROL, HeaderValue::from_static(cache)),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        ],
        bytes,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_of_known_types() {
        assert_eq!(content_type("froh.webp"), Some("image/webp"));
        assert_eq!(content_type("froh@2x.webp"), Some("image/webp"));
        assert_eq!(content_type("uwu.json"), Some("application/json"));
        for bad in ["", ".hidden.json", "../secret.json", "a/b.webp", "a\\b.webp", "x.svg", "x.html", "noext"] {
            assert_eq!(content_type(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn serves_what_the_folder_holds_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("uwu.json"), "{}").unwrap();
        let found = serve(dir.path(), "uwu.json").await;
        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(found.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(serve(dir.path(), "froh.webp").await.status(), StatusCode::NOT_FOUND);
        assert_eq!(serve(&dir.path().join("missing"), "uwu.json").await.status(), StatusCode::NOT_FOUND);
    }
}
