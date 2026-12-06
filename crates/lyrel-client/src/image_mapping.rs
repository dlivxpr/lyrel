use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use anyhow::{Result, ensure};
use lyrel_wire::push::{ImageHeader, MapOffer, MapProof, MappedFile};
use memmap2::Mmap;
use uuid::Uuid;

pub struct ImageMapping {
    pub(crate) lease: Uuid,
    pub(crate) header: ImageHeader,
    view: Mmap,
}

impl ImageMapping {
    pub fn pixels(&self) -> &[u8] {
        &self.view
    }

    pub fn header(&self) -> ImageHeader {
        self.header
    }

    pub(crate) fn open(offer: MapOffer, descriptor: MappedFile) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(format!("/proc/{}/fd/{}", descriptor.pid, descriptor.fd))?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file()
                && metadata.dev() == descriptor.device
                && metadata.ino() == descriptor.inode,
            "image mapping lease no longer names the offered file"
        );
        let required =
            libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
        // SAFETY: this is a live fd and F_GET_SEALS takes no variadic argument.
        let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
        ensure!(
            seals >= 0
                && seals & required == required
                && metadata.len() == offer.header.bytes as u64,
            "invalid terminal image mapping"
        );
        // SAFETY: the kernel seals make the backing bytes and length immutable.
        let view = unsafe { Mmap::map(&file)? };
        Ok(Self {
            lease: offer.id,
            header: offer.header,
            view,
        })
    }
}

pub(crate) fn proof() -> io::Result<(File, MapProof)> {
    // SAFETY: the name is NUL terminated; a successful syscall returns an owned descriptor.
    let fd = unsafe { libc::memfd_create(c"lyrel-map-proof".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd was created immediately above and has no other owner.
    let mut challenge = unsafe { File::from_raw_fd(fd) };
    let nonce = Uuid::new_v4();
    challenge.write_all(nonce.as_bytes())?;
    Ok((
        challenge,
        MapProof {
            pid: std::process::id(),
            fd,
            nonce,
        },
    ))
}
