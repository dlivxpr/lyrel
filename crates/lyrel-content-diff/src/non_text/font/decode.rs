use std::borrow::Cow;
use std::error::Error;
use std::io::{self, Read};

use super::ContentNotice;

const MAX_FONT_BYTES: usize = 32 * 1024 * 1024;
const MAX_TABLES: usize = 4095;

type Result<T, E = ContentNotice> = std::result::Result<T, E>;

#[derive(Clone, Copy)]
enum Format {
    Sfnt,
    Woff,
    Woff2,
}

pub(in crate::non_text) fn is_font(bytes: &[u8]) -> bool {
    format(bytes).is_some()
}

fn format(bytes: &[u8]) -> Option<Format> {
    match bytes.get(..4)? {
        // Every SFNT flavor shares its four-byte signature with plain text
        // ("true" opens JSON literals, ICO wraps the TrueType tag), so the
        // magic only nominates: the table directory must confirm.
        b"OTTO" | b"true" | b"\0\x01\0\0" if true_type_directory(bytes) => Some(Format::Sfnt),
        b"wOFF" => Some(Format::Woff),
        b"wOF2" => Some(Format::Woff2),
        _ => None,
    }
}

fn true_type_directory(bytes: &[u8]) -> bool {
    let Some(header) = bytes.get(..12) else {
        return false;
    };
    let count = read_u16(header, 4);
    if !(1..=MAX_TABLES).contains(&count) {
        return false;
    }
    let shift = count.ilog2() as usize;
    let range = 16 << shift;
    if read_u16(header, 6) == range
        && read_u16(header, 8) == shift
        && read_u16(header, 10) == count * 16 - range
    {
        return true;
    }
    bytes.get(12..12 + count * 16).is_some_and(|records| {
        let mut present = 0;
        for record in records.chunks_exact(16) {
            present |= match &record[..4] {
                b"head" => 1,
                b"hhea" => 2,
                b"maxp" => 4,
                _ => 0,
            };
        }
        present == 7
    })
}

pub(super) fn decode(bytes: &[u8]) -> Result<Option<Cow<'_, [u8]>>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let format = format(bytes).ok_or(ContentNotice::IncompatibleSides)?;
    budget(bytes.len())?;
    let sfnt = match format {
        Format::Sfnt => Cow::Borrowed(bytes),
        Format::Woff => {
            check_woff(bytes)?;
            let decoded = wuff::decompress_woff1_with_custom_z(bytes, &mut |stream, length| {
                inflate(flate2::read::ZlibDecoder::new(stream), length)
            })
            .map_err(|_| ContentNotice::FontInvalid)?;
            Cow::Owned(decoded)
        }
        Format::Woff2 => {
            let layout = check_woff2(bytes)?;
            let mut failure = ContentNotice::FontInvalid;
            let decoded =
                wuff::decompress_woff2_with_custom_brotli(bytes, &mut |stream, length| {
                    if length != layout.stream_bytes {
                        return Err(io::Error::other("WOFF2 directory length mismatch").into());
                    }
                    let tables = inflate(brotli::Decompressor::new(stream, 4096), length)?;
                    if let Some((start, end)) = layout.transformed_glyf
                        && let Err(reason) = check_glyf_transform(&tables[start..end], &layout)
                    {
                        failure = reason;
                        return Err(
                            io::Error::other("WOFF2 glyph transform exceeds its bounds").into()
                        );
                    }
                    Ok(tables)
                })
                .map_err(|_| failure)?;
            Cow::Owned(decoded)
        }
    };
    budget(sfnt.len())?;
    Ok(Some(sfnt))
}

fn inflate(stream: impl Read, length: usize) -> std::result::Result<Vec<u8>, Box<dyn Error>> {
    let mut data = Vec::with_capacity(length);
    (&mut stream.take(length as u64 + 1)).read_to_end(&mut data)?;
    if data.len() != length {
        return Err(io::Error::other("WOFF stream length mismatch").into());
    }
    Ok(data)
}

fn budget(bytes: usize) -> Result<()> {
    if bytes > MAX_FONT_BYTES {
        Err(ContentNotice::OverBudget)
    } else {
        Ok(())
    }
}

fn header(bytes: &[u8], size: usize) -> Result<usize> {
    if bytes.len() < size
        || !matches!(&bytes[4..8], b"OTTO" | b"true" | b"\0\x01\0\0")
        || read_u32(bytes, 8) != bytes.len()
        || read_u16(bytes, 14) != 0
    {
        return Err(ContentNotice::FontInvalid);
    }
    budget(read_u32(bytes, 16))?;
    let count = read_u16(bytes, 12);
    if !(1..=MAX_TABLES).contains(&count) {
        return Err(ContentNotice::FontInvalid);
    }
    Ok(count)
}

fn check_woff(bytes: &[u8]) -> Result<()> {
    let count = header(bytes, 44)?;
    let table_end = 44 + count * 20;
    let directory = bytes.get(44..table_end).ok_or(ContentNotice::FontInvalid)?;
    let mut total = 12 + count * 16;
    for entry in directory.chunks_exact(20) {
        let offset = read_u32(entry, 4);
        let stored = read_u32(entry, 8);
        let original = read_u32(entry, 12);
        if offset < table_end || stored > original || offset + stored > bytes.len() {
            return Err(ContentNotice::FontInvalid);
        }
        total += original.next_multiple_of(4);
        budget(total)?;
    }
    if total != read_u32(bytes, 16) {
        return Err(ContentNotice::FontInvalid);
    }
    Ok(())
}

struct Woff2Layout {
    stream_bytes: usize,
    sfnt_bytes: usize,
    declared_glyf_bytes: usize,
    transformed_glyf: Option<(usize, usize)>,
}

fn check_woff2(bytes: &[u8]) -> Result<Woff2Layout> {
    let count = header(bytes, 48)?;
    let mut directory = &bytes[48..];
    let mut layout = Woff2Layout {
        stream_bytes: 0,
        sfnt_bytes: 12 + count * 16,
        declared_glyf_bytes: 0,
        transformed_glyf: None,
    };
    for _ in 0..count {
        let (&flags, rest) = directory.split_first().ok_or(ContentNotice::FontInvalid)?;
        directory = rest;
        let (glyf, loca) = match flags & 63 {
            10 => (true, false),
            11 => (false, true),
            63 => {
                let (tag, rest) = directory
                    .split_at_checked(4)
                    .ok_or(ContentNotice::FontInvalid)?;
                directory = rest;
                (tag == b"glyf", tag == b"loca")
            }
            _ => (false, false),
        };
        let version = flags >> 6;
        let transformed = if glyf || loca {
            version != 3
        } else {
            version != 0
        };
        let original = base128(&mut directory)?;
        let stored = if transformed {
            base128(&mut directory)?
        } else {
            original
        };
        let start = layout.stream_bytes;
        layout.stream_bytes += stored;
        layout.sfnt_bytes += original.next_multiple_of(4);
        budget(layout.stream_bytes)?;
        budget(layout.sfnt_bytes)?;
        if glyf && transformed {
            if layout.transformed_glyf.is_some() {
                return Err(ContentNotice::FontInvalid);
            }
            layout.declared_glyf_bytes = original.next_multiple_of(4);
            layout.transformed_glyf = Some((start, layout.stream_bytes));
        }
    }
    if read_u32(bytes, 20) > directory.len() {
        return Err(ContentNotice::FontInvalid);
    }
    Ok(layout)
}

fn check_glyf_transform(data: &[u8], layout: &Woff2Layout) -> Result<()> {
    if data.len() < 36 {
        return Err(ContentNotice::FontInvalid);
    }
    let glyphs = read_u16(data, 4);
    let points = read_u32(data, 12);
    let flags = read_u32(data, 16);
    let encoded = read_u32(data, 24) + read_u32(data, 32);
    if points + flags + encoded > data.len() {
        return Err(ContentNotice::FontInvalid);
    }
    // WOFF2's declared glyf size is only a hint. Bound the reconstruction
    // by its actual streams: 16 bytes per glyph (header, instruction length
    // and alignment), 2 per contour, and at most 5 per point (flag and XY).
    let glyf_bound = glyphs * 16 + points * 2 + flags * 5 + encoded;
    budget(layout.sfnt_bytes - layout.declared_glyf_bytes + glyf_bound)
}

fn base128(data: &mut &[u8]) -> Result<usize> {
    let mut total = 0u32;
    for ix in 0..5 {
        let (&byte, tail) = data.split_first().ok_or(ContentNotice::FontInvalid)?;
        *data = tail;
        if (ix == 0 && byte == 0x80) || total > u32::MAX >> 7 {
            return Err(ContentNotice::FontInvalid);
        }
        total = (total << 7) | u32::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Ok(total as usize);
        }
    }
    Err(ContentNotice::FontInvalid)
}

fn read_u16(bytes: &[u8], at: usize) -> usize {
    u16::from_be_bytes(bytes[at..at + 2].try_into().unwrap()) as usize
}

fn read_u32(bytes: &[u8], at: usize) -> usize {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}
