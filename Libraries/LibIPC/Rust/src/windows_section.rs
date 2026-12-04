/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code, reason = "a large payload goes through a mapped section")]

use std::io;

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE,
    UnmapViewOfFile,
};

use crate::windows_descriptor::{DescriptorKind, OwnedDescriptor, descriptor_of_handle, handle_of};

struct View(MEMORY_MAPPED_VIEW_ADDRESS);

impl View {
    fn map(section: &OwnedDescriptor, access: u32, size: usize) -> io::Result<Self> {
        let address = unsafe { MapViewOfFile(handle_of(section.as_raw()), access, 0, 0, size) };
        if address.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(address))
    }

    fn as_ptr(&self) -> *mut u8 {
        self.0.Value.cast()
    }
}

impl Drop for View {
    fn drop(&mut self) {
        unsafe { UnmapViewOfFile(self.0) };
    }
}

/// Makes shared memory that holds a copy of the bytes.
pub fn copy_payload_to_section(payload: &[u8]) -> io::Result<OwnedDescriptor> {
    let size = payload.len().max(1) as u64;
    let handle = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE,
            (size >> 32) as u32,
            size as u32,
            std::ptr::null(),
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let section = unsafe { OwnedDescriptor::from_raw(descriptor_of_handle(handle), DescriptorKind::Handle) };
    if !payload.is_empty() {
        let view = View::map(&section, FILE_MAP_WRITE, payload.len())?;
        unsafe { std::ptr::copy_nonoverlapping(payload.as_ptr(), view.as_ptr(), payload.len()) };
    }
    Ok(section)
}

/// Copies the first `size` bytes out of shared memory.
pub fn copy_payload_from_section(section: OwnedDescriptor, size: usize) -> io::Result<Vec<u8>> {
    let view = View::map(&section, FILE_MAP_READ, size)?;
    let mut payload = Vec::new();
    payload
        .try_reserve_exact(size)
        .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
    unsafe {
        std::ptr::copy_nonoverlapping(view.as_ptr(), payload.as_mut_ptr(), size);
        payload.set_len(size);
    }
    Ok(payload)
}
