use std::io::{self, Cursor, Read, Seek, SeekFrom};

use zip::{CompressionMethod, ZipArchive};

use super::ContentNotice;
use super::inventory::{Budget, Inventory, insert, safe_path};

const END: &[u8; 4] = b"PK\x05\x06";
const END_64: &[u8; 4] = b"PK\x06\x06";
const LOCATOR_64: &[u8; 4] = b"PK\x06\x07";
const CENTRAL: &[u8; 4] = b"PK\x01\x02";
const END_LEN: usize = 22;
const INVALID: ContentNotice = ContentNotice::ArchiveInvalid;

pub(super) fn read(bytes: &[u8], budget: &mut Budget) -> Result<Inventory, ContentNotice> {
    let (directory, count) = directory_bounds(bytes, budget.members)?;
    budget.members -= count;
    // ZipArchive allocates and deduplicates the directory during open. Expose
    // only the preflighted directory to its backward search, then enable reads
    // of the actual compressed members. This prevents fallback to unexpected
    // directory records embedded in local file data.
    let directory_only = std::cell::Cell::new(true);
    let mut archive = ZipArchive::new(DirectoryReader {
        cursor: Cursor::new(bytes),
        start: directory,
        directory_only: &directory_only,
    })
    .map_err(|_| INVALID)?;
    directory_only.set(false);
    if archive.central_directory_start() != directory as u64 {
        return Err(INVALID);
    }
    if archive.len() != count {
        return Err(ContentNotice::ArchiveDuplicatePath);
    }
    let mut inventory = Inventory::new();
    let mut ranges = Vec::with_capacity(count);
    for index in 0..count {
        let raw = archive.by_index_raw(index).map_err(|_| INVALID)?;
        let header = usize::try_from(raw.header_start()).map_err(|_| INVALID)?;
        let data = raw
            .data_start()
            .and_then(|offset| usize::try_from(offset).ok())
            .ok_or(INVALID)?;
        let length = usize::try_from(raw.compressed_size()).map_err(|_| INVALID)?;
        let end = data
            .checked_add(length)
            .filter(|&end| end <= directory)
            .ok_or(INVALID)?;
        let name_start = header
            .checked_add(30)
            .filter(|&start| start <= data)
            .ok_or(INVALID)?;
        let name_end = name_start + usize::from(word(bytes, header + 26));
        let local_name = bytes
            .get(name_start..name_end)
            .filter(|_| name_end <= data)
            .ok_or(INVALID)?;
        ranges.push((header, end));
        let size = raw.size();
        let kind = raw.unix_mode().unwrap_or_default() & 0o170000;
        let directory = raw.is_dir() || kind == 0o040000;
        if raw.encrypted()
            || raw.is_symlink()
            || !matches!(kind, 0 | 0o100000 | 0o040000)
            || directory && size != 0
            || !matches!(
                raw.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(ContentNotice::ArchiveUnsupportedEntry);
        }
        if raw.name_raw().contains(&0) || local_name.contains(&0) {
            return Err(ContentNotice::ArchiveUnsafePath);
        }
        if raw.name_raw() != local_name {
            return Err(INVALID);
        }
        let name = raw.name().map_err(|_| INVALID)?;
        if let Some(path) = safe_path(&name, directory)? {
            // Keep only the canonical path when relinquishing the raw reader.
            let path = path.to_owned();
            drop(raw);
            insert(&mut inventory, &path, || {
                let file = archive.by_index(index).map_err(|_| INVALID)?;
                budget.payload(file, size)
            })?;
        }
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(INVALID);
    }
    Ok(inventory)
}

fn directory_bounds(
    bytes: &[u8],
    remaining_members: usize,
) -> Result<(usize, usize), ContentNotice> {
    let start = bytes.len().saturating_sub(END_LEN + u16::MAX as usize);
    let end = (start..bytes.len().saturating_sub(END_LEN - 1))
        .rev()
        .find(|&at| {
            bytes[at..].starts_with(END)
                && usize::from(word(bytes, at + 20)) == bytes.len() - at - END_LEN
        })
        .ok_or(INVALID)?;
    if word(bytes, end + 4) != 0 || word(bytes, end + 6) != 0 {
        return Err(ContentNotice::ArchiveUnsupportedEntry);
    }
    let count = word(bytes, end + 10);
    if word(bytes, end + 8) != count {
        return Err(INVALID);
    }
    let locator = end
        .checked_sub(20)
        .filter(|&at| bytes[at..].starts_with(LOCATOR_64));
    let (count, directory, size, directory_end) = if let Some(locator) = locator {
        let record = usize::try_from(long(bytes, locator + 8)).map_err(|_| INVALID)?;
        // Only the fixed ZIP64 record is needed for the supported inventory.
        if record.checked_add(56) != Some(locator)
            || !bytes[record..].starts_with(END_64)
            || long(bytes, record + 4) != 44
            || dword(bytes, locator + 4) != 0
            || dword(bytes, locator + 16) != 1
            || dword(bytes, record + 16) != 0
            || dword(bytes, record + 20) != 0
            || long(bytes, record + 24) != long(bytes, record + 32)
        {
            return Err(ContentNotice::ArchiveUnsupportedEntry);
        }
        (
            long(bytes, record + 32),
            long(bytes, record + 48),
            long(bytes, record + 40),
            record,
        )
    } else {
        (
            u64::from(count),
            u64::from(dword(bytes, end + 16)),
            u64::from(dword(bytes, end + 12)),
            end,
        )
    };
    if count > remaining_members as u64 {
        return Err(ContentNotice::ArchiveCountLimit);
    }
    let directory = usize::try_from(directory).map_err(|_| INVALID)?;
    if (directory as u64).checked_add(size) != Some(directory_end as u64) {
        return Err(INVALID);
    }
    let mut records = &bytes[directory..directory_end];
    for _ in 0..count {
        if records.len() < 46 || !records.starts_with(CENTRAL) {
            return Err(INVALID);
        }
        let lengths = [28, 30, 32]
            .into_iter()
            .map(|at| usize::from(word(records, at)));
        let len = 46 + lengths.sum::<usize>();
        records = records.get(len..).ok_or(INVALID)?;
    }
    // The library can search for another footer if an entry cannot open. It
    // must never select a footer whose entry count was not preflighted.
    let has_end_marker = |section: &[u8]| {
        section
            .windows(4)
            .any(|bytes| bytes == END || bytes == END_64)
    };
    if !records.is_empty()
        || has_end_marker(&bytes[directory..directory_end])
        || (locator.is_some() && has_end_marker(&bytes[directory_end + 4..end]))
        || has_end_marker(&bytes[end + 4..])
    {
        return Err(INVALID);
    }
    Ok((directory, count as usize))
}

fn word(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn dword(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn long(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

struct DirectoryReader<'a> {
    cursor: Cursor<&'a [u8]>,
    start: usize,
    directory_only: &'a std::cell::Cell<bool>,
}

impl Read for DirectoryReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let offset = self.cursor.position() as usize;
        let count = self.cursor.read(out)?;
        if self.directory_only.get() && offset < self.start && count > 0 {
            let start = offset.saturating_sub(3);
            let end = (offset + count + 3).min(self.start);
            for (relative, window) in self.cursor.get_ref()[start..end].windows(4).enumerate() {
                if window == END || window == END_64 {
                    let marker = start + relative;
                    out[marker.saturating_sub(offset)..(marker + 4 - offset).min(count)].fill(0);
                }
            }
        }
        Ok(count)
    }
}

impl Seek for DirectoryReader<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.cursor.seek(position)
    }
}
