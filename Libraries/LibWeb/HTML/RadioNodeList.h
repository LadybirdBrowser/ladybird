/*
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/LiveNodeList.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#radionodelist
// NB: The Rust bindings run the steps of its value attribute, see Bindings/Rust/src/html/radio_node_list.rs.
class RadioNodeList : public DOM::LiveNodeList {
    WEB_WRAPPABLE(RadioNodeList, DOM::LiveNodeList);
    GC_DECLARE_ALLOCATOR(RadioNodeList);

public:
    [[nodiscard]] static GC::Ref<RadioNodeList> create(HTMLFormElement const& form, DOM::RustFFI::CollectionFilter, Utf16FlyString name);

    virtual ~RadioNodeList() override;

private:
    RadioNodeList(HTMLFormElement const& form, DOM::RustFFI::CollectionFilter, Utf16FlyString name);
};

}
