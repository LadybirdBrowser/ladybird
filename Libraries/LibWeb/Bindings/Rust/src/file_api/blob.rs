/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Blob, https://w3c.github.io/FileAPI/#blob-section

use core::cell::{Ref as CellRef, RefCell};
use core::ffi::c_void;
use core::ops::Deref;
use core::ptr::NonNull;

use ak::{Utf16String, Utf16StringUnits};
use encoding_rs::UTF_8;
use libjs_rust::api::{
    ArrayBuffer, ArrayBufferShared, Gc, MarkedVec, Object, Realm, ThrowCompletionOr, Trace, TypedArrayKind, Value, Vm,
    create_typed_array_on_buffer,
};

use super::file::File;
use super::file_range::{FileRange, FileReadError};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{BufferSource, ToJs, UsvString};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_if_abi, cell_into_abi};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, ToWorldValue};
use crate::encoding::text_decoder_stream::TextDecoderStream;
use crate::streams::readable_stream::ReadableStream;
use crate::streams::readable_stream_default_reader::{
    ReadAllBytesSteps, ReadableStreamDefaultReader, RustReadAllBytesSteps,
};

/// The result of get stream on a blob of the bytes in the realm, https://w3c.github.io/FileAPI/#blob-get-stream
fn web_blob_get_stream_of(realm: Gc<Realm>, bytes: &[u8]) -> Ref<ReadableStream> {
    let vm = Vm::of_this_thread();
    // 1. Let stream be a new ReadableStream created in blob’s relevant Realm.
    // NB: The realm may be that of another world than the main one, which the settings object does not tell apart.
    let stream = allocate(vm, |_| ReadableStream::new(realm));
    let settings_object = settings_object_of_realm(vm, realm);
    // SAFETY: The stream and the settings object are live, and LibWeb copies the bytes.
    unsafe { web_blob_set_up_stream(cell_into_abi(stream), settings_object.as_ptr(), ak::Span::new(bytes)) };
    stream
}

/// The result of get stream on a blob that refers to the range of a file, in the realm, whose chunks are read from the
/// file as the stream pulls, https://w3c.github.io/FileAPI/#blob-get-stream
fn web_blob_get_stream_of_file(realm: Gc<Realm>, range: &FileRange) -> Ref<ReadableStream> {
    let vm = Vm::of_this_thread();
    // 1. Let stream be a new ReadableStream created in blob’s relevant Realm.
    // NB: The realm is that of the call, as for the bytes in memory in web_blob_get_stream_of().
    let stream = allocate(vm, |_| ReadableStream::new(realm));
    let settings_object = settings_object_of_realm(vm, realm);
    let (grant, offset, length) = range.as_abi();
    // SAFETY: The stream, the settings object and the grant are live, and LibWeb takes its own reference to the grant.
    unsafe {
        web_blob_set_up_stream_of_file(cell_into_abi(stream), settings_object.as_ptr(), grant, offset, length);
    }
    stream
}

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
    fn web_blob_set_up_stream(stream: *mut c_void, settings_object: *mut c_void, bytes: ak::Span<'_, u8>);
    fn web_blob_set_up_stream_of_file(
        stream: *mut c_void,
        settings_object: *mut c_void,
        grant: *mut c_void,
        offset: u64,
        length: u64,
    );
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
pub(crate) struct ForeignBytes {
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

    pub(crate) fn as_slice(&self) -> &[u8] {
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

/// https://w3c.github.io/FileAPI/#dfn-byte-sequence
enum ByteSequence {
    Owned(Vec<u8>),
    Foreign(ForeignBytes),
    /// A range of a file that the user chose, which is read whenever the Blob is.
    File(FileRange),
}

impl ByteSequence {
    fn len(&self) -> u64 {
        match self {
            Self::Owned(bytes) => bytes.len() as u64,
            Self::Foreign(bytes) => bytes.as_slice().len() as u64,
            Self::File(range) => range.length(),
        }
    }

    fn in_memory(&self) -> Option<&[u8]> {
        match self {
            Self::Owned(bytes) => Some(bytes),
            Self::Foreign(bytes) => Some(bytes.as_slice()),
            Self::File(_) => None,
        }
    }

    /// The span bytes from the start on.
    fn slice(&self, start: u64, span: u64) -> Self {
        match self {
            // A slice of a file refers to its part of the file, which is read only when the slice is.
            Self::File(range) => Self::File(range.subrange(start, span)),
            byte_sequence => {
                let bytes = byte_sequence.in_memory().expect("the bytes are in memory");
                let (start, span) = (start as usize, span as usize);
                Self::Owned(bytes[start..start + span].to_vec())
            }
        }
    }
}

impl From<SharedBytes> for ByteSequence {
    fn from(bytes: SharedBytes) -> Self {
        match bytes {
            SharedBytes::Memory(bytes) => Self::Foreign(bytes),
            SharedBytes::File(range) => Self::File(range),
        }
    }
}

/// The bytes of a Blob as a reader has them: those in memory, or a copy read from the file the Blob refers to.
pub(crate) enum BlobBytes<'a> {
    InMemory(CellRef<'a, [u8]>),
    Read(Vec<u8>),
}

impl Deref for BlobBytes<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::InMemory(bytes) => bytes,
            Self::Read(bytes) => bytes,
        }
    }
}

impl BlobBytes<'_> {
    pub(crate) fn into_vec(self) -> Vec<u8> {
        match self {
            Self::InMemory(bytes) => bytes.to_vec(),
            Self::Read(bytes) => bytes,
        }
    }
}

/// The bytes of a Blob that a message carries to the Blobs it creates, which any thread can own.
pub(crate) enum SharedBytes {
    /// Immutable bytes in memory.
    Memory(ForeignBytes),
    /// A range of a file that this process can read, or one that could not be read as the message left another process.
    File(FileRange),
}

// SAFETY: The owner of bytes in memory holds a Core::ImmutableBytes, whose storage nothing writes and whose holders are
//         counted atomically, so any thread can read and destroy it. A file range is Send itself.
unsafe impl Send for SharedBytes {}

impl SharedBytes {
    /// Immutable bytes with a copy of the bytes, as a message from another process brings them, or None if they cannot
    /// be allocated.
    pub(crate) fn copy_of(bytes: &[u8]) -> Option<Self> {
        ForeignBytes::to_immutable(core::ptr::null(), bytes).map(Self::Memory)
    }

    /// The bytes as they leave the process: those of a file are read through the current realm, the realm of the agent
    /// that sends the message, and are unreadable if they cannot be.
    pub(crate) fn leaving_the_process(self) -> Self {
        self.in_memory_or_unreadable(Vm::of_this_thread().current_realm())
    }

    /// The bytes in memory: those of a file are read through the realm, and are unreadable if there is none or they
    /// cannot be read.
    pub(crate) fn in_memory_or_unreadable(self, realm: Option<Gc<Realm>>) -> Self {
        let Self::File(range) = self else {
            return self;
        };
        realm
            .and_then(|realm| range.read(realm).ok())
            .and_then(|bytes| Self::copy_of(&bytes))
            .unwrap_or_else(|| Self::File(FileRange::unreadable(range.length())))
    }

    /// The owner of the bytes in memory, which the caller hands over to C++.
    pub(crate) fn into_owner(self) -> *mut c_void {
        let Self::Memory(bytes) = self else {
            panic!("only bytes in memory are handed over to C++");
        };
        let owner = bytes.owner.as_ptr();
        core::mem::forget(bytes);
        owner
    }

    /// # Safety
    ///
    /// `owner` must be the owner of immutable bytes that C++ hands over, which nothing else destroys.
    pub(crate) unsafe fn from_owner(owner: *mut c_void) -> Self {
        let owner = NonNull::new(owner).expect("C++ hands over the owner of the bytes");
        // SAFETY: The caller hands the owner over.
        Self::Memory(unsafe { ForeignBytes::from_owner(owner) })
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
            ByteSequence::Foreign(bytes) => bytes.as_slice().len() / bytes.holder_count(),
            ByteSequence::File(_) => 0,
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

/// The bytes that processing blob parts results in, or as many bytes as there would be, which no read of succeeds, if
/// a part that refers to a file could not be read. A lone part that refers to a file results in the range of the file
/// that it refers to.
pub(crate) enum ProcessedBlobParts {
    Bytes(Vec<u8>),
    Unreadable(u64),
    File(FileRange),
}

// https://w3c.github.io/FileAPI/#process-blob-parts
pub(crate) fn process_blob_parts(
    realm: Gc<Realm>,
    blob_parts: &MarkedVec<'_, BlobPart>,
    options: &BlobPropertyBag,
) -> ProcessedBlobParts {
    // NB: A lone Blob that refers to a file is referred to rather than read, so that a Blob or File made of a file that
    //     the user chose does not read the whole file. Reading the result fails where reading that Blob would.
    if let [BlobPart::Blob(blob)] = &*blob_parts.values()
        && let Some(range) = blob.file_range()
    {
        return ProcessedBlobParts::File(range);
    }

    // 1. Let bytes be an empty sequence of bytes.
    let mut bytes = Vec::new();
    let mut unreadable_length = None;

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
            // AD-HOC: The spec does not say what happens when a Blob cannot be read, which one that refers to a file
            //         can fail to be. The resulting bytes then cannot be read either: the constructor does not throw,
            //         and reading the new Blob fails.
            BlobPart::Blob(blob) => match unreadable_length {
                Some(ref mut length) => *length = capped_unreadable_length(*length + blob.size_in_bytes()),
                None => match blob.read_bytes(realm) {
                    Ok(blob_bytes) => bytes.extend_from_slice(&blob_bytes),
                    Err(FileReadError) => unreadable_length = Some(blob.size_in_bytes()),
                },
            },
        }
    }

    // 3. Return bytes.
    match unreadable_length {
        Some(length) => ProcessedBlobParts::Unreadable(capped_unreadable_length(bytes.len() as u64 + length)),
        None => ProcessedBlobParts::Bytes(bytes),
    }
}

/// The length of bytes that cannot be read, which take no memory, so that nothing else bounds it. It is capped where
/// slicing, which takes byte positions as an i64, can still reach its end, as is the size of every Blob, so that adding
/// two of them cannot overflow.
fn capped_unreadable_length(length: u64) -> u64 {
    u64::min(length, i64::MAX as u64)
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

    /// A Blob that refers to a range of a file the user chose.
    pub(crate) fn with_file_range(range: FileRange, r#type: Utf16String) -> Self {
        Self {
            byte_sequence: RefCell::new(ByteSequence::File(range)),
            r#type,
        }
    }

    pub(crate) fn of_processed_blob_parts(parts: ProcessedBlobParts, r#type: Utf16String) -> Self {
        match parts {
            ProcessedBlobParts::Bytes(bytes) => Self::new(bytes, r#type),
            ProcessedBlobParts::Unreadable(length) => Self::with_file_range(FileRange::unreadable(length), r#type),
            ProcessedBlobParts::File(range) => Self::with_file_range(range, r#type),
        }
    }

    /// A Blob of the same bytes, with the type, which refers to the file that this one refers to rather than reading
    /// it.
    pub(crate) fn with_same_bytes(&self, r#type: Utf16String) -> Self {
        let byte_sequence = self.byte_sequence.borrow();
        Self {
            byte_sequence: RefCell::new(byte_sequence.slice(0, byte_sequence.len())),
            r#type,
        }
    }

    pub(crate) fn size_in_bytes(&self) -> u64 {
        self.byte_sequence.borrow().len()
    }

    /// The bytes if they are in memory, which they are unless the Blob refers to a file.
    pub(crate) fn bytes_in_memory(&self) -> Option<CellRef<'_, [u8]>> {
        CellRef::filter_map(self.byte_sequence.borrow(), ByteSequence::in_memory).ok()
    }

    /// The file range that the Blob refers to, if it refers to one.
    pub(crate) fn file_range(&self) -> Option<FileRange> {
        match &*self.byte_sequence.borrow() {
            ByteSequence::File(range) => Some(range.clone()),
            _ => None,
        }
    }

    /// The bytes of the Blob, which are read from the file it refers to, if it refers to one, through the realm.
    pub(crate) fn read_bytes(&self, realm: Gc<Realm>) -> Result<BlobBytes<'_>, FileReadError> {
        if let Some(bytes) = self.bytes_in_memory() {
            return Ok(BlobBytes::InMemory(bytes));
        }
        self.read_bytes_for(&settings_object_of_realm(Vm::of_this_thread(), realm))
    }

    /// The bytes of the Blob, which are read from the file it refers to, if it refers to one, over the connection to
    /// the Hub of the settings object's agent.
    pub(crate) fn read_bytes_for(
        &self,
        settings_object: &CppEnvironmentSettingsObject,
    ) -> Result<BlobBytes<'_>, FileReadError> {
        if let Some(bytes) = self.bytes_in_memory() {
            return Ok(BlobBytes::InMemory(bytes));
        }
        match self.file_range() {
            Some(range) => range.read_for(settings_object).map(BlobBytes::Read),
            None => Err(FileReadError),
        }
    }

    pub(crate) fn foreign_bytes_owner(&self) -> *mut c_void {
        match &*self.byte_sequence.borrow() {
            ByteSequence::Foreign(bytes) => bytes.owner.as_ptr(),
            _ => core::ptr::null_mut(),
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
        cx: &BrandedCallContext<'_>,
        blob_parts: Option<MarkedVec<'_, BlobPart>>,
        options: BlobPropertyBag,
    ) -> WebIdlResult<Self> {
        // 1. If invoked with zero parameters, return a new Blob object consisting of 0 bytes, with size set to 0, and
        //    with type set to the empty string.
        // NB: The steps below do that for a Blob constructed with zero parameters, whose options are an empty
        //     dictionary.

        // 2. Let bytes be the result of processing blob parts given blobParts and options.
        let bytes = match blob_parts {
            Some(blob_parts) => process_blob_parts(cx.realm(), &blob_parts, &options),
            None => ProcessedBlobParts::Bytes(Vec::new()),
        };

        // 3. If the type member of the options argument is not the empty string, run the following sub-steps:
        let r#type = if options.r#type.is_empty() {
            Utf16String::default()
        } else {
            type_from_options(&options.r#type)
        };

        // 4. Return a Blob object referring to bytes as its associated byte sequence, with its size set to the length
        //    of bytes, and its type set to the value of t from the substeps above.
        Ok(Self::of_processed_blob_parts(bytes, r#type))
    }

    // https://w3c.github.io/FileAPI/#dfn-size
    pub(crate) fn size(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(self.size_in_bytes())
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
        let original_size = i64::try_from(self.size_in_bytes()).unwrap_or(i64::MAX);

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
        let relative_start = u64::try_from(relative_start).expect("relativeStart is not negative");
        let span = u64::try_from(span).expect("span is not negative");
        Blob {
            byte_sequence: RefCell::new(self.byte_sequence.borrow().slice(relative_start, span)),
            r#type: relative_content_type,
        }
    }

    /// The result of get stream on the blob, in the realm, https://w3c.github.io/FileAPI/#blob-get-stream
    pub(crate) fn get_stream(&self, realm: Gc<Realm>) -> Ref<ReadableStream> {
        match self.file_range() {
            Some(range) => web_blob_get_stream_of_file(realm, &range),
            None => web_blob_get_stream_of(
                realm,
                &self
                    .bytes_in_memory()
                    .expect("the bytes of a Blob that is not a file are in memory"),
            ),
        }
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
            let text = unsafe {
                BufferSource::ArrayBuffer(bytes).with_bytes(|bytes| {
                    let (text, _) = UTF_8.decode_with_bom_removal(bytes);
                    Utf16String::from_utf8(&text)
                })
            };
            Ok(text.to_world_value(cx))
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

    /// Reads all bytes of a new stream of the blob in the realm, and then runs the steps with what they capture and
    /// the bytes, or none if reading them failed.
    pub(crate) fn read_all_bytes_then_run<C: Trace + Clone + 'static>(
        &self,
        vm: &Vm,
        realm: Gc<Realm>,
        captures: C,
        steps: fn(&Vm, C, Option<Vec<u8>>),
    ) {
        let steps = RustReadAllBytesSteps::new(vm, captures, steps);
        let stream = self.get_stream(realm);
        let Ok(reader) = ReadableStream::get_a_reader(stream, vm) else {
            return steps.failure_steps(vm);
        };
        ReadableStreamDefaultReader::read_all_bytes(vm, reader, ReadAllBytesSteps::Rust(steps));
    }

    pub(crate) fn serialize(&self, realm: Gc<Realm>, serialized: &mut SerializationWriter) -> WebIdlResult<()> {
        // FIXME: 1. Set serialized.[[SnapshotState]] to value’s snapshot state.

        // NON-STANDARD: FileAPI spec doesn't specify that type should be serialized, although
        //               to be conformant with other browsers this needs to be serialized.
        serialized.write_utf16_string(&self.r#type);

        // 2. Set serialized.[[ByteSequence]] to value’s underlying byte sequence.
        // NB: A message hands the Blobs it creates in this process the same immutable bytes, or the same range of a
        //     file. Its routes out of the process read them.
        if !serialized.is_for_storage() {
            let shared_bytes = serialized.shares_bytes().then(|| self.share_bytes()).flatten();
            serialized.write_bool(shared_bytes.is_some());
            if let Some(shared_bytes) = shared_bytes {
                serialized.write_shared_bytes(shared_bytes);
                return Ok(());
            }
        }
        // AD-HOC: Other records keep the bytes themselves rather than a reference to the file, so a file that cannot be
        //         read, or that changed since the user chose it, cannot be serialized.
        let bytes = self.read_bytes(realm)?;
        serialized.write_bytes(&bytes);
        Ok(())
    }

    pub(crate) fn deserialize(serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        // FIXME: 1. Set value’s snapshot state to serialized.[[SnapshotState]].

        // NON-STANDARD: FileAPI spec doesn't specify that type should be deserialized, although
        //               to be conformant with other browsers this needs to be deserialized.
        let r#type = serialized.read_utf16_string()?;

        // 2. Set value’s underlying byte sequence to serialized.[[ByteSequence]].
        if !serialized.is_for_storage() && serialized.read_bool()? {
            return Ok(Self {
                byte_sequence: RefCell::new(serialized.read_shared_bytes()?.into()),
                r#type,
            });
        }
        Ok(Self::new(serialized.read_bytes()?, r#type))
    }

    /// The bytes of the Blob for a message to share: the range of the file it refers to, or immutable bytes with its
    /// contents, which it refers to from then on. None if those cannot be allocated.
    fn share_bytes(&self) -> Option<SharedBytes> {
        let mut byte_sequence = self.byte_sequence.borrow_mut();
        let owner = match &*byte_sequence {
            ByteSequence::Owned(_) => core::ptr::null(),
            ByteSequence::Foreign(bytes) => bytes.owner.as_ptr().cast_const(),
            ByteSequence::File(range) => return Some(SharedBytes::File(range.clone())),
        };
        let bytes = byte_sequence.in_memory().expect("the bytes are in memory");
        let immutable_bytes = ForeignBytes::to_immutable(owner, bytes)?;
        let shared_bytes = SharedBytes::Memory(ForeignBytes::to_immutable(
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
        cx: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        _for_storage: bool,
    ) -> WebIdlResult<()> {
        self.serialize(cx.realm(), serialized)
    }

    fn deserialization_steps(_: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        Self::deserialize(serialized)
    }
}
