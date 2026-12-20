/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Blob, https://w3c.github.io/FileAPI/#blob-section

use core::cell::{Cell, Ref as CellRef, RefCell};
use core::ffi::c_void;
use core::ops::Deref;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::{Utf16String, Utf16StringUnits};
use libjs_rust::api::{
    ArrayBuffer, ArrayBufferShared, Gc, MarkedVec, Object, Realm, ThrowCompletionOr, Trace, TypedArrayKind, Value, Vm,
    create_typed_array_on_buffer,
};

use super::file::File;
use crate::bindings::conversions::{BufferSource, ToJs, UsvString};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{
    Inherits, Ref, Wrappable, allocate, cell_if_abi, cell_into_abi, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, ToWorldValue, with_call_context};
use crate::bindings::{Exception, WebIdlResult};
use crate::encoding::text_decoder_stream::TextDecoderStream;
use crate::encoding::utf8;
use crate::streams::algorithms::{CancelAlgorithm, PullAlgorithm};
use crate::streams::readable_stream::ReadableStream;
use crate::streams::readable_stream_default_reader::ReadableStreamDefaultReader;

/// The result of get stream on a blob of the bytes in the realm, https://w3c.github.io/FileAPI/#blob-get-stream
fn web_blob_get_stream_of(realm: Gc<Realm>, bytes: &[u8]) -> Ref<ReadableStream> {
    let vm = Vm::of_this_thread();
    // 1. Let stream be a new ReadableStream created in blob’s relevant Realm.
    // NB: The realm may be that of another world than the main one, which the settings object does not tell apart.
    let stream = allocate(vm, |_| ReadableStream::new(realm));

    // 2. Set up stream with byte reading support.
    with_call_context(vm, realm, |cx| {
        ReadableStream::set_up_with_byte_reading_support(
            stream,
            cx,
            PullAlgorithm::WithByteReadingSupport(None),
            CancelAlgorithm::ReturnsResolvedUndefined,
            0.0,
        );
    });

    // FIXME: 3. Run the following steps in parallel:
    //    1. While not all bytes of blob have been read:
    //       NOTE: for simplicity the chunk is the entire buffer for now.
    //       1. Let bytes be the byte sequence that results from reading a chunk from blob, or failure if a chunk cannot
    //          be read.
    let bytes = ChunkBytes(Rc::from(bytes));

    //       2. Queue a global task on the file reading task source given blob’s relevant global object to perform the
    //          following steps:
    // NB: The global object is that of the principal realm, whose settings object the steps run with.
    let settings_realm = settings_object_of_realm(vm, realm).realm();
    queue_a_global_task(
        vm,
        settings_realm.global_object(),
        TaskSource::FileReading,
        (stream, bytes, settings_realm),
        |vm, (stream, bytes, settings_realm)| {
            with_temporary_execution_context_and_callbacks(settings_realm, || {
                // 1. If bytes is failure, then error stream with a failure reason and abort these steps.
                // 2. Let chunk be a new Uint8Array wrapping an ArrayBuffer containing bytes. If creating the
                //    ArrayBuffer throws an exception, then error stream with that exception and abort these steps.
                // 3. Enqueue chunk in stream.
                // NB: The stream enqueues a chunk of the bytes, and errors itself with what that throws.
                if !ReadableStream::enqueue_native_bytes_or_error(stream, vm, &bytes.0) {
                    return;
                }

                // FIXME: Spec bug: https://github.com/w3c/FileAPI/issues/206
                //
                // We need to close the stream so that the stream will finish reading.
                ReadableStream::close(stream, vm);
            });
        },
    );

    // 4. Return stream.
    stream
}

/// The bytes of a chunk of a blob, which the task that enqueues them captures without copying them.
#[derive(Clone, Trace)]
struct ChunkBytes(#[gc(untraced)] Rc<[u8]>);

/// The ArrayBuffer that reading all bytes fulfills its promise with.
fn array_buffer_of(value: Value) -> Gc<ArrayBuffer> {
    value
        .as_object()
        .downcast::<ArrayBuffer>()
        .expect("reading all bytes fulfills its promise with an ArrayBuffer")
}

unsafe extern "C" {
    fn web_blob_bytes_destroy(owner: *mut c_void);
    fn web_blob_bytes_to_immutable(owner: *const c_void, bytes: ak::Span<'_, u8>) -> *mut c_void;
    fn web_blob_bytes_contents(owner: *const c_void, out_length: &mut usize) -> *const u8;
    fn web_blob_bytes_holder_count(owner: *const c_void) -> usize;
}

/// The enumeration EndingType of FileAPI/Blob.idl.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum EndingType {
    Transparent,
    Native,
}

/// The dictionary BlobPropertyBag of FileAPI/Blob.idl, whose members the bindings convert.
pub(crate) struct BlobPropertyBag {
    pub(crate) endings: EndingType,
    pub(crate) r#type: Utf16String,
}

/// An object of Blob or of File, which inherits from it.
#[derive(Clone, Trace)]
pub(crate) enum AnyBlob {
    Blob(Ref<Blob>),
    File(Ref<File>),
}

impl Deref for AnyBlob {
    type Target = Blob;

    fn deref(&self) -> &Blob {
        match self {
            Self::Blob(blob) => blob,
            Self::File(file) => {
                let file: &File = file;
                file.parent()
            }
        }
    }
}

/// https://webidl.spec.whatwg.org/#js-interface
impl ToJs for AnyBlob {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        match self {
            Self::Blob(blob) => blob.to_js(cx),
            Self::File(file) => file.to_js(cx),
        }
    }
}

impl AnyBlob {
    /// The cell of the object, as LibWeb's C++ code holds it.
    pub(crate) fn cell_into_abi(self) -> *mut c_void {
        match self {
            Self::Blob(blob) => cell_into_abi(blob),
            Self::File(file) => cell_into_abi(file),
        }
    }

    /// The object whose cell C++ holds, a Blob or a File.
    ///
    /// # Safety
    ///
    /// `cell` must be the live cell of a Blob or of a File.
    pub(crate) unsafe fn from_abi(cell: *mut c_void) -> Self {
        // SAFETY: The caller passes the live cell of a Blob or of a File.
        if let Some(blob) = unsafe { cell_if_abi::<Blob>(cell) } {
            return Self::Blob(blob);
        }
        // SAFETY: As above.
        Self::File(unsafe { cell_if_abi::<File>(cell) }.expect("C++ passes the cell of a Blob"))
    }
}

/// The union (BufferSource or Blob or USVString) of FileAPI/Blob.idl, whose members the bindings convert.
#[derive(Clone, Trace)]
pub(crate) enum BlobPart {
    BufferSource(BufferSource),
    Blob(AnyBlob),
    USVString(#[gc(untraced)] UsvString),
}

/// Bytes that C++ owns for a Blob, as it hands them over: the owner, which web_blob_bytes_destroy() destroys, and the
/// bytes, which live as long as it.
#[repr(C)]
pub(crate) struct ForeignBytesAbi {
    pub(crate) owner: *mut c_void,
    pub(crate) data: *const u8,
    pub(crate) length: usize,
}

/// Bytes that a C++ Web::FileAPI::BlobBytes owns: those that C++ created the Blob with, or moved into immutable bytes
/// or shared memory.
struct ForeignBytes {
    owner: NonNull<c_void>,
    data: *const u8,
    length: usize,
}

impl ForeignBytes {
    /// # Safety
    ///
    /// `bytes` must be bytes that C++ hands over, which nothing else destroys.
    unsafe fn from_abi(bytes: ForeignBytesAbi) -> Self {
        Self {
            owner: NonNull::new(bytes.owner).expect("C++ hands over the owner of the bytes"),
            data: bytes.data,
            length: bytes.length,
        }
    }

    /// # Safety
    ///
    /// `owner` must be an owner that C++ hands over, which nothing else destroys.
    unsafe fn from_owner(owner: NonNull<c_void>) -> Self {
        let mut length = 0;
        // SAFETY: The caller hands over a live owner.
        let data = unsafe { web_blob_bytes_contents(owner.as_ptr(), &mut length) };
        Self { owner, data, length }
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: The owner keeps the bytes alive and unchanged for as long as it lives.
        unsafe { ak::slice_from_raw_parts(self.data, self.length) }
    }

    /// How many hold the storage of the bytes, this one included.
    fn holder_count(&self) -> usize {
        // SAFETY: The owner is live, and nothing changes what it holds.
        unsafe { web_blob_bytes_holder_count(self.owner.as_ptr()) }.max(1)
    }

    /// A new owner of the bytes as immutable bytes, which may be the same storage, or None if they cannot be allocated.
    fn to_immutable(owner: *const c_void, bytes: &[u8]) -> Option<Self> {
        // SAFETY: The owner, if there is one, is live, and the call borrows the bytes and hands over a new owner.
        let owner = NonNull::new(unsafe { web_blob_bytes_to_immutable(owner, ak::Span::new(bytes)) })?;
        // SAFETY: C++ hands the owner over.
        Some(unsafe { Self::from_owner(owner) })
    }
}

impl Drop for ForeignBytes {
    fn drop(&mut self) {
        // SAFETY: The value owns the owner, which nothing uses after this.
        unsafe { web_blob_bytes_destroy(self.owner.as_ptr()) };
    }
}

#[derive(Clone)]
pub(crate) struct FileRange {
    file: Rc<std::fs::File>,
    size: u64,
    modified: (i64, i64),
    offset: u64,
    length: u64,
}

pub(crate) fn not_readable() -> Exception {
    Exception::Dom(
        "NotReadableError",
        Utf16String::from_utf8("The file changed or could not be read"),
    )
}

impl FileRange {
    fn snapshot(file: &std::fs::File) -> WebIdlResult<(u64, (i64, i64))> {
        let metadata = file.metadata().map_err(|_| not_readable())?;
        if !metadata.is_file() || metadata.len() > i64::MAX as u64 {
            return Err(not_readable());
        }
        #[cfg(unix)]
        let modified = {
            use std::os::unix::fs::MetadataExt;
            (metadata.mtime(), metadata.mtime_nsec())
        };
        #[cfg(windows)]
        let modified = {
            use std::os::windows::fs::MetadataExt;
            (metadata.last_write_time() as i64, 0)
        };
        Ok((metadata.len(), modified))
    }

    pub(crate) fn new(file: std::fs::File) -> WebIdlResult<Self> {
        let (size, modified) = Self::snapshot(&file)?;
        Ok(Self {
            file: Rc::new(file),
            size,
            modified,
            offset: 0,
            length: size,
        })
    }

    fn check(&self) -> WebIdlResult<()> {
        if Self::snapshot(&self.file)? != (self.size, self.modified) {
            return Err(not_readable());
        }
        Ok(())
    }

    pub(crate) fn read_into(&self, position: u64, mut bytes: &mut [u8]) -> WebIdlResult<()> {
        if position > self.length || bytes.len() as u64 > self.length - position {
            return Err(not_readable());
        }
        self.check()?;
        let mut offset = self.offset + position;
        while !bytes.is_empty() {
            let count = bytes.len().min(1024 * 1024);
            let chunk = &mut bytes[..count];
            #[cfg(unix)]
            let result = std::os::unix::fs::FileExt::read_at(&*self.file, chunk, offset);
            #[cfg(windows)]
            let result = std::os::windows::fs::FileExt::seek_read(&*self.file, chunk, offset);
            match result {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) | Ok(0) => return Err(not_readable()),
                Ok(count) => {
                    bytes = &mut bytes[count..];
                    offset += count as u64;
                }
            }
        }
        self.check()
    }

    pub(crate) fn read(&self) -> WebIdlResult<Vec<u8>> {
        self.check()?;
        let length = usize::try_from(self.length).map_err(|_| not_readable())?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(length).map_err(|_| not_readable())?;
        bytes.resize(length, 0);
        self.read_into(0, &mut bytes)?;
        Ok(bytes)
    }
}

#[derive(Clone, Trace)]
pub(crate) struct FileSource {
    stream: Ref<ReadableStream>,
    #[gc(untraced)]
    reader: Rc<FileRangeReader>,
}

struct FileRangeReader {
    range: FileRange,
    position: Cell<u64>,
}

impl FileSource {
    pub(crate) fn pull(&self, cx: &BrandedCallContext<'_>) -> StoredPromise {
        let promise = StoredPromise::create(cx.vm(), cx.realm());
        let realm = settings_object_of_realm(cx.vm(), cx.realm()).realm();
        queue_a_global_task(
            cx.vm(),
            realm.global_object(),
            TaskSource::FileReading,
            (self.clone(), promise, realm),
            |vm, (source, promise, realm)| {
                with_temporary_execution_context_and_callbacks(realm, || {
                    if source.stream.is_readable() {
                        // FIXME: The spec reads the bytes in parallel. This reads them on the event loop, so a read
                        //        from slow storage holds up the page until it returns.
                        source.read_chunk(vm);
                    }
                    promise.resolve(vm, world::Value::UNDEFINED);
                });
            },
        );
        promise
    }

    fn read_chunk(&self, vm: &Vm) {
        let position = self.reader.position.get();
        let count = (self.reader.range.length - position).min(256 * 1024);
        let mut bytes = vec![0; count as usize];
        if let Err(error) = self.reader.range.read_into(position, &mut bytes) {
            let error = crate::bindings::promise::exception_value(vm, self.stream.realm(), error);
            ReadableStream::error(self.stream, vm, error);
            return;
        }
        self.reader.position.set(position + count);
        if count != 0 && !ReadableStream::enqueue_native_bytes_or_error(self.stream, vm, &bytes) {
            return;
        }
        if self.reader.position.get() == self.reader.range.length {
            ReadableStream::close(self.stream, vm);
        }
    }
}

pub(crate) enum BlobBytes<'a> {
    Borrowed(CellRef<'a, [u8]>),
    Read(Vec<u8>),
}

impl Deref for BlobBytes<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Borrowed(bytes) => bytes,
            Self::Read(bytes) => bytes,
        }
    }
}

impl BlobBytes<'_> {
    pub(crate) fn into_vec(self) -> Vec<u8> {
        match self {
            Self::Borrowed(bytes) => bytes.to_vec(),
            Self::Read(bytes) => bytes,
        }
    }
}

/// https://w3c.github.io/FileAPI/#dfn-byte-sequence
enum ByteSequence {
    Owned(Vec<u8>),
    Foreign(ForeignBytes),
    File(FileRange),
}

impl ByteSequence {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) => bytes,
            Self::Foreign(bytes) => bytes.as_slice(),
            Self::File(_) => unreachable!("file ranges have no in-memory slice"),
        }
    }
}

/// Immutable bytes of a Blob that a message carries to the Blobs it creates, which any thread can own.
pub(crate) struct SharedBytes(ForeignBytes);

// SAFETY: The owner holds a Core::ImmutableBytes, whose storage nothing writes and whose holders are counted atomically,
//         so any thread can read and destroy it.
unsafe impl Send for SharedBytes {}

impl SharedBytes {
    /// Immutable bytes with a copy of the bytes, as a message from another process brings them, or None if they cannot
    /// be allocated.
    pub(crate) fn copy_of(bytes: &[u8]) -> Option<Self> {
        ForeignBytes::to_immutable(core::ptr::null(), bytes).map(Self)
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        self.0.as_slice()
    }

    /// The owner of the bytes, which the caller hands over to C++.
    pub(crate) fn into_owner(self) -> *mut c_void {
        let owner = self.0.owner.as_ptr();
        core::mem::forget(self);
        owner
    }

    /// # Safety
    ///
    /// `owner` must be the owner of immutable bytes that C++ hands over, which nothing else destroys.
    pub(crate) unsafe fn from_owner(owner: *mut c_void) -> Self {
        let owner = NonNull::new(owner).expect("C++ hands over the owner of the bytes");
        // SAFETY: The caller hands the owner over.
        Self(unsafe { ForeignBytes::from_owner(owner) })
    }
}

#[derive(Trace)]
pub(crate) struct Blob {
    // https://w3c.github.io/FileAPI/#dfn-byte-sequence
    // NB: The bytes move into immutable bytes or shared memory the first time C++ shares them, and stay in shared
    //     memory once there.
    #[gc(untraced)]
    byte_sequence: RefCell<ByteSequence>,
    // https://w3c.github.io/FileAPI/#dfn-type
    #[gc(untraced)]
    r#type: Utf16String,
}

impl Wrappable for Blob {
    const OWNS_EXTERNAL_MEMORY: bool = true;

    // Each holder of bytes that several share reports its share, so that together they report the bytes once.
    fn external_memory_size(&self) -> usize {
        match &*self.byte_sequence.borrow() {
            ByteSequence::Owned(bytes) => bytes.capacity(),
            ByteSequence::File(_) => 0,
            ByteSequence::Foreign(bytes) => bytes.as_slice().len() / bytes.holder_count(),
        }
    }

    // Bytes that something else already holds were not made with the Blob, so allocating it frees none of them.
    fn external_memory_size_when_allocated(&self) -> usize {
        if let ByteSequence::Foreign(bytes) = &*self.byte_sequence.borrow()
            && bytes.holder_count() > 1
        {
            return 0;
        }
        self.external_memory_size()
    }
}

fn append_utf8(bytes: &mut Vec<u8>, string: &UsvString) {
    let length = string.utf8_length();
    bytes.reserve(length);
    // SAFETY: The spare capacity has room for the encoding, which encode_utf8() initializes before the length grows
    //         over it.
    unsafe {
        let written = string.encode_utf8(bytes.spare_capacity_mut());
        bytes.set_len(bytes.len() + written);
    }
}

// https://w3c.github.io/FileAPI/#convert-line-endings-to-native
fn convert_line_endings_to_native(s: &str) -> String {
    // 1. Let native line ending be the code point U+000A LF.
    let native_line_ending = "\n";

    // 2. If the underlying platform’s conventions are to represent newlines as a carriage return and line feed
    //    sequence, set native line ending to the code point U+000D CR followed by the code point U+000A LF.
    // NOTE: this step is a no-op since LibWeb does not compile on Windows, which is the only platform we know of that
    //       that uses a carriage return and line feed sequence for line endings.

    let code_points = s.as_bytes();
    let collect_token = |position: &mut usize| {
        let token_start = *position;
        while *position < code_points.len() && code_points[*position] != b'\n' && code_points[*position] != b'\r' {
            *position += 1;
        }
        &s[token_start..*position]
    };

    // 3. Set result to the empty string.
    let mut result = String::with_capacity(s.len());

    // 4. Let position be a position variable for s, initially pointing at the start of s.
    let mut position = 0;

    // 5. Let token be the result of collecting a sequence of code points that are not equal to U+000A LF or U+000D CR
    //    from s given position.
    let token = collect_token(&mut position);

    // 6. Append token to result.
    result.push_str(token);

    // 7. While position is not past the end of s:
    while position < code_points.len() {
        // 1. If the code point at position within s equals U+000D CR:
        if code_points[position] == b'\r' {
            // 1. Append native line ending to result.
            result.push_str(native_line_ending);

            // 2. Advance position by 1.
            position += 1;

            // 3. If position is not past the end of s and the code point at position within s equals U+000A LF advance
            //    position by 1.
            if position < code_points.len() && code_points[position] == b'\n' {
                position += 1;
            }
        }
        // 2. Otherwise if the code point at position within s equals U+000A LF, advance position by 1 and append native
        //    line ending to result.
        else if code_points[position] == b'\n' {
            position += 1;
            result.push_str(native_line_ending);
        }

        // 3. Let token be the result of collecting a sequence of code points that are not equal to U+000A LF or U+000D
        //    CR from s given position.
        let token = collect_token(&mut position);

        // 4. Append token to result.
        result.push_str(token);
    }

    // 8. Return result.
    result
}

// https://w3c.github.io/FileAPI/#process-blob-parts
pub(crate) fn process_blob_parts(
    blob_parts: &MarkedVec<'_, BlobPart>,
    options: &BlobPropertyBag,
) -> WebIdlResult<Vec<u8>> {
    // 1. Let bytes be an empty sequence of bytes.
    let mut bytes = Vec::new();

    // 2. For each element in parts:
    for element in blob_parts.values().iter() {
        match element {
            // 1. If element is a USVString, run the following sub-steps:
            BlobPart::USVString(string) => {
                // 1. Let s be element.
                // 2. If the endings member of options is "native", set s to the result of converting line endings
                //    to native of element.
                // 3. Append the result of UTF-8 encoding s to bytes.
                if options.endings == EndingType::Native {
                    bytes.extend_from_slice(convert_line_endings_to_native(&string.to_utf8()).as_bytes());
                } else {
                    append_utf8(&mut bytes, string);
                }
            }
            // 2. If element is a BufferSource, get a copy of the bytes held by the buffer source, and append those
            //    bytes to bytes.
            BlobPart::BufferSource(buffer_source) => {
                // SAFETY: Appending the bytes neither runs script nor allocates a cell.
                unsafe { buffer_source.with_bytes(|held_bytes| bytes.extend_from_slice(held_bytes)) };
            }
            // 3. If element is a Blob, append the bytes it represents to bytes.
            // FIXME: Keep file ranges in composite Blobs instead of reading them during construction.
            BlobPart::Blob(blob) => bytes.extend_from_slice(&blob.read_bytes()?),
        }
    }

    // 3. Return bytes.
    Ok(bytes)
}

fn is_basic_latin(string: &Utf16String) -> bool {
    match string.as_units() {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => {
            bytes.iter().all(|&byte| (0x20..=0x7E).contains(&byte))
        }
        Utf16StringUnits::Utf16(code_units) => code_units.iter().all(|&code_unit| (0x20..=0x7E).contains(&code_unit)),
    }
}

/// The type of a Blob or a File that is constructed with the type member of its options.
pub(crate) fn type_from_options(r#type: &Utf16String) -> Utf16String {
    // 1. If the type member is provided and is not the empty string, let t be set to the type dictionary member.
    //    If t contains any characters outside the range U+0020 to U+007E, then set t to the empty string and return
    //    from these substeps.
    if !is_basic_latin(r#type) {
        return Utf16String::default();
    }

    // 2. Convert every character in t to ASCII lowercase.
    to_ascii_lowercase(r#type)
}

/// Converts a string whose code units are all in the range U+0020 to U+007E to ASCII lowercase.
fn to_ascii_lowercase(string: &Utf16String) -> Utf16String {
    let lowercase: Vec<u8> = string
        .to_utf16()
        .iter()
        .map(|&code_unit| (code_unit as u8).to_ascii_lowercase())
        .collect();
    Utf16String::from_ascii(&lowercase)
}

impl Blob {
    pub(crate) fn new(bytes: Vec<u8>, r#type: Utf16String) -> Self {
        Self {
            byte_sequence: RefCell::new(ByteSequence::Owned(bytes)),
            r#type,
        }
    }

    /// A Blob that refers to bytes that C++ hands over.
    ///
    /// # Safety
    ///
    /// `bytes` must be bytes that C++ hands over, which nothing else destroys.
    pub(crate) unsafe fn with_foreign_bytes(bytes: ForeignBytesAbi, r#type: Utf16String) -> Self {
        Self {
            // SAFETY: The caller hands over the bytes.
            byte_sequence: RefCell::new(ByteSequence::Foreign(unsafe { ForeignBytes::from_abi(bytes) })),
            r#type,
        }
    }

    pub(crate) fn from_range(range: FileRange, r#type: Utf16String) -> Self {
        Self {
            byte_sequence: RefCell::new(ByteSequence::File(range)),
            r#type,
        }
    }

    pub(crate) fn file_range(&self) -> Option<FileRange> {
        match &*self.byte_sequence.borrow() {
            ByteSequence::File(range) => Some(range.clone()),
            _ => None,
        }
    }

    pub(crate) fn byte_length(&self) -> u64 {
        match &*self.byte_sequence.borrow() {
            ByteSequence::File(range) => range.length,
            bytes => bytes.as_slice().len() as u64,
        }
    }

    pub(crate) fn read_bytes(&self) -> WebIdlResult<BlobBytes<'_>> {
        match self.file_range() {
            Some(range) => Ok(BlobBytes::Read(range.read()?)),
            None => Ok(BlobBytes::Borrowed(self.raw_bytes())),
        }
    }

    pub(crate) fn raw_bytes(&self) -> CellRef<'_, [u8]> {
        CellRef::map(self.byte_sequence.borrow(), ByteSequence::as_slice)
    }

    pub(crate) fn foreign_bytes_owner(&self) -> *mut c_void {
        match &*self.byte_sequence.borrow() {
            ByteSequence::Owned(_) | ByteSequence::File(_) => core::ptr::null_mut(),
            ByteSequence::Foreign(bytes) => bytes.owner.as_ptr(),
        }
    }

    pub(crate) fn type_string(&self) -> &Utf16String {
        &self.r#type
    }

    /// Makes the Blob refer to the same bytes in storage that C++ hands over, as it does when it moves them to shared
    /// memory.
    ///
    /// # Safety
    ///
    /// `bytes` must be bytes that C++ hands over, which nothing else destroys.
    pub(crate) unsafe fn set_foreign_bytes(&self, bytes: ForeignBytesAbi) {
        // SAFETY: The caller hands over the bytes.
        let bytes = unsafe { ForeignBytes::from_abi(bytes) };
        *self.byte_sequence.borrow_mut() = ByteSequence::Foreign(bytes);
    }

    // https://w3c.github.io/FileAPI/#ref-for-dom-blob-blob
    pub(crate) fn construct(
        _: &BrandedCallContext<'_>,
        blob_parts: Option<MarkedVec<'_, BlobPart>>,
        options: BlobPropertyBag,
    ) -> WebIdlResult<Self> {
        // 1. If invoked with zero parameters, return a new Blob object consisting of 0 bytes, with size set to 0, and
        //    with type set to the empty string.
        // NB: The steps below do that for a Blob constructed with zero parameters, whose options are an empty
        //     dictionary.

        // 2. Let bytes be the result of processing blob parts given blobParts and options.
        let bytes = blob_parts.map_or_else(
            || Ok(Vec::new()),
            |blob_parts| process_blob_parts(&blob_parts, &options),
        )?;

        // 3. If the type member of the options argument is not the empty string, run the following sub-steps:
        let r#type = if options.r#type.is_empty() {
            Utf16String::default()
        } else {
            type_from_options(&options.r#type)
        };

        // 4. Return a Blob object referring to bytes as its associated byte sequence, with its size set to the length
        //    of bytes, and its type set to the value of t from the substeps above.
        Ok(Self::new(bytes, r#type))
    }

    // https://w3c.github.io/FileAPI/#dfn-size
    pub(crate) fn size(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(self.byte_length())
    }

    // https://w3c.github.io/FileAPI/#dfn-type
    pub(crate) fn r#type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.r#type.clone())
    }

    // https://w3c.github.io/FileAPI/#dfn-slice
    pub(crate) fn slice(
        &self,
        cx: &BrandedCallContext<'_>,
        start: Option<i64>,
        end: Option<i64>,
        content_type: Option<Utf16String>,
    ) -> WebIdlResult<Ref<Blob>> {
        // 1. Let sliceStart, sliceEnd, and sliceContentType be null.
        // 2. If start is given, set sliceStart to start.
        // 3. If end is given, set sliceEnd to end.
        // 3. If contentType is given, set sliceContentType to contentType.
        // 4. Return the result of slice blob given this, sliceStart, sliceEnd, and sliceContentType.
        Ok(allocate(cx.vm(), |_| {
            self.slice_blob(start, end, content_type.as_ref())
        }))
    }

    // https://w3c.github.io/FileAPI/#slice-blob
    pub(crate) fn slice_blob(&self, start: Option<i64>, end: Option<i64>, content_type: Option<&Utf16String>) -> Blob {
        // 1. Let originalSize be blob’s size.
        let original_size = i64::try_from(self.byte_length()).expect("a Blob has fewer than 2^63 bytes");

        // 2. The start parameter, if non-null, is a value for the start point of a slice blob call, and must be treated
        //    as a byte-order position, with the zeroth position representing the first byte. User agents must normalize
        //    start according to the following:
        let relative_start = match start {
            // a. If start is null, let relativeStart be 0.
            None => 0,
            // b. If start is negative, let relativeStart be max((originalSize + start), 0).
            Some(start) if start < 0 => (original_size + start).max(0),
            // c. Otherwise, let relativeStart be min(start, originalSize).
            Some(start) => start.min(original_size),
        };

        // 3. The end parameter, if non-null. is a value for the end point of a slice blob call. User agents must
        //    normalize end according to the following:
        let relative_end = match end {
            // a. If end is null, let relativeEnd be originalSize.
            None => original_size,
            // b. If end is negative, let relativeEnd be max((originalSize + end), 0).
            Some(end) if end < 0 => (original_size + end).max(0),
            // c. Otherwise, let relativeEnd be min(end, originalSize).
            Some(end) => end.min(original_size),
        };

        // 4. The contentType parameter, if non-null, is used to set the ASCII-encoded string in lower case representing
        //    the media type of the Blob. User agents must normalize contentType according to the following:
        let relative_content_type = match content_type {
            // a. If contentType is null, let relativeContentType be set to the empty string.
            None => Utf16String::default(),
            // b. Otherwise, let relativeContentType be set to contentType and run the substeps below:
            // 1. If relativeContentType contains any characters outside the range of U+0020 to U+007E, then set
            //    relativeContentType to the empty string and return from these substeps:
            Some(content_type) if !is_basic_latin(content_type) => Utf16String::default(),
            // 2. Convert every character in relativeContentType to ASCII lowercase.
            Some(content_type) => to_ascii_lowercase(content_type),
        };

        // 5. Let span be max((relativeEnd - relativeStart), 0).
        let span = (relative_end - relative_start).max(0);

        // 6. Return a new Blob object S with the following characteristics:
        // a. S refers to span consecutive bytes from blob’s associated byte sequence, beginning with the byte at
        //    byte-order position relativeStart.
        // b. S.size = span.
        // c. S.type = relativeContentType.
        if let Some(mut range) = self.file_range() {
            range.offset += relative_start as u64;
            range.length = span as u64;
            return Self::from_range(range, relative_content_type);
        }
        let bytes = self.raw_bytes();
        let relative_start = usize::try_from(relative_start).expect("relativeStart is not negative");
        let span = usize::try_from(span).expect("span is not negative");
        Blob::new(
            bytes[relative_start..relative_start + span].to_vec(),
            relative_content_type,
        )
    }

    /// The result of get stream on the blob, in the realm, https://w3c.github.io/FileAPI/#blob-get-stream
    pub(crate) fn get_stream(&self, realm: Gc<Realm>) -> Ref<ReadableStream> {
        let Some(range) = self.file_range() else {
            return web_blob_get_stream_of(realm, &self.raw_bytes());
        };
        let vm = Vm::of_this_thread();
        let stream = allocate(vm, |_| ReadableStream::new(realm));
        with_call_context(vm, realm, |cx| {
            ReadableStream::set_up_with_byte_reading_support(
                stream,
                cx,
                PullAlgorithm::File(FileSource {
                    stream,
                    reader: Rc::new(FileRangeReader {
                        range,
                        position: Cell::new(0),
                    }),
                }),
                CancelAlgorithm::ReturnsResolvedUndefined,
                0.0,
            );
        });
        stream
    }

    // https://w3c.github.io/FileAPI/#dom-blob-stream
    pub(crate) fn stream(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ReadableStream>> {
        // The stream() method, when invoked, must return the result of calling get stream on this.
        Ok(self.get_stream(cx.realm()))
    }

    // https://w3c.github.io/FileAPI/#dom-blob-text
    pub(crate) fn text<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.read_all_bytes_then(cx, |cx, (), bytes| {
            // NB: UTF-8 decode the bytes.
            let bytes = array_buffer_of(bytes.raw());
            // SAFETY: Decoding the bytes neither runs script nor allocates a cell.
            let text = unsafe { BufferSource::ArrayBuffer(bytes).with_bytes(utf8::decode_for_js) }?;
            Ok(text.to_js(cx)?.to_world_value(cx))
        }))
    }

    // https://w3c.github.io/FileAPI/#dom-blob-arraybuffer
    pub(crate) fn array_buffer<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.read_all_bytes_then(cx, |cx, (), bytes| {
            // NB: Return a new ArrayBuffer of the bytes.
            let bytes = array_buffer_of(bytes.raw());
            // SAFETY: Copying the bytes neither runs script nor allocates a cell.
            let copy = unsafe { BufferSource::ArrayBuffer(bytes).with_bytes(<[u8]>::to_vec) };
            let copy = ArrayBuffer::create_from_bytes(cx.vm(), cx.realm(), &copy, ArrayBufferShared::No);
            Ok(Value::from_object(copy.upcast::<Object>()).to_world_value(cx))
        }))
    }

    // https://w3c.github.io/FileAPI/#dom-blob-textstream
    pub(crate) fn text_stream(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ReadableStream>> {
        // 1. Let stream be the result of calling get stream on this.
        let stream = self.stream(cx)?;

        // 2. Let decoder be a new TextDecoderStream in this's relevant realm.
        // 3. Set up decoder with UTF-8.
        let decoder = TextDecoderStream::set_up(cx, encoding_rs::UTF_8, false, false);

        // 4. Return the result of calling stream, piped through decoder.
        Ok(ReadableStream::piped_through(
            stream,
            cx.vm(),
            decoder.transform(),
            false,
            false,
            false,
            None,
        ))
    }

    // https://w3c.github.io/FileAPI/#dom-blob-bytes
    pub(crate) fn bytes<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.read_all_bytes_then(cx, |cx, (), bytes| {
            // NB: Return a new Uint8Array over the bytes.
            let bytes = array_buffer_of(bytes.raw());
            let typed_array = create_typed_array_on_buffer(
                cx.vm(),
                cx.realm(),
                TypedArrayKind::Uint8Array,
                bytes.byte_length(),
                bytes,
            );
            Ok(Value::from_object(typed_array.upcast::<Object>()).to_world_value(cx))
        }))
    }

    /// Reads all bytes of a new stream of the blob, and returns the promise of transforming the promise of reading
    /// them, which is fulfilled with an ArrayBuffer of the bytes, by the fulfillment handler.
    fn read_all_bytes_then<'w>(
        &self,
        cx: &BrandedCallContext<'w>,
        handler: world::ReactionSteps<()>,
    ) -> world::Promise<'w> {
        let (vm, realm) = (cx.vm(), cx.realm());

        // NB: Get a stream of the blob, and a reader for it.
        let stream = self.get_stream(realm);
        let reader = match ReadableStream::get_a_reader(stream, vm) {
            Ok(reader) => reader,
            // NB: If getting the reader throws, return a promise rejected with the exception.
            Err(exception) => return StoredPromise::create_rejected_with_exception(vm, realm, exception).load(cx),
        };

        // NB: Read all bytes from the reader, and transform the promise by the fulfillment handler. The stream, its
        //     reader and the promise of reading are of the realm of the call, so the handler runs in that realm and
        //     creates the result there, and the promise that this returns is of the world of the call.
        let promise = ReadableStreamDefaultReader::read_all_bytes_deprecated(vm, reader);
        promise.react(vm, (), Some(handler), None).load(cx)
    }

    pub(crate) fn serialize(&self, serialized: &mut SerializationWriter) -> WebIdlResult<()> {
        // 1. Set serialized.[[SnapshotState]] to value's snapshot state.

        // NON-STANDARD: FileAPI spec doesn't specify that type should be serialized, although
        //               to be conformant with other browsers this needs to be serialized.
        serialized.write_utf16_string(&self.r#type);

        // 2. Set serialized.[[ByteSequence]] to value’s underlying byte sequence.
        // NB: A message hands the Blobs it creates in this process the same immutable bytes. Its routes out of the
        //     process copy them.
        if !serialized.is_for_storage() {
            if serialized.carries_files()
                && let Some(range) = self.file_range()
                && range.offset == 0
                && range.length == range.size
            {
                serialized.write_u8(2);
                serialized.write_file(&range.file)?;
                serialized.write_u64(range.size);
                serialized.write_i64(range.modified.0);
                serialized.write_i64(range.modified.1);
                return Ok(());
            }
            let shared_bytes = serialized.shares_bytes().then(|| self.share_bytes()).flatten();
            serialized.write_u8(u8::from(shared_bytes.is_some()));
            if let Some(shared_bytes) = shared_bytes {
                serialized.write_shared_bytes(shared_bytes);
                return Ok(());
            }
        }
        serialized.write_bytes(&self.read_bytes()?);
        Ok(())
    }

    pub(crate) fn deserialize(serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        // 1. Set value's snapshot state to serialized.[[SnapshotState]].

        // NON-STANDARD: FileAPI spec doesn't specify that type should be deserialized, although
        //               to be conformant with other browsers this needs to be deserialized.
        let r#type = serialized.read_utf16_string()?;

        // 2. Set value’s underlying byte sequence to serialized.[[ByteSequence]].
        if !serialized.is_for_storage() {
            let invalid = || Exception::Dom("DataCloneError", Utf16String::from_utf8("Invalid Blob data"));
            match serialized.read_u8()? {
                0 => {}
                1 => {
                    let shared_bytes = serialized.read_shared_bytes()?;
                    return Ok(Self {
                        byte_sequence: RefCell::new(ByteSequence::Foreign(shared_bytes.0)),
                        r#type,
                    });
                }
                2 => {
                    let file = serialized.read_file()?;
                    let size = serialized.read_u64()?;
                    let modified = (serialized.read_i64()?, serialized.read_i64()?);
                    if size > i64::MAX as u64 {
                        return Err(invalid());
                    }
                    return Ok(Self::from_range(
                        FileRange {
                            file,
                            size,
                            modified,
                            offset: 0,
                            length: size,
                        },
                        r#type,
                    ));
                }
                _ => return Err(invalid()),
            }
        }
        Ok(Self::new(serialized.read_bytes()?, r#type))
    }

    /// Immutable bytes with the contents of the Blob, which it refers to from then on, for a message to share. None if
    /// they cannot be allocated.
    fn share_bytes(&self) -> Option<SharedBytes> {
        let mut byte_sequence = self.byte_sequence.borrow_mut();
        let owner = match &*byte_sequence {
            ByteSequence::File(_) => return None,
            ByteSequence::Owned(_) => core::ptr::null(),
            ByteSequence::Foreign(bytes) => bytes.owner.as_ptr().cast_const(),
        };
        let immutable_bytes = ForeignBytes::to_immutable(owner, byte_sequence.as_slice())?;
        let shared_bytes = SharedBytes(ForeignBytes::to_immutable(
            immutable_bytes.owner.as_ptr(),
            immutable_bytes.as_slice(),
        )?);
        *byte_sequence = ByteSequence::Foreign(immutable_bytes);
        Some(shared_bytes)
    }
}

impl Serializable for Blob {
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        _for_storage: bool,
    ) -> WebIdlResult<()> {
        self.serialize(serialized)
    }

    fn deserialization_steps(_: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        Self::deserialize(serialized)
    }
}
