/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/HTMLAllCollection.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface
class HTMLAllCollection final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(HTMLAllCollection, html_all_collection)

public:
    [[nodiscard]] static GC::Ref<HTMLAllCollection> create(DOM::Document&);
};

}
