/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/NonnullRefPtr.h>
#include <AK/String.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web::FFI {

struct FfiMatchPatternSet;

}

namespace Web::WebExtensions {

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Match_patterns
// A set of match patterns, which matches a URL that any of them matches. A set with a pattern that is not valid matches
// every URL.
class WEBCOMMON_API MatchPatternSet final : public AtomicRefCounted<MatchPatternSet> {
public:
    static NonnullRefPtr<MatchPatternSet> create(ReadonlySpan<String> patterns);
    ~MatchPatternSet();

    bool matches(URL::URL const&) const;

private:
    explicit MatchPatternSet(FFI::FfiMatchPatternSet*);

    FFI::FfiMatchPatternSet* m_set { nullptr };
};

}
