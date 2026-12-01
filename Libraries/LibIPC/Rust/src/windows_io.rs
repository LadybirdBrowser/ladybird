/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(
    unsafe_code,
    reason = "the Windows transport waits on and moves bytes through native handles"
)]

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::io;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_CONNECTION_ABORTED, ERROR_IO_PENDING, ERROR_NETNAME_DELETED, ERROR_NO_DATA,
    ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, STATUS_PENDING, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Networking::WinSock::{
    FD_CLOSE, FD_READ, FD_WRITE, FIONBIO, FIONREAD, SOCKET, SOCKET_ERROR, WSAEnumNetworkEvents, WSAEventSelect,
    WSANETWORKEVENTS, ioctlsocket, recv, send,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{
    CancelIoEx, CreateIoCompletionPort, GetOverlappedResult, GetQueuedCompletionStatusEx, OVERLAPPED, OVERLAPPED_ENTRY,
    PostQueuedCompletionStatus,
};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::windows_descriptor::last_socket_error;

type NtStatus = i32;

#[repr(C)]
struct IoStatusBlock {
    status: usize,
    information: usize,
}

#[repr(C)]
#[derive(Default)]
struct FilePipeLocalInformation {
    named_pipe_type: u32,
    named_pipe_configuration: u32,
    maximum_instances: u32,
    current_instances: u32,
    inbound_quota: u32,
    read_data_available: u32,
    outbound_quota: u32,
    write_quota_available: u32,
    named_pipe_state: u32,
    named_pipe_end: u32,
}

const FILE_PIPE_LOCAL_INFORMATION_CLASS: u32 = 24;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtCreateWaitCompletionPacket(
        handle: *mut HANDLE,
        desired_access: u32,
        object_attributes: *const c_void,
    ) -> NtStatus;
    fn NtAssociateWaitCompletionPacket(
        packet: HANDLE,
        io_completion: HANDLE,
        target_object: HANDLE,
        key_context: *const c_void,
        apc_context: *const c_void,
        io_status: NtStatus,
        io_status_information: usize,
        already_signaled: *mut u8,
    ) -> NtStatus;
    fn NtCancelWaitCompletionPacket(packet: HANDLE, remove_signaled_packet: u8) -> NtStatus;
    fn NtQueryInformationFile(
        file: HANDLE,
        io_status_block: *mut IoStatusBlock,
        information: *mut c_void,
        length: u32,
        information_class: u32,
    ) -> NtStatus;
    fn RtlNtStatusToDosError(status: NtStatus) -> u32;
}

const GENERIC_READ_WRITE: u32 = GENERIC_READ | GENERIC_WRITE;

fn nt_result(status: NtStatus) -> io::Result<()> {
    if status >= 0 {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(
        unsafe { RtlNtStatusToDosError(status) } as i32
    ))
}

pub(crate) fn milliseconds(timeout: Option<Duration>) -> u32 {
    match timeout {
        None => u32::MAX,
        Some(timeout) => {
            let rounded_up = timeout.as_nanos().div_ceil(1_000_000);
            rounded_up.min(u128::from(u32::MAX - 1)) as u32
        }
    }
}

struct Handle(HANDLE);

impl Handle {
    fn new(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

pub(crate) struct Event(Handle);

impl Event {
    pub(crate) fn new_auto_reset() -> io::Result<Self> {
        Ok(Self(Handle::new(unsafe {
            CreateEventW(std::ptr::null(), 0, 0, std::ptr::null())
        })?))
    }

    pub(crate) fn new_manual_reset() -> io::Result<Self> {
        Ok(Self(Handle::new(unsafe {
            CreateEventW(std::ptr::null(), 1, 0, std::ptr::null())
        })?))
    }

    pub(crate) fn handle(&self) -> HANDLE {
        self.0.0
    }

    pub(crate) fn wait(&self, timeout: Option<Duration>) -> bool {
        unsafe { WaitForSingleObject(self.handle(), milliseconds(timeout)) == WAIT_OBJECT_0 }
    }
}

pub(crate) struct CompletionPort(Handle);

impl CompletionPort {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self(Handle::new(unsafe {
            CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1)
        })?))
    }

    pub(crate) fn post(&self, key: usize) -> io::Result<()> {
        if unsafe { PostQueuedCompletionStatus(self.0.0, 0, key, std::ptr::null()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn wait(&self, entries: &mut [OVERLAPPED_ENTRY], timeout: Option<Duration>) -> io::Result<usize> {
        let mut removed = 0;
        let succeeded = unsafe {
            GetQueuedCompletionStatusEx(
                self.0.0,
                entries.as_mut_ptr(),
                entries.len() as u32,
                &raw mut removed,
                milliseconds(timeout),
                0,
            )
        };
        if succeeded == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(WAIT_TIMEOUT as i32) {
                return Ok(0);
            }
            return Err(error);
        }
        Ok(removed as usize)
    }
}

pub(crate) struct WaitPacket(Handle);

impl WaitPacket {
    pub(crate) fn new() -> io::Result<Self> {
        let mut handle = std::ptr::null_mut();
        nt_result(unsafe { NtCreateWaitCompletionPacket(&raw mut handle, GENERIC_READ_WRITE, std::ptr::null()) })?;
        Ok(Self(Handle::new(handle)?))
    }

    pub(crate) fn associate(&self, port: &CompletionPort, event: &Event, key: usize, context: usize) -> io::Result<()> {
        nt_result(unsafe {
            NtAssociateWaitCompletionPacket(
                self.0.0,
                port.0.0,
                event.handle(),
                key as *const c_void,
                context as *const c_void,
                0,
                0,
                std::ptr::null_mut(),
            )
        })
    }

    pub(crate) fn cancel(&self) {
        let _ = unsafe { NtCancelWaitCompletionPacket(self.0.0, 1) };
    }
}

pub(crate) struct OverlappedSlot {
    overlapped: UnsafeCell<OVERLAPPED>,
    event: Event,
}

unsafe impl Send for OverlappedSlot {}
unsafe impl Sync for OverlappedSlot {}

impl OverlappedSlot {
    pub(crate) fn new(event: Event) -> Self {
        Self {
            overlapped: UnsafeCell::new(OVERLAPPED::default()),
            event,
        }
    }

    pub(crate) fn event(&self) -> &Event {
        &self.event
    }

    fn prepare(&self) -> *mut OVERLAPPED {
        let overlapped = self.overlapped.get();
        unsafe {
            overlapped.write(OVERLAPPED {
                hEvent: self.event.handle(),
                ..OVERLAPPED::default()
            });
        }
        overlapped
    }

    fn as_ptr(&self) -> *mut OVERLAPPED {
        self.overlapped.get()
    }

    pub(crate) fn is_complete(&self) -> bool {
        let status = unsafe { std::ptr::read_volatile(&raw const (*self.as_ptr()).Internal) };
        status != STATUS_PENDING as usize
    }
}

fn error_is_one_of(error: &io::Error, codes: &[u32]) -> bool {
    error.raw_os_error().is_some_and(|code| codes.contains(&(code as u32)))
}

pub(crate) fn is_end_of_stream(error: &io::Error) -> bool {
    error_is_one_of(error, &[ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, ERROR_NO_DATA])
        || matches!(
            error.kind(),
            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
        )
}

pub(crate) fn means_peer_hung_up(error: &io::Error) -> bool {
    is_end_of_stream(error) || error_is_one_of(error, &[ERROR_NETNAME_DELETED, ERROR_CONNECTION_ABORTED])
}

pub(crate) fn peek_available(handle: HANDLE) -> io::Result<u32> {
    let mut available = 0;
    if unsafe {
        PeekNamedPipe(
            handle,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &raw mut available,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(available)
}

pub(crate) fn write_quota_available(handle: HANDLE) -> io::Result<u32> {
    let mut status = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let mut information = FilePipeLocalInformation::default();
    nt_result(unsafe {
        NtQueryInformationFile(
            handle,
            &raw mut status,
            (&raw mut information).cast(),
            size_of::<FilePipeLocalInformation>() as u32,
            FILE_PIPE_LOCAL_INFORMATION_CLASS,
        )
    })?;
    Ok(information.write_quota_available)
}

pub(crate) fn start_zero_byte_read(handle: HANDLE, slot: &OverlappedSlot) -> io::Result<()> {
    let mut byte = 0u8;
    if unsafe { ReadFile(handle, &raw mut byte, 0, std::ptr::null_mut(), slot.prepare()) } != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
        return Ok(());
    }
    Err(error)
}

pub(crate) fn read_available(
    handle: HANDLE,
    buffer: &mut [u8],
    slot: &OverlappedSlot,
    timeout: Duration,
) -> io::Result<usize> {
    let length = buffer.len().min(u32::MAX as usize) as u32;
    let mut read = 0;
    if unsafe { ReadFile(handle, buffer.as_mut_ptr(), length, &raw mut read, slot.prepare()) } != 0 {
        return Ok(read as usize);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
        return Err(error);
    }
    if !slot.event().wait(Some(timeout)) && !slot.is_complete() {
        cancel_and_wait(handle, slot);
        return Err(io::ErrorKind::TimedOut.into());
    }
    finished_transfer(handle, slot)
}

pub(crate) enum ReadStart {
    Done(usize),
    Pending,
}

pub(crate) fn start_read(handle: HANDLE, buffer: &mut [u8], slot: &OverlappedSlot) -> io::Result<ReadStart> {
    let length = buffer.len().min(u32::MAX as usize) as u32;
    let mut read = 0;
    if unsafe { ReadFile(handle, buffer.as_mut_ptr(), length, &raw mut read, slot.prepare()) } != 0 {
        return Ok(ReadStart::Done(read as usize));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
        return Ok(ReadStart::Pending);
    }
    Err(error)
}

pub(crate) enum WriteStart {
    Done,
    Pending,
}

pub(crate) fn start_write(handle: HANDLE, bytes: &[u8], slot: &OverlappedSlot) -> io::Result<WriteStart> {
    let length = bytes.len().min(u32::MAX as usize) as u32;
    if unsafe { WriteFile(handle, bytes.as_ptr(), length, std::ptr::null_mut(), slot.prepare()) } != 0 {
        return Ok(WriteStart::Done);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
        return Ok(WriteStart::Pending);
    }
    Err(error)
}

pub(crate) fn finished_transfer(handle: HANDLE, slot: &OverlappedSlot) -> io::Result<usize> {
    let mut transferred = 0;
    if unsafe { GetOverlappedResult(handle, slot.as_ptr(), &raw mut transferred, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(transferred as usize)
}

pub(crate) fn wait_for_transfer(handle: HANDLE, slot: &OverlappedSlot) -> io::Result<usize> {
    let mut transferred = 0;
    if unsafe { GetOverlappedResult(handle, slot.as_ptr(), &raw mut transferred, 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(transferred as usize)
}

pub(crate) fn cancel_and_wait(handle: HANDLE, slot: &OverlappedSlot) {
    if slot.is_complete() {
        return;
    }
    unsafe { CancelIoEx(handle, slot.as_ptr()) };
    while !slot.is_complete() {
        slot.event().wait(Some(Duration::from_millis(100)));
    }
}

#[cfg(feature = "cpp_transport")]
pub(crate) fn drain_pipe(handle: HANDLE) {
    let Ok(slot) = Event::new_auto_reset().map(OverlappedSlot::new) else {
        return;
    };
    let mut buffer = [0u8; 64];
    while let Ok(available) = peek_available(handle) {
        if available == 0 {
            break;
        }
        let length = (available as usize).min(buffer.len());
        if read_available(handle, &mut buffer[..length], &slot, Duration::from_secs(1)).is_err() {
            break;
        }
    }
}

pub(crate) struct SocketEvents {
    pub(crate) readable: bool,
    pub(crate) writable: bool,
    pub(crate) closed: bool,
}

pub(crate) fn select_socket_events(socket: SOCKET, event: &Event) -> io::Result<()> {
    if unsafe { WSAEventSelect(socket, event.handle() as isize, (FD_READ | FD_WRITE | FD_CLOSE) as i32) }
        == SOCKET_ERROR
    {
        return Err(last_socket_error());
    }
    Ok(())
}

pub(crate) fn stop_selecting_socket_events(socket: SOCKET) {
    unsafe { WSAEventSelect(socket, 0, 0) };
}

pub(crate) fn take_socket_events(socket: SOCKET, event: &Event) -> io::Result<SocketEvents> {
    let mut events = WSANETWORKEVENTS::default();
    if unsafe { WSAEnumNetworkEvents(socket, event.handle() as isize, &raw mut events) } == SOCKET_ERROR {
        return Err(last_socket_error());
    }
    let happened = events.lNetworkEvents as u32;
    Ok(SocketEvents {
        readable: happened & FD_READ != 0,
        writable: happened & FD_WRITE != 0,
        closed: happened & FD_CLOSE != 0,
    })
}

pub(crate) fn set_socket_nonblocking(socket: SOCKET) -> io::Result<()> {
    let mut nonblocking = 1u32;
    if unsafe { ioctlsocket(socket, FIONBIO, &raw mut nonblocking) } == SOCKET_ERROR {
        return Err(last_socket_error());
    }
    Ok(())
}

pub(crate) fn socket_readable_byte_count(socket: SOCKET) -> usize {
    let mut count = 0u32;
    if unsafe { ioctlsocket(socket, FIONREAD, &raw mut count) } == SOCKET_ERROR {
        return 0;
    }
    count as usize
}

pub(crate) fn socket_receive(socket: SOCKET, buffer: &mut [u8]) -> io::Result<usize> {
    let length = buffer.len().min(i32::MAX as usize) as i32;
    let received = unsafe { recv(socket, buffer.as_mut_ptr(), length, 0) };
    if received == SOCKET_ERROR {
        return Err(last_socket_error());
    }
    Ok(received as usize)
}

pub(crate) fn socket_send(socket: SOCKET, bytes: &[u8]) -> io::Result<usize> {
    let length = bytes.len().min(i32::MAX as usize) as i32;
    let sent = unsafe { send(socket, bytes.as_ptr(), length, 0) };
    if sent == SOCKET_ERROR {
        return Err(last_socket_error());
    }
    Ok(sent as usize)
}

pub(crate) fn unpredictable_number() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(())
}

/// The pipes that the tests of this crate connect their transports with. Anywhere else, the broker of the process
/// makes every pipe, because a pipe has a name while it is made, and a process in a sandbox may not give anything one.
#[cfg(any(test, feature = "local_handle_broker"))]
mod local_pipe {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};

    use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};

    use super::{Event, GENERIC_READ_WRITE, Handle, OverlappedSlot, unpredictable_number, wait_for_transfer};

    struct LocalAllocation(*mut c_void);

    impl Drop for LocalAllocation {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }

    struct CurrentUserOnlySecurityAttributes {
        descriptor: LocalAllocation,
    }

    impl CurrentUserOnlySecurityAttributes {
        fn new() -> io::Result<Self> {
            let mut token = std::ptr::null_mut();
            if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let token = Handle::new(token)?;
            let mut size = 0;
            unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &raw mut size) };
            let mut user = vec![0u64; (size as usize).div_ceil(size_of::<u64>())];
            if unsafe { GetTokenInformation(token.0, TokenUser, user.as_mut_ptr().cast(), size, &raw mut size) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let user = user.as_ptr().cast::<TOKEN_USER>();
            let mut sid_string = std::ptr::null_mut();
            if unsafe { ConvertSidToStringSidW((*user).User.Sid, &raw mut sid_string) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let sid_string = LocalAllocation(sid_string.cast());
            let sid_length = (0..)
                .take_while(|&index| unsafe { *sid_string.0.cast::<u16>().add(index) } != 0)
                .count();
            let sid =
                String::from_utf16_lossy(unsafe { ak::slice_from_raw_parts(sid_string.0.cast::<u16>(), sid_length) });
            let descriptor_string = wide(&format!("D:P(A;;GA;;;{sid})"));
            let mut descriptor = std::ptr::null_mut();
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    descriptor_string.as_ptr(),
                    SDDL_REVISION_1,
                    &raw mut descriptor,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                descriptor: LocalAllocation(descriptor),
            })
        }

        fn attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.descriptor.0,
                bInheritHandle: 0,
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(crate) const PIPE_BUFFER_SIZE: u32 = 1024 * 1024;

    pub(crate) fn duplex_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
        let security = CurrentUserOnlySecurityAttributes::new()?;
        let attributes = security.attributes();
        let process_id = unsafe { GetCurrentProcessId() };
        let name = wide(&format!(
            "\\\\.\\pipe\\ladybird-{process_id}-{:016x}",
            unpredictable_number()
        ));

        let server = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                PIPE_BUFFER_SIZE,
                PIPE_BUFFER_SIZE,
                0,
                &raw const attributes,
            )
        };
        let server = Handle::new(server)?;
        let client = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ_WRITE,
                0,
                &raw const attributes,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        let client = Handle::new(client)?;

        let connection = OverlappedSlot::new(Event::new_manual_reset()?);
        if unsafe { ConnectNamedPipe(server.0, connection.prepare()) } == 0 {
            let error = io::Error::last_os_error();
            match error.raw_os_error().map(|code| code as u32) {
                Some(ERROR_PIPE_CONNECTED) => {}
                Some(ERROR_IO_PENDING) => {
                    wait_for_transfer(server.0, &connection)?;
                }
                _ => return Err(error),
            }
        }

        let mut client_process_id = 0;
        if unsafe { GetNamedPipeClientProcessId(server.0, &raw mut client_process_id) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if client_process_id != process_id {
            return Err(io::Error::other("another process connected to our pipe"));
        }

        let server = std::mem::ManuallyDrop::new(server);
        let client = std::mem::ManuallyDrop::new(client);
        Ok(unsafe {
            (
                OwnedHandle::from_raw_handle(server.0),
                OwnedHandle::from_raw_handle(client.0),
            )
        })
    }
}

#[cfg(any(test, feature = "local_handle_broker"))]
pub(crate) use local_pipe::duplex_pipe;
