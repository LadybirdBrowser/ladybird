/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry lists of form submission, which libweb_rust constructs, see Rust/src/html/form_submission.rs, through the
//! functions here, and their serializations, which form submission and the bodies of Fetch send,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-algorithm
//!
//! libweb_rust cannot name this crate, so it holds an entry list as the trait that it is here, and creates one through
//! the operations registered with it. An entry list that libweb_rust holds is the FormData object that is associated
//! with it, kept alive by a root, so that the formdata event fires with the object that the entries are appended to, and
//! so that the FormData constructor takes the clone that the construction returns as its new object.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16String, Utf16StringUnits};
use encoding_rs::{EncoderResult, Encoding, UTF_8};
use libjs_rust::api::{CellRoot, DeferGc, EmbedderCell, Vm};
use liburl_rust::url::{UrlInput, form_urlencoded};
use libweb_rust::dom::bindings::{
    EntryList as EntryListSteps, EntryListOps, EntryListSerialization, InterfaceObjectRef, register_entry_list_ops,
};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Inherits, Ref, Wrapped, allocate, interface_cell, interface_object_ref};
use crate::file_api::exports::any_blob_from_abi;
use crate::file_api::file::File;
use crate::xhr::exports::EntryAbi;
use crate::xhr::form_data::{Entry, FormData, FormDataEntryValue, StringOrBlob, create_an_entry, file_property_bag};

/// An entry list that libweb_rust holds, see the module documentation.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#entry-list
pub(crate) struct EntryList {
    vm: NonNull<Vm>,
    form_data: CellRoot<EmbedderCell<Wrapped<FormData>>>,
}

impl EntryList {
    /// A new entry list, whose FormData object `create` creates while collections wait.
    fn new(vm: &Vm, create: impl FnOnce(&DeferGc<'_>) -> FormData) -> Self {
        let form_data = allocate(vm, create);
        Self {
            vm: NonNull::from(vm),
            form_data: CellRoot::new(form_data),
        }
    }

    fn vm(&self) -> &Vm {
        // SAFETY: The VM outlives every cell of its heap, and so every entry list.
        unsafe { self.vm.as_ref() }
    }

    fn form_data(&self) -> Ref<FormData> {
        self.form_data.cell()
    }

    fn append(&self, entry: Entry) {
        self.form_data().push_entry(self.vm(), entry);
    }

    /// The entry list that into_raw() handed out.
    ///
    /// # Safety
    ///
    /// `list` must be what into_raw() returned, which nothing uses after.
    unsafe fn from_raw(list: NonNull<c_void>) -> Box<Self> {
        // SAFETY: Guaranteed by the caller.
        unsafe { Box::from_raw(list.cast().as_ptr()) }
    }
}

/// The VM whose heap `node` lives in.
fn vm_of_node(node: &NodeCell) -> &Vm {
    // SAFETY: A node is a cell of the heap of the VM, which creates the heap with itself as the context and outlives
    //         every cell in it.
    unsafe { &*libgc_api::capi::gc_cell_heap_context(core::ptr::from_ref(node).cast()).cast::<Vm>() }
}

impl EntryListSteps for EntryList {
    fn append_string(&self, name: &Utf16String, value: &Utf16String) {
        self.append(create_an_entry(
            self.vm(),
            name,
            StringOrBlob::String(value.clone()),
            None,
        ));
    }

    fn append_file(&self, name: &Utf16String, file: InterfaceObjectRef) {
        self.append(create_an_entry(
            self.vm(),
            name,
            StringOrBlob::Blob(any_blob_from_abi(interface_cell(&file))),
            None,
        ));
    }

    fn append_empty_file(&self, name: &Utf16String) {
        let options = file_property_bag(Utf16String::from_ascii(b"application/octet-stream"), None);
        let file = File::create(Vec::new(), Utf16String::default(), &options);
        let file = allocate(self.vm(), |_| file);
        self.append((UsvString::from_utf16_string(name), FormDataEntryValue::File(file)));
    }

    fn append_entries(&self, form_data: InterfaceObjectRef) {
        let form_data = interface_cell(&form_data).object::<FormData>();
        for entry in form_data.entry_list().iter() {
            self.append(entry.clone());
        }
    }

    fn form_data(&self) -> InterfaceObjectRef {
        interface_object_ref(self.form_data.cell())
    }

    fn clone_list(&self) -> Box<dyn EntryListSteps> {
        let form_data = self.form_data();
        Box::new(Self::new(self.vm(), |defer_gc| {
            FormData::new(defer_gc, form_data.entry_list().clone())
        }))
    }

    fn serialize(&self, serialization: EntryListSerialization, encoding: &Utf16String) -> (Vec<u8>, String) {
        let encoding = encoding_for_byte_serialization(encoding);
        let form_data = self.form_data();
        let entry_list = form_data.entry_list();
        match serialization {
            EntryListSerialization::UrlEncoded => (
                urlencoded_serialize(&convert_to_a_list_of_name_value_pairs(&entry_list), encoding).into_bytes(),
                String::new(),
            ),
            EntryListSerialization::MultipartFormData => multipart_form_data_encode(&entry_list, encoding),
            EntryListSerialization::TextPlain => {
                let body = text_plain_encode(&convert_to_a_list_of_name_value_pairs(&entry_list));
                let mut bytes = Vec::new();
                encode(&body, encoding, &mut bytes);
                (bytes, String::new())
            }
            EntryListSerialization::TextPlainPercentEncoded => {
                let body = text_plain_encode(&convert_to_a_list_of_name_value_pairs(&entry_list));
                (
                    liburl_rust::url::utf8_percent_encode_path(body.as_str()).into_bytes(),
                    String::new(),
                )
            }
        }
    }

    fn into_raw(self: Box<Self>) -> NonNull<c_void> {
        NonNull::from(Box::leak(self)).cast()
    }
}

/// Registers what these bindings do for form submission, which each agent does as it starts.
pub(crate) fn register() {
    register_entry_list_ops(EntryListOps {
        create,
        get_an_encoding,
    });
}

/// A new empty entry list, for the construction of an entry list for `form`.
fn create(form: &NodeCell) -> Box<dyn EntryListSteps> {
    Box::new(EntryList::new(vm_of_node(form), |defer_gc| {
        FormData::new(defer_gc, Vec::new())
    }))
}

/// Hands a copy of each entry of `list`, which C++ hands over, to `on_entry` with `context`, which takes it, and
/// destroys the list.
///
/// # Safety
///
/// `list` must be an entry list that C++ hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_entry_list_take(
    list: NonNull<c_void>,
    context: *mut c_void,
    on_entry: unsafe extern "C" fn(context: *mut c_void, entry: EntryAbi),
) {
    // SAFETY: Guaranteed by the caller.
    let list = unsafe { EntryList::from_raw(list) };
    let form_data = list.form_data();
    for entry in form_data.entry_list().iter() {
        // SAFETY: The callback takes the entry, whose File the list keeps alive until it returns.
        unsafe { on_entry(context, EntryAbi::from_entry(entry)) };
    }
}

/// The name of the encoding that `label` gets, or of its output encoding where `output` is true, or none where `label`
/// gets no encoding.
/// https://encoding.spec.whatwg.org/#concept-encoding-get
/// https://encoding.spec.whatwg.org/#get-an-output-encoding
fn get_an_encoding(label: &Utf16String, output: bool) -> Option<Utf16String> {
    let encoding = libtextcodec_rust::encoding_for_label(label.as_units())?;
    let encoding = if output { encoding.output_encoding() } else { encoding };
    Some(Utf16String::from_ascii(encoding.name().as_bytes()))
}

/// The encoding that the serializations of form submission encode with, given `encoding`, the name of the one that
/// picking an encoding for the form resulted in: its output encoding.
fn encoding_for_byte_serialization(encoding: &Utf16String) -> &'static Encoding {
    libtextcodec_rust::encoding_for_label(encoding.as_units()).map_or(UTF_8, Encoding::output_encoding)
}

/// The string of `units`, with U+FFFD in place of every surrogate that is not part of a pair.
fn to_utf8(units: Utf16StringUnits<'_>) -> String {
    match units {
        Utf16StringUnits::Ascii(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        Utf16StringUnits::Latin1(bytes) => bytes.iter().map(|&byte| char::from(byte)).collect(),
        Utf16StringUnits::Utf16(code_units) => String::from_utf16_lossy(code_units),
    }
}

/// `value`, with every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of U+000A (LF) not
/// preceded by U+000D (CR), replaced by a string consisting of U+000D (CR) and U+000A (LF).
fn normalize_line_breaks(value: String) -> String {
    let bytes = value.as_bytes();
    if !bytes.iter().any(|&byte| byte == b'\r' || byte == b'\n') {
        return value;
    }
    let mut output = String::with_capacity(value.len());
    let mut chunk_start = 0;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte != b'\r' && byte != b'\n' {
            index += 1;
            continue;
        }
        output.push_str(&value[chunk_start..index]);
        output.push_str("\r\n");
        index += if byte == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            2
        } else {
            1
        };
        chunk_start = index;
    }
    output.push_str(&value[chunk_start..]);
    output
}

/// Appends the result of encoding `input` with `encoding` to `output`, with an HTML numeric character reference in
/// place of each code point that `encoding` cannot encode.
/// https://encoding.spec.whatwg.org/#encode
fn encode(input: &str, encoding: &'static Encoding, output: &mut Vec<u8>) {
    if encoding == UTF_8 {
        output.extend_from_slice(input.as_bytes());
        return;
    }
    let mut encoder = encoding.new_encoder();
    let mut total_read = 0;
    let mut buffer = [0u8; 4096];
    loop {
        let (result, read, written) =
            encoder.encode_from_utf8_without_replacement(&input[total_read..], &mut buffer, true);
        total_read += read;
        output.extend_from_slice(&buffer[..written]);
        match result {
            EncoderResult::InputEmpty => return,
            EncoderResult::OutputFull => {}
            EncoderResult::Unmappable(character) => {
                output.extend_from_slice(format!("&#{};", u32::from(character)).as_bytes());
            }
        }
    }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#convert-to-a-list-of-name-value-pairs
fn convert_to_a_list_of_name_value_pairs(entry_list: &[Entry]) -> Vec<(String, String)> {
    // 1. Let list be an empty list of name-value pairs.
    // 2. For each entry of entry list:
    // 3. Return list.
    entry_list
        .iter()
        .map(|(name, value)| {
            // 1. Let name be entry's name, with every occurrence of U+000D (CR) not followed by U+000A (LF), and every
            //    occurrence of U+000A (LF) not preceded by U+000D (CR), replaced by a string consisting of U+000D (CR)
            //    and U+000A (LF).
            let name = normalize_line_breaks(name.to_utf8());

            // 2. If entry's value is a File object, then let value be entry's value's name. Otherwise, let value be
            //    entry's value.
            let value = match value {
                FormDataEntryValue::File(file) => to_utf8(file.name_string().as_units()),
                FormDataEntryValue::USVString(string) => string.to_utf8(),
            };

            // 3. Replace every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of U+000A
            //    (LF) not preceded by U+000D (CR), in value, by a string consisting of U+000D (CR) and U+000A (LF).
            let value = normalize_line_breaks(value);

            // 4. Append to list a new name-value pair whose name is name and whose value is value.
            (name, value)
        })
        .collect()
}

/// https://url.spec.whatwg.org/#concept-urlencoded-serializer
fn urlencoded_serialize(pairs: &[(String, String)], encoding: &'static Encoding) -> String {
    form_urlencoded::serialize(
        pairs
            .iter()
            .map(|(name, value)| (UrlInput::Utf8(name), UrlInput::Utf8(value))),
        encoding,
    )
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#text/plain-encoding-algorithm
fn text_plain_encode(pairs: &[(String, String)]) -> String {
    // 1. Let result be the empty string.
    let mut result = String::new();

    // 2. For each pair in pairs:
    for (name, value) in pairs {
        // 1. Append pair's name to result.
        result.push_str(name);

        // 2. Append a single U+003D EQUALS SIGN character (=) to result.
        result.push('=');

        // 3. Append pair's value to result.
        result.push_str(value);

        // 4. Append a U+000D CARRIAGE RETURN (CR) U+000A LINE FEED (LF) character pair to result.
        result.push_str("\r\n");
    }

    // 3. Return result.
    result
}

/// Appends `value` to `output`, with every 0x0A (LF) byte replaced by `%0A`, 0x0D (CR) by `%0D` and 0x22 (") by `%22`.
fn append_escaping_line_feed_carriage_return_and_double_quote(value: &[u8], output: &mut Vec<u8>) {
    for &byte in value {
        match byte {
            b'\n' => output.extend_from_slice(b"%0A"),
            b'\r' => output.extend_from_slice(b"%0D"),
            b'"' => output.extend_from_slice(b"%22"),
            _ => output.push(byte),
        }
    }
}

/// The result of running the multipart/form-data encoding algorithm with `entry_list` and `encoding`, with the
/// multipart/form-data boundary string that it generates.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#multipart/form-data-encoding-algorithm
pub(crate) fn multipart_form_data_encode(entry_list: &[Entry], encoding: &'static Encoding) -> (Vec<u8>, String) {
    // The boundary used by the user agent in generating the return value of this algorithm is the multipart/form-data
    // boundary string.
    let mut random = [0u8; 8];
    libcrypto_rust::fill_with_random(&mut random).expect("the system provides random bytes");
    let boundary = format!("---------------------------{}", u64::from_ne_bytes(random));

    let mut output = Vec::new();
    let mut encoded = Vec::new();

    // 1. For each entry of entry list:
    for (name, value) in entry_list {
        output.extend_from_slice(b"--");
        output.extend_from_slice(boundary.as_bytes());
        output.extend_from_slice(b"\r\n");

        // Replace every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of U+000A (LF) not
        // preceded by U+000D (CR) by a string consisting of a U+000D (CR) and U+000A (LF).
        let name = normalize_line_breaks(name.to_utf8());

        // Field names, field values for non-file fields, and filenames for file fields, in the generated
        // multipart/form-data resource must be set to the result of encoding the corresponding entry's name or value
        // with encoding, converted to a byte sequence.
        // For field names and filenames for file fields, the result of the encoding in the previous bullet point must
        // be escaped by replacing any 0x0A (LF) bytes with the byte sequence `%0A`, 0x0D (CR) with `%0D` and 0x22 (")
        // with `%22`. The user agent must not perform any other escapes.
        encoded.clear();
        encode(&name, encoding, &mut encoded);
        output.extend_from_slice(b"Content-Disposition: form-data; name=\"");
        append_escaping_line_feed_carriage_return_and_double_quote(&encoded, &mut output);
        output.push(b'"');

        match value {
            FormDataEntryValue::File(file) => {
                encoded.clear();
                encode(&to_utf8(file.name_string().as_units()), encoding, &mut encoded);
                output.extend_from_slice(b"; filename=\"");
                append_escaping_line_feed_carriage_return_and_double_quote(&encoded, &mut output);
                output.extend_from_slice(b"\"\r\n");

                // The parts of the generated multipart/form-data resource that correspond to file fields must have a
                // `Content-Type` header specified.
                // RFC7578: If the contents of a file are to be sent, the file data SHOULD be labeled with an
                //          appropriate media type, if known, or "application/octet-stream".
                let blob = file.parent();
                output.extend_from_slice(b"Content-Type: ");
                if blob.type_string().is_empty() {
                    output.extend_from_slice(b"application/octet-stream");
                } else {
                    output.extend_from_slice(to_utf8(blob.type_string().as_units()).as_bytes());
                }
                output.extend_from_slice(b"\r\n\r\n");
                output.extend_from_slice(&blob.raw_bytes());
                output.extend_from_slice(b"\r\n");
            }
            FormDataEntryValue::USVString(string) => {
                // Replace every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of U+000A
                // (LF) not preceded by U+000D (CR) by a string consisting of a U+000D (CR) and U+000A (LF).
                let value = normalize_line_breaks(string.to_utf8());
                output.extend_from_slice(b"\r\n\r\n");
                encode(&value, encoding, &mut output);
                output.extend_from_slice(b"\r\n");
            }
        }
    }
    output.extend_from_slice(b"--");
    output.extend_from_slice(boundary.as_bytes());
    output.extend_from_slice(b"--\r\n");

    // 2. Return the byte sequence resulting from encoding the entry list using the rules described by RFC 7578,
    //    Returning Values from Forms: multipart/form-data, given the following conditions: [RFC7578]
    (output, boundary)
}
