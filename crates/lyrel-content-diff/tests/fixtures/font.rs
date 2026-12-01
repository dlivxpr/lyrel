pub fn truetype(family: &str, glyphs: &[(u32, i16, u16)]) -> Vec<u8> {
    let mut glyf = Vec::new();
    let mut loca = vec![0; 8]; // .notdef has no contours
    let mut hmtx = Vec::new();
    hmtx.extend_from_slice(&[2, 88, 0, 0]);
    let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
    cmap.extend_from_slice(&[0, 12, 0, 0]);
    cmap.extend_from_slice(&(16 + glyphs.len() as u32 * 12).to_be_bytes());
    cmap.extend_from_slice(&[0; 4]);
    cmap.extend_from_slice(&(glyphs.len() as u32).to_be_bytes());
    for (ix, &(code, width, advance)) in glyphs.iter().enumerate() {
        for value in [code, code, ix as u32 + 1] {
            cmap.extend_from_slice(&value.to_be_bytes());
        }
        for value in [1, 0, 0, width, 700, 3, 0] {
            glyf.extend_from_slice(&value.to_be_bytes());
        }
        glyf.extend_from_slice(&[1; 4]);
        for value in [0, width, 0, -width, 0, 0, 700, 0] {
            glyf.extend_from_slice(&value.to_be_bytes());
        }
        glyf.extend_from_slice(&[0; 2]);
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
        hmtx.extend_from_slice(&advance.to_be_bytes());
        hmtx.extend_from_slice(&[0; 2]);
    }
    let count = (glyphs.len() as u16 + 1).to_be_bytes();
    let mut head = vec![0; 54];
    head[0..4].copy_from_slice(&[0, 1, 0, 0]);
    head[12..16].copy_from_slice(&[0x5f, 0x0f, 0x3c, 0xf5]);
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    head[40..42].copy_from_slice(&700i16.to_be_bytes());
    head[42..44].copy_from_slice(&700i16.to_be_bytes());
    head[50..52].copy_from_slice(&1u16.to_be_bytes());
    let mut hhea = vec![0; 36];
    hhea[..4].copy_from_slice(&[0, 1, 0, 0]);
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&count);
    let mut maxp = vec![0; 32];
    maxp[..4].copy_from_slice(&[0, 1, 0, 0]);
    maxp[4..6].copy_from_slice(&count);
    let name_data: Vec<_> = family.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let mut name = vec![0, 0, 0, 1, 0, 18, 0, 3, 0, 1, 4, 9, 0, 1];
    name.extend_from_slice(&(name_data.len() as u16).to_be_bytes());
    name.extend_from_slice(&[0; 2]);
    name.extend_from_slice(&name_data);
    sfnt(
        *b"\0\x01\0\0",
        &[
            (*b"cmap", cmap),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
            (*b"name", name),
        ],
    )
}

pub(super) fn sfnt(flavor: [u8; 4], tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let count = tables.len() as u16;
    let selector = count.ilog2() as u16;
    let search_range = 16 << selector;
    let mut font = flavor.to_vec();
    for value in [count, search_range, selector, count * 16 - search_range] {
        font.extend_from_slice(&value.to_be_bytes());
    }
    font.resize(12 + tables.len() * 16, 0);
    for (ix, (tag, bytes)) in tables.iter().enumerate() {
        let offset = 12 + ix * 16;
        let table_start = font.len() as u32;
        font[offset..offset + 4].copy_from_slice(tag);
        font[offset + 8..offset + 12].copy_from_slice(&table_start.to_be_bytes());
        font[offset + 12..offset + 16].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
        font.extend_from_slice(bytes);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    font
}

pub fn tables(sfnt: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let count = u16::from_be_bytes(sfnt[4..6].try_into().unwrap()) as usize;
    sfnt[12..12 + count * 16]
        .as_chunks::<16>()
        .0
        .iter()
        .map(|entry| {
        let tag = entry[..4].try_into().unwrap();
        let start = u32::from_be_bytes(entry[8..12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(entry[12..16].try_into().unwrap()) as usize;
        (tag, &sfnt[start..start + length])
    })
}

pub fn opentype(ttf: &[u8], width: i16) -> Vec<u8> {
    let mut cff = vec![1, 0, 4, 4, 0, 1, 1, 1, 2, b'F']; // header and Name INDEX
    cff.extend([0, 1, 1, 1, 3, 139 + 21, 17]); // Top DICT: CharStrings at offset 21
    cff.extend([0, 0, 0, 0]); // empty String and Global Subr INDEXes
    let mut shape = vec![139, 139, 21]; // rmoveto (0, 0)
    for value in [width, 0, 0, 700, -width, 0] {
        shape.push(28); // Type 2 shortint
        shape.extend(value.to_be_bytes());
    }
    shape.extend([5, 14]); // rlineto and endchar
    cff.extend([0, 2, 1, 1, 2, shape.len() as u8 + 2, 14]); // .notdef, A
    cff.extend(shape);
    let tables = [(*b"CFF ", cff)]
        .into_iter()
        .chain(tables(ttf).filter_map(|(tag, data)| {
            if matches!(&tag, b"glyf" | b"loca") {
                None
            } else if &tag == b"maxp" {
                Some((tag, vec![0, 0, 0x50, 0, 0, 2]))
            } else {
                Some((tag, data.to_vec()))
            }
        }))
        .collect::<Vec<_>>();
    sfnt(*b"OTTO", &tables)
}

