//! Authenticated loopback transport for Next terminals.
mod mux;
#[cfg(windows)]
pub mod windows_mapping;

pub use mux::{CONNECTION_QUEUE_LIMIT, Mux, QueuePeak};

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use lyrel_wire::{
    frame,
    terminal::{DrainingConnection, Terminal},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::Sha256;
use uuid::Uuid;

pub use frame::{PRIVATE, PUBLIC};

pub const ENDPOINT: &str = "terminal-runtime-v1.json";
pub const PUSH_ENDPOINT: &str = "terminal-runtime-v2.json";
pub const DRAINING_ENDPOINT: &str = "terminal-runtime-draining-v1.json";
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub address: SocketAddr,
    pub key: [Uuid; 2],
}

/// A v1 advertisement with an optional, separately authenticated v2 address.
/// Older launchers can deserialize it as an ordinary Endpoint.
#[derive(Serialize, Deserialize)]
pub struct PublicEndpoints {
    #[serde(flatten)]
    pub legacy: Endpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<Endpoint>,
}

/// A v1 endpoint for adjacent rollback and a separately authenticated v2 endpoint.
#[derive(Serialize, Deserialize)]
pub struct HolderEndpoints {
    #[serde(flatten)]
    pub legacy: Endpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_v2: Option<Endpoint>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DrainingEndpoint {
    pub endpoint: Endpoint,
    pub terminals: Vec<Terminal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<DrainingConnection>,
}

impl Endpoint {
    pub fn new(address: SocketAddr) -> Self {
        Self {
            address,
            key: [Uuid::new_v4(), Uuid::new_v4()],
        }
    }

    pub fn runtime(state: &Path) -> io::Result<Self> {
        serde_json::from_slice(&std::fs::read(state.join(ENDPOINT))?).map_err(io::Error::other)
    }

    pub fn push_runtime(state: &Path) -> io::Result<Self> {
        serde_json::from_slice(&std::fs::read(state.join(PUSH_ENDPOINT))?).map_err(io::Error::other)
    }

    pub fn connect_push(&self) -> io::Result<Mux> {
        match self.connect_push_version(lyrel_wire::push::VERSION) {
            Ok(mux) => Ok(mux),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionAborted
                ) =>
            {
                self.connect_push_version(lyrel_wire::push::VERSION_V3)
            }
            Err(error) => Err(error),
        }
    }

    pub fn connect_push_version(&self, version: u16) -> io::Result<Mux> {
        if !matches!(
            version,
            lyrel_wire::push::VERSION_V3 | lyrel_wire::push::VERSION
        ) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported push dialect version",
            ));
        }
        let wire = self.connect(version, PUBLIC)?;
        Ok(Mux::with_version(wire.stream, version))
    }

    pub fn accept_push(&self, mut stream: TcpStream) -> io::Result<Mux> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(12)))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_nodelay(true)?;
        let mut header = [0; frame::HEADER_LEN];
        stream.read_exact(&mut header)?;
        let version = u16::from_le_bytes(header[4..6].try_into().unwrap());
        if !matches!(
            version,
            lyrel_wire::push::VERSION_V3 | lyrel_wire::push::VERSION
        ) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported push dialect version",
            ));
        }
        let length = frame::decode_header(header, version, PUBLIC)?;
        let mut wire = Wire::new(stream, version, PUBLIC)?;
        wire.payload.resize(length, 0);
        wire.stream.read_exact(&mut wire.payload)?;
        let control: Uuid = frame::decode_payload(&wire.payload)?;
        self.finish_accept(&mut wire, control, version, PUBLIC)?;
        wire.stream.set_nonblocking(true)?;
        Ok(Mux::with_version(wire.stream, version))
    }

    pub fn accept_push_version(&self, stream: TcpStream, version: u16) -> io::Result<Mux> {
        let wire = self.accept(stream, version, PUBLIC)?;
        wire.stream.set_nonblocking(true)?;
        Ok(Mux::with_version(wire.stream, version))
    }

    pub fn connect(&self, version: u16, dialect: u8) -> io::Result<Wire> {
        if self.address.ip() != IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Next endpoint must be loopback",
            ));
        }
        let mut wire = Wire::new(
            TcpStream::connect_timeout(&self.address, TIMEOUT)?,
            version,
            dialect,
        )?;
        let control = Uuid::new_v4();
        wire.send(&control)?;
        let (peer, proof): (Uuid, [u8; 32]) = wire.recv()?;
        self.mac(control, peer, dialect, version, 0)
            .verify_slice(&proof)
            .map_err(auth_error)?;
        let proof: [u8; 32] = self
            .mac(control, peer, dialect, version, 1)
            .finalize()
            .into_bytes()
            .into();
        wire.send(&proof)?;
        wire.recv::<()>()?;
        Ok(wire)
    }

    pub fn accept(&self, stream: TcpStream, version: u16, dialect: u8) -> io::Result<Wire> {
        let mut wire = Wire::new(stream, version, dialect)?;
        let control: Uuid = wire.recv()?;
        self.finish_accept(&mut wire, control, version, dialect)?;
        Ok(wire)
    }

    fn finish_accept(
        &self,
        wire: &mut Wire,
        control: Uuid,
        version: u16,
        dialect: u8,
    ) -> io::Result<()> {
        let peer = Uuid::new_v4();
        let proof: [u8; 32] = self
            .mac(control, peer, dialect, version, 0)
            .finalize()
            .into_bytes()
            .into();
        wire.send(&(peer, proof))?;
        let proof: [u8; 32] = wire.recv()?;
        self.mac(control, peer, dialect, version, 1)
            .verify_slice(&proof)
            .map_err(auth_error)?;
        wire.send(&())?;
        Ok(())
    }

    fn mac(&self, client: Uuid, server: Uuid, dialect: u8, version: u16, side: u8) -> Hmac<Sha256> {
        let (first, last) = (self.key[0].as_bytes(), self.key[1].as_bytes());
        let mut key = [0; 32];
        key[..16].copy_from_slice(first);
        key[16..].copy_from_slice(last);
        let mut hmac = Hmac::<Sha256>::new_from_slice(&key).expect("fixed HMAC key size");
        hmac.update(b"lyrel-next-local-terminal\0");
        hmac.update(&[dialect, side]);
        hmac.update(&version.to_le_bytes());
        hmac.update(client.as_bytes());
        hmac.update(server.as_bytes());
        hmac
    }
}

fn auth_error(_: hmac::digest::MacError) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Next endpoint authentication failed",
    )
}

pub struct Wire {
    stream: TcpStream,
    version: u16,
    dialect: u8,
    payload: Vec<u8>,
}

impl Wire {
    fn new(stream: TcpStream, version: u16, dialect: u8) -> io::Result<Self> {
        // Winsock accepts sockets with the listening socket's nonblocking mode.
        stream.set_nonblocking(false)?;
        let response_timeout = if dialect == PUBLIC {
            Duration::from_secs(12)
        } else {
            TIMEOUT
        };
        stream.set_read_timeout(Some(response_timeout))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            version,
            dialect,
            payload: Vec::new(),
        })
    }

    pub fn idle_read(&self) -> io::Result<()> {
        self.stream.set_read_timeout(None)
    }

    pub fn into_stream(self) -> TcpStream {
        self.stream
    }

    pub fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        frame::encode_payload(&mut self.payload, message)?;
        let header = frame::encode_header(self.payload.len(), self.version, self.dialect)?;
        self.stream.write_all(&header)?;
        self.stream.write_all(&self.payload)
    }

    pub fn recv<T: DeserializeOwned>(&mut self) -> io::Result<T> {
        let mut header = [0; frame::HEADER_LEN];
        self.stream.read_exact(&mut header)?;
        let length = frame::decode_header(header, self.version, self.dialect)?;
        self.payload.resize(length, 0);
        self.stream.read_exact(&mut self.payload)?;
        frame::decode_payload(&self.payload)
    }
}
