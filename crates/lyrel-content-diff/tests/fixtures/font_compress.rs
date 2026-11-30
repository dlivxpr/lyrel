pub fn woff1(sfnt: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let count = u16::from_be_bytes(sfnt[4..6].try_into().unwrap());
    let mut bytes = vec![0; 44 + usize::from(count) * 20];
    bytes[..4].copy_from_slice(b"wOFF");
    bytes[4..8].copy_from_slice(&sfnt[..4]);
    bytes[12..14].copy_from_slice(&count.to_be_bytes());
    bytes[16..20].copy_from_slice(&(sfnt.len() as u32).to_be_bytes());
    for (ix, (tag, table)) in tables(sfnt).enumerate() {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(table).unwrap();
        let compressed = encoder.finish().unwrap();
        let stored = if compressed.len() < table.len() {
            &compressed
        } else {
            table
        };
        let entry = 44 + ix * 20;
        let offset = bytes.len() as u32;
        bytes[entry..entry + 4].copy_from_slice(&tag);
        bytes[entry + 4..entry + 8].copy_from_slice(&offset.to_be_bytes());
        bytes[entry + 8..entry + 12].copy_from_slice(&(stored.len() as u32).to_be_bytes());
        bytes[entry + 12..entry + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
        bytes.extend(stored);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
    }
    let size = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&size.to_be_bytes());
    bytes
}

pub fn woff2(sfnt: &[u8], width: u16, advance: u16) -> Vec<u8> {
    use std::io::Write as _;
    let mut glyf = vec![0, 0, 0, 0, 0, 2, 0, 1]; // version, flags, glyphs, long loca
    let [hi, lo] = width.to_be_bytes();
    let streams: [&[u8]; 7] = [
        &[0, 0, 0, 1],         // empty .notdef and one contour
        &[4],                  // four points
        &[127, 127, 127, 126], // flags including direction bits
        &[0, 0, 0, 0, hi, lo, 0, 0, 0, 0, 2, 188, hi, lo, 0, 0, 0], // deltas and instruction size
        &[],                   // composite stream
        &[0; 4],               // automatic bounding boxes
        &[],                   // instruction stream
    ];
    for stream in streams {
        glyf.extend((stream.len() as u32).to_be_bytes());
    }
    for stream in streams {
        glyf.extend(stream);
    }
    let [hi, lo] = advance.to_be_bytes();
    let hmtx = [3, 2, 88, hi, lo]; // transformed horizontal metrics, xMin-derived bearings
    let mut directory = Vec::new();
    let mut payload = Vec::new();
    for (tag, table) in tables(sfnt) {
        let (flags, transformed) = match &tag {
            b"glyf" => (10, Some(glyf.as_slice())),
            b"loca" => (11, Some(&[][..])),
            b"hmtx" => (0x40 | 3, Some(hmtx.as_slice())),
            _ => (63, None),
        };
        directory.push(flags);
        if flags == 63 {
            directory.extend(tag);
        }
        directory.extend(base128(table.len() as u32));
        if let Some(transformed) = transformed {
            directory.extend(base128(transformed.len() as u32));
        }
        payload.extend(transformed.unwrap_or(table));
    }
    let mut compressed = Vec::new();
    brotli::CompressorWriter::new(&mut compressed, 4096, 4, 20)
        .write_all(&payload)
        .unwrap();
    let mut bytes = vec![0; 48];
    bytes[..4].copy_from_slice(b"wOF2");
    bytes[4..8].copy_from_slice(&sfnt[..4]);
    bytes[12..14].copy_from_slice(&sfnt[4..6]);
    bytes[16..20].copy_from_slice(&(sfnt.len() as u32).to_be_bytes());
    bytes[20..24].copy_from_slice(&(compressed.len() as u32).to_be_bytes());
    bytes.extend(directory);
    bytes.extend(compressed);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    let size = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&size.to_be_bytes());
    bytes
}

pub fn base128(mut value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7f) as u8];
    value >>= 7;
    while value != 0 {
        bytes.push(0x80 | (value & 0x7f) as u8);
        value >>= 7;
    }
    bytes.reverse();
    bytes
}
