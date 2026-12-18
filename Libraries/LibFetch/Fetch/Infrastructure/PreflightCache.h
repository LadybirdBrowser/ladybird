/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/ByteString.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibFetch/Export.h>

namespace Web::Fetch::RustFFI {

struct FetchPreflightCache;

}

namespace Web::Fetch::Infrastructure {

class Request;

// https://fetch.spec.whatwg.org/#concept-cache
class FETCH_API PreflightCache final : public AtomicRefCounted<PreflightCache> {
public:
    static constexpr AK::Duration MAX_AGE_LIMIT = AK::Duration::from_seconds(7200); // 2 hours.

    PreflightCache();
    ~PreflightCache();

    // Each of these updates the max-age of the entry that matches the method or header name, or creates one.
    void cache_methods(Request const&, Vector<ByteString> const& methods, AK::Duration max_age);
    void cache_header_names(Request const&, Vector<ByteString> const& header_names, AK::Duration max_age);

    bool is_a_method_cache_entry_match(Request const&, ByteString const& method);
    bool is_a_header_name_cache_entry_match_for_each(Request const&, Vector<ByteString> const& header_names);

    void clear_cache_entries(Request const&);

private:
    // NB: Window and worker agents in the same browsing session share this cache, which the crate locks.
    RustFFI::FetchPreflightCache* m_cache;
};

}
