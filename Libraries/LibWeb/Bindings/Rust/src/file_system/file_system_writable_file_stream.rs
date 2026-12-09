/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FileSystemWritableFileStream, https://fs.spec.whatwg.org/#api-filesystemwritablefilestream

use core::cell::{Cell, RefCell};
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, PropertyKey, ThrowCompletionOr, Trace, Value, Vm};

use crate::bindings::conversions::{BufferSource, FromJs, ToJs, UsvString};
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::interface::{
    Inherits, Ref, Wrappable, allocate, create_dictionary_object, set_dictionary_member,
    with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::in_parallel;
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::file_api::blob::{AnyBlob, BlobPart};
use crate::file_api::file_range::FileReadError;
use crate::file_system::entry::{FileSystemError, LockedFile};
use crate::file_system::file_system_file_handle::FileSystemWritableFileStreamMode;
use crate::file_system::file_system_queue::exception_for;
use crate::storage_api::storage_manager::queue_a_storage_task;
use crate::streams::algorithms::{AbortAlgorithm, CloseAlgorithm, WriteAlgorithm};
use crate::streams::writable_stream::{WritableStream, acquire_writable_stream_default_writer};
use crate::streams::writable_stream_default_writer::{
    writable_stream_default_writer_release, writable_stream_default_writer_write,
};

/// The enumeration WriteCommandType of FileSystem/FileSystemWritableFileStream.idl.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteCommandType {
    Write,
    Seek,
    Truncate,
}

/// The dictionary WriteParams of FileSystem/FileSystemWritableFileStream.idl, whose members the bindings convert.
#[derive(Clone, Trace)]
pub(crate) struct WriteParams {
    #[gc(untraced)]
    pub(crate) r#type: WriteCommandType,
    #[gc(untraced)]
    pub(crate) size: Option<Option<u64>>,
    #[gc(untraced)]
    pub(crate) position: Option<Option<u64>>,
    pub(crate) data: Option<Option<BlobPart>>,
}

/// The union FileSystemWriteChunkType of FileSystem/FileSystemWritableFileStream.idl, whose members the bindings
/// convert.
#[derive(Clone, Trace)]
pub(crate) enum FileSystemWriteChunkType {
    BufferSource(BufferSource),
    Blob(AnyBlob),
    USVString(#[gc(untraced)] UsvString),
    WriteParams(WriteParams),
}

/// Without the generated bindings, which a build of the crate on its own leaves out, nothing converts a JS value to the
/// union. This stands in for the conversion so that the algorithm that uses it compiles.
#[cfg(not(web_idl_bindings))]
impl FromJs for FileSystemWriteChunkType {
    fn from_js(_: &Vm, _: Value) -> ThrowCompletionOr<Self> {
        unreachable!("a JS value has no conversion without the bindings")
    }
}

// https://fs.spec.whatwg.org/#filesystemwritablefilestream
#[derive(Trace)]
pub(crate) struct FileSystemWritableFileStream {
    /// What the object is as a WritableStream.
    /// NB: The stream is an object of its own, as the abstract operations of the Streams Standard work on the cell of
    ///     a WritableStream. Nothing but this object refers to it, and script only ever sees this object.
    stream: Ref<WritableStream>,
    // https://fs.spec.whatwg.org/#filesystemwritablefilestream-file
    // A FileSystemWritableFileStream has an associated [[file]] (a file entry).
    // https://fs.spec.whatwg.org/#filesystemwritablefilestream-buffer
    // A FileSystemWritableFileStream has an associated [[buffer]] (a byte sequence). It is initially empty.
    // NB: The [[buffer]] is a swap file that comes with the lock on the [[file]], and takes the place of the binary
    //     data of the [[file]] when the stream is closed. It is here until the lock is released, which happens when
    //     the stream is closed or aborted, when a write fails, or when the stream dies.
    #[gc(untraced)]
    buffer: RefCell<Option<LockedFile>>,
    // https://fs.spec.whatwg.org/#filesystemwritablefilestream-seekoffset
    // A FileSystemWritableFileStream has an associated [[seekOffset]] (a number). It is initially 0.
    #[gc(untraced)]
    seek_offset: Cell<u64>,
    // https://github.com/whatwg/fs/blob/main/proposals/MultipleReadersWriters.md
    #[gc(untraced)]
    mode: FileSystemWritableFileStreamMode,
}

impl Wrappable for FileSystemWritableFileStream {}

impl Inherits<WritableStream> for FileSystemWritableFileStream {
    fn parent(&self) -> &WritableStream {
        &self.stream
    }
}

/// The JS value of a member of a dictionary, which an IDL value of a nullable type converts to.
fn nullable_to_js<T>(value: Option<T>, to_js: impl FnOnce(T) -> ThrowCompletionOr<Value>) -> ThrowCompletionOr<Value> {
    value.map_or(Ok(Value::NULL), to_js)
}

fn blob_part_to_js(cx: &BrandedCallContext<'_>, data: BlobPart) -> ThrowCompletionOr<Value> {
    match data {
        BlobPart::BufferSource(buffer_source) => buffer_source_to_js(buffer_source),
        BlobPart::Blob(blob) => blob.to_js(cx),
        BlobPart::USVString(string) => string.to_js(cx),
    }
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "the conversions to a JS value are called as ones that can throw"
)]
fn buffer_source_to_js(buffer_source: BufferSource) -> ThrowCompletionOr<Value> {
    Ok(match buffer_source {
        BufferSource::ArrayBuffer(buffer) => Value::from_object(buffer.upcast::<Object>()),
        BufferSource::DataView(view) => Value::from_object(view.upcast::<Object>()),
        BufferSource::TypedArray(typed_array) => Value::from_object(typed_array.upcast::<Object>()),
    })
}

/// A FileSystemWriteChunkType converted to a JS value, which a chunk that is written to a writer is.
fn chunk_to_js(cx: &BrandedCallContext<'_>, chunk: FileSystemWriteChunkType) -> ThrowCompletionOr<Value> {
    let params = match chunk {
        FileSystemWriteChunkType::BufferSource(buffer_source) => return buffer_source_to_js(buffer_source),
        FileSystemWriteChunkType::Blob(blob) => return blob.to_js(cx),
        FileSystemWriteChunkType::USVString(string) => return string.to_js(cx),
        FileSystemWriteChunkType::WriteParams(params) => params,
    };
    let r#type = match params.r#type {
        WriteCommandType::Write => "write",
        WriteCommandType::Seek => "seek",
        WriteCommandType::Truncate => "truncate",
    };
    let object = create_dictionary_object(cx);
    let set_member = |name: &str, value: Value| set_dictionary_member(cx, object, &PropertyKey::from_utf8(name), value);
    // NB: The members are defined in the order of their identifiers, as the conversion of a dictionary defines them.
    if let Some(data) = params.data {
        set_member("data", nullable_to_js(data, |data| blob_part_to_js(cx, data))?)?;
    }
    if let Some(position) = params.position {
        set_member("position", nullable_to_js(position, |position| position.to_js(cx))?)?;
    }
    if let Some(size) = params.size {
        set_member("size", nullable_to_js(size, |size| size.to_js(cx))?)?;
    }
    set_member("type", UsvString::from_utf8(r#type).to_js(cx)?)?;
    Ok(Value::from_object(object))
}

impl FileSystemWriteChunkType {
    /// The Blob that the input writes, if its command is "write" and its data is a Blob.
    fn blob_to_write(&self) -> Option<&AnyBlob> {
        match self {
            Self::Blob(blob) => Some(blob),
            Self::WriteParams(WriteParams {
                r#type: WriteCommandType::Write,
                data: Some(Some(BlobPart::Blob(blob))),
                ..
            }) => Some(blob),
            _ => None,
        }
    }
}

/// What reading the Blob that a "write" command writes gave, if it refers to a file that the user chose, which is read
/// before the command runs.
#[derive(Clone, Default, Trace)]
struct BytesOfFile {
    #[gc(untraced)]
    bytes: Option<Rc<Result<Vec<u8>, FileReadError>>>,
}

/// What a step of the write a chunk algorithm rejects with.
enum WriteRejection {
    /// The input does not have the member that its command needs.
    MissingMember(&'static str),
    /// The data of a "write" command is null.
    NullData,
    /// The Blob of a "write" command refers to a file that cannot be read.
    UnreadableData,
    Error(FileSystemError),
}

impl FileSystemWritableFileStream {
    /// https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream in the realm of the context, given what
    /// taking the lock of a file entry with "shared" for the stream gave, which is the [[buffer]] of the stream.
    pub(crate) fn create(
        cx: &BrandedCallContext<'_>,
        buffer: LockedFile,
        mode: FileSystemWritableFileStreamMode,
    ) -> Ref<Self> {
        // 1. Let stream be a new FileSystemWritableFileStream in realm.
        // 2. Set stream's [[file]] to file.
        let writable_stream = WritableStream::allocate(cx.vm(), cx.realm());
        let stream = allocate(cx.vm(), |_| Self {
            stream: writable_stream,
            buffer: RefCell::new(Some(buffer)),
            seek_offset: Cell::new(0),
            mode,
        });

        // 3. Let writeAlgorithm be an algorithm which takes a chunk argument and returns the result of running the
        //    write a chunk algorithm with stream and chunk.
        let write_algorithm = WriteAlgorithm::FileSystemWritableFileStream(stream);

        // 4. Let closeAlgorithm be these steps:
        let close_algorithm = CloseAlgorithm::FileSystemWritableFileStream(stream);

        // 5. Let abortAlgorithm be these steps:
        let abort_algorithm = AbortAlgorithm::FileSystemWritableFileStream(stream);

        // 6. Let highWaterMark be 1.
        let high_water_mark = 1.0;

        // 7. Let sizeAlgorithm be an algorithm that returns 1.
        // 8. Set up stream with writeAlgorithm set to writeAlgorithm, closeAlgorithm set to closeAlgorithm,
        //    abortAlgorithm set to abortAlgorithm, highWaterMark set to highWaterMark, and sizeAlgorithm set to
        //    sizeAlgorithm.
        // NB: Setting a WritableStream up without a sizeAlgorithm sets it to an algorithm that returns 1.
        WritableStream::set_up(
            writable_stream,
            cx,
            write_algorithm,
            close_algorithm,
            abort_algorithm,
            high_water_mark,
        );

        // 9. Return stream.
        stream
    }

    /// What the object is as a WritableStream.
    pub(crate) fn stream(&self) -> Ref<WritableStream> {
        self.stream
    }

    /// The relevant global object of the stream.
    fn global(&self) -> Gc<Object> {
        // NB: The stream that the object is as a WritableStream has no wrapper, so its realm is asked.
        self.stream.realm().global_object()
    }

    /// Releases the lock on the [[file]], which the [[buffer]] takes the place of the binary data of first if `commit`
    /// is set.
    fn release_lock(&self, commit: bool) -> Result<(), FileSystemError> {
        let Some(buffer) = self.buffer.take() else {
            return Ok(());
        };
        let environment = relevant_settings_object(self.global());
        buffer.close(&environment, commit)
    }

    /// The closeAlgorithm of creating a new FileSystemWritableFileStream.
    pub(crate) fn close_algorithm(stream: Ref<Self>, cx: &BrandedCallContext<'_>) -> StoredPromise {
        // 1. Let closeResult be a new promise.
        let close_result = StoredPromise::create(cx.vm(), cx.realm());

        // 2. Enqueue the following steps to the file system queue:
        in_parallel(
            cx.vm(),
            cx.realm(),
            (stream, close_result),
            |vm, (stream, close_result)| {
                // 1. Let accessResult be the result of running file's query access given "readwrite".
                // NB: The access algorithms of the entries of a bucket file system always grant access.

                // 2. Queue a storage task with file's relevant global object to run these steps:
                let global = stream.global();
                queue_a_storage_task(vm, global, (stream, close_result), |vm, (stream, close_result)| {
                    let realm = stream.stream.realm();
                    with_temporary_execution_context_and_callbacks(realm, || {
                        with_call_context(vm, realm, |cx| {
                            // 1. If accessResult's permission state is not "granted", reject closeResult with a DOMException
                            //    of accessResult's error name and abort these steps.
                            // 2. Run implementation-defined malware scans and safe browsing checks. If these checks fail,
                            //    reject closeResult with an "AbortError" DOMException and abort these steps.

                            // 3. Set stream's [[file]]'s binary data to stream's [[buffer]]. If that throws an exception,
                            //    reject closeResult with that exception and abort these steps.

                            // 4. Enqueue the following steps to the file system queue:
                            //     1. Release the lock on stream's [[file]].
                            //     2. Queue a storage task with file's relevant global object to resolve closeResult with
                            //        undefined.
                            // NB: What keeps the entries sets the binary data and releases the lock in one step, whether the
                            //     binary data could be set or not.
                            let result = stream.release_lock(true);
                            match result {
                                Ok(()) => close_result.resolve(vm, world::Value::UNDEFINED),
                                Err(error) => close_result.reject_with_exception(vm, exception_for(cx, error)),
                            }
                        });
                    });
                });
            },
        );

        // 3. Return closeResult.
        close_result
    }

    /// The abortAlgorithm of creating a new FileSystemWritableFileStream.
    pub(crate) fn abort_algorithm(stream: Ref<Self>, cx: &BrandedCallContext<'_>) -> StoredPromise {
        // 1. Enqueue this step to the file system queue:
        //     1. Release the lock on stream's [[file]].
        // NB: Nothing but the lock of the file entry is touched by the step, so it runs here.
        // NB: Nothing is left to do about a lock that could not be released here, which dropping the buffer releases.
        let _ = stream.release_lock(false);

        // NB: The wrapper of an abortAlgorithm that returns nothing returns a promise resolved with undefined.
        StoredPromise::create_resolved(cx.vm(), cx.realm(), world::Value::UNDEFINED)
    }

    /// The steps of the storage task of the write a chunk algorithm, which return what it rejects p with.
    fn perform_write_command(
        &self,
        input: FileSystemWriteChunkType,
        bytes_of_file: &BytesOfFile,
    ) -> Result<(), WriteRejection> {
        // 2. Let command be input["type"] if input is a dictionary; otherwise "write".
        let command = match &input {
            FileSystemWriteChunkType::WriteParams(params) => params.r#type,
            _ => WriteCommandType::Write,
        };
        // NB: A stream whose lock is released is closed or errored, and is not written to.
        let buffer = self.buffer.borrow();
        let buffer = buffer.as_ref().ok_or(WriteRejection::Error(FileSystemError::Failed))?;
        let environment = relevant_settings_object(self.global());
        match command {
            // 3. If command is "write":
            WriteCommandType::Write => {
                // 1. If input is undefined or input is a dictionary and input["data"] does not exist, reject p with a
                //    TypeError and abort these steps.
                // 2. Let data be input["data"] if input is a dictionary; otherwise input.
                // 3. Let writePosition be stream's [[seekOffset]].
                // 4. If input is a dictionary and input["position"] exists, set writePosition to input["position"].
                let mut write_position = self.seek_offset.get();
                let data = match input {
                    FileSystemWriteChunkType::BufferSource(buffer_source) => BlobPart::BufferSource(buffer_source),
                    FileSystemWriteChunkType::Blob(blob) => BlobPart::Blob(blob),
                    FileSystemWriteChunkType::USVString(string) => BlobPart::USVString(string),
                    FileSystemWriteChunkType::WriteParams(params) => {
                        // NB: A member whose value is null has no value to use, so it is as one that does not exist.
                        if let Some(Some(position)) = params.position {
                            write_position = position;
                        }
                        match params.data {
                            Some(Some(data)) => data,
                            Some(None) => return Err(WriteRejection::NullData),
                            None => return Err(WriteRejection::MissingMember("data")),
                        }
                    }
                };

                // 5. Let oldSize be stream's [[buffer]]'s length.
                // 6. If data is a BufferSource, let dataBytes be a copy of data.
                // 7. Otherwise, if data is a Blob:
                //     1. Let dataBytes be the result of performing the read operation on data. If this throws an
                //        exception, reject p with that exception and abort these steps.
                // 8. Otherwise:
                //     1. Assert: data is a USVString.
                //     2. Let dataBytes be the result of UTF-8 encoding data.
                // 9. If writePosition is larger than oldSize, append writePosition - oldSize 0x00 (NUL) bytes to the
                //    end of stream's [[buffer]].
                // 10. Let head be a byte sequence containing the first writePosition bytes of stream's [[buffer]].
                // 11. Let tail be an empty byte sequence.
                // 12. If writePosition + data's length is smaller than oldSize:
                //     1. Let tail be a byte sequence containing the last oldSize - (writePosition + data's length)
                //        bytes of stream's [[buffer]].
                // 13. Set stream's [[buffer]] to the concatenation of head, data and tail.
                // 14. If the operations modifying stream's [[buffer]] in the previous steps failed due to exceeding
                //     the storage quota, reject p with a QuotaExceededError and abort these steps, leaving stream's
                //     [[buffer]] unmodified.
                // NB: The bytes of the data are written into the [[buffer]] in place. The storage quota is charged for
                //     what the [[buffer]] grows by first.
                let write = |data_bytes: &[u8]| {
                    buffer.write_at(write_position, data_bytes)?;
                    Ok(data_bytes.len() as u64)
                };
                let ensure_capacity = |data_length: usize| {
                    buffer.ensure_capacity(&environment, write_position.saturating_add(data_length as u64))
                };
                let data_length = match data {
                    BlobPart::BufferSource(buffer_source) => {
                        let extent = buffer_source.extent();
                        let data_length = if extent.buffer.is_detached() {
                            0
                        } else {
                            extent.byte_length
                        };
                        ensure_capacity(data_length).and_then(|()| {
                            // SAFETY: Writing the bytes neither runs script nor allocates a cell.
                            unsafe { buffer_source.with_bytes(write) }
                        })
                    }
                    BlobPart::Blob(blob) => {
                        // NB: A Blob that refers to a file the user chose was read before this task.
                        let in_memory;
                        let data_bytes = match &bytes_of_file.bytes {
                            Some(read) => read.as_deref().map_err(|_| WriteRejection::UnreadableData)?,
                            None => {
                                in_memory = blob
                                    .bytes_in_memory()
                                    .expect("the bytes of a Blob that is not a file are in memory");
                                &*in_memory
                            }
                        };
                        ensure_capacity(data_bytes.len()).and_then(|()| write(data_bytes))
                    }
                    BlobPart::USVString(string) => {
                        let data_bytes = string.to_utf8();
                        ensure_capacity(data_bytes.len()).and_then(|()| write(data_bytes.as_bytes()))
                    }
                }
                .map_err(WriteRejection::Error)?;

                // 15. Set stream's [[seekOffset]] to writePosition + data's length.
                self.seek_offset.set(write_position + data_length);

                // 16. Resolve p.
            }
            // 4. Otherwise, if command is "seek":
            WriteCommandType::Seek => {
                // 1. Assert: chunk is a dictionary.
                let FileSystemWriteChunkType::WriteParams(params) = input else {
                    unreachable!("the command of an input that is not a dictionary is \"write\"");
                };

                // 2. If chunk["position"] does not exist, reject p with a TypeError and abort these steps.
                // NB: A member whose value is null has no value to use, so it is as one that does not exist.
                let position = params
                    .position
                    .flatten()
                    .ok_or(WriteRejection::MissingMember("position"))?;

                // 3. Set stream's [[seekOffset]] to chunk["position"].
                self.seek_offset.set(position);

                // 4. Resolve p.
            }
            // 5. Otherwise, if command is "truncate":
            WriteCommandType::Truncate => {
                // 1. Assert: chunk is a dictionary.
                let FileSystemWriteChunkType::WriteParams(params) = input else {
                    unreachable!("the command of an input that is not a dictionary is \"write\"");
                };

                // 2. If chunk["size"] does not exist, reject p with a TypeError and abort these steps.
                // NB: A member whose value is null has no value to use, so it is as one that does not exist.
                // 3. Let newSize be chunk["size"].
                let new_size = params.size.flatten().ok_or(WriteRejection::MissingMember("size"))?;

                // 4. Let oldSize be stream's [[buffer]]'s length.
                // 5. If newSize is larger than oldSize:
                //     1. Set stream's [[buffer]] to a byte sequence formed by concating stream's [[buffer]] with a
                //        byte sequence containing newSize-oldSize 0x00 bytes.
                //     2. If the operation in the previous step failed due to exceeding the storage quota, reject p
                //        with a QuotaExceededError and abort these steps, leaving stream's [[buffer]] unmodified.
                // 6. Otherwise, if newSize is smaller than oldSize:
                //     1. Set stream's [[buffer]] to a byte sequence containing the first newSize bytes in stream's
                //        [[buffer]].
                buffer.truncate(&environment, new_size).map_err(WriteRejection::Error)?;

                // 7. If stream's [[seekOffset]] is bigger than newSize, set stream's [[seekOffset]] to newSize.
                if self.seek_offset.get() > new_size {
                    self.seek_offset.set(new_size);
                }

                // 8. Resolve p.
            }
        }
        Ok(())
    }

    /// Writes the chunk, an IDL value, to a writer that the method gets for the stream, as write(), seek() and
    /// truncate() do.
    fn write_chunk_to_a_writer(
        &self,
        cx: &BrandedCallContext<'_>,
        chunk: FileSystemWriteChunkType,
    ) -> WebIdlResult<StoredPromise> {
        let chunk = chunk_to_js(cx, chunk)?;

        // 1. Let writer be the result of getting a writer for this.
        let writer = acquire_writable_stream_default_writer(cx, self.stream)?;

        // 2. Let result be the result of writing a chunk to writer given data.
        let result = writable_stream_default_writer_write(cx.vm(), writer, chunk);

        // 3. Release writer.
        writable_stream_default_writer_release(cx.vm(), writer);

        // 4. Return result.
        Ok(result)
    }

    // https://fs.spec.whatwg.org/#dom-filesystemwritablefilestream-write
    pub(crate) fn write<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        data: FileSystemWriteChunkType,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.write_chunk_to_a_writer(cx, data)?.load(cx))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemwritablefilestream-seek
    pub(crate) fn seek<'w>(&self, cx: &mut BrandedCallContext<'w>, position: u64) -> WebIdlResult<world::Promise<'w>> {
        // 2. Let result be the result of writing a chunk to writer given «[ "type" → "seek", "position" → position ]».
        let result = self.write_chunk_to_a_writer(
            cx,
            FileSystemWriteChunkType::WriteParams(WriteParams {
                r#type: WriteCommandType::Seek,
                size: None,
                position: Some(Some(position)),
                data: None,
            }),
        )?;
        Ok(result.load(cx))
    }

    // https://github.com/whatwg/fs/blob/main/proposals/MultipleReadersWriters.md
    pub(crate) fn mode(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<FileSystemWritableFileStreamMode> {
        Ok(self.mode)
    }

    // https://fs.spec.whatwg.org/#dom-filesystemwritablefilestream-truncate
    pub(crate) fn truncate<'w>(&self, cx: &mut BrandedCallContext<'w>, size: u64) -> WebIdlResult<world::Promise<'w>> {
        // 2. Let result be the result of writing a chunk to writer given «[ "type" → "truncate", "size" → size ]».
        let result = self.write_chunk_to_a_writer(
            cx,
            FileSystemWriteChunkType::WriteParams(WriteParams {
                r#type: WriteCommandType::Truncate,
                size: Some(Some(size)),
                position: None,
                data: None,
            }),
        )?;
        Ok(result.load(cx))
    }
}

/// https://fs.spec.whatwg.org/#write-a-chunk
pub(crate) fn write_a_chunk(
    cx: &BrandedCallContext<'_>,
    stream: Ref<FileSystemWritableFileStream>,
    chunk: Value,
) -> StoredPromise {
    // 1. Let input be the result of converting chunk to a FileSystemWriteChunkType. If this throws an exception, then
    //    return a promise rejected with that exception.
    let input = match FileSystemWriteChunkType::from_js(cx.vm(), chunk) {
        Ok(input) => input,
        Err(throw) => {
            // AD-HOC: The stream is errored by the promise that is rejected here, so it will never be closed, and
            //         nothing else would release the lock on its [[file]].
            let _ = stream.release_lock(false);
            return StoredPromise::create_rejected(cx.vm(), cx.realm(), throw.value());
        }
    };

    // 2. Let p be a new promise.
    let p = StoredPromise::create(cx.vm(), cx.realm());

    // 3. Enqueue the following steps to the file system queue:
    in_parallel(cx.vm(), cx.realm(), (stream, p, input), |vm, (stream, p, input)| {
        // AD-HOC: A Blob that the input writes, which refers to a file that the user chose, is read through a stream
        //         before the storage task is queued rather than in it, so that the task does not wait for the file.
        let blob_of_file = input
            .blob_to_write()
            .filter(|blob| blob.bytes_in_memory().is_none())
            .cloned();
        let Some(blob) = blob_of_file else {
            queue_the_write_command(vm, stream, p, input, BytesOfFile::default());
            return;
        };
        let realm = stream.stream.realm();
        blob.read_all_bytes_then_run(vm, realm, (stream, p, input), |vm, (stream, p, input), bytes| {
            let bytes_of_file = BytesOfFile {
                bytes: Some(Rc::new(bytes.ok_or(FileReadError))),
            };
            queue_the_write_command(vm, stream, p, input, bytes_of_file);
        });
    });

    // 4. Return p.
    p
}

/// Steps 3.1 and 3.2 of https://fs.spec.whatwg.org/#write-a-chunk, given what reading the Blob that the input writes
/// gave, if it refers to a file.
fn queue_the_write_command(
    vm: &Vm,
    stream: Ref<FileSystemWritableFileStream>,
    p: StoredPromise,
    input: FileSystemWriteChunkType,
    bytes_of_file: BytesOfFile,
) {
    // 1. Let accessResult be the result of running stream's [[file]]'s query access given "readwrite".
    // NB: The access algorithms of the entries of a bucket file system always grant access.

    // 2. Queue a storage task with stream's relevant global object to run these steps:
    let global = stream.global();
    queue_a_storage_task(
        vm,
        global,
        (stream, p, input, bytes_of_file),
        |vm, (stream, p, input, bytes_of_file)| {
            let realm = stream.stream.realm();
            with_temporary_execution_context_and_callbacks(realm, || {
                with_call_context(vm, realm, |cx| {
                    // 1. If accessResult's permission state is not "granted", reject p with a DOMException of
                    //    accessResult's error name and abort these steps.
                    match stream.perform_write_command(input, &bytes_of_file) {
                        Ok(()) => p.resolve(vm, world::Value::UNDEFINED),
                        Err(rejection) => {
                            let exception = match rejection {
                                // AD-HOC: The standard has a TypeError here, which is not what is thrown elsewhere,
                                //         nor what web-platform-tests expects. See https://github.com/whatwg/fs/issues/168
                                WriteRejection::MissingMember(member) => Exception::Dom(
                                    "SyntaxError",
                                    Utf16String::from_utf8(&format!("The write command needs the member '{member}'")),
                                ),
                                WriteRejection::NullData => {
                                    Exception::type_error("The data of a write command is null")
                                }
                                WriteRejection::UnreadableData => FileReadError.into(),
                                WriteRejection::Error(error) => exception_for(cx, error),
                            };
                            // AD-HOC: The stream is errored by the promise that is rejected here, so it will never be
                            //         closed, and nothing else would release the lock on its [[file]].
                            let _ = stream.release_lock(false);
                            p.reject_with_exception(vm, exception);
                        }
                    }
                });
            });
        },
    );
}
