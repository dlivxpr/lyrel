//! Pure codecs for the versioned Next frame envelope and JSON payload.
use std::io;

use serde::{Serialize, de::DeserializeOwned};

pub const HEADER_LEN: usize = 11;
pub const MAX_FRAME: usize = 8 * 1024 * 1024;
pub const PUBLIC: u8 = 1;
pub const PRIVATE: u8 = 2;

pub fn encode_header(length: usize, version: u16, dialect: u8) -> io::Result<[u8; HEADER_LEN]> {
    if length > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "oversize Next frame",
        ));
    }
    let mut header = [0; HEADER_LEN];
    header[..4].copy_from_slice(&(length as u32).to_le_bytes());
    header[4..6].copy_from_slice(&version.to_le_bytes());
    header[10] = dialect;
    Ok(header)
}

pub fn decode_header(header: [u8; HEADER_LEN], version: u16, dialect: u8) -> io::Result<usize> {
    let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
    if length > MAX_FRAME
        || header[4..6] != version.to_le_bytes()
        || header[6..10] != [0; 4]
        || header[10] != dialect
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incompatible Next frame version, channel or interface",
        ));
    }
    Ok(length)
}

pub fn encode_payload(payload: &mut Vec<u8>, message: &impl Serialize) -> io::Result<()> {
    payload.clear();
    serde_json::to_writer(payload, message).map_err(io::Error::other)
}

pub fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> io::Result<T> {
    serde_json::from_slice(payload).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn established_envelope_keeps_dialect_and_channel_fences() {
        let public = [3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1];
        assert_eq!(encode_header(3, 1, PUBLIC).unwrap(), public);
        assert_eq!(decode_header(public, 1, PUBLIC).unwrap(), 3);
        assert!(decode_header(public, 1, PRIVATE).is_err());
        assert!(decode_header(public, 2, PUBLIC).is_err());
        for (index, value) in [(3, 1), (6, 1)] {
            let mut invalid = public;
            invalid[index] = value;
            assert!(decode_header(invalid, 1, PUBLIC).is_err());
        }
    }
}
