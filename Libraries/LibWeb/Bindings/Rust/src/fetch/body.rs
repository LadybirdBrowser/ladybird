/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Body interface mixin, https://fetch.spec.whatwg.org/#body-mixin, whose members Request and Response run on
//! their body.

use core::ffi::c_void;

use ak::Utf16String;
use libhttp_rust::http::{is_header_name, is_http_tab_or_space};
use libjs_rust::api::{MarkedVec, Vm};
use liburl_rust::url::form_urlencoded;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Ref, allocate, cell_into_abi};
use crate::bindings::promise::WebIdlPromise;
use crate::bindings::{CallContext, Exception, MustNotThrow, WebIdlResult};
use crate::encoding::text_decoder_stream::TextDecoderStream;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::CppRequest;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::file_api::file::File;
use crate::streams::algorithms::{CancelAlgorithm, PullAlgorithm, StartAlgorithm};
use crate::streams::readable_stream::{
    ReadableStream, create_readable_stream, is_readable_stream_locked, readable_stream_close,
};
use crate::xhr::form_data::{Entry, FormData, FormDataEntryValue, file_property_bag};

unsafe extern "C" {
    fn web_fetch_consume_body(
        promise: *mut c_void,
        body: *mut c_void,
        r#type: u8,
        request: *mut c_void,
        response: *mut c_void,
    );
}

/// What consuming a body converts its bytes to, which a member of the mixin picks.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum ConsumeBodyType {
    ArrayBuffer,
    Blob,
    Bytes,
    FormData,
    Json,
    Text,
}

// https://fetch.spec.whatwg.org/#body-unusable
pub(crate) fn is_unusable(body: Option<&CppBody>) -> bool {
    // An object including the Body interface mixin is said to be unusable if its body is non-null and its body’s
    // stream is disturbed or locked.
    body.is_some_and(|body| {
        let stream = body.stream();
        stream.disturbed() || is_readable_stream_locked(stream)
    })
}

// https://fetch.spec.whatwg.org/#dom-body-body
pub(crate) fn body(body: Option<&CppBody>) -> Option<Ref<ReadableStream>> {
    // The body getter steps are to return null if this’s body is null; otherwise this’s body’s stream.
    body.map(CppBody::stream)
}

// https://fetch.spec.whatwg.org/#dom-body-bodyused
pub(crate) fn body_used(body: Option<&CppBody>) -> bool {
    // The bodyUsed getter steps are to return true if this’s body is non-null and this’s body’s stream is disturbed;
    // otherwise false.
    body.is_some_and(|body| body.stream().disturbed())
}

/// https://fetch.spec.whatwg.org/#concept-body-consume-body, with the conversion of the member that runs it. The
/// request or the response is that of the object, whose header list gives its MIME type.
pub(crate) fn consume_body(
    promise: WebIdlPromise,
    body: Option<&CppBody>,
    r#type: ConsumeBodyType,
    request: Option<&CppRequest>,
    response: Option<&CppResponseView>,
) {
    // SAFETY: The promise, the body, the request and the response are live.
    unsafe {
        web_fetch_consume_body(
            promise.as_ptr().cast(),
            body.map_or(core::ptr::null_mut(), CppBody::as_ptr),
            r#type as u8,
            request.map_or(core::ptr::null_mut(), CppRequest::as_ptr),
            response.map_or(core::ptr::null_mut(), CppResponseView::as_ptr),
        );
    }
}

/// https://fetch.spec.whatwg.org/#dom-body-textstream
pub(crate) fn text_stream(cx: &CallContext, body: Option<&CppBody>) -> WebIdlResult<Ref<ReadableStream>> {
    let vm = cx.vm();

    // 1. If this is unusable, then throw a TypeError.
    if is_unusable(body) {
        return Err(Exception::type_error("Body is unusable"));
    }

    // 2. If this's body is null:
    let Some(body) = body else {
        // 1. Let emptyStream be a new ReadableStream in this's relevant realm.
        // 2. Set up emptyStream.
        let empty_stream = create_readable_stream(
            cx,
            StartAlgorithm::ReturnsUndefined,
            PullAlgorithm::ReturnsResolvedUndefined,
            CancelAlgorithm::ReturnsResolvedUndefined,
            None,
            None,
        )
        .must();

        // 3. Close emptyStream.
        readable_stream_close(vm, empty_stream);

        // 4. Return emptyStream.
        return Ok(empty_stream);
    };

    // 3. Let stream be this's body's stream.
    let stream = body.stream();

    // 4. Let decoder be a new TextDecoderStream object in this's relevant realm.
    // 5. Set up decoder with UTF-8.
    let decoder = TextDecoderStream::set_up(cx, encoding_rs::UTF_8, false, false);

    // 6. Return the result of stream, piped through decoder.
    Ok(ReadableStream::piped_through(
        stream,
        vm,
        decoder.transform(),
        false,
        false,
        false,
        None,
    ))
}

/// The bytes of a multipart/form-data body, and a position in them.
struct MultipartLexer<'a> {
    input: &'a [u8],
    position: usize,
}

impl<'a> MultipartLexer<'a> {
    fn remaining(&self) -> &'a [u8] {
        &self.input[self.position..]
    }

    fn next_is(&self, bytes: &[u8]) -> bool {
        self.remaining().starts_with(bytes)
    }

    fn consume_specific(&mut self, bytes: &[u8]) -> bool {
        if !self.next_is(bytes) {
            return false;
        }
        self.position += bytes.len();
        true
    }

    fn consume_until(&mut self, mut stop: impl FnMut(&[u8]) -> bool) -> &'a [u8] {
        let start = self.position;
        while self.position < self.input.len() && !stop(self.remaining()) {
            self.position += 1;
        }
        &self.input[start..self.position]
    }

    fn consume_until_any_of(&mut self, bytes: &[u8]) -> &'a [u8] {
        self.consume_until(|remaining| bytes.contains(&remaining[0]))
    }

    fn error(&self, expected: &str) -> String {
        format!("Expected {expected} at position {}", self.position)
    }
}

fn is_http_newline(byte: u8) -> bool {
    matches!(byte, b'\n' | b'\r')
}

fn trim_http_tab_or_space_end(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .rposition(|byte| !is_http_tab_or_space(*byte))
        .map_or(0, |index| index + 1);
    &bytes[..end]
}

/// The name, filename and contentType that parsing multipart/form-data headers results in.
#[derive(Default)]
struct MultipartFormDataHeader {
    name: Option<String>,
    filename: Option<String>,
    content_type: Option<String>,
}

// https://andreubotella.github.io/multipart-form-data/#parse-a-multipart-form-data-name
fn parse_multipart_form_data_name(lexer: &mut MultipartLexer<'_>) -> Result<String, String> {
    // 1. Assert: The byte at (position - 1) is 0x22 (").
    assert_eq!(lexer.input[lexer.position - 1], b'"');

    // 2. Let name be the result of collecting a sequence of bytes that are not 0x0A (LF), 0x0D (CR) or 0x22 ("), given
    //    position.
    let name = lexer.consume_until_any_of(b"\n\r\"");

    // 3. If the byte at position is not 0x22 ("), return failure. Otherwise, advance position by 1.
    if !lexer.consume_specific(b"\"") {
        return Err(lexer.error("\""));
    }

    // 4. Replace any occurrence of the following subsequences in name with the given byte:
    //    - "%0A" with 0x0A (LF)
    //    - "%0D" with 0x0D (CR)
    //    - "%22" with 0x22 (")
    let mut replaced = Vec::with_capacity(name.len());
    let mut index = 0;
    while index < name.len() {
        if name[index] == b'%' && index + 2 < name.len() {
            let byte = match &name[index..index + 3] {
                b"%0A" => Some(0x0A),
                b"%0D" => Some(0x0D),
                b"%22" => Some(0x22),
                _ => None,
            };
            if let Some(byte) = byte {
                replaced.push(byte);
                index += 3;
                continue;
            }
        }
        replaced.push(name[index]);
        index += 1;
    }

    // 5. Return the UTF-8 decoding without BOM of name.
    Ok(String::from_utf8_lossy(&replaced).into_owned())
}

// https://andreubotella.github.io/multipart-form-data/#parse-multipart-form-data-headers
fn parse_multipart_form_data_header(lexer: &mut MultipartLexer<'_>) -> Result<MultipartFormDataHeader, String> {
    // 1. Let name, filename and contentType be null.
    let mut header = MultipartFormDataHeader::default();

    // 2. While true:
    loop {
        // 1. If position points to a sequence of bytes starting with 0x0D 0x0A (CR LF):
        if lexer.next_is(b"\r\n") {
            // 1. If name is null, return failure.
            if header.name.is_none() {
                return Err("Missing name parameter in Content-Disposition header".into());
            }

            // 2. Return name, filename and contentType.
            return Ok(header);
        }

        // 2. Let header name be the result of collecting a sequence of bytes that are not 0x0A (LF), 0x0D (CR) or 0x3A
        //    (:), given position.
        let header_name = lexer.consume_until_any_of(b"\n\r:");

        // 3. Remove any HTTP tab or space bytes from the start or end of header name.
        let start = header_name
            .iter()
            .position(|byte| !is_http_tab_or_space(*byte))
            .unwrap_or(header_name.len());
        let header_name = trim_http_tab_or_space_end(&header_name[start..]);

        // 4. If header name does not match the field-name token production, return failure.
        if !is_header_name(header_name) {
            return Err(format!("Invalid header name {}", String::from_utf8_lossy(header_name)));
        }

        // 5. If the byte at position is not 0x3A (:), return failure.
        // 6. Advance position by 1.
        if !lexer.consume_specific(b":") {
            return Err(lexer.error(":"));
        }

        // 7. Collect a sequence of bytes that are HTTP tab or space bytes given position. (Do nothing with those bytes.)
        lexer.consume_until(|remaining| !is_http_tab_or_space(remaining[0]));

        // 8. Byte-lowercase header name and switch on the result:
        // -> `content-disposition`
        if header_name.eq_ignore_ascii_case(b"content-disposition") {
            // 1. Set name and filename to null.
            header.name = None;
            header.filename = None;

            // 2. If position does not point to a sequence of bytes starting with `form-data; name="`, return failure.
            // 3. Advance position so it points at the byte after the next 0x22 (") byte (the one in the sequence of
            //    bytes matched above).
            if !lexer.consume_specific(b"form-data; name=\"") {
                return Err(lexer.error("`form-data; name=\"`"));
            }

            // 4. Set name to the result of parsing a multipart/form-data name given input and position, if the result
            //    is not failure. Otherwise, return failure.
            header.name = Some(parse_multipart_form_data_name(lexer)?);

            // 5. If position points to a sequence of bytes starting with `; filename="`:
            //     1. Advance position so it points at the byte after the next 0x22 (") byte (the one in the sequence of
            //        bytes matched above).
            if lexer.consume_specific(b"; filename=\"") {
                // 2. Set filename to the result of parsing a multipart/form-data name given input and position, if the
                //    result is not failure. Otherwise, return failure.
                header.filename = Some(parse_multipart_form_data_name(lexer)?);
            }
        }
        // -> `content-type`
        else if header_name.eq_ignore_ascii_case(b"content-type") {
            // 1. Let header value be the result of collecting a sequence of bytes that are not 0x0A (LF) or 0x0D (CR),
            //    given position.
            let header_value = lexer.consume_until(|remaining| is_http_newline(remaining[0]));

            // 2. Remove any HTTP tab or space bytes from the end of header value.
            let header_value = trim_http_tab_or_space_end(header_value);

            // 3. Set contentType to the isomorphic decoding of header value.
            header.content_type = Some(header_value.iter().map(|byte| char::from(*byte)).collect());
        }
        // -> Otherwise
        else {
            // 1. Collect a sequence of bytes that are not 0x0A (LF) or 0x0D (CR), given position. (Do nothing with
            //    those bytes.)
            lexer.consume_until(|remaining| is_http_newline(remaining[0]));
        }

        // 9. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure.
        //    Otherwise, advance position by 2 (past the newline).
        if !lexer.consume_specific(b"\r\n") {
            return Err(lexer.error("CRLF"));
        }
    }
}

// https://andreubotella.github.io/multipart-form-data/#multipart-form-data-parser
fn parse_multipart_form_data<'vm>(
    vm: &'vm Vm,
    input: &[u8],
    mime_type: &MimeType,
) -> Result<MarkedVec<'vm, Entry>, String> {
    // 1. Assert: mimeType’s essence is "multipart/form-data".
    // 2. If mimeType’s parameters["boundary"] does not exist, return failure. Otherwise, let boundary be the result of
    //    UTF-8 decoding mimeType’s parameters["boundary"].
    let Some((_, boundary)) = mime_type.parameters().find(|(name, _)| *name == "boundary") else {
        return Err("Missing boundary parameter in Content-Type header".into());
    };

    // 3. Let entry list be an empty entry list.
    let entry_list = MarkedVec::new(vm);

    // 4. Let position be a pointer to a byte in input, initially pointing at the first byte.
    let mut lexer = MultipartLexer { input, position: 0 };

    let boundary_with_dashes = format!("--{boundary}");
    let boundary_with_dashes = boundary_with_dashes.as_bytes();

    // 5. While true:
    loop {
        // 1. If position points to a sequence of bytes starting with 0x2D 0x2D (`--`) followed by boundary, advance
        //    position by 2 + the length of boundary. Otherwise, return failure.
        if !lexer.consume_specific(boundary_with_dashes) {
            return Err(lexer.error("`--` followed by boundary"));
        }

        // 2. If position points to the sequence of bytes 0x2D 0x2D 0x0D 0x0A (`--` followed by CR LF) followed by the
        //    end of input, return entry list.
        // NOTE: We do not require the input to end with CRLF to match the behavior of other browsers. According to RFC
        //       2046, we are to discard any text after the terminating `--`. See:
        //       https://datatracker.ietf.org/doc/html/rfc2046#page-22
        if lexer.next_is(b"--") {
            return Ok(entry_list);
        }

        // 3. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure.
        // 4. Advance position by 2. (This skips past the newline.)
        if !lexer.consume_specific(b"\r\n") {
            return Err(lexer.error("CRLF"));
        }

        // 5. Let name, filename and contentType be the result of parsing multipart/form-data headers on input and
        //    position, if the result is not failure. Otherwise, return failure.
        let header = parse_multipart_form_data_header(&mut lexer)?;

        // 6. Advance position by 2. (This skips past the empty line that marks the end of the headers.)
        lexer.position = (lexer.position + 2).min(input.len());

        // 7. Let body be the empty byte sequence.
        // 8. Body loop: While position is not past the end of input:
        //      1. Append the code point at position to body.
        //      2. If body ends with boundary:
        //          1. Remove the last 4 + (length of boundary) bytes from body.
        //          2. Decrease position by 4 + (length of boundary).
        //          3. Break out of body loop.
        let mut body = lexer.consume_until(|remaining| remaining.starts_with(boundary_with_dashes));
        if lexer.next_is(boundary_with_dashes) {
            const TRAILING_CRLF_LENGTH: usize = 2;
            if body.len() >= TRAILING_CRLF_LENGTH {
                body = &body[..body.len() - TRAILING_CRLF_LENGTH];
                lexer.position -= TRAILING_CRLF_LENGTH;
            }
        }

        // 9. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure.
        //    Otherwise, advance position by 2.
        if !lexer.consume_specific(b"\r\n") {
            return Err(lexer.error("CRLF"));
        }

        // 10. If filename is not null:
        let value = if let Some(filename) = header.filename {
            // 1. If contentType is null, set contentType to "text/plain".
            let mut content_type = header.content_type.unwrap_or_else(|| "text/plain".into());

            // 2. If contentType is not an ASCII string, set contentType to the empty string.
            if !content_type.is_ascii() {
                content_type = String::new();
            }

            // 3. Let value be a new File object with name filename, type contentType, and body body.
            let options = file_property_bag(Utf16String::from_utf8(&content_type), None);
            let file = File::create(body.to_vec(), Utf16String::from_utf8(&filename), &options);
            FormDataEntryValue::File(allocate(vm, |_| file))
        }
        // 11. Otherwise:
        else {
            // 1. Let value be the UTF-8 decoding without BOM of body.
            FormDataEntryValue::USVString(UsvString::from_utf8(&String::from_utf8_lossy(body)))
        };

        // 12. Assert: name is a scalar value string and value is either a scalar value string or a File object.
        let name = header.name.expect("parsing the headers results in a name");

        // 13. Create an entry with name and value, and append it to entry list.
        entry_list.push((UsvString::from_utf8(&name), value));
    }
}

/// Steps 1 to 3 of https://fetch.spec.whatwg.org/#dom-body-formdata, given the bytes of the body and the MIME type of
/// the object: the FormData, or the message of the TypeError to throw.
fn form_data_from_bytes(vm: &Vm, mime_type: Option<MimeType>, bytes: &[u8]) -> Result<Ref<FormData>, String> {
    // 1. Let mimeType be the result of get the MIME type with this.
    // 2. If mimeType is non-null, then switch on mimeType’s essence and run the corresponding steps:
    if let Some(mime_type) = mime_type {
        let essence = mime_type.essence();
        // -> "multipart/form-data"
        if essence.type_ == "multipart" && essence.subtype == "form-data" {
            // 1. Parse bytes, using the value of the `boundary` parameter from mimeType, per the rules set forth in
            //    Returning Values from Forms: multipart/form-data. [RFC7578]
            // 2. If that fails for some reason, then throw a TypeError.
            let entry_list = parse_multipart_form_data(vm, bytes, &mime_type)
                .map_err(|message| format!("Failed to parse multipart form data: {message}"))?;

            // 3. Return a new FormData object, appending each entry, resulting from the parsing operation, to its
            //    entry list.
            return Ok(allocate(vm, |defer_gc| FormData::new(defer_gc, entry_list.to_vec())));
        }
        // -> "application/x-www-form-urlencoded"
        if essence.type_ == "application" && essence.subtype == "x-www-form-urlencoded" {
            // 1. Let entries be the result of parsing bytes.
            let entries = form_urlencoded::parse(bytes);

            // 2. Return a new FormData object whose entry list is entries.
            return Ok(allocate(vm, |defer_gc| {
                let entry_list = entries
                    .into_iter()
                    .map(|(name, value)| {
                        (
                            UsvString::from_utf8(&name),
                            FormDataEntryValue::USVString(UsvString::from_utf8(&value)),
                        )
                    })
                    .collect();
                FormData::new(defer_gc, entry_list)
            }));
        }
    }

    // 3. Throw a TypeError.
    Err("Mime type must be 'multipart/form-data' or 'application/x-www-form-urlencoded'".into())
}

/// The FormData that the formData() method makes of the bytes of a body, given the serialization of the MIME type of
/// the object, if any, or null with `out_error` set to the message of the TypeError to throw, as a raw string.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_fetch_form_data_from_bytes(
    vm: &Vm,
    has_mime_type: bool,
    mime_type: ak::Span<'_, u8>,
    bytes: ak::Span<'_, u8>,
    out_error: &mut usize,
) -> *mut c_void {
    let mime_type = has_mime_type.then(|| {
        let code_points: Vec<char> = String::from_utf8_lossy(mime_type.as_slice()).chars().collect();
        MimeType::parse(&code_points).expect("the serialization of a MIME type parses")
    });
    match form_data_from_bytes(vm, mime_type, bytes.as_slice()) {
        Ok(form_data) => cell_into_abi(form_data),
        Err(message) => {
            *out_error = Utf16String::from_utf8(&message).into_raw();
            core::ptr::null_mut()
        }
    }
}
