/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Bindings/History.h>

namespace Web::HTML {

struct StorageSerializationRecord;

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface
// The state of History and its algorithms are in Bindings/Rust/src/html/history.rs.
class History final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(History, history)

public:
    [[nodiscard]] static GC::Ref<History> create(DOM::Document&);

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-index
    u64 index() const;
    void set_index(u64);

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-length
    u64 length() const;
    void set_length(u64);

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-state
    void set_state_to_null();

    // Steps 2 and 3 of https://html.spec.whatwg.org/multipage/browsing-the-web.html#restore-the-history-object-state,
    // which deserialize the state in targetRealm, the relevant realm of the document.
    void restore_state(StorageSerializationRecord const& classic_history_api_state, DOM::Document const&);
};

}
