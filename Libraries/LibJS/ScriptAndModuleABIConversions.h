/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Result.h>
#include <AK/StringView.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibJS/EmbeddingABIConversions.h>
#include <LibJS/ParserError.h>
#include <LibJS/Script.h>

// Conversions between the facade's scripts and those of the Rust runtime's embedding ABI. Like
// EmbeddingABIConversions.h, only the facade's own .cpp files may include this header.

namespace JS::EmbeddingABI {

inline JSRealm* realm_to_abi(Realm const& realm)
{
    return cell_to_abi<JSRealm>(realm);
}

// The runtime borrows filenames as UTF-16 and reads them back as UTF-8, which C++ hands over as a StringView.
inline Utf16String filename_to_utf16(StringView filename)
{
    return Utf16String::from_wtf8_with_replacement_character(filename);
}

// Collects the syntax errors that the runtime reports to a JSParserErrorSink as ParserErrors.
class ParserErrorCollector {
    AK_MAKE_NONCOPYABLE(ParserErrorCollector);
    AK_MAKE_NONMOVABLE(ParserErrorCollector);

public:
    ParserErrorCollector() = default;

    JSParserErrorSink const* sink() const { return &m_sink; }
    Vector<ParserError> take_errors() { return move(m_errors); }

private:
    static void append(void* context, JSOwnedUtf16String message, u32 line, u32 column)
    {
        auto& collector = *static_cast<ParserErrorCollector*>(context);
        collector.m_errors.append({ owned_utf16_string_from_abi(message), Position { line, column } });
    }

    Vector<ParserError> m_errors;
    JSParserErrorSink m_sink { .context = this, .append = append };
};

// A script or module record, or the syntax errors that kept the runtime from creating it.
template<typename Record, typename AbiRecord>
Result<GC::Ref<Record>, Vector<ParserError>> record_or_parser_errors_from_abi(AbiRecord* record, ParserErrorCollector& errors)
{
    if (!record) {
        auto parser_errors = errors.take_errors();
        VERIFY(!parser_errors.is_empty());
        return parser_errors;
    }
    return GC::Ref { cell_ref_from_abi<Record>(record) };
}

}
