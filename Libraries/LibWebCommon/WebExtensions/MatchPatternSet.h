/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web::FFI {

struct FfiMatchPatternSet;

}

namespace Web::WebExtensions {

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Match_patterns
// A set of match patterns, which matches a URL that any of them matches.
class WEBCOMMON_API MatchPatternSet final : public AtomicRefCounted<MatchPatternSet> {
public:
    // Returns null if one of the patterns is not valid.
    // NB: The caller decides what that means, as matching every URL is the safe answer for some sets, and no URL for
    //     others.
    static RefPtr<MatchPatternSet> create(ReadonlySpan<String> patterns);
    ~MatchPatternSet();

    bool matches(URL::URL const&) const;

    // Whether a pattern of the set, as a host permission, grants the URL: whether it matches its scheme, host and port,
    // whatever its path.
    bool grants_host_of(URL::URL const&) const;

private:
    explicit MatchPatternSet(FFI::FfiMatchPatternSet*);

    FFI::FfiMatchPatternSet* m_set { nullptr };
};

}
