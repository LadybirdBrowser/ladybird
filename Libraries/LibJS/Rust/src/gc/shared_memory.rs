/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The descriptor of a shared memory object, as Core::AnonymousBuffer passes it as the native type of its Core::Handle:
//! a file descriptor, or on Windows a HANDLE.

#[cfg(unix)]
pub type OwnedSharedMemory = std::os::fd::OwnedFd;
#[cfg(unix)]
pub type BorrowedSharedMemory<'descriptor> = std::os::fd::BorrowedFd<'descriptor>;
#[cfg(unix)]
pub type RawDescriptor = std::os::fd::RawFd;
#[cfg(unix)]
pub const NO_DESCRIPTOR: RawDescriptor = -1;

#[cfg(windows)]
pub type OwnedSharedMemory = std::os::windows::io::OwnedHandle;
#[cfg(windows)]
pub type BorrowedSharedMemory<'descriptor> = std::os::windows::io::BorrowedHandle<'descriptor>;
#[cfg(windows)]
pub type RawDescriptor = std::os::windows::io::RawHandle;
#[cfg(windows)]
pub const NO_DESCRIPTOR: RawDescriptor = core::ptr::null_mut();

/// AsFd, or AsHandle on Windows.
pub trait AsSharedMemory {
    fn as_shared_memory(&self) -> BorrowedSharedMemory<'_>;
}

#[cfg(unix)]
impl<T: std::os::fd::AsFd> AsSharedMemory for T {
    fn as_shared_memory(&self) -> BorrowedSharedMemory<'_> {
        self.as_fd()
    }
}

#[cfg(windows)]
impl<T: std::os::windows::io::AsHandle> AsSharedMemory for T {
    fn as_shared_memory(&self) -> BorrowedSharedMemory<'_> {
        self.as_handle()
    }
}

pub fn raw_descriptor(shared_memory: BorrowedSharedMemory<'_>) -> RawDescriptor {
    #[cfg(unix)]
    {
        std::os::fd::AsRawFd::as_raw_fd(&shared_memory)
    }
    #[cfg(windows)]
    {
        std::os::windows::io::AsRawHandle::as_raw_handle(&shared_memory)
    }
}

pub fn into_raw_descriptor(shared_memory: OwnedSharedMemory) -> RawDescriptor {
    #[cfg(unix)]
    {
        std::os::fd::IntoRawFd::into_raw_fd(shared_memory)
    }
    #[cfg(windows)]
    {
        std::os::windows::io::IntoRawHandle::into_raw_handle(shared_memory)
    }
}

/// # Safety
///
/// `descriptor` must be open, and owned by nothing else.
pub unsafe fn owned_from_raw_descriptor(descriptor: RawDescriptor) -> OwnedSharedMemory {
    #[cfg(unix)]
    {
        // SAFETY: As the caller guarantees.
        unsafe { std::os::fd::FromRawFd::from_raw_fd(descriptor) }
    }
    #[cfg(windows)]
    {
        // SAFETY: As the caller guarantees.
        unsafe { std::os::windows::io::FromRawHandle::from_raw_handle(descriptor) }
    }
}

/// # Safety
///
/// `descriptor` must stay open for `'descriptor`.
pub unsafe fn borrowed_from_raw_descriptor<'descriptor>(
    descriptor: RawDescriptor,
) -> BorrowedSharedMemory<'descriptor> {
    // SAFETY: As the caller guarantees.
    unsafe { BorrowedSharedMemory::borrow_raw(descriptor) }
}
