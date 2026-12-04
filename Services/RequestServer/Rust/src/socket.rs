/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Platform-specific socket helpers, and waiting for a socket to become ready.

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

    // NB: Windows has no call that makes a pair of connected sockets, so one connects to the other through a listener
    //     on the loopback interface.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let first = TcpStream::connect(listener.local_addr()?)?;
    let first_address = first.local_addr()?;
    let second = loop {
        // NB: Anything on this machine may connect to the listener, so only the connection made above is accepted.
        let (second, second_address) = listener.accept()?;
        if second_address == first_address {
            break second;
        }
    };
    // Make the accepted socket non-inheritable, like the ones created above.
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

    // NB: WSADuplicateSocket opens the target process by ID, which a sandboxed process may not be allowed to do, even
    //     for itself. A socket is an ordinary handle, though, and Winsock accepts a duplicated handle the first time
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

/// Borrows the socket in the form that the disk cache writes a response to.
pub fn borrow(socket: &Socket) -> libhttp_rust::disk_cache::BorrowedSocket<'_> {
    #[cfg(unix)]
    return std::os::fd::AsFd::as_fd(socket);
    #[cfg(windows)]
    std::os::windows::io::AsSocket::as_socket(socket)
}

/// Converts the socket into a file that can be sent to another process.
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

/// Converts a file that another process sent back into a socket.
pub fn from_file(file: File) -> Socket {
    #[cfg(unix)]
    return Socket::from(file.0);
    #[cfg(windows)]
    {
        use std::os::windows::io::{FromRawSocket, RawSocket};
        let (descriptor, _) = file.0.into_raw();
        // SAFETY: The descriptor gave up ownership. If it is not a socket, every operation on it simply fails.
        unsafe { Socket::from_raw_socket(descriptor as isize as usize as RawSocket) }
    }
}

/// Asks the system whether the socket is ready for any of `interest` right now.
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

/// A non-blocking socket whose readiness the thread's runtime reports.
pub struct WatchedSocket {
    #[cfg(unix)]
    socket: tokio::io::unix::AsyncFd<Socket>,
    // NB: This is the runtime's only way to watch a socket on Windows, whatever kind of socket it is. Nothing is read
    //     or written through the stream itself.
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
            // NB: On Windows the runtime always watches a socket for everything.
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

    /// Waits until the runtime considers the socket ready for any of `interest`. It keeps considering it ready until
    /// the returned readiness is cleared, which the caller must do once it finds that the socket would block.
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

    /// Waits until the system reports the socket as ready for any of `interest`.
    pub async fn wait_until_ready(&self, interest: Interest) -> io::Result<()> {
        loop {
            let readiness = self.ready(interest).await?;
            // NB: The runtime's readiness is stale if whoever last found the socket to block did not clear it.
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

    /// Tells the runtime that the socket would block now, so that it waits for the next readiness event.
    pub fn clear(self) {
        #[cfg(unix)]
        {
            let mut guard = self.guard;
            guard.clear_ready();
        }
        #[cfg(windows)]
        {
            // NB: The runtime only clears readiness when it sees an operation on the socket fail with WouldBlock, so
            //     one is faked for it.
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
