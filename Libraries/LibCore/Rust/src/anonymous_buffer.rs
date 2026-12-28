/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 * Copyright (c) 2024-2025, stasoid <stasoid@yahoo.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code)]

use std::collections::TryReserveError;
use std::io;
use std::ops::Deref;
use std::ptr::NonNull;

#[cfg(unix)]
pub type SharedMemoryHandle = std::os::fd::OwnedFd;
#[cfg(windows)]
pub type SharedMemoryHandle = std::os::windows::io::OwnedHandle;

// The handle as C++ names it.
#[cfg(unix)]
pub type RawSharedMemoryHandle = std::os::fd::RawFd;
#[cfg(windows)]
pub type RawSharedMemoryHandle = std::os::windows::io::RawHandle;

// Shared memory as its size and a handle to it, or nothing for a buffer that holds nothing. The size of a buffer that
// another process sent is that process's claim until the buffer is mapped.
#[derive(Debug)]
pub struct AnonymousBuffer {
    pub shared_memory: Option<(u64, SharedMemoryHandle)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct OutOfBounds;

// Shared memory or a file that is mapped here until this is dropped. Another process may write to it at any time, so it
// is only reached through pointers and copies, never through a slice.
pub struct SharedMemoryMapping {
    address: NonNull<u8>,
    size: usize,
}

// SAFETY: The mapping belongs to the process rather than to a thread, and this is its only owner.
unsafe impl Send for SharedMemoryMapping {}

pub struct WritableSharedMemoryMapping(SharedMemoryMapping);

#[derive(Clone, Copy)]
enum Access {
    ReadOnly,
    ReadWrite,
}

impl AnonymousBuffer {
    pub fn empty() -> Self {
        Self { shared_memory: None }
    }

    // As share(), for memory that C++ lends.
    // The handle must be open.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn share_lent(handle: RawSharedMemoryHandle, size: u64) -> Self {
        #[cfg(unix)]
        // SAFETY: The caller lends the handle.
        let handle = unsafe { std::os::fd::BorrowedFd::borrow_raw(handle) };
        #[cfg(windows)]
        // SAFETY: The caller lends the handle.
        let handle = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(handle) };
        Self {
            shared_memory: handle.try_clone_to_owned().ok().map(|handle| (size, handle)),
        }
    }

    // Another buffer over the same memory, or one that holds nothing if the memory can no longer be shared.
    pub fn share(&self) -> Self {
        duplicate_anonymous_buffer(self).unwrap_or_else(|_| Self::empty())
    }

    // The new memory holds zeros.
    pub fn create(size: usize) -> io::Result<Self> {
        Ok(Self {
            shared_memory: Some((size as u64, platform::create_shared_memory(size)?)),
        })
    }

    // Memory with a copy of the bytes, which C++ can map.
    pub fn create_with_bytes(bytes: &[u8]) -> io::Result<Self> {
        let buffer = Self::create(bytes.len())?;
        let copied = buffer.map_read_write()?.copy_from(0, bytes);
        copied.expect("the mapping has room for the bytes");
        Ok(buffer)
    }

    // Memory with these bytes that no process with a handle to it can change.
    pub fn create_immutable(bytes: &[u8]) -> io::Result<Self> {
        Ok(Self {
            shared_memory: Some((bytes.len() as u64, platform::create_immutable_shared_memory(bytes)?)),
        })
    }

    pub fn size(&self) -> u64 {
        self.shared_memory.as_ref().map_or(0, |(size, _)| *size)
    }

    // Refuses a buffer whose memory is smaller than the size it claims.
    pub fn map_read_only(&self) -> io::Result<SharedMemoryMapping> {
        self.map(Access::ReadOnly)
    }

    // Refuses a buffer whose memory is smaller than the size it claims.
    pub fn map_read_write(&self) -> io::Result<WritableSharedMemoryMapping> {
        self.map(Access::ReadWrite).map(WritableSharedMemoryMapping)
    }

    fn map(&self, access: Access) -> io::Result<SharedMemoryMapping> {
        let Some((size, shared_memory)) = &self.shared_memory else {
            return Ok(SharedMemoryMapping::of_nothing());
        };
        let size = usize::try_from(*size).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        // POSIX mmap rejects a zero length with EINVAL, so leave m_data null for zero-size buffers.
        if size == 0 {
            return Ok(SharedMemoryMapping::of_nothing());
        }
        Ok(SharedMemoryMapping {
            address: platform::map(shared_memory, size, access)?,
            size,
        })
    }
}

impl SharedMemoryMapping {
    // The whole of a file, which does not have to stay open. Touching a page that the file has since lost raises SIGBUS.
    pub fn of_file(file: &std::fs::File) -> io::Result<Self> {
        let size = platform::size_of_file(file)?;
        if size == 0 {
            return Ok(Self::of_nothing());
        }
        Ok(Self {
            address: platform::map_file(file, size)?,
            size,
        })
    }

    fn of_nothing() -> Self {
        Self {
            address: NonNull::dangling(),
            size: 0,
        }
    }

    // Valid for reads of len() bytes until this is dropped. The bytes may change at any time.
    pub fn as_ptr(&self) -> *const u8 {
        self.address.as_ptr()
    }

    pub fn len(&self) -> usize {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    fn range(&self, offset: usize, length: usize) -> Result<*mut u8, OutOfBounds> {
        if offset > self.size || length > self.size - offset {
            return Err(OutOfBounds);
        }
        // SAFETY: The offset is within the mapping, or one past its end.
        Ok(unsafe { self.address.as_ptr().add(offset) })
    }

    pub fn copy_to(&self, offset: usize, destination: &mut [u8]) -> Result<(), OutOfBounds> {
        let source = self.range(offset, destination.len())?;
        // SAFETY: The range is mapped for reading, and the destination is local memory that it cannot overlap.
        unsafe { std::ptr::copy_nonoverlapping(source, destination.as_mut_ptr(), destination.len()) };
        Ok(())
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut bytes = vec![0; self.size];
        self.copy_to(0, &mut bytes).expect("the whole mapping is in bounds");
        bytes
    }

    pub fn try_to_vec(&self) -> Result<Vec<u8>, TryReserveError> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(self.size)?;
        // SAFETY: The mapping is mapped for reading, and the vector has room for its bytes in local memory that it
        // cannot overlap.
        unsafe {
            std::ptr::copy_nonoverlapping(self.address.as_ptr(), bytes.as_mut_ptr(), self.size);
            bytes.set_len(self.size);
        }
        Ok(bytes)
    }
}

impl Drop for SharedMemoryMapping {
    fn drop(&mut self) {
        if self.size != 0 {
            // SAFETY: This owns the mapping, which nothing reaches afterwards.
            unsafe { platform::unmap(self.address, self.size) };
        }
    }
}

impl WritableSharedMemoryMapping {
    // Valid for reads and writes of len() bytes until this is dropped. The bytes may change at any time.
    pub fn as_mut_ptr(&self) -> *mut u8 {
        self.0.address.as_ptr()
    }

    pub fn copy_from(&self, offset: usize, source: &[u8]) -> Result<(), OutOfBounds> {
        let destination = self.0.range(offset, source.len())?;
        // SAFETY: The range is mapped for writing, and the source is local memory that it cannot overlap.
        unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), destination, source.len()) };
        Ok(())
    }
}

impl Deref for WritableSharedMemoryMapping {
    type Target = SharedMemoryMapping;

    fn deref(&self) -> &SharedMemoryMapping {
        &self.0
    }
}

// Hands the handle over to C++.
pub fn into_raw_shared_memory_handle(handle: SharedMemoryHandle) -> RawSharedMemoryHandle {
    #[cfg(unix)]
    return std::os::fd::IntoRawFd::into_raw_fd(handle);
    #[cfg(windows)]
    return std::os::windows::io::IntoRawHandle::into_raw_handle(handle);
}

pub fn duplicate_anonymous_buffer(buffer: &AnonymousBuffer) -> io::Result<AnonymousBuffer> {
    let Some((size, shared_memory)) = &buffer.shared_memory else {
        return Ok(AnonymousBuffer::empty());
    };
    Ok(AnonymousBuffer {
        shared_memory: Some((*size, shared_memory.try_clone()?)),
    })
}

// Populates the first byte_count bytes of the mapping.
pub fn populate_for_reading(mapping: &SharedMemoryMapping, byte_count: usize) {
    assert!(byte_count <= mapping.size);
    if byte_count == 0 {
        return;
    }
    // SAFETY: The range is within the mapping, which stays mapped for the call.
    unsafe { platform::populate_for_reading(mapping.address, byte_count) };
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
    use std::ptr::NonNull;

    use super::Access;

    pub fn create_shared_memory(size: usize) -> io::Result<OwnedFd> {
        let file = std::fs::File::from(crate::system::create_anonymous_file()?);
        file.set_len(size as u64)?;
        Ok(file.into())
    }

    // Written through the descriptor: the write seal fails with EBUSY while any process maps the memory writable, which
    // a helper forked by the main thread would do until it execs.
    #[cfg(target_os = "linux")]
    pub fn create_immutable_shared_memory(bytes: &[u8]) -> io::Result<OwnedFd> {
        use std::io::Write;

        let mut file = std::fs::File::from(crate::system::create_anonymous_file()?);
        file.write_all(bytes)?;
        let seals = libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL;
        // SAFETY: F_ADD_SEALS only changes the seals of the open file.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(file.into())
    }

    // Without file seals, hand out a descriptor that was opened read-only, so that a helper cannot map the data writable
    // and change it for every other process that uses it. Fill the object through a descriptor that nobody else sees.
    #[cfg(not(target_os = "linux"))]
    pub fn create_immutable_shared_memory(bytes: &[u8]) -> io::Result<OwnedFd> {
        use std::os::fd::FromRawFd;

        crate::system::with_new_shared_memory_object(|name, file| {
            let file = std::fs::File::from(file);
            file.set_len(bytes.len().max(1) as u64)?;
            let buffer = super::AnonymousBuffer {
                shared_memory: Some((bytes.len() as u64, file.into())),
            };
            buffer
                .map_read_write()?
                .copy_from(0, bytes)
                .expect("the mapping has room for the bytes");
            // SAFETY: shm_open() reads a NUL-terminated name and returns a new descriptor.
            let read_only_fd = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDONLY, 0) };
            if read_only_fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: The descriptor is new, and nothing else owns it.
            let read_only_fd = unsafe { OwnedFd::from_raw_fd(read_only_fd) };
            // SAFETY: fcntl() only changes the descriptor's flags.
            if unsafe { libc::fcntl(read_only_fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(read_only_fd)
        })
    }

    // fstat() rather than the standard library's metadata(), which tries statx() first, and the sandboxes of the helper
    // processes allow only the former.
    fn status_of(file: BorrowedFd) -> io::Result<libc::stat> {
        // SAFETY: A zeroed stat is a valid one for the call to overwrite.
        let mut status: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: The call writes the status of the open file to the local.
        if unsafe { libc::fstat(file.as_raw_fd(), &raw mut status) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status)
    }

    fn map_descriptor(
        file: BorrowedFd,
        size: usize,
        protection: libc::c_int,
        flags: libc::c_int,
    ) -> io::Result<NonNull<u8>> {
        // SAFETY: This maps an open file wherever the system chooses.
        let address = unsafe { libc::mmap(std::ptr::null_mut(), size, protection, flags, file.as_raw_fd(), 0) };
        if address == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(NonNull::new(address.cast()).expect("a successful mmap() is not null"))
    }

    pub fn size_of_file(file: &std::fs::File) -> io::Result<usize> {
        usize::try_from(status_of(file.as_fd())?.st_size).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub fn map_file(file: &std::fs::File, size: usize) -> io::Result<NonNull<u8>> {
        map_descriptor(file.as_fd(), size, libc::PROT_READ, libc::MAP_SHARED)
    }

    pub fn map(file: &OwnedFd, size: usize, access: Access) -> io::Result<NonNull<u8>> {
        #[cfg(not(target_os = "linux"))]
        let flags = libc::MAP_SHARED;
        // Sealed first, or the holder could shrink it after the check.
        #[cfg(target_os = "linux")]
        let flags = {
            // SAFETY: F_GET_SEALS only reads the seals of the open file.
            let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
            if seals < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: F_ADD_SEALS only changes the seals of the open file.
            if seals & libc::F_SEAL_SHRINK == 0
                && unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK) } < 0
            {
                return Err(io::Error::last_os_error());
            }
            // Older kernels refuse to share a mapping of a file that is sealed against writing, even a read-only one.
            // Nothing can change such a file, so a private mapping shows the same pages.
            if seals & libc::F_SEAL_WRITE != 0 && matches!(access, Access::ReadOnly) {
                libc::MAP_PRIVATE
            } else {
                libc::MAP_SHARED
            }
        };
        let status = status_of(file.as_fd())?;
        // Shared memory has no file type here, and a regular file could shrink after the size check.
        #[cfg(target_os = "macos")]
        if status.st_mode & libc::S_IFMT == libc::S_IFREG {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "shared memory backed by a regular file",
            ));
        }
        // Touching a page of the mapping past the end of the file raises SIGBUS.
        if u64::try_from(status.st_size).unwrap_or(0) < size as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "shared memory smaller than its claimed size",
            ));
        }
        let protection = match access {
            Access::ReadOnly => libc::PROT_READ,
            Access::ReadWrite => libc::PROT_READ | libc::PROT_WRITE,
        };
        map_descriptor(file.as_fd(), size, protection, flags)
    }

    // The caller owns a mapping of the size at the address, which nothing reaches afterwards.
    pub unsafe fn unmap(address: NonNull<u8>, size: usize) {
        // SAFETY: The caller upholds what munmap() requires.
        unsafe { libc::munmap(address.as_ptr().cast(), size) };
    }

    // The caller keeps the size mapped at the address for the call.
    pub unsafe fn populate_for_reading(address: NonNull<u8>, size: usize) {
        // Kernels before 5.14 refuse this advice.
        #[cfg(target_os = "linux")]
        let advice = libc::MADV_POPULATE_READ;
        #[cfg(not(target_os = "linux"))]
        let advice = libc::MADV_WILLNEED;
        // SAFETY: The range is mapped, and the advice changes nothing that can be read from it.
        let _ = unsafe { libc::madvise(address.as_ptr().cast(), size, advice) };
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::NonNull;

    use windows_sys::Win32::Foundation::{DuplicateHandle, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY,
        PAGE_READWRITE, PrefetchVirtualMemory, UnmapViewOfFile, WIN32_MEMORY_RANGE_ENTRY,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    use super::Access;

    pub fn create_shared_memory(size: usize) -> io::Result<OwnedHandle> {
        // SAFETY: The section gets no security attributes.
        unsafe { create_section(size, std::ptr::null()) }
    }

    // The attributes must be null or valid for the call.
    unsafe fn create_section(size: usize, attributes: *const SECURITY_ATTRIBUTES) -> io::Result<OwnedHandle> {
        // CreateFileMapping rejects a zero-size mapping backed by INVALID_HANDLE_VALUE, so allocate at least one byte
        // and track the logical size separately.
        let section_size = size.max(1) as u64;
        // SAFETY: This makes an unnamed section in the paging file, and the caller vouches for the attributes.
        let section = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                attributes,
                PAGE_READWRITE,
                (section_size >> 32) as u32,
                section_size as u32,
                std::ptr::null(),
            )
        };
        if section.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The handle is new, and nothing else owns it.
        Ok(unsafe { OwnedHandle::from_raw_handle(section) })
    }

    pub fn create_immutable_shared_memory(bytes: &[u8]) -> io::Result<OwnedHandle> {
        // A read-only handle only protects a section that has an access list. This one lets its owner read, and also
        // keeps the owner from changing the list.
        let access_list: Vec<u16> = "D:P(A;;GR;;;OW)\0".encode_utf16().collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: The string ends in a NUL, and the descriptor is freed below.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                access_list.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if converted == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        // SAFETY: The attributes and their descriptor are valid for the call.
        let section = unsafe { create_section(bytes.len(), &raw const attributes) };
        // SAFETY: The descriptor came from the conversion, and nothing uses it afterwards.
        unsafe { LocalFree(descriptor) };

        let buffer = super::AnonymousBuffer {
            shared_memory: Some((bytes.len() as u64, section?)),
        };
        buffer
            .map_read_write()?
            .copy_from(0, bytes)
            .expect("the mapping has room for the bytes");
        let (_, section) = buffer.shared_memory.expect("the buffer was made with memory");

        let mut read_only_section = std::ptr::null_mut();
        // SAFETY: This duplicates an open handle within the process.
        let duplicated = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                section.as_raw_handle(),
                GetCurrentProcess(),
                &raw mut read_only_section,
                FILE_MAP_READ,
                0,
                0,
            )
        };
        if duplicated == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The handle is new, and nothing else owns it.
        Ok(unsafe { OwnedHandle::from_raw_handle(read_only_section) })
    }

    pub fn size_of_file(file: &std::fs::File) -> io::Result<usize> {
        usize::try_from(file.metadata()?.len()).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub fn map_file(file: &std::fs::File, size: usize) -> io::Result<NonNull<u8>> {
        // SAFETY: This makes an unnamed section of an open file, as large as the file.
        let section = unsafe {
            CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };
        if section.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The handle is new, and nothing else owns it. The view keeps the section when the handle is closed.
        let section = unsafe { OwnedHandle::from_raw_handle(section) };
        map(&section, size, Access::ReadOnly)
    }

    pub fn map(section: &OwnedHandle, size: usize, access: Access) -> io::Result<NonNull<u8>> {
        let desired_access = match access {
            Access::ReadOnly => FILE_MAP_READ,
            Access::ReadWrite => FILE_MAP_READ | FILE_MAP_WRITE,
        };
        // MapViewOfFile refuses a view that extends past the section, so the mapping AnonymousBufferImpl::create made
        // already proved the section covers the size.
        // SAFETY: This maps an open section wherever the system chooses.
        let view = unsafe { MapViewOfFile(section.as_raw_handle(), desired_access, 0, 0, size) };
        NonNull::new(view.Value.cast()).ok_or_else(io::Error::last_os_error)
    }

    // The caller owns a mapping of the size at the address, which nothing reaches afterwards.
    pub unsafe fn unmap(address: NonNull<u8>, _size: usize) {
        let view = MEMORY_MAPPED_VIEW_ADDRESS {
            Value: address.as_ptr().cast(),
        };
        // SAFETY: The caller upholds what UnmapViewOfFile() requires.
        unsafe { UnmapViewOfFile(view) };
    }

    // The caller keeps the size mapped at the address for the call.
    pub unsafe fn populate_for_reading(address: NonNull<u8>, size: usize) {
        let range = WIN32_MEMORY_RANGE_ENTRY {
            VirtualAddress: address.as_ptr().cast(),
            NumberOfBytes: size,
        };
        // SAFETY: The range is mapped, and prefetching changes nothing that can be read from it.
        let _ = unsafe { PrefetchVirtualMemory(GetCurrentProcess(), 1, &raw const range, 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_to_a_buffer_is_read_through_a_duplicate_of_it() {
        let buffer = AnonymousBuffer::create(10_000).unwrap();
        let writable = buffer.map_read_write().unwrap();
        assert_eq!(writable.to_vec(), vec![0; 10_000]);
        writable.copy_from(9_995, b"hello").unwrap();

        let duplicate = duplicate_anonymous_buffer(&buffer).unwrap();
        drop(buffer);
        assert_eq!(duplicate.size(), 10_000);
        let readable = duplicate.map_read_only().unwrap();
        assert_eq!(readable.len(), 10_000);
        let mut bytes = [0; 5];
        readable.copy_to(9_995, &mut bytes).unwrap();
        assert_eq!(&bytes, b"hello");

        writable.copy_from(0, b"!").unwrap();
        // SAFETY: The mapping has a first byte, which nothing writes during the read.
        assert_eq!(unsafe { readable.as_ptr().read() }, b'!');
    }

    #[test]
    fn a_file_stays_mapped_after_it_is_closed() {
        let path = std::env::temp_dir().join(format!("ladybird-mapped-file-{}", std::process::id()));
        let map = |contents: &[u8]| {
            std::fs::write(&path, contents).unwrap();
            SharedMemoryMapping::of_file(&std::fs::File::open(&path).unwrap()).unwrap()
        };
        assert_eq!(map(b"hello").to_vec(), b"hello");
        assert!(map(b"").is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_immutable_buffer_is_not_mapped_for_writing() {
        // Every helper gets a descriptor of the font catalog. None of them may change the catalog that the others read.
        // On Linux the descriptor stays read-write and seals refuse writable mappings, elsewhere it is read-only.
        let buffer = AnonymousBuffer::create_immutable(b"hello").unwrap();
        let duplicate = duplicate_anonymous_buffer(&buffer).unwrap();
        assert_eq!(duplicate.map_read_only().unwrap().to_vec(), b"hello");
        assert!(duplicate.map_read_write().is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_an_immutable_buffer_is_mapped_private() {
        for (buffer, permissions) in [
            (AnonymousBuffer::create_immutable(b"hello").unwrap(), "r--p"),
            (AnonymousBuffer::create_with_bytes(b"hello").unwrap(), "r--s"),
        ] {
            let mapping = buffer.map_read_only().unwrap();
            let start = format!("{:x}-", mapping.as_ptr() as usize);
            let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
            let line = maps.lines().find(|line| line.starts_with(&start)).unwrap();
            assert_eq!(line.split(' ').nth(1), Some(permissions));
        }
    }

    #[test]
    fn copies_stay_within_the_mapping() {
        let buffer = AnonymousBuffer::create(8).unwrap();
        let mapping = buffer.map_read_write().unwrap();
        mapping.copy_from(8, &[]).unwrap();
        mapping.copy_to(0, &mut [0; 8]).unwrap();
        for (offset, length) in [(0, 9), (8, 1), (9, 0), (usize::MAX, 2)] {
            assert_eq!(mapping.copy_from(offset, &vec![0; length]), Err(OutOfBounds));
            assert_eq!(mapping.copy_to(offset, &mut vec![0; length]), Err(OutOfBounds));
        }
    }

    #[test]
    fn a_buffer_that_claims_more_memory_than_it_has_is_not_mapped() {
        let AnonymousBuffer {
            shared_memory: Some((size, shared_memory)),
        } = AnonymousBuffer::create(4096).unwrap()
        else {
            panic!("a created buffer has memory");
        };
        // The system rounds the memory up to whole pages, so the claim goes well past them.
        let lying = AnonymousBuffer {
            shared_memory: Some((size + (1 << 20), shared_memory)),
        };
        let error = lying.map_read_only().err().unwrap();
        #[cfg(unix)]
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        #[cfg(windows)]
        assert!(error.raw_os_error().is_some());
        assert!(lying.map_read_write().is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_buffer_backed_by_a_regular_file_is_not_mapped() {
        let path = std::env::temp_dir().join(format!("anonymous-buffer-regular-file-{}", std::process::id()));
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        file.set_len(4096).unwrap();
        let buffer = AnonymousBuffer {
            shared_memory: Some((4096, file.into())),
        };
        assert_eq!(
            buffer.map_read_only().err().unwrap().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(buffer.map_read_write().is_err());
    }

    #[test]
    fn a_mapping_is_copied_into_a_new_vector() {
        let buffer = AnonymousBuffer::create(10_000).unwrap();
        let writable = buffer.map_read_write().unwrap();
        writable.copy_from(9_995, b"hello").unwrap();
        let bytes = buffer.map_read_only().unwrap().try_to_vec().unwrap();
        assert_eq!(bytes.len(), 10_000);
        assert_eq!(&bytes[9_995..], b"hello");
        let empty = AnonymousBuffer::empty().map_read_only().unwrap();
        assert!(empty.try_to_vec().unwrap().is_empty());
    }

    #[test]
    fn a_buffer_that_holds_nothing_maps_to_nothing() {
        for buffer in [AnonymousBuffer::empty(), AnonymousBuffer::create(0).unwrap()] {
            assert_eq!(buffer.size(), 0);
            let mapping = buffer.map_read_write().unwrap();
            assert!(mapping.is_empty());
            assert_eq!(mapping.to_vec(), []);
            assert_eq!(mapping.copy_from(0, &[1]), Err(OutOfBounds));
        }
    }

    #[test]
    fn a_populated_mapping_reads_as_it_did() {
        let buffer = AnonymousBuffer::create(3 * 16384).unwrap();
        let writable_mapping = buffer.map_read_write().unwrap();
        // SAFETY: The offset is within the mapping.
        unsafe { writable_mapping.as_mut_ptr().add(2 * 16384).write(7) };

        let mapping = buffer.map_read_only().unwrap();
        populate_for_reading(&mapping, mapping.len());
        // SAFETY: The offsets are within the mapping.
        unsafe {
            assert_eq!(mapping.as_ptr().read(), 0);
            assert_eq!(mapping.as_ptr().add(2 * 16384).read(), 7);
        }

        populate_for_reading(&AnonymousBuffer::empty().map_read_only().unwrap(), 0);
    }
}
