/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pipes that a response travels through: its body to whoever reads it, and the outcome of an exported response
//! between two RequestServers. A pipe is a socket pair on Unix and an unnamed pipe on Windows.

use std::fs::File;
use std::io;

use libipc_rust::wire;
use tokio::io::Interest;

#[cfg(unix)]
use crate::socket::{self, Socket, WatchedSocket};

/// The buffer size of the pipe that carries a response body to its reader.
const BODY_PIPE_BUFFER_SIZE: usize = 512 * 1024;

/// Makes the pipe that a response body goes to its reader through, as its read end and its write end.
pub fn body() -> io::Result<(UnwatchedPipeEnd, UnwatchedPipeEnd)> {
    #[cfg(unix)]
    {
        let (reader, writer) = socket::pair()?;

        // Increase socket buffer sizes from the OS default to allow larger writes/reads per syscall, significantly
        // improving throughput for large response bodies.
        let _ = reader.set_recv_buffer_size(BODY_PIPE_BUFFER_SIZE);
        let _ = writer.set_send_buffer_size(BODY_PIPE_BUFFER_SIZE);

        Ok((UnwatchedPipeEnd(reader), UnwatchedPipeEnd(writer)))
    }
    #[cfg(windows)]
    {
        let (reader, writer) = unnamed_pipe::create(unnamed_pipe::Direction::OneWay, BODY_PIPE_BUFFER_SIZE)?;
        Ok((UnwatchedPipeEnd(reader), UnwatchedPipeEnd(writer)))
    }
}

/// Makes the pipe that carries the outcome of an exported response. Both ends can be read and written, so that the
/// exporter can watch its end for the importer closing the other.
pub fn status() -> io::Result<(UnwatchedPipeEnd, UnwatchedPipeEnd)> {
    #[cfg(unix)]
    {
        let (exporter, importer) = socket::pair()?;
        Ok((UnwatchedPipeEnd(exporter), UnwatchedPipeEnd(importer)))
    }
    #[cfg(windows)]
    {
        const STATUS_PIPE_BUFFER_SIZE: usize = 4 * 1024;

        let (importer, exporter) = unnamed_pipe::create(unnamed_pipe::Direction::Duplex, STATUS_PIPE_BUFFER_SIZE)?;
        Ok((UnwatchedPipeEnd(exporter), UnwatchedPipeEnd(importer)))
    }
}

/// An end of a pipe that the runtime does not watch, which can go to another process.
pub struct UnwatchedPipeEnd(#[cfg(unix)] Socket, #[cfg(windows)] std::os::windows::io::OwnedHandle);

impl UnwatchedPipeEnd {
    pub fn duplicate(&self) -> io::Result<Self> {
        #[cfg(unix)]
        return Ok(Self(socket::duplicate(&self.0)?));
        #[cfg(windows)]
        Ok(Self(self.0.try_clone()?))
    }

    /// Converts the end into a file that can be sent to another process.
    pub fn into_file(self) -> wire::File {
        #[cfg(unix)]
        return wire::File(std::os::fd::OwnedFd::from(self.0));
        #[cfg(windows)]
        wire::File(libipc_rust::transport_windows::OwnedDescriptor::from_overlapped_handle(
            self.0,
        ))
    }

    /// Converts a file that another process sent back into the end of a pipe.
    pub fn from_file(file: wire::File) -> Self {
        #[cfg(unix)]
        return Self(Socket::from(file.0));
        #[cfg(windows)]
        Self(File::from(file.0).into())
    }

    /// Starts watching the end, which must happen inside the runtime.
    pub fn watch(self, interest: Interest) -> io::Result<PipeEnd> {
        #[cfg(unix)]
        return Ok(PipeEnd {
            socket: WatchedSocket::new(self.0, interest)?,
        });
        #[cfg(windows)]
        {
            use std::os::windows::io::IntoRawHandle;
            use tokio::net::windows::named_pipe::NamedPipeClient;

            // NB: On Windows the runtime always watches a pipe for everything.
            let _ = interest;
            // SAFETY: The handle is to a pipe that was opened for overlapped I/O, and the runtime's pipe owns it from
            //         here on.
            let pipe = unsafe { NamedPipeClient::from_raw_handle(self.0.into_raw_handle()) }?;
            Ok(PipeEnd { pipe })
        }
    }
}

/// The result of a read from a pipe that does not block.
pub enum Received {
    Bytes(usize),
    WouldBlock,
    Closed,
}

/// An end of a pipe that the runtime watches, and that never blocks.
pub struct PipeEnd {
    #[cfg(unix)]
    socket: WatchedSocket,
    // NB: The runtime's pipe keeps at most one write in flight. It takes a write whenever none is, whether the reader
    //     has room for it or not, and refuses the next one until the reader has taken it. A write that is still in
    //     flight when the pipe is dropped is carried through, so that what was written still reaches the reader.
    #[cfg(windows)]
    pipe: tokio::net::windows::named_pipe::NamedPipeClient,
}

impl PipeEnd {
    pub fn read(&self, buffer: &mut [u8]) -> Received {
        #[cfg(unix)]
        let result = io::Read::read(&mut &*self.socket.socket(), buffer);
        #[cfg(windows)]
        let result = self.pipe.try_read(buffer);

        match result {
            Ok(0) => Received::Closed,
            Ok(byte_count) => Received::Bytes(byte_count),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Received::WouldBlock,
            Err(_) => Received::Closed,
        }
    }

    pub fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        #[cfg(unix)]
        return self.socket.socket().send(bytes);
        #[cfg(windows)]
        self.pipe.try_write(bytes)
    }

    /// Writes up to `length` bytes of a file, from `offset` on, and gives how many it wrote.
    pub fn transfer_file(&self, file: &File, offset: u64, length: u64) -> io::Result<u64> {
        #[cfg(unix)]
        return libhttp_rust::disk_cache::transfer_file_through_socket(
            file,
            std::os::fd::AsFd::as_fd(&*self.socket.socket()),
            offset,
            length,
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;

            let mut buffer = [0; 64 * 1024];
            let length = usize::try_from(length).map_or(buffer.len(), |length| length.min(buffer.len()));
            let byte_count = file.seek_read(&mut buffer[..length], offset)?;
            Ok(self.pipe.try_write(&buffer[..byte_count])? as u64)
        }
    }

    pub async fn wait_until_readable(&self) -> io::Result<()> {
        #[cfg(unix)]
        return self.socket.wait_until_ready(Interest::READABLE).await;
        #[cfg(windows)]
        self.pipe.readable().await
    }

    pub async fn wait_until_writable(&self) -> io::Result<()> {
        #[cfg(unix)]
        return self.socket.wait_until_ready(Interest::WRITABLE).await;
        #[cfg(windows)]
        self.pipe.writable().await
    }
}

#[cfg(windows)]
mod unnamed_pipe {
    use std::io;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::sync::OnceLock;

    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_CREATE, FILE_NON_DIRECTORY_FILE, FILE_PIPE_BYTE_STREAM_MODE, FILE_PIPE_BYTE_STREAM_TYPE,
        FILE_PIPE_QUEUE_OPERATION, NtOpenFile,
    };
    use windows_sys::Win32::Foundation::{
        GENERIC_READ, GENERIC_WRITE, HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtCreateNamedPipeFile(
            file_handle: *mut HANDLE,
            desired_access: u32,
            object_attributes: *const OBJECT_ATTRIBUTES,
            io_status_block: *mut IO_STATUS_BLOCK,
            share_access: u32,
            create_disposition: u32,
            create_options: u32,
            named_pipe_type: u32,
            read_mode: u32,
            completion_mode: u32,
            maximum_instances: u32,
            inbound_quota: u32,
            outbound_quota: u32,
            default_timeout: *const i64,
        ) -> NTSTATUS;
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Direction {
        OneWay,
        Duplex,
    }

    fn error_from_status(status: NTSTATUS) -> io::Error {
        // SAFETY: This only converts one number into another.
        io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)
    }

    fn attributes(name: &UNICODE_STRING, root: HANDLE) -> OBJECT_ATTRIBUTES {
        OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: root,
            ObjectName: name,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: std::ptr::null(),
            SecurityQualityOfService: std::ptr::null(),
        }
    }

    const NO_NAME: UNICODE_STRING = UNICODE_STRING {
        Length: 0,
        MaximumLength: 0,
        Buffer: std::ptr::null_mut(),
    };

    /// The directory of the named pipe file system, which a pipe without a name is made relative to. It stays open for
    /// as long as the process runs.
    fn named_pipe_root() -> io::Result<HANDLE> {
        static ROOT: OnceLock<Result<usize, NTSTATUS>> = OnceLock::new();

        let root = ROOT.get_or_init(|| {
            let mut path: Vec<u16> = r"\Device\NamedPipe\".encode_utf16().collect();
            let name = UNICODE_STRING {
                Length: (path.len() * size_of::<u16>()) as u16,
                MaximumLength: (path.len() * size_of::<u16>()) as u16,
                Buffer: path.as_mut_ptr(),
            };
            let attributes = attributes(&name, std::ptr::null_mut());
            let mut handle: HANDLE = std::ptr::null_mut();
            // SAFETY: Every pointer is to a local that outlives the call, and the name points into `path`.
            let status = unsafe {
                let mut io_status: IO_STATUS_BLOCK = std::mem::zeroed();
                NtOpenFile(
                    &raw mut handle,
                    GENERIC_READ | SYNCHRONIZE,
                    &raw const attributes,
                    &raw mut io_status,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    0,
                )
            };
            if status < 0 { Err(status) } else { Ok(handle as usize) }
        });
        root.map(|handle| handle as HANDLE).map_err(error_from_status)
    }

    /// Makes a pipe that has no name, as the end that reads it (or is the client of a duplex pipe) and the end that
    /// writes it (or is the server of a duplex pipe). Both ends are opened for overlapped I/O, and neither is
    /// inherited by child processes.
    pub fn create(direction: Direction, buffer_size: usize) -> io::Result<(OwnedHandle, OwnedHandle)> {
        // NB: A negative timeout is relative, and counts in units of 100 nanoseconds.
        const DEFAULT_TIMEOUT: i64 = -120 * 10_000_000;

        let root = named_pipe_root()?;
        let quota = u32::try_from(buffer_size).unwrap_or(u32::MAX);
        let is_duplex = direction == Direction::Duplex;

        let (server_access, server_share, client_access) = if is_duplex {
            (
                GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE,
            )
        } else {
            (
                GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ,
                GENERIC_READ | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
            )
        };

        let server_attributes = attributes(&NO_NAME, root);
        let mut server: HANDLE = std::ptr::null_mut();
        // SAFETY: Every pointer is to a local that outlives the call.
        let status = unsafe {
            let mut io_status: IO_STATUS_BLOCK = std::mem::zeroed();
            NtCreateNamedPipeFile(
                &raw mut server,
                server_access,
                &raw const server_attributes,
                &raw mut io_status,
                server_share,
                FILE_CREATE,
                0,
                FILE_PIPE_BYTE_STREAM_TYPE,
                FILE_PIPE_BYTE_STREAM_MODE,
                FILE_PIPE_QUEUE_OPERATION,
                1,
                if is_duplex { quota } else { 0 },
                quota,
                &DEFAULT_TIMEOUT,
            )
        };
        if status < 0 {
            return Err(error_from_status(status));
        }
        // SAFETY: The call made a handle, which nothing else owns.
        let server = unsafe { OwnedHandle::from_raw_handle(server) };

        // NB: Opening the server end itself, by no name relative to it, gives the client end of the same pipe.
        let client_attributes = attributes(&NO_NAME, std::os::windows::io::AsRawHandle::as_raw_handle(&server));
        let mut client: HANDLE = std::ptr::null_mut();
        // SAFETY: Every pointer is to a local that outlives the call.
        let status = unsafe {
            let mut io_status: IO_STATUS_BLOCK = std::mem::zeroed();
            NtOpenFile(
                &raw mut client,
                client_access,
                &raw const client_attributes,
                &raw mut io_status,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_NON_DIRECTORY_FILE,
            )
        };
        if status < 0 {
            return Err(error_from_status(status));
        }
        // SAFETY: The call made a handle, which nothing else owns.
        Ok((unsafe { OwnedHandle::from_raw_handle(client) }, server))
    }
}
