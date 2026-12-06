use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};

use anyhow::{Result, ensure};
use lyrel_transport::windows_mapping::{self, View};
use lyrel_wire::push::{ImageHeader, MapOffer, MapProof, MappedFile};
use uuid::Uuid;

pub struct ImageMapping {
    pub(crate) lease: Uuid,
    header: ImageHeader,
    view: View,
}

impl ImageMapping {
    pub fn pixels(&self) -> &[u8] {
        // SAFETY: the authenticated Runtime keeps its private section immutable
        // after publication and duplicates only a read-only handle to the client.
        &(unsafe { self.view.immutable_bytes() })[16..]
    }

    pub fn header(&self) -> ImageHeader {
        self.header
    }

    pub(crate) fn open(offer: MapOffer, descriptor: MappedFile) -> Result<Self> {
        let address = usize::try_from(descriptor.device)?;
        ensure!(
            descriptor.pid == std::process::id() && descriptor.fd == -1 && address != 0,
            "terminal image mapping does not belong to this client"
        );
        let len = offer
            .header
            .bytes
            .checked_add(16)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let raw = address as RawHandle;
        let view = View::read(raw, len)?;
        ensure!(
            view.matches_prefix(offer.id.as_bytes()),
            "terminal image mapping lease changed"
        );
        // SAFETY: the private lease UUID identifies this fresh handle duplicated
        // into the receiving process. The view keeps its own section reference.
        drop(unsafe { OwnedHandle::from_raw_handle(raw) });
        Ok(Self {
            lease: offer.id,
            header: offer.header,
            view,
        })
    }
}

pub(crate) fn proof() -> io::Result<(OwnedHandle, MapProof)> {
    let nonce = Uuid::new_v4();
    let challenge = windows_mapping::section(nonce.as_bytes(), &[])?;
    let fd = i32::try_from(challenge.as_raw_handle() as usize).map_err(io::Error::other)?;
    Ok((
        challenge,
        MapProof {
            pid: std::process::id(),
            fd,
            nonce,
        },
    ))
}
