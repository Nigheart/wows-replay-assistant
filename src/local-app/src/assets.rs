use axum::{
    extract::Path,
    http::StatusCode,
    response::{IntoResponse, Response},
};
include!(concat!(env!("OUT_DIR"), "/game.rs"));

/// 同时校验路由名和内容，避免同数量的错版或替换素材混入安装包。
pub fn bundle_complete() -> bool {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for &(key, data) in GAME {
        digest.update(key.as_bytes());
        digest.update([0]);
        digest.update(Sha256::digest(data));
    }
    format!("{:x}", digest.finalize())
        == "85ac4a9e8d9c72ad6b4ebc4e3bc9916b074b336327a0c061ae5d7317f0846789"
}

pub async fn image(Path(key): Path<String>) -> Response {
    let key = key.to_ascii_lowercase();
    let Ok(i) = GAME.binary_search_by_key(&key.as_str(), |(k, _)| *k) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if key.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "image/png"
    };
    ([("content-type", mime)], GAME[i].1).into_response()
}

pub fn png(key: &str) -> Option<&'static [u8]> {
    let key = key.to_ascii_lowercase();
    let i = GAME.binary_search_by_key(&key.as_str(), |(k, _)| *k).ok()?;
    Some(GAME[i].1)
}
