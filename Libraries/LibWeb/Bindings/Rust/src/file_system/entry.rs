/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! File system entries, locators and bucket file systems, https://fs.spec.whatwg.org/#concepts
//!
//! The entries of a bucket file system are kept by the process that keeps the storage of a browsing session, as
//! this process may not open files. Everything here names an entry by its locator and asks that process, which
//! derives the storage key from the environment that asks. It answers with the entry, and for the bytes of a file
//! with an open file, which this process reads and writes without asking again. It keeps the locks as well, so that
//! they hold between every process that sees the entries.

use core::cell::Cell;
use core::ffi::c_void;
use std::fs::File;
use std::io;
use std::time::UNIX_EPOCH;

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;

/// The enumeration FileSystemHandleKind, https://fs.spec.whatwg.org/#enumdef-filesystemhandlekind
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FileSystemHandleKind {
    File,
    Directory,
}

/// https://fs.spec.whatwg.org/#file-system-locator
///
/// A file system locator represents a potential location of a file system entry.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct FileSystemLocator {
    /// https://fs.spec.whatwg.org/#locator-kind
    pub(crate) kind: FileSystemHandleKind,
    /// https://fs.spec.whatwg.org/#locator-root
    /// NB: The root of a locator in a bucket file system is the serialization of the origin of its storage key.
    pub(crate) root: String,
    /// https://fs.spec.whatwg.org/#locator-path
    pub(crate) path: Vec<String>,
}

impl FileSystemLocator {
    /// The locator of a child of the directory that this locator locates, as creating a child FileSystemFileHandle
    /// or FileSystemDirectoryHandle makes it.
    pub(crate) fn child(&self, kind: FileSystemHandleKind, name: &str) -> Self {
        // NB: These are the steps of https://fs.spec.whatwg.org/#creating-a-child-filesystemfilehandle and of
        //     https://fs.spec.whatwg.org/#creating-a-child-filesystemdirectoryhandle that make the locator: its kind
        //     is that of the handle, its root is a copy of the root of this, and its path is a clone of the path of
        //     this with the name appended.
        let mut path = self.path.clone();
        path.push(name.to_owned());
        Self {
            kind,
            root: self.root.clone(),
            path,
        }
    }

    /// The last item of the path, which is the name of the entry that the locator locates.
    pub(crate) fn name(&self) -> &str {
        self.path.last().expect("a file system path has one or more items")
    }

    /// https://fs.spec.whatwg.org/#filesystemhandle-is-in-a-bucket-file-system
    pub(crate) fn is_in_a_bucket_file_system(&self) -> bool {
        // A FileSystemHandle is in a bucket file system if the first item of its locator's path is the empty string.
        self.path.first().is_some_and(String::is_empty)
    }

    /// https://fs.spec.whatwg.org/#locator-resolve, without the promise.
    pub(crate) fn resolve(&self, child: &FileSystemLocator) -> Option<Vec<String>> {
        // 1. If child's locator's root is not root's locator's root, resolve result with null, and abort these steps.
        if child.root != self.root {
            return None;
        }

        // 2. Let childPath be child's locator's path.
        // 3. Let rootPath be root's locator's path.
        let (child_path, root_path) = (&child.path, &self.path);

        // 4. If childPath is the same path as rootPath, resolve result with « », and abort these steps.
        // 5. If rootPath's size is greater than childPath's size, resolve result with null, and abort these steps.
        // 6. For each index of rootPath's indices:
        //     1. If rootPath.[[index]] is not childPath.[[index]], then resolve result with null, and abort these
        //        steps.
        // 7. Let relativePath be « ».
        // 8. For each index of the range from rootPath's size to rootPath's size, exclusive, append
        //    childPath.[[index]] to relativePath.
        // 9. Resolve result with relativePath.
        child_path.strip_prefix(root_path.as_slice()).map(<[String]>::to_vec)
    }
}

/// https://fs.spec.whatwg.org/#valid-file-name
pub(crate) fn is_valid_file_name(name: &str) -> bool {
    // A valid file name is a string that is not an empty string, is not equal to "." or "..", and does not contain
    // '/' or any other character used as path separator on the underlying platform.
    // NB: The names are not those of files of the platform, but '\' is refused as well, as a name that holds one
    //     could not be kept as a file on every platform.
    // NB: What keeps the entries keeps no name of more than MAXIMUM_NAME_LENGTH bytes.
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\']) && name.len() <= MAXIMUM_NAME_LENGTH
}

/// The bytes that the name of an entry has at most, as LibWebCommon/FileSystem/FileSystemRequest.h has it.
const MAXIMUM_NAME_LENGTH: usize = 255;

/// What an operation on an entry fails with, each of which an interface rejects or throws its own exception for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FileSystemError {
    /// Locating an entry returned null, or a directory has no child of the name.
    NotFound,
    /// The entry of the name is a file where a directory is asked for, or the other way around.
    TypeMismatch,
    /// A directory that is not empty is removed without its contents.
    InvalidModification,
    /// The lock of a file entry cannot be taken, or an entry with a lock that is taken is removed.
    NoModificationAllowed,
    /// The files of the bucket file system would hold more than its quota.
    QuotaExceeded,
    /// The underlying file system failed, or nothing keeps the entries of the environment.
    Failed,
}

/// How a lock is taken, https://fs.spec.whatwg.org/#file-entry-lock-take, as
/// LibWebCommon/FileSystem/FileSystemRequest.h numbers it. A lock that is taken is only taken again in the mode that
/// it is taken in, and never if that is `Exclusive`.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub(crate) enum LockMode {
    #[default]
    Exclusive = 0,
    /// The modes of a FileSystemSyncAccessHandle that share the lock.
    ReadOnly = 1,
    ReadWriteUnsafe = 2,
    /// The mode of a FileSystemWritableFileStream that shares the lock.
    Siloed = 3,
}

/// What the bucket file system of an environment is asked, as LibWebCommon/FileSystem/FileSystemRequest.h numbers it.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Operation {
    GetChild = 0,
    RemoveChild = 1,
    NextChild = 2,
    OpenForReading = 3,
    OpenForSyncAccess = 4,
    OpenForWriting = 5,
    Close = 6,
    RequestCapacity = 7,
    RemoveEntry = 8,
    MoveEntry = 9,
}

#[cfg(unix)]
type RawDescriptor = std::os::fd::RawFd;
#[cfg(unix)]
const NO_DESCRIPTOR: RawDescriptor = -1;
#[cfg(windows)]
type RawDescriptor = std::os::windows::io::RawHandle;
#[cfg(windows)]
const NO_DESCRIPTOR: RawDescriptor = core::ptr::null_mut();

/// What the bucket file system of an environment answered, as LibWeb/Bindings/RustBindingsServices.cpp declares it.
#[repr(C)]
struct FfiFileSystemResponse {
    error: u8,
    has_child: bool,
    child_kind: u8,
    fd: RawDescriptor,
    lock_fd: RawDescriptor,
    handle: u64,
    capacity: u64,
}

/// What the bucket file system of an environment is asked, as LibWeb/Bindings/RustBindingsServices.cpp declares it.
#[repr(C)]
struct FfiFileSystemRequest {
    operation: u8,
    kind: u8,
    lock_mode: u8,
    flag: bool,
    has_after: bool,
    path_items: *const *const u8,
    path_item_lengths: *const usize,
    path_size: usize,
    destination_path_items: *const *const u8,
    destination_path_item_lengths: *const usize,
    destination_path_size: usize,
    name: *const u8,
    name_length: usize,
    after: *const u8,
    after_length: usize,
    handle: u64,
    capacity: u64,
}

unsafe extern "C" {
    fn web_bindings_file_system_request(
        environment: *mut c_void,
        request: *const FfiFileSystemRequest,
        response: *mut FfiFileSystemResponse,
        ctx: *mut c_void,
        on_child_name: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    );
}

unsafe extern "C" fn on_child_name(ctx: *mut c_void, characters: *const u8, length: usize) {
    // SAFETY: ctx is the string of the caller, and LibWeb lends the name for the call.
    unsafe {
        let bytes = ak::slice_from_raw_parts(characters, length);
        *ctx.cast::<String>() = String::from_utf8_lossy(bytes).into_owned();
    }
}

/// What a request carries besides its operation and the path of the entry that it is about.
#[derive(Default)]
struct Arguments<'a> {
    name: &'a str,
    after: Option<&'a str>,
    kind: Option<FileSystemHandleKind>,
    flag: bool,
    handle: u64,
    capacity: u64,
    destination_path: &'a [String],
    lock_mode: LockMode,
}

struct Response {
    file: Option<File>,
    lock: Option<File>,
    handle: u64,
    capacity: u64,
    child: Option<(String, FileSystemHandleKind)>,
}

/// The descriptor as a file, which takes it over.
fn file_from_raw_descriptor(raw: RawDescriptor) -> Option<File> {
    if raw == NO_DESCRIPTOR {
        return None;
    }
    #[cfg(unix)]
    // SAFETY: LibWeb hands the descriptor over.
    return Some(unsafe { std::os::fd::FromRawFd::from_raw_fd(raw) });
    #[cfg(windows)]
    // SAFETY: LibWeb hands the handle over.
    return Some(unsafe { std::os::windows::io::FromRawHandle::from_raw_handle(raw) });
}

/// Asks the bucket file system of the environment, on the thread of the environment.
fn request(
    environment: &CppEnvironmentSettingsObject,
    operation: Operation,
    path: &[String],
    arguments: &Arguments<'_>,
) -> Result<Response, FileSystemError> {
    let path_items: Vec<*const u8> = path.iter().map(|item| item.as_ptr()).collect();
    let path_item_lengths: Vec<usize> = path.iter().map(String::len).collect();
    let destination_path_items: Vec<*const u8> = arguments.destination_path.iter().map(|item| item.as_ptr()).collect();
    let destination_path_item_lengths: Vec<usize> = arguments.destination_path.iter().map(String::len).collect();
    let after = arguments.after.unwrap_or_default();
    let mut ffi_response = FfiFileSystemResponse {
        error: 6,
        has_child: false,
        child_kind: 0,
        fd: NO_DESCRIPTOR,
        lock_fd: NO_DESCRIPTOR,
        handle: 0,
        capacity: 0,
    };
    let mut child_name = String::new();
    let ffi_request = FfiFileSystemRequest {
        operation: operation as u8,
        kind: match arguments.kind {
            Some(FileSystemHandleKind::Directory) => 1,
            Some(FileSystemHandleKind::File) | None => 0,
        },
        lock_mode: arguments.lock_mode as u8,
        flag: arguments.flag,
        has_after: arguments.after.is_some(),
        path_items: path_items.as_ptr(),
        path_item_lengths: path_item_lengths.as_ptr(),
        path_size: path.len(),
        destination_path_items: destination_path_items.as_ptr(),
        destination_path_item_lengths: destination_path_item_lengths.as_ptr(),
        destination_path_size: arguments.destination_path.len(),
        name: arguments.name.as_ptr(),
        name_length: arguments.name.len(),
        after: after.as_ptr(),
        after_length: after.len(),
        handle: arguments.handle,
        capacity: arguments.capacity,
    };
    // SAFETY: The environment settings object is live, and everything that the call is lent outlives it.
    unsafe {
        web_bindings_file_system_request(
            environment.as_ptr(),
            &raw const ffi_request,
            &raw mut ffi_response,
            (&raw mut child_name).cast(),
            on_child_name,
        );
    }
    // NB: The files are taken over whatever the answer is, so that they are closed.
    let file = file_from_raw_descriptor(ffi_response.fd);
    let lock = file_from_raw_descriptor(ffi_response.lock_fd);
    match ffi_response.error {
        0 => {}
        1 => return Err(FileSystemError::NotFound),
        2 => return Err(FileSystemError::TypeMismatch),
        3 => return Err(FileSystemError::InvalidModification),
        4 => return Err(FileSystemError::NoModificationAllowed),
        5 => return Err(FileSystemError::QuotaExceeded),
        _ => return Err(FileSystemError::Failed),
    }
    Ok(Response {
        file,
        lock,
        handle: ffi_response.handle,
        capacity: ffi_response.capacity,
        child: ffi_response.has_child.then(|| {
            let kind = if ffi_response.child_kind == 0 {
                FileSystemHandleKind::File
            } else {
                FileSystemHandleKind::Directory
            };
            (child_name, kind)
        }),
    })
}

fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buffer, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buffer, offset);
}

fn write_at(file: &File, buffer: &[u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::write_at(file, buffer, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_write(file, buffer, offset);
}

/// The binary data and the modification timestamp of a file entry at one time.
pub(crate) struct FileSnapshot {
    pub(crate) binary_data: Vec<u8>,
    pub(crate) modification_timestamp: i64,
}

/// The binary data of a file entry whose lock is taken: the file itself, which a FileSystemSyncAccessHandle reads and
/// writes, or a swap file, which is the [[buffer]] of a FileSystemWritableFileStream and takes the place of the file
/// when the stream is closed.
///
/// The lock is released when this is closed, or dropped.
pub(crate) struct LockedFile {
    file: File,
    /// The write end of a pipe that stands for the lock, which what keeps the entries releases once this is closed.
    _lock: Option<File>,
    /// What names the lock to what keeps the entries.
    handle: u64,
    /// The size that the file may grow to, which the storage quota is charged for. What keeps the entries is asked
    /// for more before the file grows past it.
    capacity: Cell<u64>,
}

impl LockedFile {
    pub(crate) fn size(&self) -> Result<u64, FileSystemError> {
        self.file
            .metadata()
            .map(|metadata| metadata.len())
            .map_err(|_| FileSystemError::Failed)
    }

    /// Reads the bytes of the binary data from the position on into the buffer, and returns how many there were.
    pub(crate) fn read_at(&self, position: u64, buffer: &mut [u8]) -> usize {
        let mut bytes_read = 0;
        while bytes_read < buffer.len() {
            match read_at(&self.file, &mut buffer[bytes_read..], position + bytes_read as u64) {
                Ok(0) => break,
                Ok(count) => bytes_read += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                // NB: What was read before the failure is what a partial read is.
                Err(_) => break,
            }
        }
        bytes_read
    }

    /// Sees to it that the binary data may become the size, which asks what keeps the entries if the size is more
    /// than what the storage quota is charged with for the file. Fails if the storage quota has no room for it.
    ///
    /// NB: This is apart from write_at(), as asking waits for an answer, which nothing that holds the bytes of a
    ///     buffer of script may do.
    pub(crate) fn ensure_capacity(
        &self,
        environment: &CppEnvironmentSettingsObject,
        new_size: u64,
    ) -> Result<(), FileSystemError> {
        if new_size <= self.capacity.get() {
            return Ok(());
        }
        let arguments = Arguments {
            handle: self.handle,
            capacity: new_size,
            ..Arguments::default()
        };
        let response = request(environment, Operation::RequestCapacity, &[], &arguments)?;
        self.capacity.set(response.capacity);
        if new_size > response.capacity {
            return Err(FileSystemError::QuotaExceeded);
        }
        Ok(())
    }

    /// Writes the bytes into the binary data at the position, which is filled up to with 0x00 bytes if it is past
    /// the end. Nothing is written if the binary data would become larger than ensure_capacity() saw to.
    pub(crate) fn write_at(&self, position: u64, bytes: &[u8]) -> Result<(), FileSystemError> {
        let end = position
            .checked_add(bytes.len() as u64)
            .ok_or(FileSystemError::QuotaExceeded)?;
        if end > self.capacity.get() {
            return Err(FileSystemError::QuotaExceeded);
        }
        // NB: A file that is written past its end has 0x00 bytes between its end and what is written, which writing
        //     no bytes there does not see to by itself.
        if bytes.is_empty() {
            if position > self.size()? {
                self.file.set_len(position).map_err(|error| match error.kind() {
                    io::ErrorKind::StorageFull => FileSystemError::QuotaExceeded,
                    _ => FileSystemError::Failed,
                })?;
            }
            return Ok(());
        }
        let mut bytes_written = 0;
        while bytes_written < bytes.len() {
            match write_at(&self.file, &bytes[bytes_written..], position + bytes_written as u64) {
                Ok(count) => bytes_written += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::StorageFull => return Err(FileSystemError::QuotaExceeded),
                Err(_) => return Err(FileSystemError::Failed),
            }
        }
        Ok(())
    }

    /// Makes the binary data the size, with 0x00 bytes for what it grows by.
    pub(crate) fn truncate(
        &self,
        environment: &CppEnvironmentSettingsObject,
        new_size: u64,
    ) -> Result<(), FileSystemError> {
        self.ensure_capacity(environment, new_size)?;
        self.file.set_len(new_size).map_err(|error| match error.kind() {
            io::ErrorKind::StorageFull => FileSystemError::QuotaExceeded,
            _ => FileSystemError::Failed,
        })
    }

    /// Transfers the binary data to the storage device.
    pub(crate) fn flush(&self) -> Result<(), FileSystemError> {
        self.file.sync_data().map_err(|_| FileSystemError::Failed)
    }

    /// https://fs.spec.whatwg.org/#file-entry-lock-release, which is known to have happened when this returns. A swap
    /// file takes the place of its file first if `commit` is set, and is discarded if not.
    pub(crate) fn close(self, environment: &CppEnvironmentSettingsObject, commit: bool) -> Result<(), FileSystemError> {
        // NB: A swap file is on the storage device before it takes the place of its file, so that the file holds
        //     what it held before or all of what was written, whenever the system stops. One that could not be
        //     transferred is discarded.
        let transferred = !commit || self.file.sync_data().is_ok();
        let arguments = Arguments {
            flag: commit && transferred,
            handle: self.handle,
            ..Arguments::default()
        };
        request(environment, Operation::Close, &[], &arguments)?;
        if transferred {
            Ok(())
        } else {
            Err(FileSystemError::Failed)
        }
    }
}

/// https://fs.spec.whatwg.org/#locating-an-entry of a file entry, and a snapshot of what it holds.
pub(crate) fn read_a_file_entry(
    environment: &CppEnvironmentSettingsObject,
    locator: &FileSystemLocator,
) -> Result<FileSnapshot, FileSystemError> {
    let response = request(
        environment,
        Operation::OpenForReading,
        &locator.path,
        &Arguments::default(),
    )?;
    let mut file = response.file.ok_or(FileSystemError::Failed)?;
    let modification_timestamp = file
        .metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX));
    let mut binary_data = Vec::new();
    io::Read::read_to_end(&mut file, &mut binary_data).map_err(|_| FileSystemError::Failed)?;
    Ok(FileSnapshot {
        binary_data,
        modification_timestamp,
    })
}

/// https://fs.spec.whatwg.org/#locating-an-entry of a file entry and https://fs.spec.whatwg.org/#file-entry-lock-take
/// on it in the mode, for a FileSystemSyncAccessHandle, which reads and writes the file itself, or only reads it if
/// the mode is `ReadOnly`.
pub(crate) fn open_for_sync_access(
    environment: &CppEnvironmentSettingsObject,
    locator: &FileSystemLocator,
    lock_mode: LockMode,
) -> Result<LockedFile, FileSystemError> {
    let arguments = Arguments {
        lock_mode,
        ..Arguments::default()
    };
    take_lock(environment, Operation::OpenForSyncAccess, locator, &arguments)
}

/// https://fs.spec.whatwg.org/#locating-an-entry of a file entry and https://fs.spec.whatwg.org/#file-entry-lock-take
/// on it in the mode, for a FileSystemWritableFileStream. The lock comes with a swap file, which starts as a copy of
/// the binary data of the entry if `keep_existing_data` is set, and empty if not.
pub(crate) fn open_for_writing(
    environment: &CppEnvironmentSettingsObject,
    locator: &FileSystemLocator,
    lock_mode: LockMode,
    keep_existing_data: bool,
) -> Result<LockedFile, FileSystemError> {
    let arguments = Arguments {
        lock_mode,
        ..Arguments::default()
    };
    let buffer = take_lock(environment, Operation::OpenForWriting, locator, &arguments)?;
    if keep_existing_data {
        // NB: The swap file is filled here, as everything that the storage quota is charged for is written by the
        //     process that asks for it. The lock is released if this fails, as the swap file is dropped.
        let response = request(
            environment,
            Operation::OpenForReading,
            &locator.path,
            &Arguments::default(),
        )?;
        let file = response.file.ok_or(FileSystemError::Failed)?;
        let size = file.metadata().map_err(|_| FileSystemError::Failed)?.len();
        buffer.ensure_capacity(environment, size)?;
        let mut chunk = vec![0; 256 * 1024];
        let mut position = 0;
        while position < size {
            let count = match read_at(&file, &mut chunk, position) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(FileSystemError::Failed),
            };
            // NB: The file may have grown since its size was asked for.
            let count = count.min(usize::try_from(size - position).unwrap_or(usize::MAX));
            buffer.write_at(position, &chunk[..count])?;
            position += count as u64;
        }
    }
    Ok(buffer)
}

fn take_lock(
    environment: &CppEnvironmentSettingsObject,
    operation: Operation,
    locator: &FileSystemLocator,
    arguments: &Arguments<'_>,
) -> Result<LockedFile, FileSystemError> {
    let response = request(environment, operation, &locator.path, arguments)?;
    Ok(LockedFile {
        file: response.file.ok_or(FileSystemError::Failed)?,
        _lock: response.lock,
        handle: response.handle,
        capacity: Cell::new(response.capacity),
    })
}

/// The steps of remove() on the entry that the locator locates, with all that is in it if `recursive` is set. The
/// root of a bucket file system is not removed, but everything in it is.
pub(crate) fn remove_entry(
    environment: &CppEnvironmentSettingsObject,
    locator: &FileSystemLocator,
    recursive: bool,
) -> Result<(), FileSystemError> {
    let arguments = Arguments {
        kind: Some(locator.kind),
        flag: recursive,
        ..Arguments::default()
    };
    request(environment, Operation::RemoveEntry, &locator.path, &arguments).map(|_| ())
}

/// The steps of move() on the entry that the locator locates, which becomes the child of the directory entry that
/// `destination` locates that is called `name`, in place of a file that is called that already.
pub(crate) fn move_entry(
    environment: &CppEnvironmentSettingsObject,
    locator: &FileSystemLocator,
    destination: &FileSystemLocator,
    name: &str,
) -> Result<(), FileSystemError> {
    let arguments = Arguments {
        name,
        kind: Some(locator.kind),
        destination_path: &destination.path,
        ..Arguments::default()
    };
    request(environment, Operation::MoveEntry, &locator.path, &arguments).map(|_| ())
}

unsafe extern "C" {
    fn web_bindings_guess_mime_type_based_on_filename(
        name: *const u8,
        name_length: usize,
        ctx: *mut c_void,
        on_mime_type: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    );
}

/// The type of a File of a file entry of the name, which is what the extension of the name stands for, or the empty
/// string if that is not known.
pub(crate) fn type_of_file_name(name: &str) -> String {
    let mut mime_type = String::new();
    // SAFETY: The name and the string outlive the call, and on_child_name() sets a string to what it is lent.
    unsafe {
        web_bindings_guess_mime_type_based_on_filename(
            name.as_ptr(),
            name.len(),
            (&raw mut mime_type).cast(),
            on_child_name,
        );
    }
    // NB: This is what a name whose extension stands for nothing is guessed to be. The extra/ types are internal ones,
    //     which name no MIME type.
    if mime_type == "application/octet-stream" || mime_type.starts_with("extra/") {
        mime_type.clear();
    }
    mime_type
}

/// The steps of getFileHandle() and getDirectoryHandle() on the directory entry that the locator locates, from the
/// one that rejects if the entry is null on, for a child of the kind.
pub(crate) fn get_child_entry(
    environment: &CppEnvironmentSettingsObject,
    locator: &FileSystemLocator,
    kind: FileSystemHandleKind,
    name: &str,
    create: bool,
) -> Result<(), FileSystemError> {
    let arguments = Arguments {
        name,
        kind: Some(kind),
        flag: create,
        ..Arguments::default()
    };
    request(environment, Operation::GetChild, &locator.path, &arguments).map(|_| ())
}

/// The steps of removeEntry() on the directory entry that the locator locates, from the one that rejects if the
/// entry is null on.
pub(crate) fn remove_child_entry(
    environment: &CppEnvironmentSettingsObject,
    locator: &FileSystemLocator,
    name: &str,
    recursive: bool,
) -> Result<(), FileSystemError> {
    let arguments = Arguments {
        name,
        flag: recursive,
        ..Arguments::default()
    };
    request(environment, Operation::RemoveChild, &locator.path, &arguments).map(|_| ())
}

/// A child of the directory entry that the locator locates whose name is not in the past results of an iterator,
/// which are the names up to `last_result`, as the children are in the order of their names, or `None` if no such
/// entry exists.
pub(crate) fn next_child_entry(
    environment: &CppEnvironmentSettingsObject,
    locator: &FileSystemLocator,
    last_result: Option<&str>,
) -> Result<Option<(String, FileSystemHandleKind)>, FileSystemError> {
    let arguments = Arguments {
        after: last_result,
        ..Arguments::default()
    };
    request(environment, Operation::NextChild, &locator.path, &arguments).map(|response| response.child)
}
