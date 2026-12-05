//! Length-prefixed Next frames and authenticated loopback connections.
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::Sha256;
use uuid::Uuid;

pub const ENDPOINT: &str = "terminal-runtime-v1.json";
pub const DRAINING_ENDPOINT: &str = "terminal-runtime-draining-v1.json";
pub const MAX_FRAME: usize = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub address: SocketAddr,
    pub key: [Uuid; 2],
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DrainingEndpoint {
    pub endpoint: Endpoint,
    pub terminals: Vec<crate::terminal::Terminal>,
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
        Ok(wire)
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

pub const PUBLIC: u8 = 1;
pub const PRIVATE: u8 = 2;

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

    pub fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        self.payload.clear();
        serde_json::to_writer(&mut self.payload, message).map_err(io::Error::other)?;
        if self.payload.len() > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "oversize Next frame",
            ));
        }
        let mut header = [0; 11];
        header[..4].copy_from_slice(&(self.payload.len() as u32).to_le_bytes());
        header[4..6].copy_from_slice(&self.version.to_le_bytes());
        header[10] = self.dialect;
        self.stream.write_all(&header)?;
        self.stream.write_all(&self.payload)
    }

    pub fn recv<T: DeserializeOwned>(&mut self) -> io::Result<T> {
        let mut header = [0; 11];
        self.stream.read_exact(&mut header)?;
        let length = usize::try_from(u32::from_le_bytes(header[..4].try_into().unwrap())).unwrap();
        if length > MAX_FRAME
            || header[4..6] != self.version.to_le_bytes()
            || header[6..10] != [0; 4]
            || header[10] != self.dialect
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incompatible Next frame version, channel or interface",
            ));
        }
        self.payload.resize(length, 0);
        self.stream.read_exact(&mut self.payload)?;
        serde_json::from_slice(&self.payload).map_err(io::Error::other)
    }
}
