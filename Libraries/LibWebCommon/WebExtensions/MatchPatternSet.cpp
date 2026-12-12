/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Vector.h>
#include <LibURL/URL.h>
#include <LibWebCommon/RustFFI.h>
#include <LibWebCommon/WebExtensions/MatchPatternSet.h>

namespace Web::WebExtensions {

RefPtr<MatchPatternSet> MatchPatternSet::create(ReadonlySpan<String> patterns)
{
    Vector<ReadonlyBytes> pattern_bytes;
    pattern_bytes.ensure_capacity(patterns.size());
    for (auto const& pattern : patterns)
        pattern_bytes.unchecked_append(pattern.bytes());
    auto* set = FFI::web_extensions_create_match_pattern_set(pattern_bytes.span());
    if (!set)
        return nullptr;
    return adopt_ref(*new MatchPatternSet(set));
}

MatchPatternSet::MatchPatternSet(FFI::FfiMatchPatternSet* set)
    : m_set(set)
{
}

MatchPatternSet::~MatchPatternSet()
{
    FFI::web_extensions_free_match_pattern_set(m_set);
}

bool MatchPatternSet::matches(URL::URL const& url) const
{
    return FFI::web_extensions_match_pattern_set_matches(m_set, url.serialize().bytes());
}

bool MatchPatternSet::grants_host_of(URL::URL const& url) const
{
    return FFI::web_extensions_match_pattern_set_grants_host_of(m_set, url.serialize().bytes());
}

}
