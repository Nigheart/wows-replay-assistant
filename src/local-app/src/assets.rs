use axum::{
    extract::Path,
    http::StatusCode,
    response::{IntoResponse, Response},
};
include!(concat!(env!("OUT_DIR"), "/game.rs"));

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
