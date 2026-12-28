/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/String.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibURL/URL.h>

namespace Web {

class FETCH_API ContentBlocker {
    AK_MAKE_NONCOPYABLE(ContentBlocker);
    AK_MAKE_NONMOVABLE(ContentBlocker);

public:
    AK_ALLOC_WITH_KMALLOC;

    enum class ResourceType : u8 {
        Document,
        Font,
        Image,
        Media,
        Object,
        Other,
        Ping,
        Script,
        Stylesheet,
        Subdocument,
        WebSocket,
        XMLHttpRequest,
    };

    static ContentBlocker& the();

    bool has_rules() const { return m_engine.load(AK::MemoryOrder::memory_order_relaxed) != nullptr; }
    bool has_cosmetic_rules() const { return m_has_cosmetic_rules.load(AK::MemoryOrder::memory_order_relaxed); }

    struct Result {
        bool blocked { false };
        Optional<URL::URL> rewritten_url;
        Optional<URL::URL> redirect;
    };

    ByteString csp_directives(URL::URL const&, URL::URL const& source_url, ResourceType, StringView method) const;
    Result check_request(URL::URL const&, URL::URL const& source_url, ResourceType, StringView method) const;
    bool is_filtered(URL::URL const&) const;
    bool is_filtered(URL::URL const&, URL::URL const& source_url, ResourceType, StringView method = {}) const;
    bool is_filtered(URL::URL const&, URL::URL const& source_url, Optional<Fetch::Infrastructure::Request::Destination> const&, Optional<Fetch::Infrastructure::Request::InitiatorType> const&, Fetch::Infrastructure::Request::Mode, StringView method = {}) const;
    ErrorOr<void> set_patterns(ReadonlySpan<String>);
    ErrorOr<void> set_rules_from_bytes(ReadonlyBytes);

    // Compiling the rules is the expensive step. The browser process does it once, and every process that uses the rules
    // then reads the same compiled rules in place.
    static ErrorOr<ByteBuffer> compile_rules(ReadonlyBytes);
    ErrorOr<void> set_compiled_rules(Core::ImmutableBytes);

    struct RemovalRule {
        Vector<Utf16FlyString> names;
        Utf16String selector;
        bool attribute;
        bool complete;
        bool stay;

        bool operator==(RemovalRule const&) const = default;
    };
    Vector<RemovalRule> removal_rules_for_url(URL::URL const&) const;
    Utf16String cosmetic_style_sheet_for_url(URL::URL const&) const;
    Utf16String cosmetic_style_sheet_for_url(URL::URL const&, ReadonlySpan<Utf16FlyString> classes, ReadonlySpan<Utf16FlyString> ids) const;
    bool has_generic_cosmetic_selectors_for_url(URL::URL const&, ReadonlySpan<Utf16FlyString> classes, ReadonlySpan<Utf16FlyString> ids) const;

    static ResourceType resource_type_from_fetch_metadata(Optional<Fetch::Infrastructure::Request::Destination> const&, Optional<Fetch::Infrastructure::Request::InitiatorType> const&, Fetch::Infrastructure::Request::Mode);
    static URL::URL source_url_for_matching(URL::URL const&);
    // The type of a request as the webRequest API of extensions names it.
    static StringView web_request_type_from_fetch_metadata(Optional<Fetch::Infrastructure::Request::Destination> const&, Optional<Fetch::Infrastructure::Request::InitiatorType> const&, Fetch::Infrastructure::Request::Mode);

private:
    ContentBlocker();
    ~ContentBlocker();

    // Agents on any thread ask, and the engine is not one that several threads can use at once. The atomics let a check
    // for no rules at all skip the lock.
    mutable Mutex m_mutex;
    Atomic<bool> m_has_cosmetic_rules { false };
    Atomic<void*> m_engine { nullptr };
};

}
