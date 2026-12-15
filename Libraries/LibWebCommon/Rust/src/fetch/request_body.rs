/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The body of a request as listeners of its start see it: the fields of a form, or the first bytes of any other body.

use liburl_rust::url::{form_urlencoded, percent_decode_bytes};

use crate::mime_sniff::mime_type::MimeType;

/// The most bytes of a body that is not a form that listeners see.
pub const MAX_RAW_BYTES: usize = 1024 * 1024;
pub const MAX_FORM_PARTS: usize = 1000;
pub const MAX_PART_HEADER_LENGTH: usize = 8 * 1024;
// https://datatracker.ietf.org/doc/html/rfc2046#section-5.1.1
pub const MAX_BOUNDARY_LENGTH: usize = 70;
pub const MAX_FORM_PAIRS: usize = 10_000;
pub const MAX_FORM_FIELD_LENGTH: usize = 64 * 1024;
/// The most bytes of all names and values of a form together.
pub const MAX_FORM_DATA_LENGTH: usize = 1024 * 1024;
/// The longest multipart/form-data body that is read, as the one pass over it looks for its boundaries in the bytes of
/// its files too. The slowest body, of carriage returns only, takes tens of milliseconds at this length.
pub const MAX_MULTIPART_LENGTH: usize = 32 * 1024 * 1024;
const MAX_CONTENT_TYPE_LENGTH: usize = 4 * 1024;

const INVALID_MULTIPART_ERROR: &str = "Invalid MIME stream";
const MALFORMED_PERCENT_ENCODING_ERROR: &str = "Malformed URI sequence";
pub const FORM_DATA_TOO_LARGE_ERROR: &str = "Form data is too large";

#[derive(Debug, PartialEq)]
pub enum RequestBody {
    /// The names and values of a form, in order. A file part gives its file name, or nothing, in place of its bytes.
    FormData(Vec<(String, String)>),
    /// The first bytes of the body, at most MAX_RAW_BYTES, and the size of the whole body.
    Raw { bytes: Vec<u8>, original_size: u64 },
    /// Why a form was not read: it is too large. A partial form is never given, as it would look complete.
    Error(&'static str),
}

impl RequestBody {
    /// The body with the Content-Type header, read in one pass, with every size bounded before what it bounds is
    /// copied.
    pub fn of(content_type: Option<&[u8]>, body: &[u8]) -> Self {
        // NB: A form whose Content-Type is too long to parse is not given as the bytes of another body.
        if let Some(content_type) = content_type.filter(|content_type| content_type.len() > MAX_CONTENT_TYPE_LENGTH) {
            let essence = content_type
                .split(|&byte| byte == b';')
                .next()
                .unwrap_or_default()
                .trim_ascii();
            if [&b"application/x-www-form-urlencoded"[..], b"multipart/form-data"]
                .iter()
                .any(|form_type| essence.eq_ignore_ascii_case(form_type))
            {
                return Self::Error(FORM_DATA_TOO_LARGE_ERROR);
            }
        }
        let mime_type = content_type
            .filter(|content_type| content_type.len() <= MAX_CONTENT_TYPE_LENGTH)
            .and_then(|content_type| {
                // NB: A header value is decoded as isomorphic bytes.
                let code_points: Vec<char> = content_type.iter().map(|&byte| char::from(byte)).collect();
                MimeType::parse(&code_points)
            });
        let form_data = match &mime_type {
            Some(mime_type) if mime_type.essence().is("application/x-www-form-urlencoded") => {
                Some(parse_urlencoded(body))
            }
            Some(mime_type) if mime_type.essence().is("multipart/form-data") => {
                let boundary = mime_type
                    .parameters()
                    .find(|(name, _)| *name == "boundary")
                    .map(|(_, value)| value.chars().map(|code_point| code_point as u8).collect::<Vec<u8>>());
                Some(boundary.map_or(Err(INVALID_MULTIPART_ERROR), |boundary| {
                    parse_multipart(body, &boundary)
                }))
            }
            _ => None,
        };
        match form_data {
            Some(Ok(form_data)) => Self::FormData(form_data),
            Some(Err(FORM_DATA_TOO_LARGE_ERROR)) => Self::Error(FORM_DATA_TOO_LARGE_ERROR),
            // NB: As in other browsers, a form that does not parse is given as its bytes.
            Some(Err(_)) | None => Self::Raw {
                bytes: body[..body.len().min(MAX_RAW_BYTES)].to_vec(),
                original_size: body.len() as u64,
            },
        }
    }

    /// The body as another process describes it, if each part is within the bounds that RequestBody::of() keeps:
    /// form data as names and values in turn, the first bytes of a body and its size, or an error. Lengths are those of
    /// what arrived, never those that the other process claims.
    pub fn from_parts(
        form_data: Option<&[&[u8]]>,
        bytes: Option<&[u8]>,
        original_size: u64,
        error: Option<&[u8]>,
    ) -> Option<Self> {
        match (form_data, bytes, error) {
            (Some(form_data), None, None) => {
                if form_data.len() % 2 != 0 || form_data.len() / 2 > MAX_FORM_PAIRS.max(MAX_FORM_PARTS) {
                    return None;
                }
                let mut total_length = 0usize;
                let mut pairs = Vec::with_capacity(form_data.len() / 2);
                for [name, value] in form_data.as_chunks::<2>().0 {
                    if name.len() > MAX_FORM_FIELD_LENGTH || value.len() > MAX_FORM_FIELD_LENGTH {
                        return None;
                    }
                    total_length += name.len() + value.len();
                    if total_length > MAX_FORM_DATA_LENGTH {
                        return None;
                    }
                    let name = String::from_utf8(name.to_vec()).ok()?;
                    let value = String::from_utf8(value.to_vec()).ok()?;
                    pairs.push((name, value));
                }
                Some(Self::FormData(pairs))
            }
            (None, Some(bytes), None) => {
                if bytes.len() > MAX_RAW_BYTES || original_size < bytes.len() as u64 {
                    return None;
                }
                Some(Self::Raw {
                    bytes: bytes.to_vec(),
                    original_size,
                })
            }
            (None, None, Some(error)) => {
                (error == FORM_DATA_TOO_LARGE_ERROR.as_bytes()).then_some(Self::Error(FORM_DATA_TOO_LARGE_ERROR))
            }
            _ => None,
        }
    }
}

/// Checks the sizes of a form as it grows.
#[derive(Default)]
struct FormData {
    pairs: Vec<(String, String)>,
    length: usize,
}

impl FormData {
    fn append(&mut self, name: String, value: String) -> Result<(), &'static str> {
        self.length += name.len() + value.len();
        if name.len() > MAX_FORM_FIELD_LENGTH
            || value.len() > MAX_FORM_FIELD_LENGTH
            || self.length > MAX_FORM_DATA_LENGTH
            || self.pairs.len() >= MAX_FORM_PAIRS
        {
            return Err(FORM_DATA_TOO_LARGE_ERROR);
        }
        self.pairs.push((name, value));
        Ok(())
    }
}

/// An application/x-www-form-urlencoded body, as the URL Standard parses it, which fails on a percent sign that two
/// hex digits do not follow, as other browsers do.
fn parse_urlencoded(body: &[u8]) -> Result<Vec<(String, String)>, &'static str> {
    // NB: A body that cannot decode to a form within the bounds is not parsed: each pair has at most one separator and
    //     one "=", and each byte of names and values is encoded as at most three.
    if body.len() > MAX_FORM_DATA_LENGTH * 3 + MAX_FORM_PAIRS * 2
        || body.split(|&byte| byte == b'&').filter(|pair| !pair.is_empty()).count() > MAX_FORM_PAIRS
    {
        return Err(FORM_DATA_TOO_LARGE_ERROR);
    }
    for (index, _) in body.iter().enumerate().filter(|(_, byte)| **byte == b'%') {
        if !body
            .get(index + 1..index + 3)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
        {
            return Err(MALFORMED_PERCENT_ENCODING_ERROR);
        }
    }
    let mut form_data = FormData::default();
    for (name, value) in form_urlencoded::parse(body) {
        form_data.append(name, value)?;
    }
    Ok(form_data.pairs)
}

/// The index of the first `byte` in `haystack`, found eight bytes at a time.
fn find_byte(haystack: &[u8], byte: u8) -> Option<usize> {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
    let pattern = ONES * u64::from(byte);
    let (chunks, _) = haystack.as_chunks::<8>();
    for (index, chunk) in chunks.iter().enumerate() {
        // NB: A byte of the word is zero where the chunk has `byte`.
        let word = u64::from_le_bytes(*chunk) ^ pattern;
        if word.wrapping_sub(ONES) & !word & HIGH_BITS != 0 {
            return chunk
                .iter()
                .position(|&candidate| candidate == byte)
                .map(|offset| index * 8 + offset);
        }
    }
    let start = chunks.len() * 8;
    haystack[start..]
        .iter()
        .position(|&candidate| candidate == byte)
        .map(|offset| start + offset)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let mut start = 0;
    while let Some(offset) = find_byte(&haystack[start..], first) {
        let index = start + offset;
        // NB: The second byte rules out most candidates without a call to compare the rest.
        if haystack.get(index + 1) == rest.first() && haystack.get(index + 1..index + needle.len()) == Some(rest) {
            return Some(index);
        }
        start = index + 1;
    }
    None
}

/// A parameter of a Content-Disposition header, such as `name="field"` or `name=field`.
fn disposition_parameter(parameters: &[u8], wanted: &[u8]) -> Option<Vec<u8>> {
    let mut rest = parameters;
    loop {
        rest = rest.trim_ascii_start();
        let equals = rest.iter().position(|&byte| byte == b'=' || byte == b';')?;
        let name = rest[..equals].trim_ascii();
        if rest[equals] == b';' {
            rest = &rest[equals + 1..];
            continue;
        }
        rest = rest[equals + 1..].trim_ascii_start();
        let value = if let Some(quoted) = rest.strip_prefix(b"\"") {
            let mut value = Vec::new();
            let mut index = 0;
            while index < quoted.len() && quoted[index] != b'"' {
                if quoted[index] == b'\\' && index + 1 < quoted.len() {
                    index += 1;
                }
                value.push(quoted[index]);
                index += 1;
            }
            rest = quoted.get(index + 1..).unwrap_or_default();
            value
        } else {
            let end = rest.iter().position(|&byte| byte == b';').unwrap_or(rest.len());
            let value = rest[..end].trim_ascii().to_vec();
            rest = &rest[end..];
            value
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value);
        }
        rest = rest.strip_prefix(b";").unwrap_or(rest);
        if rest.is_empty() {
            return None;
        }
    }
}

/// A multipart/form-data body, as other browsers read it for these listeners: each part needs a form-data
/// Content-Disposition with a name, and a part with a Content-Type is a file, which gives its file name.
// https://www.rfc-editor.org/rfc/rfc7578
fn parse_multipart(body: &[u8], boundary: &[u8]) -> Result<Vec<(String, String)>, &'static str> {
    if boundary.is_empty() || boundary.len() > MAX_BOUNDARY_LENGTH {
        return Err(INVALID_MULTIPART_ERROR);
    }
    if body.len() > MAX_MULTIPART_LENGTH {
        return Err(FORM_DATA_TOO_LARGE_ERROR);
    }
    let delimiter = [b"\r\n--", boundary].concat();
    let mut rest = body.strip_prefix(&delimiter[2..]).ok_or(INVALID_MULTIPART_ERROR)?;
    let mut form_data = FormData::default();
    let mut part_count = 0;
    while !rest.starts_with(b"--") {
        part_count += 1;
        if part_count > MAX_FORM_PARTS {
            return Err(FORM_DATA_TOO_LARGE_ERROR);
        }
        let part_end = find(rest, &delimiter).ok_or(INVALID_MULTIPART_ERROR)?;
        let part = rest[..part_end].strip_prefix(b"\r\n").ok_or(INVALID_MULTIPART_ERROR)?;
        rest = &rest[part_end + delimiter.len()..];

        let header_search = &part[..part.len().min(MAX_PART_HEADER_LENGTH + 4)];
        let Some(headers_end) = find(header_search, b"\r\n\r\n") else {
            return Err(if part.len() > MAX_PART_HEADER_LENGTH {
                FORM_DATA_TOO_LARGE_ERROR
            } else {
                INVALID_MULTIPART_ERROR
            });
        };
        if headers_end == 0 {
            return Err(INVALID_MULTIPART_ERROR);
        }
        let mut disposition = None;
        let mut is_file = false;
        for line in part[..headers_end].split(|&byte| byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some(colon) = line.iter().position(|&byte| byte == b':') else {
                continue;
            };
            let (name, value) = (line[..colon].trim_ascii(), line[colon + 1..].trim_ascii());
            if name.eq_ignore_ascii_case(b"Content-Disposition") {
                disposition = Some(value);
            } else if name.eq_ignore_ascii_case(b"Content-Type") {
                is_file = true;
            }
        }
        let disposition = disposition.ok_or(INVALID_MULTIPART_ERROR)?;
        let (kind, parameters) = disposition
            .iter()
            .position(|&byte| byte == b';')
            .map_or((disposition, &[][..]), |index| {
                (&disposition[..index], &disposition[index + 1..])
            });
        if !kind.trim_ascii().eq_ignore_ascii_case(b"form-data") {
            return Err(INVALID_MULTIPART_ERROR);
        }
        let name = disposition_parameter(parameters, b"name")
            .filter(|name| !name.is_empty())
            .ok_or(INVALID_MULTIPART_ERROR)?;
        // NB: Other browsers decode the percent escapes of names, not of file names, and give the escapes that do
        //     not decode as they are.
        let name = String::from_utf8_lossy(&percent_decode_bytes(&name)).into_owned();
        let value = if is_file {
            disposition_parameter(parameters, b"filename").unwrap_or_default()
        } else {
            let content = &part[headers_end + 4..];
            if content.len() > MAX_FORM_FIELD_LENGTH {
                return Err(FORM_DATA_TOO_LARGE_ERROR);
            }
            content.to_vec()
        };
        form_data.append(name, String::from_utf8_lossy(&value).into_owned())?;
    }
    Ok(form_data.pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(pairs: &[(&str, &str)]) -> RequestBody {
        RequestBody::FormData(
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        )
    }

    fn raw_body(body: &[u8]) -> RequestBody {
        RequestBody::Raw {
            bytes: body.to_vec(),
            original_size: body.len() as u64,
        }
    }

    const URLENCODED: &[u8] = b"application/x-www-form-urlencoded";
    const MULTIPART: &[u8] = b"multipart/form-data; boundary=XyZ";

    #[test]
    fn urlencoded() {
        assert_eq!(
            RequestBody::of(Some(URLENCODED), b"a=1&b=x+y%21&a=%C3%A9&&c"),
            form(&[("a", "1"), ("b", "x y!"), ("a", "\u{e9}"), ("c", "")])
        );
        assert_eq!(
            RequestBody::of(Some(b"Application/X-WWW-Form-Urlencoded; charset=UTF-8"), b"q=1"),
            form(&[("q", "1")])
        );
        for malformed in [&b"a=%"[..], b"a=%4", b"a=%zz&b=1"] {
            assert_eq!(RequestBody::of(Some(URLENCODED), malformed), raw_body(malformed));
        }
    }

    #[test]
    fn urlencoded_bounds() {
        let pairs = "a=1&".repeat(MAX_FORM_PAIRS);
        assert!(
            matches!(RequestBody::of(Some(URLENCODED), pairs.as_bytes()), RequestBody::FormData(form) if form.len() == MAX_FORM_PAIRS)
        );
        let too_many = format!("{pairs}a=1");
        assert_eq!(
            RequestBody::of(Some(URLENCODED), too_many.as_bytes()),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );
        let long_value = format!("a={}", "x".repeat(MAX_FORM_FIELD_LENGTH + 1));
        assert_eq!(
            RequestBody::of(Some(URLENCODED), long_value.as_bytes()),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );
        // NB: Too many pairs are found before any is made.
        assert_eq!(
            RequestBody::of(Some(URLENCODED), "=&".repeat(MAX_FORM_PAIRS + 1).as_bytes()),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );
        let long_type = format!(
            "application/x-www-form-urlencoded; x={}",
            "y".repeat(MAX_CONTENT_TYPE_LENGTH)
        );
        assert_eq!(
            RequestBody::of(Some(long_type.as_bytes()), b"a=1"),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );
        let long_type = format!("text/plain; x={}", "y".repeat(MAX_CONTENT_TYPE_LENGTH));
        assert!(matches!(
            RequestBody::of(Some(long_type.as_bytes()), b"a=1"),
            RequestBody::Raw { .. }
        ));
        let huge = vec![b'x'; MAX_FORM_DATA_LENGTH * 4];
        assert_eq!(
            RequestBody::of(Some(URLENCODED), &huge),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );
    }

    #[test]
    fn multipart() {
        let file = vec![0u8; 3 * 1024 * 1024];
        let body = [
            &b"--XyZ\r\nContent-Disposition: form-data; name=\"first%20name\"\r\n\r\nAda\r\n"[..],
            b"--XyZ\r\nContent-Disposition: form-data; name=\"upload\"; filename=\"a%20b.bin\"\r\n",
            b"Content-Type: application/octet-stream\r\n\r\n",
            &file,
            b"\r\n--XyZ\r\ncontent-disposition: form-data; name=tag\r\n\r\nx\r\ny\r\n",
            b"--XyZ\r\nContent-Disposition: form-data; name=\"blob\"\r\nContent-Type: text/plain\r\n\r\nz\r\n",
            // NB: As other browsers read them, a backslash in a quoted value escapes the byte after it, and only names
            //     are percent-decoded.
            b"--XyZ\r\nContent-Disposition: form-data; name=\"a%22b\\c\"; filename=\"x%22y\\z.txt\"\r\n",
            b"Content-Type: text/plain\r\n\r\nq\r\n",
            // NB: As there, only a part with a Content-Type is a file, and a quoted value may run to the end.
            b"--XyZ\r\nContent-Disposition: form-data; name=\"text\"; filename=\"t.txt\"\r\n\r\nkept\r\n",
            b"--XyZ\r\nContent-Disposition: form-data; name=\"open\r\n\r\nv\r\n",
            b"--XyZ--\r\n",
        ]
        .concat();
        assert_eq!(
            RequestBody::of(Some(MULTIPART), &body),
            form(&[
                ("first name", "Ada"),
                ("upload", "a%20b.bin"),
                ("tag", "x\r\ny"),
                ("blob", ""),
                ("a\"bc", "x%22yz.txt"),
                ("text", "kept"),
                ("open", "v")
            ])
        );
    }

    #[test]
    fn malformed_multipart() {
        for body in [
            &b"no boundary first"[..],
            b"--XyZ\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nno end",
            b"--XyZ\r\nContent-Disposition: attachment; name=\"a\"\r\n\r\n1\r\n--XyZ--",
            b"--XyZ\r\nContent-Disposition: form-data\r\n\r\n1\r\n--XyZ--",
            b"--XyZ\r\nContent-Disposition: form-data; name=\"\"\r\n\r\n1\r\n--XyZ--",
            b"--XyZ\r\n\r\n1\r\n--XyZ--",
            b"--XyZ\r\nX: y\r\n\r\n1\r\n--XyZ--",
            b"--XyZ junk\r\n--XyZ--",
        ] {
            assert_eq!(RequestBody::of(Some(MULTIPART), body), raw_body(body));
        }
        assert_eq!(
            RequestBody::of(Some(b"multipart/form-data"), b"--\r\n"),
            raw_body(b"--\r\n")
        );
    }

    #[test]
    fn multipart_bounds() {
        let part = "--XyZ\r\nContent-Disposition: form-data; name=a\r\n\r\n1\r\n";
        let at_limit = format!("{}--XyZ--", part.repeat(MAX_FORM_PARTS));
        assert!(
            matches!(RequestBody::of(Some(MULTIPART), at_limit.as_bytes()), RequestBody::FormData(form) if form.len() == MAX_FORM_PARTS)
        );
        let too_many = format!("{}--XyZ--", part.repeat(MAX_FORM_PARTS + 1));
        assert_eq!(
            RequestBody::of(Some(MULTIPART), too_many.as_bytes()),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );
        let long_header = format!(
            "--XyZ\r\nContent-Disposition: form-data; name=a\r\nX: {}\r\n\r\n1\r\n--XyZ--",
            "y".repeat(MAX_PART_HEADER_LENGTH)
        );
        assert_eq!(
            RequestBody::of(Some(MULTIPART), long_header.as_bytes()),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );
        let long_value = format!(
            "--XyZ\r\nContent-Disposition: form-data; name=a\r\n\r\n{}\r\n--XyZ--",
            "v".repeat(MAX_FORM_FIELD_LENGTH + 1)
        );
        assert_eq!(
            RequestBody::of(Some(MULTIPART), long_value.as_bytes()),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );
        // NB: A form whose text field follows a file at the length limit is read whole, and one byte more is too large.
        let mut at_length_limit =
            b"--XyZ\r\nContent-Disposition: form-data; name=f; filename=f\r\nContent-Type: x\r\n\r\n".to_vec();
        let tail = b"\r\n--XyZ\r\nContent-Disposition: form-data; name=a\r\n\r\n1\r\n--XyZ--";
        at_length_limit.resize(MAX_MULTIPART_LENGTH - tail.len(), 0);
        at_length_limit.extend_from_slice(tail);
        assert_eq!(
            RequestBody::of(Some(MULTIPART), &at_length_limit),
            form(&[("f", "f"), ("a", "1")])
        );
        at_length_limit.insert(200, 0);
        assert_eq!(
            RequestBody::of(Some(MULTIPART), &at_length_limit),
            RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR)
        );

        let boundary = "b".repeat(MAX_BOUNDARY_LENGTH + 1);
        let body = format!("--{boundary}\r\nContent-Disposition: form-data; name=a\r\n\r\n1\r\n--{boundary}--");
        assert_eq!(
            RequestBody::of(
                Some(format!("multipart/form-data; boundary={boundary}").as_bytes()),
                body.as_bytes()
            ),
            raw_body(body.as_bytes())
        );
        let boundary = &boundary[1..];
        let body = format!("--{boundary}\r\nContent-Disposition: form-data; name=a\r\n\r\n1\r\n--{boundary}--");
        assert_eq!(
            RequestBody::of(
                Some(format!("multipart/form-data; boundary={boundary}").as_bytes()),
                body.as_bytes()
            ),
            form(&[("a", "1")])
        );
    }

    #[test]
    fn raw() {
        assert_eq!(
            RequestBody::of(Some(b"application/json"), b"{}"),
            RequestBody::Raw {
                bytes: b"{}".to_vec(),
                original_size: 2
            }
        );
        let big = vec![7u8; MAX_RAW_BYTES + 5];
        assert_eq!(
            RequestBody::of(None, &big),
            RequestBody::Raw {
                bytes: big[..MAX_RAW_BYTES].to_vec(),
                original_size: big.len() as u64
            }
        );
    }

    #[test]
    fn from_parts() {
        assert_eq!(
            RequestBody::from_parts(Some(&[b"a", b"1"]), None, 0, None),
            Some(form(&[("a", "1")]))
        );
        assert_eq!(RequestBody::from_parts(Some(&[b"a"]), None, 0, None), None);
        assert_eq!(RequestBody::from_parts(Some(&[b"a", b"\xff"]), None, 0, None), None);
        let long = vec![b'x'; MAX_FORM_FIELD_LENGTH + 1];
        assert_eq!(RequestBody::from_parts(Some(&[b"a", &long]), None, 0, None), None);
        assert_eq!(RequestBody::from_parts(None, Some(b"abc"), 2, None), None);
        assert_eq!(
            RequestBody::from_parts(None, Some(&vec![0; MAX_RAW_BYTES + 1]), u64::MAX, None),
            None
        );
        assert_eq!(
            RequestBody::from_parts(None, Some(b"abc"), 9, None),
            Some(RequestBody::Raw {
                bytes: b"abc".to_vec(),
                original_size: 9
            })
        );
        assert_eq!(
            RequestBody::from_parts(None, None, 0, Some(FORM_DATA_TOO_LARGE_ERROR.as_bytes())),
            Some(RequestBody::Error(FORM_DATA_TOO_LARGE_ERROR))
        );
        assert_eq!(
            RequestBody::from_parts(None, None, 0, Some(INVALID_MULTIPART_ERROR.as_bytes())),
            None
        );
        assert_eq!(RequestBody::from_parts(None, None, 0, Some(b"<script>")), None);
        assert_eq!(RequestBody::from_parts(Some(&[]), Some(b""), 0, None), None);
    }
}
