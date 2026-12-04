/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The sockets of the system, and waiting for one to be ready, which each system has its own way of.

use std::io;

use libipc_rust::wire::File;
use socket2::SockRef;
pub use socket2::Socket;
use tokio::io::{Interest, Ready};

use crate::curl_sys::curl_socket_t;

/// Makes two stream sockets that are connected to each other, and that do not block.
#[cfg(unix)]
pub fn pair() -> io::Result<(Socket, Socket)> {
    let (first, second) = std::os::unix::net::UnixStream::pair()?;
    first.set_nonblocking(true)?;
    second.set_nonblocking(true)?;
    Ok((
        Socket::from(std::os::fd::OwnedFd::from(first)),
        Socket::from(std::os::fd::OwnedFd::from(second)),
    ))
}

/// Makes two stream sockets that are connected to each other, and that do not block.
#[cfg(windows)]
pub fn pair() -> io::Result<(Socket, Socket)> {
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};

    // NB: The system has no call that makes a pair of sockets, so one socket connects to the other through a listener
    //     that only this machine can reach.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let first = TcpStream::connect(listener.local_addr()?)?;
    let first_address = first.local_addr()?;
    let second = loop {
        // NB: Anything on this machine may connect to the listener, so only the connection that was made here is kept.
        let (second, second_address) = listener.accept()?;
        if second_address == first_address {
            break second;
        }
    };
    // Like the sockets that are made here, the one that the listener hands out is not inherited by processes spawned
    // later.
    // SAFETY: This only changes a flag of a socket that is open.
    if unsafe { SetHandleInformation(second.as_raw_socket() as HANDLE, HANDLE_FLAG_INHERIT, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }

    first.set_nonblocking(true)?;
    second.set_nonblocking(true)?;
    Ok((Socket::from(first), Socket::from(second)))
}

/// Makes another socket for what a socket of libcurl is connected to, which stays open however long libcurl keeps its
/// own open.
///
/// # Safety
/// `socket` must be open.
#[cfg(unix)]
pub unsafe fn duplicate_raw(socket: curl_socket_t) -> io::Result<Socket> {
    // SAFETY: The caller gave a socket that is open.
    Ok(Socket::from(
        unsafe { std::os::fd::BorrowedFd::borrow_raw(socket) }.try_clone_to_owned()?,
    ))
}

/// Makes another socket for what a socket of libcurl is connected to, which stays open however long libcurl keeps its
/// own open.
///
/// # Safety
/// `socket` must be open.
#[cfg(windows)]
pub unsafe fn duplicate_raw(socket: curl_socket_t) -> io::Result<Socket> {
    use std::os::windows::io::{FromRawSocket, RawSocket};
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // NB: Winsock has a call of its own for copying a socket, which opens the process that the copy is for by its ID.
    //     A process in a sandbox may be kept from opening anything that way, itself included. A socket is a handle
    //     like any other, though, and Winsock takes up a handle to a socket that it has not seen before the first time
    //     it is used.
    let mut duplicate: HANDLE = std::ptr::null_mut();
    // SAFETY: The caller gave a socket that is open, and `duplicate` is a place to write a new handle to, which the
    //         socket that is returned owns.
    unsafe {
        if DuplicateHandle(
            GetCurrentProcess(),
            socket as HANDLE,
            GetCurrentProcess(),
            &raw mut duplicate,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Socket::from_raw_socket(duplicate as usize as RawSocket))
    }
}

/// Makes another socket for what a socket is connected to.
pub fn duplicate(socket: &Socket) -> io::Result<Socket> {
    #[cfg(unix)]
    return socket.try_clone();
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        // SAFETY: The socket is open, as something owns it.
        unsafe { duplicate_raw(socket.as_raw_socket() as curl_socket_t) }
    }
}

/// The socket as the disk cache takes one to send a response through.
pub fn borrow(socket: &Socket) -> libhttp_rust::disk_cache::BorrowedSocket<'_> {
    #[cfg(unix)]
    return std::os::fd::AsFd::as_fd(socket);
    #[cfg(windows)]
    std::os::windows::io::AsSocket::as_socket(socket)
}

/// The socket as it goes to another process.
pub fn into_file(socket: Socket) -> File {
    #[cfg(unix)]
    return File(std::os::fd::OwnedFd::from(socket));
    #[cfg(windows)]
    {
        use libipc_rust::transport_windows::{DescriptorKind, OwnedDescriptor};
        use std::os::windows::io::IntoRawSocket;
        // SAFETY: The socket hands over what it owns, which is a socket.
        File(unsafe { OwnedDescriptor::from_raw(socket.into_raw_socket() as i32, DescriptorKind::Socket) })
    }
}

/// The socket that another process sent.
pub fn from_file(file: File) -> Socket {
    #[cfg(unix)]
    return Socket::from(file.0);
    #[cfg(windows)]
    {
        use std::os::windows::io::{FromRawSocket, RawSocket};
        let (descriptor, _) = file.0.into_raw();
        // SAFETY: The descriptor handed over what it owns. Whatever is tried on something that is no socket fails.
        unsafe { Socket::from_raw_socket(descriptor as isize as usize as RawSocket) }
    }
}

/// Whether the socket is ready for any of what the interest is in right now.
pub fn is_ready(socket: &Socket, interest: Interest) -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;

        let mut events = 0;
        if interest.is_readable() {
            events |= libc::POLLIN;
        }
        if interest.is_writable() {
            events |= libc::POLLOUT;
        }
        let mut poll_fd = libc::pollfd {
            fd: socket.as_raw_fd(),
            events,
            revents: 0,
        };
        // SAFETY: This polls the one descriptor that `poll_fd` describes.
        unsafe { libc::poll(&raw mut poll_fd, 1, 0) > 0 }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, POLLWRNORM, SOCKET, WSAPOLLFD, WSAPoll};

        let mut events = 0;
        if interest.is_readable() {
            events |= POLLRDNORM;
        }
        if interest.is_writable() {
            events |= POLLWRNORM;
        }
        let mut poll_fd = WSAPOLLFD {
            fd: socket.as_raw_socket() as SOCKET,
            events,
            revents: 0,
        };
        // SAFETY: This polls the one socket that `poll_fd` describes.
        unsafe { WSAPoll(&raw mut poll_fd, 1, 0) > 0 }
    }
}

/// A socket that the runtime of the thread tells the readiness of. The socket must not block.
pub struct WatchedSocket {
    #[cfg(unix)]
    socket: tokio::io::unix::AsyncFd<Socket>,
    // NB: This is how the runtime watches any socket on Windows, whatever the socket is connected through. Nothing is
    //     read or written through the stream itself.
    #[cfg(windows)]
    socket: tokio::net::TcpStream,
}

impl WatchedSocket {
    /// Starts watching a socket, which must happen inside the runtime.
    pub fn new(socket: Socket, interest: Interest) -> io::Result<Self> {
        #[cfg(unix)]
        // SAFETY: This owns the socket that it registers, and so keeps it open for as long as it is registered.
        return Ok(Self {
            socket: unsafe { tokio::io::unix::AsyncFd::register_with_interest(socket, interest) }?,
        });
        #[cfg(windows)]
        {
            // NB: The runtime watches a socket for everything on Windows.
            let _ = interest;
            Ok(Self {
                socket: tokio::net::TcpStream::from_std(std::net::TcpStream::from(socket))?,
            })
        }
    }

    pub fn socket(&self) -> SockRef<'_> {
        #[cfg(unix)]
        return SockRef::from(self.socket.get_ref());
        #[cfg(windows)]
        SockRef::from(&self.socket)
    }

    /// Waits until the socket is ready for any of what the interest is in. The runtime goes on saying that the socket
    /// is ready for that until the readiness is cleared, which is for whoever finds that the socket would block to do.
    pub async fn ready(&self, interest: Interest) -> io::Result<Readiness<'_>> {
        #[cfg(unix)]
        {
            let guard = self.socket.ready(interest).await?;
            Ok(Readiness {
                ready: guard.ready(),
                guard,
            })
        }
        #[cfg(windows)]
        Ok(Readiness {
            ready: self.socket.ready(interest).await?,
            socket: &self.socket,
        })
    }

    /// Waits until the socket is ready for any of what the interest is in, as the system has it right now.
    pub async fn wait_until_ready(&self, interest: Interest) -> io::Result<()> {
        loop {
            let readiness = self.ready(interest).await?;
            // NB: The runtime goes on saying that a socket is ready until it is told otherwise, which whoever found the
            //     socket to block did not do.
            if is_ready(&self.socket(), interest) {
                return Ok(());
            }
            readiness.clear();
        }
    }
}

/// What a watched socket was found to be ready for.
pub struct Readiness<'a> {
    ready: Ready,
    #[cfg(unix)]
    guard: tokio::io::unix::AsyncFdReadyGuard<'a, Socket>,
    #[cfg(windows)]
    socket: &'a tokio::net::TcpStream,
}

impl Readiness<'_> {
    pub fn ready(&self) -> Ready {
        self.ready
    }

    /// Has the runtime wait for the socket to become ready for this again, as the socket would block now.
    pub fn clear(self) {
        #[cfg(unix)]
        {
            let mut guard = self.guard;
            guard.clear_ready();
        }
        #[cfg(windows)]
        {
            // NB: The runtime only watches a socket again once it has seen something that was tried on the socket
            //     come back as something that would block, so that is what it is shown.
            let would_block = || Err::<(), io::Error>(io::ErrorKind::WouldBlock.into());
            if self.ready.is_readable() || self.ready.is_read_closed() {
                let _ = self.socket.try_io(Interest::READABLE, would_block);
            }
            if self.ready.is_writable() || self.ready.is_write_closed() {
                let _ = self.socket.try_io(Interest::WRITABLE, would_block);
            }
        }
    }
}
