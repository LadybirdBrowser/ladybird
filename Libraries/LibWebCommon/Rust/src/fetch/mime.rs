/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libhttp_rust::header_list::HeaderListView;

use crate::mime_sniff::mime_type::MimeType;

// https://fetch.spec.whatwg.org/#concept-header-extract-mime-type
pub fn extract_mime_type(headers: &(impl HeaderListView + ?Sized)) -> Option<MimeType> {
    // 1. Let charset be null.
    let mut charset: Option<String> = None;

    // 2. Let essence be null.
    let mut essence: Option<String> = None;

    // 3. Let mimeType be null.
    let mut mime_type: Option<MimeType> = None;

    // 4. Let values be the result of getting, decoding, and splitting `Content-Type` from headers.
    // 5. If values is null, then return failure.
    let values = headers.get_decode_and_split(b"Content-Type")?;

    // 6. For each value of values:
    for value in values {
        // 1. Let temporaryMimeType be the result of parsing value.
        let code_points: Vec<char> = value.chars().collect();

        // 2. If temporaryMimeType is failure or its essence is "*/*", then continue.
        let Some(temporary_mime_type) = MimeType::parse(&code_points) else {
            continue;
        };
        if temporary_mime_type.essence().is("*/*") {
            continue;
        }

        // 3. Set mimeType to temporaryMimeType.
        let mime_type = mime_type.insert(temporary_mime_type);
        let mime_type_essence = format!("{}/{}", mime_type.type_(), mime_type.subtype());
        let mime_type_charset = mime_type
            .parameters()
            .find(|(name, _)| *name == "charset")
            .map(|(_, value)| value.to_owned());

        // 4. If mimeType’s essence is not essence, then:
        if essence.as_deref() != Some(mime_type_essence.as_str()) {
            // 1. Set charset to null.
            // 2. If mimeType’s parameters["charset"] exists, then set charset to mimeType’s parameters["charset"].
            charset = mime_type_charset;

            // 3. Set essence to mimeType’s essence.
            essence = Some(mime_type_essence);
        }
        // 5. Otherwise, if mimeType’s parameters["charset"] does not exist, and charset is non-null, set mimeType’s
        //    parameters["charset"] to charset.
        else if mime_type_charset.is_none()
            && let Some(charset) = &charset
        {
            mime_type.set_parameter("charset".to_owned(), charset.clone());
        }
    }

    // 7. If mimeType is null, then return failure.
    // 8. Return mimeType.
    mime_type
}

#[cfg(test)]
mod tests {
    use libhttp_rust::header::Header;
    use libhttp_rust::header_list::HeaderList;

    use super::*;

    fn extract(content_type: &[u8]) -> Option<String> {
        let header_list = HeaderList::from(vec![Header::new(b"Content-Type".as_slice(), content_type)]);
        extract_mime_type(&header_list).map(|mime_type| mime_type.serialize())
    }

    #[test]
    fn charset_of_an_earlier_value_with_the_same_essence_is_kept() {
        assert_eq!(
            extract(b"text/javascript;charset=windows-1252, text/javascript, text/javascript").as_deref(),
            Some("text/javascript;charset=windows-1252")
        );
        assert_eq!(
            extract(b"text/html;charset=gbk, text/plain, text/html").as_deref(),
            Some("text/html")
        );
    }
}
