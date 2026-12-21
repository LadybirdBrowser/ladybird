/*
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/String.h>
#include <AK/StringBuilder.h>
#include <LibHTTP/ContentDisposition.h>
#include <LibHTTP/HeaderList.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Loader/DownloadFilename.h>

namespace Web {

ByteString truncate_filename_to_byte_length(ByteString filename, size_t maximum_byte_length)
{
    if (filename.length() <= maximum_byte_length)
        return filename;

    auto is_utf8_continuation_byte = [](char byte) {
        return (static_cast<u8>(byte) & 0b1100'0000) == 0b1000'0000;
    };

    // Avoid truncating in the middle of a multi-byte UTF-8 sequence.
    auto length = maximum_byte_length;
    for (size_t i = 0; i < 3; ++i) {
        if (length == 0 || !is_utf8_continuation_byte(filename[length]))
            break;
        --length;
    }
    return filename.substring(0, length);
}

static ByteString sanitize_filename_bytes(ByteString filename)
{
    filename = LexicalPath::basename(move(filename));

    StringBuilder builder;
    for (auto byte : filename.bytes()) {
        if (byte == '\0' || byte == '/' || byte == '\\')
            builder.append('_');
        else
            builder.append(static_cast<char>(byte));
    }

    auto sanitized = builder.to_byte_string();
    if (sanitized.is_empty() || sanitized == "."sv || sanitized == ".."sv)
        return "download";

    if (sanitized.length() > maximum_filename_byte_length) {
        // Preserve the extension when truncating, so the file type is not lost.
        auto lexical_filename = LexicalPath { sanitized };
        auto extension = lexical_filename.extension();
        if (!extension.is_empty() && extension.length() + 1 < maximum_filename_byte_length) {
            auto truncated_title = truncate_filename_to_byte_length(lexical_filename.title(), maximum_filename_byte_length - extension.length() - 1);
            return ByteString::formatted("{}.{}", truncated_title, extension);
        }
        return truncate_filename_to_byte_length(move(sanitized), maximum_filename_byte_length);
    }
    return sanitized;
}

String sanitize_suggested_download_filename(StringView filename)
{
    // NB: The filename may come from raw header bytes or percent-decoding, so it is not necessarily valid UTF-8.
    auto valid_filename = String::from_utf8_with_replacement_character(filename, String::WithBOMHandling::No);

    // NB: Sanitizing replaces only ASCII bytes and truncates at code point boundaries, so the result stays valid UTF-8.
    return MUST(String::from_byte_string(sanitize_filename_bytes(valid_filename.to_byte_string())));
}

ByteString numbered_download_filename(ByteString const& filename, u64 index)
{
    auto lexical_filename = LexicalPath { filename };
    auto title = lexical_filename.title();
    auto extension = lexical_filename.extension();
    auto number = ByteString::formatted(" ({})", index);

    // NB: The number always fits. The extension is shortened if the number leaves too little room for it, and the title
    //     takes what remains.
    auto room_for_extension_and_title = maximum_filename_byte_length - number.length();
    auto dotted_extension = extension.is_empty() ? ByteString {} : truncate_filename_to_byte_length(ByteString::formatted(".{}", extension), room_for_extension_and_title);
    auto truncated_title = truncate_filename_to_byte_length(title, room_for_extension_and_title - dotted_extension.length());
    return ByteString::formatted("{}{}{}", truncated_title, number, dotted_extension);
}

// https://html.spec.whatwg.org/multipage/links.html#getting-the-suggested-filename
ByteString suggested_download_filename(URL::URL const& url, HTTP::HeaderList const& headers, Optional<ByteString> const& proposed_filename, Optional<URL::Origin> const& interface_origin)
{
    // 1. Let filename be the undefined value.
    Optional<ByteString> filename;

    // 2. If response has a `Content-Disposition` header, that header specifies the attachment disposition type,
    //    and the header includes filename information, then let filename have the value specified by the header,
    //    and jump to the step labeled sanitize below.
    auto content_disposition = HTTP::parse_content_disposition(headers);
    if (content_disposition.is_attachment && content_disposition.filename.has_value()) {
        filename = content_disposition.filename.value();
        goto sanitize;
    }

    // NB: Steps 3 to 10 are enclosed in a scope, so the jumps below may bypass the variables declared here.
    {
        // 3. Let interface origin be the origin of the Document in which the download or navigate action resulting
        //    in the download was initiated, if any.
        // NB: The interface origin is provided by the caller.

        // 4. Let response origin be the origin of the URL of response, unless that URL's scheme component is data,
        //    in which case let response origin be the same as the interface origin, if any.
        Optional<URL::Origin> response_origin = url.scheme() == "data"sv ? interface_origin : url.origin();

        // 5. If there is no interface origin, then let trusted operation be true. Otherwise, let trusted operation
        //    be true if response origin is the same origin as interface origin, and false otherwise.
        auto trusted_operation = !interface_origin.has_value() || response_origin->is_same_origin(*interface_origin);

        // 6. If trusted operation is true and response has a `Content-Disposition` header and that header includes
        //    filename information, then let filename have the value specified by the header, and jump to the step
        //    labeled sanitize below.
        if (trusted_operation && content_disposition.filename.has_value()) {
            filename = content_disposition.filename.value();
            goto sanitize;
        }

        // 7. If the download was not initiated from a hyperlink created by an a or area element, or if the element
        //    of the hyperlink from which it was initiated did not have a download attribute when the download was
        //    initiated, or if there was such an attribute but its value when the download was initiated was the
        //    empty string, then jump to the step labeled no proposed filename.
        if (!proposed_filename.has_value() || proposed_filename->is_empty())
            goto no_proposed_filename;

        // 8. Let proposed filename have the value of the download attribute of the element of the hyperlink that
        //    initiated the download at the time the download was initiated.
        // NB: The proposed filename is provided by the caller.

        // 9. If trusted operation is true, let filename have the value of proposed filename, and jump to the step
        //    labeled sanitize below.
        if (trusted_operation) {
            filename = proposed_filename.value();
            goto sanitize;
        }

        // 10. If response has a `Content-Disposition` header and that header specifies the attachment disposition
        //     type, let filename have the value of proposed filename, and jump to the step labeled sanitize below.
        if (content_disposition.is_attachment) {
            filename = proposed_filename.value();
            goto sanitize;
        }
    }

    // 11. No proposed filename: If trusted operation is true, or if the user indicated a preference for having the
    //     response in question downloaded, let filename have a value derived from the URL of response in an
    //     implementation-defined manner, and jump to the step labeled sanitize below.
no_proposed_filename:
    // 12. Let filename be set to the user's preferred filename or to a filename selected by the user agent, and
    //     jump to the step labeled sanitize below.
    // INTEROP: Chrome and Firefox select the filename of the `Content-Disposition` header here, whatever its
    //          disposition type and whichever origin the response has.
    // NB: Otherwise the filename is derived from the URL of the response. URLs with an opaque path, such as data:
    //     URLs, do not contain a usable filename, so the default filename is used instead.
    if (content_disposition.filename.has_value())
        filename = content_disposition.filename.value();
    else if (!url.has_an_opaque_path())
        filename = url.basename();

    // 13. Sanitize: Optionally, allow the user to influence filename. For example, a user agent could prompt the
    //     user for a filename, potentially providing the value of filename as determined above as a default value.
sanitize:

    // 14. Adjust filename to be suitable for the local file system.
    filename = sanitize_suggested_download_filename(filename.value_or({})).to_byte_string();

    // FIXME: 15. If the platform conventions do not in any way use extensions to determine the types of file on
    //        the file system, then return filename as the filename.

    // FIXME: 16. Let claimed type be the type given by response's Content-Type metadata, if any is known. Let
    //        named type be the type given by filename's extension, if any is known. For the purposes of this step, a
    //        type is a mapping of a MIME type to an extension.

    // FIXME: 17. If named type is consistent with the user's preferences (e.g., because the value of filename was
    //        determined by prompting the user), then return filename as the filename.

    // FIXME: 18. If claimed type and named type are the same type (i.e., the type given by response's Content-Type
    //        metadata is consistent with the type given by filename's extension), then return filename as the filename.

    // FIXME: 19. If the claimed type is known, then alter filename to add an extension corresponding to claimed
    //        type. Otherwise, if named type is known to be potentially dangerous (e.g. it will be treated by the
    //        platform conventions as a native executable, shell script, HTML application, or
    //        executable-macro-capable document), then optionally alter filename to add a known-safe extension
    //        (e.g. ".txt").

    // 20. Return filename as the filename.
    return filename.release_value();
}

Optional<u64> response_content_length(HTTP::HeaderList const& headers)
{
    auto extracted_length = headers.extract_length();
    if (extracted_length.has<u64>())
        return extracted_length.get<u64>();
    return {};
}

}
