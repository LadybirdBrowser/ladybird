/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS {

class MediaEnvironmentSnapshot {
public:
    explicit MediaEnvironmentSnapshot(DOM::Document const&);
    // The environment of a page that runs scripts and that nothing else is known of yet: for the queries that ask no
    // more than that, as those of the user agent style sheets do.
    static MediaEnvironmentSnapshot of_a_page_with_scripting();

    Parser::ValueParserFFI::FfiMediaEnvironment ffi_environment(Parser::ValueParserFFI::FfiSteadyViewport* steady_viewport) const
    {
        return {
            .features = m_features.has_value() ? &*m_features : nullptr,
            .steady_viewport = steady_viewport,
        };
    }

private:
    MediaEnvironmentSnapshot() = default;

    Optional<Parser::ValueParserFFI::MediaFeatureEnvironment> m_features;
};

namespace Parser {

inline ValueParserFFI::FfiUtf16View ffi_utf16_view(Utf16View view)
{
    return {
        .latin1 = view.has_latin1_storage() ? view.latin1_span().data() : nullptr,
        .utf16 = view.has_latin1_storage() ? nullptr : reinterpret_cast<u16 const*>(view.utf16_span().data()),
        .length = view.length_in_code_units(),
    };
}

}

class RustMediaList {
    AK_MAKE_NONCOPYABLE(RustMediaList);

public:
    enum class Ownership {
        Adopt,
        Borrow,
    };

    RustMediaList()
        : RustMediaList(Parser::ValueParserFFI::rust_media_list_create())
    {
    }
    explicit RustMediaList(Parser::ValueParserFFI::MediaList const* list, Ownership ownership = Ownership::Adopt)
        : m_list(list)
        , m_ownership(ownership)
    {
        VERIFY(list);
    }
    RustMediaList(RustMediaList&& other)
        : m_list(exchange(other.m_list, nullptr))
        , m_ownership(exchange(other.m_ownership, Ownership::Adopt))
    {
    }
    RustMediaList& operator=(RustMediaList&& other)
    {
        RustMediaList moved(move(other));
        swap(m_list, moved.m_list);
        swap(m_ownership, moved.m_ownership);
        return *this;
    }
    ~RustMediaList()
    {
        if (m_ownership == Ownership::Adopt)
            Parser::ValueParserFFI::rust_media_list_free(const_cast<Parser::ValueParserFFI::MediaList*>(m_list));
    }
    // https://drafts.csswg.org/mediaqueries-4/#parse-a-media-query-list
    static RustMediaList parse(Utf16View text)
    {
        RustMediaList list;
        list.set_text(text);
        return list;
    }

    RustMediaList retain() const { return RustMediaList { Parser::ValueParserFFI::rust_media_list_retain(m_list) }; }
    bool evaluate(DOM::Document const&) const;
    void set_text(Utf16View text) const { Parser::ValueParserFFI::rust_media_list_set_text(m_list, Parser::ffi_utf16_view(text)); }
    Parser::ValueParserFFI::MediaList const* handle() const { return m_list; }

private:
    Parser::ValueParserFFI::MediaList const* m_list;
    Ownership m_ownership { Ownership::Adopt };
};

}
