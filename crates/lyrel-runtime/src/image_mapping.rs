use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::fs::{File, OpenOptions, read_dir, read_to_string};
#[cfg(target_os = "linux")]
use std::io::{self, Read, Write};
use std::net::SocketAddr;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(target_os = "linux")]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::time::{Duration, Instant};

use lyrel_vt::ImagePixels;
use lyrel_wire::push::{ImageHeader, MapOffer, MapProof, MappedFile};
use lyrel_wire::terminal::ImageRef;
use uuid::Uuid;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows::{Peer, Section, descriptor, exited, sealed_pixels, verified_peer};
#[cfg(target_os = "linux")]
type Peer = OwnedFd;
#[cfg(target_os = "linux")]
type Section = File;

const LEASE: Duration = Duration::from_secs(2);
const PER_ATTACHMENT: usize = 256 * 1024;
const TOTAL: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Mappings {
    leases: BTreeMap<Uuid, Lease>,
}

struct Lease {
    attachment: Uuid,
    deadline: Instant,
    peer: Peer,
    file: Option<Section>,
    bytes: usize,
    accepted: bool,
    retired: bool,
}

impl Mappings {
    pub(crate) fn offer(
        &mut self,
        attachment: Uuid,
        local: SocketAddr,
        remote: SocketAddr,
        proof: MapProof,
        image: ImageRef,
        pixels: &ImagePixels,
    ) -> Option<MapOffer> {
        let peer = verified_peer(local, remote, &proof)?;
        let size = pixels.pixels().len();
        let mut bytes = 0;
        let mut owned = 0;
        for lease in self.leases.values() {
            bytes += lease.bytes;
            if lease.attachment == attachment {
                owned += lease.bytes;
            }
        }
        if size == 0 || bytes + size > TOTAL || owned + size > PER_ATTACHMENT {
            return None;
        }
        let id = Uuid::new_v4();
        let file = sealed_pixels(pixels.pixels(), id).ok()?;
        self.leases.insert(
            id,
            Lease {
                attachment,
                deadline: Instant::now() + LEASE,
                peer,
                file: Some(file),
                bytes: size,
                accepted: false,
                retired: false,
            },
        );
        Some(MapOffer {
            id,
            image,
            header: ImageHeader {
                width: pixels.width(),
                height: pixels.height(),
                channels: pixels.channels(),
                bytes: size,
            },
        })
    }

    pub(crate) fn accept(&mut self, attachment: Uuid, id: Uuid) -> Option<MappedFile> {
        let lease = self.leases.get_mut(&id)?;
        if lease.attachment != attachment
            || lease.accepted
            || lease.deadline <= Instant::now()
            || exited(&lease.peer)
        {
            return None;
        }
        let file = lease.file.as_ref()?;
        let descriptor = descriptor(file, &lease.peer)?;
        lease.accepted = true;
        Some(descriptor)
    }

    pub(crate) fn release(&mut self, attachment: Uuid, id: Uuid) {
        if self
            .leases
            .get(&id)
            .is_some_and(|lease| lease.attachment == attachment)
        {
            self.leases.remove(&id);
        }
    }

    pub(crate) fn retire(&mut self, attachment: Uuid) {
        self.leases.retain(|_, lease| {
            if lease.attachment != attachment {
                return true;
            }
            lease.file = None;
            lease.retired = true;
            lease.accepted
        });
    }

    pub(crate) fn reap(&mut self, attachment: Uuid) -> Option<Uuid> {
        let now = Instant::now();
        let mut withdrawn = None;
        self.leases.retain(|id, lease| {
            if exited(&lease.peer) {
                return false;
            }
            if lease.attachment == attachment
                && !lease.retired
                && lease.deadline <= now
                && withdrawn.is_none()
            {
                withdrawn = Some(*id);
                lease.file = None;
                lease.retired = true;
                return lease.accepted;
            }
            true
        });
        withdrawn
    }
}

#[cfg(target_os = "linux")]
fn sealed_pixels(bytes: &[u8], _: Uuid) -> io::Result<File> {
    // SAFETY: the name is NUL terminated; a successful syscall returns an owned file descriptor.
    let fd = unsafe {
        libc::memfd_create(
            c"lyrel-terminal-image".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd was created immediately above and has no other owner.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(bytes)?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: fd is live and fcntl's F_ADD_SEALS argument is a bit mask.
    if unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
fn verified_peer(local: SocketAddr, remote: SocketAddr, proof: &MapProof) -> Option<OwnedFd> {
    if !local.ip().is_loopback() || !remote.ip().is_loopback() || proof.pid == 0 || proof.fd < 0 {
        return None;
    }
    // SAFETY: pidfd_open takes no memory arguments and returns a fresh descriptor on success.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, proof.pid, 0) } as i32;
    if fd < 0 {
        return None;
    }
    // SAFETY: fd was created immediately above and has no other owner.
    let peer = unsafe { OwnedFd::from_raw_fd(fd) };
    let fds = format!("/proc/{}/fd", proof.pid);
    // Use readlink before opening arbitrary peer fds to avoid blocking on a pipe or device.
    let challenge_path = format!("{fds}/{}", proof.fd);
    if std::fs::read_link(&challenge_path).ok()?.as_os_str() != "/memfd:lyrel-map-proof (deleted)" {
        return None;
    }
    let mut challenge = [0; 16];
    let mut challenge_file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(challenge_path)
        .ok()?;
    if !challenge_file.metadata().ok()?.is_file() {
        return None;
    }
    challenge_file.read_exact(&mut challenge).ok()?;
    if challenge != *proof.nonce.as_bytes() {
        return None;
    }
    let tcp = read_to_string("/proc/net/tcp").ok()?;
    let client = format!("0100007F:{:04X}", remote.port());
    let server = format!("0100007F:{:04X}", local.port());
    let inode = tcp.lines().skip(1).find_map(|line| {
        let mut columns = line.split_ascii_whitespace();
        columns.next()?;
        (columns.next()? == client && columns.next()? == server && columns.next()? == "01")
            .then(|| columns.nth(5))
            .flatten()
    })?;
    let socket = format!("socket:[{inode}]");
    let owns_socket = read_dir(fds).ok()?.flatten().any(|entry| {
        std::fs::read_link(entry.path()).is_ok_and(|link| link.as_os_str() == socket.as_str())
    });
    (owns_socket && !exited(&peer)).then_some(peer)
}

#[cfg(target_os = "linux")]
fn exited(peer: &OwnedFd) -> bool {
    let mut poll = libc::pollfd {
        fd: peer.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll points to a single live descriptor for the duration of the call.
    unsafe { libc::poll(&mut poll, 1, 0) != 0 }
}

#[cfg(target_os = "linux")]
fn descriptor(file: &File, _: &Peer) -> Option<MappedFile> {
    let metadata = file.metadata().ok()?;
    Some(MappedFile {
        pid: std::process::id(),
        fd: file.as_raw_fd(),
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}
