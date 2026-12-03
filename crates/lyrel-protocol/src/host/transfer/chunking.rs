//! UTF-8 character-boundary text chunking, raw byte chunking, and content
//! digests / strong ETags for bulk transport.

use sha2::{Digest, Sha256};

/// Minimum chunk size in bytes that can hold any single UTF-8 scalar value.
pub const MIN_UTF8_CHUNK_BYTES: usize = 4;

/// Compute the lowercase hex SHA-256 digest of `bytes`.
pub fn content_digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Format a strong content-derived ETag for `bytes`.
pub fn strong_etag(bytes: &[u8]) -> String {
    format!("\"sha256:{}\"", content_digest(bytes))
}

/// Format a strong ETag from an already-computed hex SHA-256 digest.
pub fn strong_etag_from_digest(hex_digest: &str) -> String {
    format!("\"sha256:{hex_digest}\"")
}

/// Verify that `bytes` matches a strong ETag produced by [`strong_etag`].
pub fn verify_etag(bytes: &[u8], etag: &str) -> bool {
    strong_etag(bytes) == etag
}

/// Split `text` into contiguous slices of at most `max_chunk_bytes` bytes,
/// always aligned on UTF-8 character boundaries so multi-byte characters (such
/// as Chinese text or emoji) are never split mid-codepoint.
///
/// If `max_chunk_bytes < MIN_UTF8_CHUNK_BYTES`, it is clamped to
/// [`MIN_UTF8_CHUNK_BYTES`] so every valid UTF-8 scalar value fits.
pub fn split_utf8_chunks(text: &str, max_chunk_bytes: usize) -> Utf8Chunks<'_> {
    Utf8Chunks {
        remaining: text,
        max_chunk_bytes: max_chunk_bytes.max(MIN_UTF8_CHUNK_BYTES),
    }
}

/// Iterator returned by [`split_utf8_chunks`].
pub struct Utf8Chunks<'a> {
    remaining: &'a str,
    max_chunk_bytes: usize,
}

impl<'a> Iterator for Utf8Chunks<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining.is_empty() {
            return None;
        }
        if self.remaining.len() <= self.max_chunk_bytes {
            let chunk = self.remaining;
            self.remaining = "";
            return Some(chunk);
        }
        let mut split = self.max_chunk_bytes;
        while split > 0 && !self.remaining.is_char_boundary(split) {
            split -= 1;
        }
        debug_assert!(
            split > 0,
            "max_chunk_bytes >= 4 always fits at least one char"
        );
        let (head, tail) = self.remaining.split_at(split);
        self.remaining = tail;
        Some(head)
    }
}

/// Split raw binary or image bytes into chunks of at most `max_chunk_bytes`
/// bytes (clamped to at least 1 byte).
pub fn split_byte_chunks(data: &[u8], max_chunk_bytes: usize) -> std::slice::Chunks<'_, u8> {
    data.chunks(max_chunk_bytes.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_text_chunks_never_split_utf8_codepoints() {
        let text = "你好世界！这是一段包含中文、ASCII 和表情 🚀🎉 的多块传输测试文本。".repeat(20);
        for limit in [4, 5, 7, 13, 32, 64] {
            let chunks: Vec<&str> = split_utf8_chunks(&text, limit).collect();
            assert!(chunks.len() > 1);
            for chunk in &chunks {
                assert!(chunk.len() <= limit);
                assert!(!chunk.is_empty());
            }
            let reassembled = chunks.concat();
            assert_eq!(reassembled, text);
            assert_eq!(
                content_digest(reassembled.as_bytes()),
                content_digest(text.as_bytes())
            );
        }
    }

    #[test]
    fn binary_and_image_chunks_preserve_exact_digest() {
        let mut png_like = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png_like.extend((0..10_000u32).map(|i| ((i * 31) % 256) as u8));
        let etag = strong_etag(&png_like);
        assert!(verify_etag(&png_like, &etag));

        let reassembled: Vec<u8> = split_byte_chunks(&png_like, 1024)
            .flat_map(|c| c.iter().copied())
            .collect();
        assert_eq!(reassembled, png_like);
        assert!(verify_etag(&reassembled, &etag));

        let mut modified = png_like.clone();
        modified[500] ^= 0xFF;
        assert!(!verify_etag(&modified, &etag));
    }
}
