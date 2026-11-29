/*
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/CharacterTypes.h>
#include <AK/GenericLexer.h>
#include <AK/StringView.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16StringBuilder.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibTextCodec/Decoder.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Parser/HTMLEncodingDetection.h>
#include <LibWeb/HTML/Parser/RustFFI.h>
#include <LibWeb/HTML/Parser/RustUtf16View.h>
#include <LibWeb/HTMLTokenizerRustFFI.h>
#include <LibWebCommon/Infra/CharacterTypes.h>

namespace Web::HTML {

extern "C" {

// Called by Bindings/Rust/src/xhr/xml_http_request.rs.
void web_html_get_an_xml_encoding(ReadonlyBytes input, void* label, void (*on_label)(void*, ReadonlyBytes));
}

static Utf16FlyString prescan_attribute_name(Utf16StringBuilder const& attribute_name)
{
    return Utf16FlyString::from_utf16(attribute_name.view());
}

static Utf16String prescan_attribute_value(Utf16StringBuilder& attribute_value)
{
    return attribute_value.to_string();
}

static bool prescan_should_abort(ReadonlyBytes input, size_t const& position)
{
    return position >= input.size() || position >= 1024;
}

static constexpr bool is_whitespace(u8 byte)
{
    return byte == '\t' || byte == '\n' || byte == '\f' || byte == '\r' || byte == ' ';
}

static constexpr bool is_whitespace_or_slash(u8 byte)
{
    return is_whitespace(byte) || byte == '/';
}

static constexpr bool is_whitespace_or_end_chevron(u8 byte)
{
    return is_whitespace(byte) || byte == '>';
}

static bool prescan_skip_whitespace_and_slashes(ReadonlyBytes input, size_t& position)
{
    while (!prescan_should_abort(input, position) && is_whitespace_or_slash(input[position]))
        ++position;
    return !prescan_should_abort(input, position);
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#algorithm-for-extracting-a-character-encoding-from-a-meta-element
Optional<StringView> extract_character_encoding_from_meta_element(ByteString const& string)
{
    // Checking for "charset" is case insensitive, as is getting an encoding.
    // Therefore, stick to lowercase from the start for simplicity.
    auto lowercase_string = string.to_lowercase();
    GenericLexer lexer(lowercase_string);

    for (;;) {
        auto charset_index = lexer.remaining().find("charset"sv);
        if (!charset_index.has_value())
            return {};

        // 7 is the length of "charset".
        lexer.ignore(charset_index.value() + 7);

        lexer.ignore_while([](char c) {
            return Infra::is_ascii_whitespace(c);
        });

        if (lexer.peek() != '=')
            continue;

        break;
    }

    // Ignore the '='.
    lexer.ignore();

    lexer.ignore_while([](char c) {
        return Infra::is_ascii_whitespace(c);
    });

    if (lexer.is_eof())
        return {};

    if (lexer.consume_specific('"')) {
        auto matching_double_quote = lexer.remaining().find('"');
        if (!matching_double_quote.has_value())
            return {};

        auto encoding = lexer.remaining().substring_view(0, matching_double_quote.value());
        return TextCodec::get_standardized_encoding(encoding);
    }

    if (lexer.consume_specific('\'')) {
        auto matching_single_quote = lexer.remaining().find('\'');
        if (!matching_single_quote.has_value())
            return {};

        auto encoding = lexer.remaining().substring_view(0, matching_single_quote.value());
        return TextCodec::get_standardized_encoding(encoding);
    }

    auto encoding = lexer.consume_until([](char c) {
        return Infra::is_ascii_whitespace(c) || c == ';';
    });
    return TextCodec::get_standardized_encoding(encoding);
}

// https://html.spec.whatwg.org/multipage/parsing.html#concept-get-attributes-when-sniffing
GC::Ptr<DOM::Attr> prescan_get_attribute(DOM::Document& document, ReadonlyBytes input, size_t& position)
{
    // 1. If the byte at position is one of 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), 0x20 (SP), or 0x2F (/),
    //    then advance position to the next byte and redo this step.
    if (!prescan_skip_whitespace_and_slashes(input, position))
        return {};

    // 2. If the byte at position is 0x3E (>), then abort the get an attribute algorithm. There isn't one.
    if (input[position] == '>')
        return {};

    // 3. Otherwise, the byte at position is the start of the attribute name. Let attribute name and attribute value be the empty string.
    // 4. Process the byte at position as follows:
    Utf16StringBuilder attribute_name;
    while (true) {
        // -> If it is 0x3D (=), and the attribute name is longer than the empty string
        if (input[position] == '=' && !attribute_name.is_empty()) {
            // Advance position to the next byte and jump to the step below labeled value.
            ++position;
            goto value;
        }
        // -> If it is 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), or 0x20 (SP)
        if (is_whitespace(input[position])) {
            // Jump to the step below labeled spaces.
            goto spaces;
        }
        // -> If it is 0x2F (/) or 0x3E (>)
        if (input[position] == '/' || input[position] == '>') {
            // Abort the get an attribute algorithm. The attribute's name is the value of attribute name, its value is the empty string.
            return DOM::Attr::create(document, prescan_attribute_name(attribute_name), Utf16String {});
        }
        // -> If it is in the range 0x41 (A) to 0x5A (Z)
        if (input[position] >= 'A' && input[position] <= 'Z') {
            // Append the code point b+0x20 to attribute name (where b is the value of the byte at position). (This converts the input to lowercase.)
            attribute_name.append_code_point(input[position] + 0x20);
        }
        // -> Anything else
        else {
            // Append the code point with the same value as the byte at position to attribute name.
            // (It doesn't actually matter how bytes outside the ASCII range are handled here,
            // since only ASCII bytes can contribute to the detection of a character encoding.)
            attribute_name.append_code_point(input[position]);
        }

        // 5. Advance position to the next byte and return to the previous step.
        ++position;
        if (prescan_should_abort(input, position))
            return {};
    }

spaces:
    // 6. Spaces: If the byte at position is one of 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), or 0x20 (SP),
    //    then advance position to the next byte, then, repeat this step.
    if (!prescan_skip_whitespace_and_slashes(input, position))
        return {};

    // 7. If the byte at position is not 0x3D (=), abort the get an attribute algorithm.
    //    The attribute's name is the value of attribute name, its value is the empty string.
    if (input[position] != '=')
        return DOM::Attr::create(document, prescan_attribute_name(attribute_name), Utf16String {});

    // 8. Advance position past the 0x3D (=) byte.
    ++position;

value:
    // 9. Value: If the byte at position is one of 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), or 0x20 (SP),
    //    then advance position to the next byte, then, repeat this step.
    if (!prescan_skip_whitespace_and_slashes(input, position))
        return {};

    Utf16StringBuilder attribute_value;
    // 10. Process the byte at position as follows:

    // -> If it is 0x22 (") or 0x27 (')
    if (input[position] == '"' || input[position] == '\'') {
        // 1. Let b be the value of the byte at position.
        u8 quote_character = input[position];

        // 2. Quote loop: Advance position to the next byte.
        ++position;

        for (; !prescan_should_abort(input, position); ++position) {
            // 3. If the value of the byte at position is the value of b, then advance position to the next byte
            //    and abort the "get an attribute" algorithm.
            //    The attribute's name is the value of attribute name, and its value is the value of attribute value.
            if (input[position] == quote_character) {
                ++position;
                return DOM::Attr::create(document, prescan_attribute_name(attribute_name), prescan_attribute_value(attribute_value));
            }

            // 4. Otherwise, if the value of the byte at position is in the range 0x41 (A) to 0x5A (Z),
            //    then append a code point to attribute value whose value is 0x20 more than the value of the byte at position.
            if (input[position] >= 'A' && input[position] <= 'Z') {
                attribute_value.append_code_point(input[position] + 0x20);
            }
            // 5. Otherwise, append a code point to attribute value whose value is the same as the value of the byte at position.
            else {
                attribute_value.append_code_point(input[position]);
            }

            // 6. Return to the step above labeled quote loop.
        }
        return {};
    }

    // -> If it is 0x3E (>)
    if (input[position] == '>') {
        // Abort the get an attribute algorithm. The attribute's name is the value of attribute name, its value is the empty string.
        return DOM::Attr::create(document, prescan_attribute_name(attribute_name), Utf16String {});
    }

    // -> If it is in the range 0x41 (A) to 0x5A (Z)
    if (input[position] >= 'A' && input[position] <= 'Z') {
        // Append a code point b+0x20 to attribute value (where b is the value of the byte at position).
        attribute_value.append_code_point(input[position] + 0x20);
        // Advance position to the next byte.
        ++position;
    }
    // -> Anything else
    else {
        // Append a code point with the same value as the byte at position to attribute value.
        attribute_value.append_code_point(input[position]);
        // Advance position to the next byte.
        ++position;
    }

    if (prescan_should_abort(input, position))
        return {};

    // 11. Process the byte at position as follows:
    for (; !prescan_should_abort(input, position); ++position) {
        // -> If it is 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR), 0x20 (SP), or 0x3E (>)
        if (is_whitespace_or_end_chevron(input[position])) {
            // Abort the get an attribute algorithm. The attribute's name is the value of attribute name and its value is the value of attribute value.
            return DOM::Attr::create(document, prescan_attribute_name(attribute_name), prescan_attribute_value(attribute_value));
        }

        // -> If it is in the range 0x41 (A) to 0x5A (Z)
        if (input[position] >= 'A' && input[position] <= 'Z') {
            // Append a code point b+0x20 to attribute value (where b is the value of the byte at position).
            attribute_value.append_code_point(input[position] + 0x20);
        }
        // -> Anything else
        else {
            // Append a code point with the same value as the byte at position to attribute value.
            attribute_value.append_code_point(input[position]);
        }

        // 12. Advance position to the next byte and return to the previous step.
    }
    return {};
}

// https://html.spec.whatwg.org/multipage/parsing.html#concept-get-xml-encoding-when-sniffing
Optional<ByteString> get_an_xml_encoding(ReadonlyBytes input)
{
    // 1. Let encodingPosition be a pointer to the start of the stream.
    size_t encoding_position = 0;

    // 2. If encodingPosition does not point to the start of a byte sequence 0x3C, 0x3F, 0x78, 0x6D, 0x6C (`<?xml`),
    //    then return failure.
    if (input.size() < 5 || input.slice(encoding_position, 5) != Array<u8, 5> { '<', '?', 'x', 'm', 'l' })
        return {};

    // 3. Let xmlDeclarationEnd be a pointer to the next byte in the input byte stream which is 0x3E (>). If there is no
    //    such byte, then return failure.
    auto xml_declaration_end = StringView { input }.find('>');
    if (!xml_declaration_end.has_value())
        return {};

    // 4. Set encodingPosition to the position of the first occurrence of the subsequence of bytes 0x65, 0x6E, 0x63,
    //    0x6F, 0x64, 0x69, 0x6E, 0x67 (`encoding`) at or after the current encodingPosition and before
    //    xmlDeclarationEnd. If there is no such sequence, then return failure.
    auto xml_declaration = StringView { input.slice(encoding_position, *xml_declaration_end - encoding_position) };
    auto encoding_index = xml_declaration.find("encoding"sv);
    if (!encoding_index.has_value())
        return {};
    encoding_position += *encoding_index;

    // 5. Advance encodingPosition past the 0x67 (g) byte.
    encoding_position += "encoding"sv.length();

    // NB: The remaining steps read the byte at encodingPosition. Running out of bytes means the declaration is
    //     incomplete, so there is no encoding to be found.
    auto skip_control_characters_and_spaces = [&] {
        while (encoding_position < input.size() && input[encoding_position] <= 0x20)
            ++encoding_position;
        return encoding_position < input.size();
    };

    // 6. While the byte at encodingPosition is less than or equal to 0x20 (i.e., it is either an ASCII space or control
    //    character), advance encodingPosition to the next byte.
    if (!skip_control_characters_and_spaces())
        return {};

    // 7. If the byte at encodingPosition is not 0x3D (=), then return failure.
    if (input[encoding_position] != '=')
        return {};

    // 8. Advance encodingPosition to the next byte.
    ++encoding_position;

    // 9. While the byte at encodingPosition is less than or equal to 0x20 (i.e., it is either an ASCII space or control
    //    character), advance encodingPosition to the next byte.
    if (!skip_control_characters_and_spaces())
        return {};

    // 10. Let quoteMark be the byte at encodingPosition.
    auto quote_mark = input[encoding_position];

    // 11. If quoteMark is not either 0x22 (") or 0x27 ('), then return failure.
    if (quote_mark != '"' && quote_mark != '\'')
        return {};

    // 12. Advance encodingPosition to the next byte.
    ++encoding_position;

    // 13. Let encodingEndPosition be the position of the next occurrence of quoteMark at or after encodingPosition. If
    //     quoteMark does not occur again, then return failure.
    auto remainder = StringView { input.slice(encoding_position) };
    auto encoding_end_index = remainder.find(static_cast<char>(quote_mark));
    if (!encoding_end_index.has_value())
        return {};

    // 14. Let potentialEncoding be the sequence of the bytes between encodingPosition (inclusive) and
    //     encodingEndPosition (exclusive).
    auto potential_encoding = remainder.substring_view(0, *encoding_end_index);

    // 15. If potentialEncoding contains one or more bytes whose byte value is 0x20 or below, then return failure.
    for (auto byte : potential_encoding.bytes()) {
        if (byte <= 0x20)
            return {};
    }

    // 16. Let encoding be the result of getting an encoding given potentialEncoding isomorphic decoded.
    auto encoding = TextCodec::get_standardized_encoding(potential_encoding);
    if (!encoding.has_value())
        return {};

    // 17. If the encoding is UTF-16BE/LE, then change it to UTF-8.
    if (encoding->is_one_of("UTF-16BE"sv, "UTF-16LE"sv))
        return "UTF-8";

    // 18. Return encoding.
    return *encoding;
}

// https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
// Step 2 of the prescan algorithm.
Optional<ByteString> prescan_for_utf16_xml_declaration(ReadonlyBytes input)
{
    // 2. Prescan for UTF-16 XML declarations: If position points to:
    if (input.size() < 6)
        return {};

    // * A sequence of bytes starting with: 0x3C, 0x0, 0x3F, 0x0, 0x78, 0x0 (case-sensitive UTF-16 little-endian '<?x')
    //       Return UTF-16LE.
    if (input.slice(0, 6) == Array<u8, 6> { 0x3C, 0x0, 0x3F, 0x0, 0x78, 0x0 })
        return "utf-16le";

    // * A sequence of bytes starting with: 0x0, 0x3C, 0x0, 0x3F, 0x0, 0x78 (case-sensitive UTF-16 big-endian '<?x')
    //       Return UTF-16BE.
    if (input.slice(0, 6) == Array<u8, 6> { 0x0, 0x3C, 0x0, 0x3F, 0x0, 0x78 })
        return "utf-16be";

    // NOTE: For historical reasons, the prefix is two bytes longer than in Appendix F of XML and the encoding name is
    //       not checked.
    return {};
}

// https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
static Optional<ByteString> run_prescan_byte_stream_algorithm_steps(DOM::Document& document, ReadonlyBytes input)
{
    // 1. Let position be a pointer to a byte in the input byte stream, initially pointing at the first byte.
    size_t position = 0;

    // 2. Prescan for UTF-16 XML declarations: If position points to:
    if (auto encoding = prescan_for_utf16_xml_declaration(input); encoding.has_value())
        return encoding;

    // 3. Loop: If position points to:
    while (!prescan_should_abort(input, position)) {
        // * A sequence of bytes starting with: 0x3C 0x21 0x2D 0x2D (`<!--`)
        if (!prescan_should_abort(input, position + 5) && input[position] == '<' && input[position + 1] == '!'
            && input[position + 2] == '-' && input[position + 3] == '-') {
            // Advance the position pointer so that it points at the first 0x3E byte which is preceded by two 0x2D bytes
            // (i.e. at the end of an ASCII '-->' sequence) and comes after the 0x3C byte that was found. (The two 0x2D
            // bytes can be the same as those in the '<!--' sequence.)
            position += 2;
            for (; !prescan_should_abort(input, position + 3); ++position) {
                if (input[position] == '-' && input[position + 1] == '-' && input[position + 2] == '>') {
                    position += 2;
                    break;
                }
            }
        }

        // * A sequence of bytes starting with: 0x3C, 0x4D or 0x6D, 0x45 or 0x65, 0x54 or 0x74, 0x41 or 0x61, and one of
        //   0x09, 0x0A, 0x0C, 0x0D, 0x20, 0x2F (case-insensitive ASCII '<meta' followed by a space or slash)
        else if (!prescan_should_abort(input, position + 6)
            && input[position] == '<'
            && (input[position + 1] == 'M' || input[position + 1] == 'm')
            && (input[position + 2] == 'E' || input[position + 2] == 'e')
            && (input[position + 3] == 'T' || input[position + 3] == 't')
            && (input[position + 4] == 'A' || input[position + 4] == 'a')
            && is_whitespace_or_slash(input[position + 5])) {
            // 1. Advance the position pointer so that it points at the next 0x09, 0x0A, 0x0C, 0x0D, 0x20, or 0x2F byte
            //    (the one in sequence of characters matched above).
            position += 6;

            // 2. Let attribute list be an empty list of strings.
            Vector<Utf16FlyString> attribute_list {};

            // 3. Let got pragma be false.
            bool got_pragma = false;

            // 4. Let need pragma be null.
            Optional<bool> need_pragma {};

            // 5. Let charset be the null value (which, for the purposes of this algorithm, is distinct from an
            //    unrecognized encoding or the empty string).
            Optional<ByteString> charset {};

            while (true) {
                // 6. Attributes: Get an attribute and its value. If no attribute was sniffed, then jump to the
                //    processing step below.
                auto attribute = prescan_get_attribute(document, input, position);
                if (!attribute)
                    break;

                // 7. If the attribute's name is already in attribute list, then return to the step labeled attributes.
                if (attribute_list.contains_slow(attribute->name()))
                    continue;

                // 8. Add the attribute's name to attribute list.
                auto const& attribute_name = attribute->name();
                attribute_list.append(attribute->name());

                // 9. Run the appropriate step from the following list, if one applies:
                //    * If the attribute's name is "http-equiv"
                if (attribute_name == AttributeNames::http_equiv) {
                    // If the attribute's value is "content-type", then set got pragma to true.
                    got_pragma = attribute->value() == "content-type"sv;
                }

                //    * If the attribute's name is "content"
                else if (attribute_name == AttributeNames::content) {
                    // Apply the algorithm for extracting a character encoding from a meta element, giving the
                    // attribute's value as the string to parse. If a character encoding is returned, and if charset is
                    // still set to null, let charset be the encoding returned, and set need pragma to true.
                    auto encoding = extract_character_encoding_from_meta_element(attribute->value().to_byte_string());
                    if (encoding.has_value() && !charset.has_value()) {
                        charset = encoding.value();
                        need_pragma = true;
                    }
                }

                //    * If the attribute's name is "charset"
                else if (attribute_name == AttributeNames::charset) {
                    // Let charset be the result of getting an encoding from the attribute's value, and set need pragma
                    // to false.
                    auto maybe_charset = TextCodec::get_standardized_encoding(attribute->value());
                    if (maybe_charset.has_value()) {
                        charset = Optional<ByteString> { maybe_charset };
                        need_pragma = { false };
                    }
                }

                // 10. Return to the step labeled attributes.
            }

            // 11. Processing: If need pragma is null, then jump to the step below labeled next byte.
            if (!need_pragma.has_value())
                continue;

            // 12. If need pragma is true but got pragma is false, then jump to the step below labeled next byte.
            if (need_pragma.value() && !got_pragma)
                continue;

            // 13. If charset is failure, then jump to the step below labeled next byte.
            if (!charset.has_value())
                continue;

            // 14. If charset is UTF-16BE/LE, then set charset to UTF-8.
            // NB: https://encoding.spec.whatwg.org/#common-infrastructure-for-utf-16be-and-utf-16le
            if (charset.value() == "UTF-16BE" || charset.value() == "UTF-16LE")
                return "UTF-8";

            // 15. If charset is x-user-defined, then set charset to windows-1252.
            if (charset.value() == "x-user-defined")
                return "windows-1252";

            // 16. Return charset.
            return charset.value();
        }

        // * A sequence of bytes starting with a 0x3C byte (<), optionally a 0x2F byte (/), and finally a byte in the
        //   range 0x41-0x5A or 0x61-0x7A (A-Z or a-z)
        else if (!prescan_should_abort(input, position + 3) && input[position] == '<'
            && ((input[position + 1] == '/' && is_ascii_alpha(input[position + 2])) || is_ascii_alpha(input[position + 1]))) {
            // 1. Advance the position pointer so that it points at the next 0x09 (HT), 0x0A (LF), 0x0C (FF), 0x0D (CR),
            //    0x20 (SP), or 0x3E (>) byte.
            while (!prescan_should_abort(input, position) && !is_whitespace_or_end_chevron(input[position]))
                ++position;

            // 2. Repeatedly get an attribute until no further attributes can be found, then jump to the step below
            //    labeled next byte.
            while (prescan_get_attribute(document, input, position)) { }
            continue;
        }

        // * A sequence of bytes starting with: 0x3C 0x21 (`<!`)
        // * A sequence of bytes starting with: 0x3C 0x2F (`</`)
        // * A sequence of bytes starting with: 0x3C 0x3F (`<?`)
        else if (!prescan_should_abort(input, position + 1) && input[position] == '<'
            && (input[position + 1] == '!' || input[position + 1] == '/' || input[position + 1] == '?')) {
            // Advance the position pointer so that it points at the first 0x3E byte (>) that comes after the 0x3C byte
            // that was found.
            position += 2;
            while (!prescan_should_abort(input, position) && input[position] != '>')
                ++position;
        }

        // * Any other byte
        else {
            // Do nothing with that byte.
        }

        // 4. Next byte: Move position so it points at the next byte in the input byte stream, and return to the step
        //    above labeled loop.
        ++position;
    }
    return {};
}

// https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
Optional<ByteString> run_prescan_byte_stream_algorithm(DOM::Document& document, ReadonlyBytes input)
{
    // If at any point during these steps the user agent either runs out of bytes or reaches its end condition, then
    // abort the prescan a byte stream to determine its encoding algorithm and return the result get an XML encoding
    // applied to the same bytes that the prescan a byte stream to determine its encoding algorithm was applied to.
    // Otherwise, these steps will return a character encoding.
    if (auto encoding = run_prescan_byte_stream_algorithm_steps(document, input); encoding.has_value())
        return encoding;
    return get_an_xml_encoding(input);
}

// https://encoding.spec.whatwg.org/#bom-sniff
Optional<ByteString> run_bom_sniff(ReadonlyBytes input)
{
    if (input.size() >= 3) {
        // 1. Let BOM be the result of peeking 3 bytes from ioQueue, converted to a byte sequence.
        // 2. For each of the rows in the table below, starting with the first one and going down, if BOM starts with the bytes given in the first column, then return the encoding given in the cell in the second column of that row. Otherwise, return null.
        // Byte order mark  Encoding
        // 0xEF 0xBB 0xBF   UTF-8
        // 0xFE 0xFF        UTF-16BE
        // 0xFF 0xFE        UTF-16LE
        if (input[0] == 0xEF && input[1] == 0xBB && input[2] == 0xBF) {
            return "UTF-8";
        }
        if (input[0] == 0xFE && input[1] == 0xFF) {
            return "UTF-16BE";
        }
        if (input[0] == 0xFF && input[1] == 0xFE) {
            return "UTF-16LE";
        }
    }
    return {};
}

ByteString extract_tld_hint(URL::URL const& url)
{
    // Extract the rightmost DNS label from the URL's host as a TLD hint for chardetng.
    // chardetng uses this to improve detection accuracy for country-code TLDs (.jp, .ru, .cn, …).
    // Skip IP addresses — only domain names have meaningful TLDs.
    auto const& maybe_host = url.host();
    if (!maybe_host.has_value() || !maybe_host->is_domain())
        return {};
    auto host_string = maybe_host->serialize();
    StringView host_view = host_string;
    auto last_dot = host_view.find_last('.');
    StringView tld_label = last_dot.has_value()
        ? host_view.substring_view(*last_dot + 1)
        : host_view;
    return tld_label.is_empty() ? ByteString {} : ByteString { tld_label };
}

EncodingDeclarationPrescan::EncodingDeclarationPrescan(bool scripting_enabled)
    : m_scanner(rust_html_meta_charset_scanner_create(scripting_enabled))
{
}

EncodingDeclarationPrescan::~EncodingDeclarationPrescan()
{
    rust_html_meta_charset_scanner_destroy(m_scanner);
}

EncodingDeclarationPrescan::Result EncodingDeclarationPrescan::scan(ReadonlyBytes bytes, bool input_complete)
{
    auto result = rust_html_meta_charset_scanner_scan(m_scanner, bytes, input_complete, &m_encoding,
        [](void* context, RustFfiHtmlUtf16View value, bool is_content) {
            auto& encoding = *static_cast<Optional<StringView>*>(context);
            // NB: The scanner reads bytes that haven't been decoded yet, so the value is a byte per code unit unless
            //     a character reference put something else in it. An encoding label with such a code unit in it names
            //     no encoding, but a content attribute may still have a charset next to one.
            auto value_view = utf16_view_from_ffi(value);
            if (is_content) {
                encoding = extract_character_encoding_from_meta_element(MUST(value_view.to_byte_string()));
            } else if (value_view.has_latin1_storage()) {
                encoding = TextCodec::get_standardized_encoding(StringView { value_view.latin1_span() });
            } else {
                encoding = {};
            }
            return encoding.has_value();
        });

    switch (result) {
    case RustFfiMetaCharsetScanResult::NeedMoreInput:
        return Result::NeedMoreInput;
    case RustFfiMetaCharsetScanResult::Found:
        // https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
        // If charset is UTF-16BE/LE, then set charset to UTF-8.
        // If charset is x-user-defined, then set charset to windows-1252.
        if (m_encoding->is_one_of("UTF-16BE"sv, "UTF-16LE"sv))
            m_encoding = "UTF-8"sv;
        else if (*m_encoding == "x-user-defined"sv)
            m_encoding = "windows-1252"sv;
        return Result::Found;
    case RustFfiMetaCharsetScanResult::NotFound:
        return Result::NotFound;
    }
    VERIFY_NOT_REACHED();
}

Optional<EncodingSniffingResult> sniff_encoding_before_prescan(ReadonlyBytes input, Optional<MimeSniff::MimeType> const& maybe_mime_type)
{
    // 1. If the result of BOM sniffing is an encoding, return that encoding with confidence certain.
    auto bom = run_bom_sniff(input);
    if (bom.has_value())
        return EncodingSniffingResult { bom.release_value(), EncodingConfidence::Certain };
    // 2. FIXME: If the user has explicitly instructed the user agent to override the document's character encoding with a specific encoding,
    //    optionally return that encoding with the confidence certain.

    // 3. FIXME: The user agent may wait for more bytes of the resource to be available, either in this step or at any later step in this algorithm.
    //    For instance, a user agent might wait 500ms or 1024 bytes, whichever came first. In general preparsing the source to find the encoding improves performance,
    //    as it reduces the need to throw away the data structures used when parsing upon finding the encoding information. However, if the user agent delays too long
    //    to obtain data to determine the encoding, then the cost of the delay could outweigh any performance improvements from the preparse.

    // 4. If the transport layer specifies a character encoding, and it is supported, return that encoding with the confidence certain.
    if (maybe_mime_type.has_value()) {
        // FIXME: This is awkward because lecacy_extract_an_encoding can not fail
        auto maybe_transport_encoding = Fetch::Infrastructure::legacy_extract_an_encoding(maybe_mime_type, "invalid"sv);
        if (maybe_transport_encoding != "invalid"sv)
            return EncodingSniffingResult { maybe_transport_encoding, EncodingConfidence::Certain };
    }

    // 5. Optionally, prescan the byte stream to determine its encoding, ...
    //    AD-HOC: Of the prescan algorithm, only its check for a UTF-16 XML declaration runs here. See
    //            EncodingDeclarationPrescan for the rest.
    if (auto encoding = prescan_for_utf16_xml_declaration(input); encoding.has_value())
        return EncodingSniffingResult { encoding.release_value(), EncodingConfidence::Tentative };

    return {};
}

// https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
EncodingSniffingResult run_encoding_sniffing_algorithm(DOM::Document& document, ReadonlyBytes input, Optional<MimeSniff::MimeType> maybe_mime_type, GC::Ptr<DOM::Document> loading_container_document)
{
    if (auto result = sniff_encoding_before_prescan(input, maybe_mime_type); result.has_value())
        return result.release_value();

    // 5. Optionally, prescan the byte stream to determine its encoding, with the end condition being when the user agent decides that scanning further bytes would not
    //    be efficient. User agents are encouraged to only prescan the first 1024 bytes. User agents may decide that scanning any bytes is not efficient, in which case
    //    these substeps are entirely skipped.
    //    The aforementioned algorithm returns either a character encoding or failure. If it returns a character encoding, then return the same encoding, with confidence tentative.
    //    AD-HOC: Find the declaration by tokenizing the bytes as the HTML parser will, as proposed in
    //            https://github.com/whatwg/html/issues/6962, rather than with the prescan algorithm.
    EncodingDeclarationPrescan prescan { document.is_scripting_enabled() };
    if (prescan.scan(input, true) == EncodingDeclarationPrescan::Result::Found)
        return { ByteString { prescan.encoding() }, EncodingConfidence::Tentative };

    return sniff_encoding_after_prescan(document, input, loading_container_document);
}

EncodingSniffingResult sniff_encoding_after_prescan(DOM::Document& document, ReadonlyBytes input, GC::Ptr<DOM::Document> loading_container_document)
{
    // AD-HOC: The prescan algorithm gets an XML encoding when it finds no declaration, so do that here.
    if (auto xml_encoding = get_an_xml_encoding(input); xml_encoding.has_value())
        return { xml_encoding.release_value(), EncodingConfidence::Tentative };

    // 6. If the HTML parser for which this algorithm is being run is associated with a Document d whose container document is non-null, then:
    auto parent_document = loading_container_document ? loading_container_document : document.container_document();
    if (parent_document) {
        // 1. Let parentDocument be d's container document.
        // 2. If parentDocument's origin is same origin with d's origin and parentDocument's character encoding is not UTF-16BE/LE, then return parentDocument's character
        //    encoding, with the confidence tentative.
        if (parent_document->origin().is_same_origin(document.origin())) {
            auto parent_encoding = parent_document->character_set().to_byte_string();
            if (!parent_encoding.is_one_of_ignoring_ascii_case("UTF-16BE"sv, "UTF-16LE"sv))
                return { move(parent_encoding), EncodingConfidence::Tentative };
        }
    }

    // 7. Otherwise, if the user agent has information on the likely encoding for this page, e.g. based on the encoding of the page when it was last visited, then return
    //    that encoding, with the confidence tentative.

    // 8. The user agent may attempt to autodetect the character encoding from applying frequency analysis
    //    or other algorithms to the data stream. Such algorithms may use information about the resource
    //    other than the resource's contents, including the address of the resource.
    //    If autodetection succeeds in determining a character encoding, and that encoding is a supported encoding,
    //    then return that encoding, with the confidence tentative. [UNIVCHARDET]

    auto tld_hint = extract_tld_hint(document.url());

    u8 const* encoding_name_ptr = nullptr;
    size_t encoding_name_len = 0;

    bool allow_utf8_detection = document.url().scheme() == "file"sv;

    Parser::rust_detect_encoding(input, tld_hint.bytes(), allow_utf8_detection, &encoding_name_ptr, &encoding_name_len);
    auto detected = StringView { reinterpret_cast<char const*>(encoding_name_ptr), encoding_name_len };
    auto standardized = TextCodec::get_standardized_encoding(detected);
    if (standardized.has_value())
        return { ByteString { standardized.value() }, EncodingConfidence::Tentative };

    // 9. Otherwise, return an implementation-defined or user-specified default character encoding, with the confidence tentative.
    //    In controlled environments or in environments where the encoding of documents can be prescribed (for example, for user agents intended for dedicated use in new
    //    networks), the comprehensive UTF-8 encoding is suggested.
    return { "UTF-8", EncodingConfidence::Tentative };
}

void web_html_get_an_xml_encoding(ReadonlyBytes input, void* label, void (*on_label)(void*, ReadonlyBytes))
{
    if (auto encoding = get_an_xml_encoding(input); encoding.has_value())
        on_label(label, encoding->bytes());
}

}
