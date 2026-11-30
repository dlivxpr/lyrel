use std::collections::{BTreeMap, btree_map::Entry};
use std::io::{self, Read};

use flate2::read::MultiGzDecoder;
use tar::{Header, PaxExtensions};

use super::{ContentNotice, zip};

const MAX_MEMBER_BYTES: usize = 16 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
const MAX_MEMBERS: usize = 2_000;
const BLOCK: usize = 512;
// TAR payload limits exclude framing. Also meter decoded headers, padding and
// the end of the gzip stream, including skipped bytes and all nested archives.
const MAX_TAR_STREAM: usize = MAX_TOTAL_BYTES + MAX_MEMBERS * (2 * BLOCK) + 64 * 1024;
const MAX_PATH_BYTES: usize = 4 * 1024;

pub(super) type Inventory = BTreeMap<String, Vec<u8>>;

pub(super) struct Budget {
    bytes: usize,
    pub(super) members: usize,
    tar_stream: usize,
}

impl Budget {
    pub(super) fn new() -> Self {
        Self {
            bytes: MAX_TOTAL_BYTES,
            members: MAX_MEMBERS,
            tar_stream: MAX_TAR_STREAM,
        }
    }

    fn entry(&mut self) -> Result<(), ContentNotice> {
        self.members = self
            .members
            .checked_sub(1)
            .ok_or(ContentNotice::ArchiveCountLimit)?;
        Ok(())
    }

    pub(super) fn payload(
        &mut self,
        reader: impl Read,
        size: u64,
    ) -> Result<Vec<u8>, ContentNotice> {
        if size > MAX_MEMBER_BYTES as u64 {
            return Err(ContentNotice::ArchiveMemberLimit);
        }
        if size > self.bytes as u64 {
            return Err(ContentNotice::ArchiveBytesLimit);
        }
        // A claimed size is unsuitable as an allocation hint. Use it as a
        // ceiling for streaming and read one extra byte to verify the claim.
        let mut out = Vec::new();
        let result = reader.take(size + 1).read_to_end(&mut out);
        let used = out.len().min(self.bytes);
        self.bytes -= used;
        result.map_err(|_| ContentNotice::ArchiveInvalid)?;
        if out.len() as u64 != size {
            return Err(if out.len() > MAX_MEMBER_BYTES {
                ContentNotice::ArchiveMemberLimit
            } else {
                ContentNotice::ArchiveInvalid
            });
        }
        Ok(out)
    }
}

#[derive(Clone, Copy)]
pub(in crate::non_text) enum Format {
    Zip,
    Tar,
    TarGzip,
}

pub(in crate::non_text) fn detect(bytes: &[u8]) -> Option<Format> {
    if matches!(bytes, [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..]) {
        Some(Format::Zip)
    } else if bytes.starts_with(&[0x1f, 0x8b, 8]) {
        let mut header = [0; BLOCK];
        let mut decoder = MultiGzDecoder::new(bytes);
        (decoder.read_exact(&mut header).is_ok()
            && (tar_signature(&header)
                || (header == [0; BLOCK]
                    && decoder.read_exact(&mut header).is_ok()
                    && header == [0; BLOCK])))
            .then_some(Format::TarGzip)
    } else if bytes.first_chunk::<BLOCK>().is_some_and(tar_signature)
        || (bytes.len() >= 2 * BLOCK
            && bytes.len() <= 20 * BLOCK
            && bytes.len().is_multiple_of(BLOCK)
            && bytes.iter().all(|&byte| byte == 0))
    {
        Some(Format::Tar)
    } else {
        None
    }
}

fn tar_signature(header: &[u8; BLOCK]) -> bool {
    &header[257..262] == b"ustar" || (header[0] != 0 && valid_header(header))
}

fn valid_header(bytes: &[u8; BLOCK]) -> bool {
    let header = Header::from_byte_slice(bytes);
    let checksum = bytes[..148]
        .iter()
        .chain(&bytes[156..])
        .map(|&byte| u32::from(byte))
        .sum::<u32>()
        + 8 * u32::from(b' ');
    header.cksum().is_ok_and(|stored| stored == checksum)
}

pub(super) fn read(
    bytes: &[u8],
    format: Option<Format>,
    budget: &mut Budget,
) -> Result<Inventory, ContentNotice> {
    match format {
        Some(Format::Zip) => zip::read(bytes, budget),
        Some(Format::Tar) => read_tar(bytes, budget),
        Some(Format::TarGzip) => read_tar(MultiGzDecoder::new(bytes), budget),
        None if bytes.is_empty() => Ok(Inventory::new()),
        None => Err(ContentNotice::IncompatibleSides),
    }
}

fn read_tar(reader: impl Read, budget: &mut Budget) -> Result<Inventory, ContentNotice> {
    let mut stream = reader.take(budget.tar_stream as u64 + 1);
    let initial = stream.limit();
    let result = tar_entries(&mut stream, budget);
    let consumed = (initial - stream.limit()) as usize;
    if consumed > budget.tar_stream {
        budget.tar_stream = 0;
        Err(ContentNotice::ArchiveBytesLimit)
    } else {
        budget.tar_stream -= consumed;
        result
    }
}

fn tar_entries(mut reader: impl Read, budget: &mut Budget) -> Result<Inventory, ContentNotice> {
    let mut inventory = Inventory::new();
    let mut header = [0; BLOCK];
    let mut path_override = None;
    let mut extension_pending = false;
    loop {
        read_exact(&mut reader, &mut header)?;
        if header.iter().all(|&byte| byte == 0) {
            if extension_pending {
                return Err(ContentNotice::ArchiveInvalid);
            }
            break;
        }
        if !valid_header(&header) {
            return Err(ContentNotice::ArchiveInvalid);
        }
        budget.entry()?;
        let header = Header::from_byte_slice(&header);
        let ty = header.entry_type();
        let extension =
            ty.is_gnu_longname() || ty.is_pax_local_extensions() || ty.is_pax_global_extensions();
        if !(extension || ty.is_file() || ty.is_dir()) {
            return Err(ContentNotice::ArchiveUnsupportedEntry);
        }
        let size = header
            .entry_size()
            .map_err(|_| ContentNotice::ArchiveInvalid)?;
        if extension {
            if extension_pending || size > MAX_MEMBER_BYTES as u64 {
                return Err(ContentNotice::ArchiveUnsupportedEntry);
            }
            let bytes = budget.payload((&mut reader).take(size), size)?;
            if ty.is_gnu_longname() {
                let name = bytes.strip_suffix(&[0]).unwrap_or(&bytes);
                path_override = Some(
                    std::str::from_utf8(name)
                        .map_err(|_| ContentNotice::ArchiveUnsafePath)?
                        .to_owned(),
                );
            } else {
                for attribute in PaxExtensions::new(&bytes) {
                    let attribute = attribute.map_err(|_| ContentNotice::ArchiveInvalid)?;
                    let key = attribute
                        .key()
                        .map_err(|_| ContentNotice::ArchiveUnsupportedEntry)?;
                    match key {
                        "path" if ty.is_pax_local_extensions() && path_override.is_none() => {
                            path_override = Some(
                                attribute
                                    .value()
                                    .map_err(|_| ContentNotice::ArchiveUnsafePath)?
                                    .to_owned(),
                            );
                        }
                        "uid" | "gid" | "uname" | "gname" | "mtime" | "atime" | "ctime"
                        | "comment" => {}
                        _ => return Err(ContentNotice::ArchiveUnsupportedEntry),
                    }
                }
            }
            extension_pending = !ty.is_pax_global_extensions();
        } else {
            if ty.is_dir() && size != 0 {
                return Err(ContentNotice::ArchiveUnsupportedEntry);
            }
            let raw = header.path_bytes();
            let name = path_override.as_deref().unwrap_or(
                std::str::from_utf8(&raw).map_err(|_| ContentNotice::ArchiveUnsafePath)?,
            );
            if let Some(path) = safe_path(name, ty.is_dir())? {
                insert(&mut inventory, path, || {
                    budget.payload((&mut reader).take(size), size)
                })?;
            }
            path_override = None;
            extension_pending = false;
        }
        let pad = (BLOCK - size as usize % BLOCK) % BLOCK;
        let mut padding = [0; BLOCK];
        read_exact(&mut reader, &mut padding[..pad])?;
    }
    // Check the gzip trailer and refuse non-padding bytes after the TAR end.
    let mut trailing = [0; 8192];
    loop {
        let count = reader
            .read(&mut trailing)
            .map_err(|_| ContentNotice::ArchiveInvalid)?;
        if count == 0 {
            return Ok(inventory);
        }
        if trailing[..count].iter().any(|&byte| byte != 0) {
            return Err(ContentNotice::ArchiveInvalid);
        }
    }
}

fn read_exact(reader: &mut impl Read, buffer: &mut [u8]) -> Result<(), ContentNotice> {
    reader
        .read_exact(buffer)
        .map_err(|_: io::Error| ContentNotice::ArchiveInvalid)
}

pub(super) fn safe_path(name: &str, dir: bool) -> Result<Option<&str>, ContentNotice> {
    let path = name.trim_start_matches("./");
    if path.len() > MAX_PATH_BYTES
        || path.starts_with('/')
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
    {
        return Err(ContentNotice::ArchiveUnsafePath);
    }
    let path = if dir {
        path.strip_suffix('/').unwrap_or(path)
    } else {
        path
    };
    if dir && matches!(path, "" | ".") {
        return Ok(None);
    }
    if path.split('/').any(|part| {
        matches!(part, "" | "." | "..") || part.ends_with(['.', ' ']) || device_name(part)
    }) {
        return Err(ContentNotice::ArchiveUnsafePath);
    }
    Ok((!dir).then_some(path))
}

fn device_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    if ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return true;
    }
    stem.get(..3).is_some_and(|prefix| {
        prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT")
    }) && matches!(
        &stem[3..],
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
    )
}

pub(super) fn insert(
    inventory: &mut Inventory,
    path: &str,
    bytes: impl FnOnce() -> Result<Vec<u8>, ContentNotice>,
) -> Result<(), ContentNotice> {
    match inventory.entry(path.to_owned()) {
        Entry::Occupied(_) => Err(ContentNotice::ArchiveDuplicatePath),
        Entry::Vacant(entry) => {
            entry.insert(bytes()?);
            Ok(())
        }
    }
}
