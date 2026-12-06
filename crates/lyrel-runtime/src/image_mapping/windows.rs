use std::io;
use std::net::SocketAddr;
use std::os::windows::io::{AsRawHandle, OwnedHandle, RawHandle};

use lyrel_transport::windows_mapping::{self, View};
use lyrel_wire::push::{MapProof, MappedFile};
use uuid::Uuid;

pub(super) type Section = OwnedHandle;

pub(super) struct Peer {
    pid: u32,
    handle: OwnedHandle,
}

pub(super) fn verified_peer(
    local: SocketAddr,
    remote: SocketAddr,
    proof: &MapProof,
) -> Option<Peer> {
    if proof.pid == 0 || proof.fd <= 0 {
        return None;
    }
    let handle = windows_mapping::peer_process(proof.pid, remote, local)?;
    let challenge =
        windows_mapping::read_peer_section(&handle, proof.fd as usize as RawHandle).ok()?;
    let view = View::read(challenge.as_raw_handle(), 16).ok()?;
    view.matches_prefix(proof.nonce.as_bytes()).then_some(Peer {
        pid: proof.pid,
        handle,
    })
}

pub(super) fn exited(peer: &Peer) -> bool {
    !windows_mapping::alive(&peer.handle)
}

pub(super) fn sealed_pixels(bytes: &[u8], id: Uuid) -> io::Result<Section> {
    windows_mapping::section(id.as_bytes(), bytes)
}

pub(super) fn descriptor(section: &Section, peer: &Peer) -> Option<MappedFile> {
    let handle = windows_mapping::send_read_only(&peer.handle, section).ok()?;
    Some(MappedFile {
        pid: peer.pid,
        fd: -1,
        device: handle as usize as u64,
        inode: 0,
    })
}
