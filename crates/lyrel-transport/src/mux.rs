use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lyrel_wire::{frame, push};
use serde::Serialize;

pub const CONNECTION_QUEUE_LIMIT: usize = 2 * (frame::HEADER_LEN + frame::MAX_FRAME);

#[derive(Default)]
pub struct QueuePeak {
    current: AtomicUsize,
    peak: AtomicUsize,
}

impl QueuePeak {
    pub fn peak(&self) -> usize {
        self.peak.load(Ordering::Acquire)
    }
}

struct QueueSample {
    runtime: Arc<QueuePeak>,
    current: usize,
    peak: usize,
}

impl QueueSample {
    fn record(&mut self, current: usize) {
        if current > self.current {
            let added = current - self.current;
            let total = self.runtime.current.fetch_add(added, Ordering::AcqRel) + added;
            self.runtime.peak.fetch_max(total, Ordering::AcqRel);
        } else if current < self.current {
            self.runtime
                .current
                .fetch_sub(self.current - current, Ordering::AcqRel);
        }
        self.current = current;
        self.peak = self.peak.max(current);
    }
}

impl Drop for QueueSample {
    fn drop(&mut self) {
        self.record(0);
    }
}
/// One authenticated v2/v3 byte stream. Partial reads and writes stay owned by
/// this connection. The writer holds at most one frame, including its envelope.
pub struct Mux {
    stream: TcpStream,
    version: u16,
    header: [u8; frame::HEADER_LEN],
    header_read: usize,
    input: Vec<u8>,
    input_read: usize,
    output: Vec<u8>,
    output_written: usize,
    input_queued: usize,
    sample: Option<QueueSample>,
}

impl Mux {
    pub(crate) fn with_version(stream: TcpStream, version: u16) -> Self {
        Self {
            stream,
            version,
            header: [0; frame::HEADER_LEN],
            header_read: 0,
            input: Vec::new(),
            input_read: 0,
            output: Vec::new(),
            output_written: 0,
            input_queued: 0,
            sample: None,
        }
    }

    pub fn version(&self) -> u16 {
        self.version
    }

    fn channel_limit(&self, channel: u32, for_send: bool) -> io::Result<usize> {
        let kind = if for_send {
            io::ErrorKind::InvalidInput
        } else {
            io::ErrorKind::InvalidData
        };
        match channel {
            push::BULK => Ok(push::FRAGMENT_BYTES),
            push::SURFACE if self.version >= push::VERSION_V3 => Ok(push::SURFACE_MAX_BYTES),
            push::SURFACE => Err(io::Error::new(
                kind,
                "surface channel requires push dialect v3",
            )),
            push::WORKSPACE_EVENTS if self.version >= push::VERSION => Ok(frame::MAX_FRAME),
            push::WORKSPACE_EVENTS => Err(io::Error::new(
                kind,
                "workspace events channel requires push dialect v4",
            )),
            push::CONTROL | push::DISPLAY | push::EVENTS => Ok(frame::MAX_FRAME),
            _ => Err(io::Error::new(kind, "unknown push channel")),
        }
    }

    pub fn track_queues(&mut self, runtime: Arc<QueuePeak>) {
        self.sample = Some(QueueSample {
            runtime,
            current: 0,
            peak: 0,
        });
    }

    pub fn queue_peak(&self) -> usize {
        self.sample.as_ref().map_or(0, |sample| sample.peak)
    }

    fn sample_queues(&mut self) {
        if let Some(sample) = &mut self.sample {
            sample.record(self.input_queued + self.output.len() - self.output_written);
        }
    }

    pub fn socket_addresses(&self) -> io::Result<(std::net::SocketAddr, std::net::SocketAddr)> {
        Ok((self.stream.local_addr()?, self.stream.peer_addr()?))
    }

    pub fn read_timeout(&self, timeout: Duration) -> io::Result<()> {
        self.stream.set_read_timeout(Some(timeout))
    }

    pub fn receive(&mut self) -> io::Result<Option<(u32, &[u8])>> {
        if self.header_read < self.header.len() {
            self.input_queued = self.header_read;
            self.sample_queues();
            if !read_part(&mut self.stream, &mut self.header, &mut self.header_read)? {
                self.input_queued = self.header_read;
                self.sample_queues();
                return Ok(None);
            }
            let mut envelope = self.header;
            envelope[6..10].fill(0);
            let size = frame::decode_header(envelope, self.version, frame::PUBLIC)?;
            let channel = u32::from_le_bytes(self.header[6..10].try_into().unwrap());
            let limit = self.channel_limit(channel, false)?;
            if size > limit {
                let message = match channel {
                    push::BULK => "oversize bulk fragment",
                    push::SURFACE => "oversize surface frame",
                    _ => "oversize Next frame",
                };
                return Err(io::Error::new(io::ErrorKind::InvalidData, message));
            }
            self.input.resize(size, 0);
        }
        if !read_part(&mut self.stream, &mut self.input, &mut self.input_read)? {
            self.input_queued = frame::HEADER_LEN + self.input_read;
            self.sample_queues();
            return Ok(None);
        }
        self.input_queued = frame::HEADER_LEN + self.input_read;
        self.sample_queues();
        let channel = u32::from_le_bytes(self.header[6..10].try_into().unwrap());
        self.header_read = 0;
        self.input_read = 0;
        Ok(Some((channel, &self.input)))
    }

    pub fn send(&mut self, channel: u32, message: &impl Serialize) -> io::Result<()> {
        self.queue(channel, message)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if self.flush()? {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "v2 terminal write timed out",
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn queue(&mut self, channel: u32, message: &impl Serialize) -> io::Result<()> {
        let limit = self.channel_limit(channel, true)?;
        self.start_frame()?;
        if let Err(error) = serde_json::to_writer(
            LimitedWriter {
                output: &mut self.output,
                remaining: limit,
            },
            message,
        ) {
            self.output.clear();
            if error.is_io() {
                let io_err: io::Error = error.into();
                return Err(io_err);
            }
            return Err(io::Error::other(error));
        }
        self.finish_frame(channel)
    }

    pub fn queue_bytes(&mut self, channel: u32, payload: &[u8]) -> io::Result<()> {
        let limit = self.channel_limit(channel, true)?;
        if payload.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "oversize Next frame",
            ));
        }
        self.start_frame()?;
        self.output.extend_from_slice(payload);
        self.finish_frame(channel)
    }

    fn start_frame(&mut self) -> io::Result<()> {
        if !self.output.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "previous v2 frame is incomplete",
            ));
        }
        self.output.resize(frame::HEADER_LEN, 0);
        Ok(())
    }

    fn finish_frame(&mut self, channel: u32) -> io::Result<()> {
        let mut header = frame::encode_header(
            self.output.len() - frame::HEADER_LEN,
            self.version,
            frame::PUBLIC,
        )?;
        header[6..10].copy_from_slice(&channel.to_le_bytes());
        self.output[..frame::HEADER_LEN].copy_from_slice(&header);
        self.sample_queues();
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<bool> {
        while self.output_written < self.output.len() {
            match self.stream.write(&self.output[self.output_written..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => {
                    self.output_written += written;
                    self.sample_queues();
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        self.output.clear();
        self.output_written = 0;
        Ok(true)
    }
}

fn read_part(stream: &mut TcpStream, data: &mut [u8], offset: &mut usize) -> io::Result<bool> {
    while *offset < data.len() {
        match stream.read(&mut data[*offset..]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => *offset += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

struct LimitedWriter<'a> {
    output: &'a mut Vec<u8>,
    remaining: usize,
}

impl Write for LimitedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "oversize Next frame",
            ));
        }
        self.output.extend_from_slice(bytes);
        self.remaining -= bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
