//! Anonymous, pagefile-backed sections for the authenticated loopback transport.
use std::io;
use std::net::SocketAddr;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;

use windows_sys::Win32::Foundation::{
    DuplicateHandle, ERROR_INSUFFICIENT_BUFFER, INVALID_HANDLE_VALUE, NO_ERROR, WAIT_TIMEOUT,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP_STATE_ESTAB, TCP_TABLE_OWNER_PID_CONNECTIONS,
};
use windows_sys::Win32::Networking::WinSock::AF_INET;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

pub fn section(prefix: &[u8], data: &[u8]) -> io::Result<OwnedHandle> {
    let len = prefix.len() + data.len();
    let size = u32::try_from(len)
        .ok()
        .filter(|&n| n != 0)
        .ok_or(io::ErrorKind::InvalidInput)?;
    // SAFETY: null name and attributes request a private, non-inheritable section.
    let raw = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            ptr::null(),
            PAGE_READWRITE,
            0,
            size,
            ptr::null(),
        )
    };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call created a fresh local handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let view = View::map(raw, len, FILE_MAP_WRITE)?;
    // SAFETY: this new private view has len writable bytes and does not alias either input.
    unsafe {
        let destination = view.address.Value.cast::<u8>();
        ptr::copy_nonoverlapping(prefix.as_ptr(), destination, prefix.len());
        ptr::copy_nonoverlapping(data.as_ptr(), destination.add(prefix.len()), data.len());
    }
    Ok(handle)
}

pub struct View {
    address: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

impl View {
    pub fn read(raw: RawHandle, len: usize) -> io::Result<Self> {
        Self::map(raw, len, FILE_MAP_READ)
    }

    fn map(raw: RawHandle, len: usize, access: u32) -> io::Result<Self> {
        if len == 0 || len > isize::MAX as usize {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: the API validates the handle and extent before opening a view.
        let address = unsafe { MapViewOfFile(raw, access, 0, 0, len) };
        if address.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { address, len })
    }

    pub fn matches_prefix(&self, prefix: &[u8]) -> bool {
        prefix.len() <= self.len
            && prefix.iter().enumerate().all(|(index, &byte)| {
                // SAFETY: this is an in-bounds read of external shared memory. The peer may
                // still write its challenge, so do not borrow its bytes as a slice.
                unsafe { self.address.Value.cast::<u8>().add(index).read_volatile() == byte }
            })
    }

    /// # Safety
    /// The peer must have finished writing and must keep the bytes immutable for
    /// this borrow. The Windows read-only view does not enforce that on its own.
    pub unsafe fn immutable_bytes(&self) -> &[u8] {
        // SAFETY: the caller guarantees immutability and the view owns the extent.
        unsafe { std::slice::from_raw_parts(self.address.Value.cast(), self.len) }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: this object owns the view returned by MapViewOfFile.
        unsafe { UnmapViewOfFile(self.address) };
    }
}

pub fn peer_process(pid: u32, client: SocketAddr, server: SocketAddr) -> Option<OwnedHandle> {
    // SAFETY: OpenProcess returns a new process handle on success.
    let raw = unsafe { OpenProcess(PROCESS_DUP_HANDLE | PROCESS_SYNCHRONIZE, 0, pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: the successful call returned a fresh local handle.
    let peer = unsafe { OwnedHandle::from_raw_handle(raw) };
    (owns_connection(pid, client, server) && alive(&peer)).then_some(peer)
}

pub fn alive(peer: &OwnedHandle) -> bool {
    // SAFETY: peer is a live process handle opened with SYNCHRONIZE.
    unsafe { WaitForSingleObject(peer.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

fn owns_connection(pid: u32, client: SocketAddr, server: SocketAddr) -> bool {
    let (SocketAddr::V4(client), SocketAddr::V4(server)) = (client, server) else {
        return false;
    };
    if !client.ip().is_loopback() || !server.ip().is_loopback() {
        return false;
    }
    let mut table = vec![0_u32; 2048];
    for _ in 0..2 {
        let mut size = (table.len() * size_of::<u32>()) as u32;
        // SAFETY: this aligned buffer is writable for exactly size bytes.
        let result = unsafe {
            GetExtendedTcpTable(
                table.as_mut_ptr().cast(),
                &mut size,
                0,
                u32::from(AF_INET),
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            table.resize((size as usize).div_ceil(size_of::<u32>()), 0);
            continue;
        }
        if result != NO_ERROR {
            return false;
        }
        // MIB_TCPTABLE_OWNER_PID contains its row count followed by six DWORDs per row.
        return table[1..]
            .as_chunks::<6>()
            .0
            .iter()
            .take(table[0] as usize)
            .any(|row| {
                row[0] == MIB_TCP_STATE_ESTAB as u32
                    && row[1].to_ne_bytes() == client.ip().octets()
                    && u16::from_be(row[2] as u16) == client.port()
                    && row[3].to_ne_bytes() == server.ip().octets()
                    && u16::from_be(row[4] as u16) == server.port()
                    && row[5] == pid
            });
    }
    false
}

pub fn read_peer_section(peer: &OwnedHandle, raw: RawHandle) -> io::Result<OwnedHandle> {
    // SAFETY: the pseudo handle refers to the current process for DuplicateHandle.
    let local = unsafe { GetCurrentProcess() };
    let raw = duplicate(peer.as_raw_handle(), raw, local)?;
    // SAFETY: the successful call returned a fresh handle in this process.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

pub fn send_read_only(peer: &OwnedHandle, section: &OwnedHandle) -> io::Result<RawHandle> {
    // SAFETY: the pseudo handle refers to the current process for DuplicateHandle.
    let local = unsafe { GetCurrentProcess() };
    duplicate(local, section.as_raw_handle(), peer.as_raw_handle())
}

fn duplicate(source: RawHandle, handle: RawHandle, target: RawHandle) -> io::Result<RawHandle> {
    let mut dup = ptr::null_mut();
    // SAFETY: Windows validates both process and source handles. The only
    // requested access is section read access, with inheritance disabled.
    if unsafe { DuplicateHandle(source, handle, target, &mut dup, FILE_MAP_READ, 0, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(dup)
}
