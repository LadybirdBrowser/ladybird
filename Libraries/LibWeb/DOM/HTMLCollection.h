/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/HTMLCollection.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/DOM/ClassNames.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// NOTE: HTMLCollection is in the DOM namespace because it's part of the DOM specification.

// https://dom.spec.whatwg.org/#interface-htmlcollection
class HTMLCollection : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(HTMLCollection, html_collection)

public:
    enum class Scope : u8 {
        Children = to_underlying(RustFFI::CollectionScope::Children),
        Descendants = to_underlying(RustFFI::CollectionScope::Descendants),
    };

    // See RustFFI::CollectionFilter for what each filter compares with its names.
    struct Filter {
        RustFFI::CollectionFilter filter { RustFFI::CollectionFilter::All };
        Optional<Utf16FlyString> name {};
        Optional<Utf16FlyString> other_name {};
        ClassNames class_names {};
        bool in_quirks_mode { false };
    };

    [[nodiscard]] static GC::Ref<HTMLCollection> create(ParentNode& root, Scope, Filter const&);

    u32 length() const;
    Element* item(u32 index) const;
};

}
