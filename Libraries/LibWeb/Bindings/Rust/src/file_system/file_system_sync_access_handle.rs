/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FileSystemSyncAccessHandle, https://fs.spec.whatwg.org/#api-filesystemsyncaccesshandle

use core::cell::{Cell, Ref as CellRef, RefCell};

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace};

use crate::bindings::conversions::BufferSource;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::global_object::relevant_global_object;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::file_system::entry::{FileSystemError, LockedFile};
use crate::file_system::file_system_file_handle::FileSystemSyncAccessHandleMode;
use crate::file_system::file_system_queue::exception_for;
use crate::webidl::buffers::AllowSharedBufferSource;

/// The largest file offset that the underlying file system reads from and writes to, which is a signed one.
const MAXIMUM_FILE_OFFSET: u64 = i64::MAX as u64;

/// The exception that write() and truncate() throw when changing the binary data fails.
fn exception_for_modification(cx: &BrandedCallContext<'_>, error: FileSystemError) -> Exception {
    match error {
        FileSystemError::Failed => Exception::Dom(
            "InvalidStateError",
            Utf16String::from_utf8("The file could not be changed"),
        ),
        error => exception_for(cx, error),
    }
}

/// The dictionary FileSystemReadWriteOptions of FileSystem/FileSystemSyncAccessHandle.idl, whose members the bindings
/// convert.
pub(crate) struct FileSystemReadWriteOptions {
    pub(crate) at: Option<u64>,
}

// https://fs.spec.whatwg.org/#filesystemsyncaccesshandle
#[derive(Trace)]
pub(crate) struct FileSystemSyncAccessHandle {
    realm: Gc<Realm>,
    // https://fs.spec.whatwg.org/#filesystemsyncaccesshandle-file
    // A FileSystemSyncAccessHandle has an associated [[file]] (a file entry).
    // https://fs.spec.whatwg.org/#filesystemsyncaccesshandle-state
    // A FileSystemSyncAccessHandle has an associated [[state]], a string that may exclusively be "open" or "closed".
    // NB: The [[file]] is here while the [[state]] is "open". It is the entry with its lock, which is released when
    //     the handle is closed, or dies.
    #[gc(untraced)]
    file: RefCell<Option<LockedFile>>,
    // https://fs.spec.whatwg.org/#filesystemsyncaccesshandle-file-position-cursor
    // A FileSystemSyncAccessHandle has a file position cursor initialized at byte offset 0 from the top of the file.
    #[gc(untraced)]
    file_position_cursor: Cell<u64>,
    // https://github.com/whatwg/fs/blob/main/proposals/MultipleReadersWriters.md
    #[gc(untraced)]
    mode: FileSystemSyncAccessHandleMode,
}

impl Wrappable for FileSystemSyncAccessHandle {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }
}

impl FileSystemSyncAccessHandle {
    /// https://fs.spec.whatwg.org/#create-a-new-filesystemsyncaccesshandle, given a file entry whose lock was taken
    /// with "exclusive" for the handle.
    pub(crate) fn new(realm: Gc<Realm>, file: LockedFile, mode: FileSystemSyncAccessHandleMode) -> Self {
        // 1. Let handle be a new FileSystemSyncAccessHandle in realm.
        // 2. Set handle's [[file]] to file.
        // 3. Set handle's [[state]] to "open".
        // 4. Return handle.
        Self {
            realm,
            file: RefCell::new(Some(file)),
            file_position_cursor: Cell::new(0),
            mode,
        }
    }

    // https://github.com/whatwg/fs/blob/main/proposals/MultipleReadersWriters.md
    pub(crate) fn mode(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<FileSystemSyncAccessHandleMode> {
        Ok(self.mode)
    }

    /// Throws if the handle only reads its [[file]], which what writes it calls.
    fn ensure_writable(&self) -> WebIdlResult<()> {
        if self.mode == FileSystemSyncAccessHandleMode::ReadOnly {
            return Err(Exception::Dom(
                "NoModificationAllowedError",
                Utf16String::from_utf8("The access handle is read-only"),
            ));
        }
        Ok(())
    }

    /// The [[file]] of the handle, unless its [[state]] is "closed", which throws.
    fn open_file(&self) -> WebIdlResult<CellRef<'_, LockedFile>> {
        CellRef::filter_map(self.file.borrow(), Option::as_ref).map_err(|_| {
            Exception::Dom(
                "InvalidStateError",
                Utf16String::from_utf8("The access handle is closed"),
            )
        })
    }

    // https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-read
    pub(crate) fn read(
        &self,
        cx: &BrandedCallContext<'_>,
        buffer: AllowSharedBufferSource,
        options: FileSystemReadWriteOptions,
    ) -> WebIdlResult<u64> {
        // 1. If this's [[state]] is "closed", throw an "InvalidStateError" DOMException.
        let file = self.open_file()?;

        // 2. Let bufferSize be buffer's byte length.
        let extent = BufferSource::from(buffer).extent();
        let buffer_size = if extent.buffer.is_detached() {
            0
        } else {
            extent.byte_length
        };

        // 3. Let fileContents be this's [[file]]'s binary data.
        // 4. Let fileSize be fileContents's length.
        let file_size = file.size().map_err(|error| exception_for(cx, error))?;

        // 5. Let readStart be options["at"] if options["at"] exists; otherwise this's file position cursor.
        let read_start = options.at.unwrap_or(self.file_position_cursor.get());

        // 6. If the underlying file system does not support reading from a file offset of readStart, throw a
        //    TypeError.
        if read_start > MAXIMUM_FILE_OFFSET {
            return Err(Exception::TypeError(Utf16String::from_utf8(
                "The file offset is not one that the file system supports",
            )));
        }

        // 7. If readStart is larger than fileSize:
        if read_start > file_size {
            // 1. Set this's file position cursor to fileSize.
            self.file_position_cursor.set(file_size);

            // 2. Return 0.
            return Ok(0);
        }

        // 8. Let readEnd be readStart + (bufferSize − 1).
        // 9. If readEnd is larger than fileSize, set readEnd to fileSize.
        // 10. Let bytes be a byte sequence containing the bytes from readStart to readEnd of fileContents.
        // 11. Let result be bytes's length.
        // 12. If the operations reading from fileContents in the previous steps failed:
        //     1. If there were partial reads and the number of bytes that were read into bytes is known, set result to
        //        the number of read bytes.
        //     2. Otherwise set result to 0.
        // 13. Let arrayBuffer be buffer's underlying buffer.
        // 14. Write bytes into arrayBuffer.
        let result = if buffer_size == 0 {
            0
        } else {
            let destination = extent
                .buffer
                .with_data_block(|data_block| data_block.data_at(extent.byte_offset));
            assert!(!destination.is_null());
            if extent.buffer.is_shared_array_buffer() {
                // NB: Another thread can access the bytes of a shared buffer at any time, so they are only written
                //     through a raw copy of what was read, which is no more than the file holds from readStart on.
                let bytes_to_read = (file_size - read_start).min(buffer_size as u64) as usize;
                let mut bytes = vec![0; bytes_to_read];
                let bytes_read = file.read_at(read_start, &mut bytes);
                // SAFETY: The buffer source views `buffer_size` bytes of the buffer from its byte offset, which are
                //         not fewer than were read, and which nothing frees or moves in between, as reading neither
                //         runs script nor allocates a cell.
                unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), destination, bytes_read) };
                bytes_read as u64
            } else {
                // SAFETY: The buffer source views `buffer_size` bytes of the buffer from its byte offset, which
                //         nothing frees or moves while the file is read, as reading neither runs script nor allocates
                //         a cell, and which nothing else accesses, as the buffer is not shared.
                let destination = unsafe { ak::slice_from_raw_parts_mut(destination, buffer_size) };
                file.read_at(read_start, destination) as u64
            }
        };

        // 15. Set this's file position cursor to readStart + result.
        self.file_position_cursor.set(read_start + result);

        // 16. Return result.
        Ok(result)
    }

    // https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-write
    pub(crate) fn write(
        &self,
        cx: &BrandedCallContext<'_>,
        buffer: AllowSharedBufferSource,
        options: FileSystemReadWriteOptions,
    ) -> WebIdlResult<u64> {
        // 1. If this's [[state]] is "closed", throw an "InvalidStateError" DOMException.
        let file = self.open_file()?;
        self.ensure_writable()?;

        // 2. Let writePosition be options["at"] if options["at"] exists; otherwise this's file position cursor.
        let write_position = options.at.unwrap_or(self.file_position_cursor.get());

        // 3. If the underlying file system does not support writing to a file offset of writePosition, throw a
        //    TypeError.
        if write_position > MAXIMUM_FILE_OFFSET {
            return Err(Exception::TypeError(Utf16String::from_utf8(
                "The file offset is not one that the file system supports",
            )));
        }

        // 4. Let fileContents be a copy of this's [[file]]'s binary data.
        // 5. Let oldSize be fileContents's length.
        // 6. Let bufferSize be buffer's byte length.
        // 7. If writePosition is larger than oldSize, append writePosition − oldSize 0x00 (NUL) bytes to the end of
        //    fileContents.
        // 8. Let head be a byte sequence containing the first writePosition bytes of fileContents.
        // 9. Let tail be an empty byte sequence.
        // 10. If writePosition + bufferSize is smaller than oldSize:
        //     1. Set tail to a byte sequence containing the last oldSize − (writePosition + bufferSize) bytes of
        //        fileContents.
        // 11. Let newSize be head's length + bufferSize + tail's length.
        // 12. If newSize − oldSize exceeds the available storage quota, throw a QuotaExceededError.
        // 13. Set this's [[file]]'s binary data to the concatenation of head, the contents of buffer and tail.
        // 14. If the operations modifying the this's [[file]]'s binary data in the previous steps failed:
        //     1. If there were partial writes and the number of bytes that were written from buffer is known:
        //         1. Let bytesWritten be the number of bytes that were written from buffer.
        //         2. Set this's file position cursor to writePosition + bytesWritten.
        //         3. Return bytesWritten.
        //     2. Otherwise throw an "InvalidStateError" DOMException.
        // NB: The bytes of the buffer are written into the binary data in place, and all of them are, or none. The
        //     storage quota is charged for what the binary data grows by first.
        let buffer = BufferSource::from(buffer);
        let environment = relevant_settings_object(relevant_global_object(self));
        let extent = buffer.extent();
        let buffer_size = if extent.buffer.is_detached() {
            0
        } else {
            extent.byte_length as u64
        };
        file.ensure_capacity(&environment, write_position.saturating_add(buffer_size))
            .map_err(|error| exception_for(cx, error))?;
        // SAFETY: Writing the bytes neither runs script nor allocates a cell.
        let buffer_size = unsafe {
            buffer.with_bytes(|bytes| {
                file.write_at(write_position, bytes)?;
                Ok(bytes.len() as u64)
            })
        }
        .map_err(|error| exception_for_modification(cx, error))?;

        // 15. Set this's file position cursor to writePosition + bufferSize.
        self.file_position_cursor.set(write_position + buffer_size);

        // 16. Return bufferSize.
        Ok(buffer_size)
    }

    // https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-truncate
    pub(crate) fn truncate(&self, cx: &BrandedCallContext<'_>, new_size: u64) -> WebIdlResult<()> {
        // 1. If this's [[state]] is "closed", throw an "InvalidStateError" DOMException.
        let file = self.open_file()?;
        self.ensure_writable()?;

        // 2. Let fileContents be a copy of this's [[file]]'s binary data.
        // 3. Let oldSize be the length of this's [[file]]'s binary data.
        // 4. If the underlying file system does not support setting a file's size to newSize, throw a TypeError.
        // 5. If newSize is larger than oldSize:
        //     1. If newSize − oldSize exceeds the available storage quota, throw a QuotaExceededError.
        //     2. Set this's [[file]]'s to a byte sequence formed by concatenating fileContents with a byte sequence
        //        containing newSize − oldSize 0x00 bytes.
        //     3. If the operations modifying the this's [[file]]'s binary data in the previous steps failed, throw an
        //        "InvalidStateError" DOMException.
        // 6. Otherwise, if newSize is smaller than oldSize:
        //     1. Set this's [[file]]'s to a byte sequence containing the first newSize bytes in fileContents.
        //     2. If the operations modifying the this's [[file]]'s binary data in the previous steps failed, throw an
        //        "InvalidStateError" DOMException.
        if new_size > MAXIMUM_FILE_OFFSET {
            return Err(Exception::TypeError(Utf16String::from_utf8(
                "The size is not one that the file system supports",
            )));
        }
        let environment = relevant_settings_object(relevant_global_object(self));
        file.truncate(&environment, new_size)
            .map_err(|error| exception_for_modification(cx, error))?;

        // 7. If this's file position cursor is greater than newSize, then set file position cursor to newSize.
        if self.file_position_cursor.get() > new_size {
            self.file_position_cursor.set(new_size);
        }
        Ok(())
    }

    // https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-getsize
    pub(crate) fn get_size(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        // 1. If this's [[state]] is "closed", throw an "InvalidStateError" DOMException.
        let file = self.open_file()?;

        // 2. Return this's [[file]]'s binary data's length.
        file.size().map_err(|error| exception_for(cx, error))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-flush
    pub(crate) fn flush(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. If this's [[state]] is "closed", throw an "InvalidStateError" DOMException.
        let file = self.open_file()?;
        self.ensure_writable()?;

        // 2. Attempt to transfer all cached modifications of the file's content to the file system's underlying
        //    storage device.
        file.flush().map_err(|error| exception_for(cx, error))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-close
    pub(crate) fn close(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. If this's [[state]] is "closed", return.
        // 2. Set this's [[state]] to "closed".
        // 3. Set lockReleased to false.
        // 4. Let file be this's [[file]].
        // 5. Enqueue the following steps to the file system queue:
        //     1. Release the lock on file.
        //     2. Set lockReleased to true.
        // 6. Pause until lockReleased is true.
        // NB: What keeps the entries has released the lock when it has answered, which is what pausing until the
        //     steps on the queue have released it comes to.
        if let Some(file) = self.file.take() {
            let environment = relevant_settings_object(relevant_global_object(self));
            // NB: Nothing is left to do about a lock that could not be released here, which dropping the file
            //     releases.
            let _ = file.close(&environment, false);
        }
        Ok(())
    }
}
