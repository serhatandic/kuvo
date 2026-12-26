//! Bounded replies from external services. Count bytes as they arrive even when the
//! server supplies no length or the HTTP client decodes the body.
use std::io;

pub async fn limited_bytes(mut response: reqwest::Response, limit: usize) -> io::Result<Vec<u8>> {
    if response.content_length().is_some_and(|length| length > limit as u64) {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
        if chunk.len() > limit - bytes.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
