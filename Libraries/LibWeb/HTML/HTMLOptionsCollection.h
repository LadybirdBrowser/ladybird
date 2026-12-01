/*
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#htmloptionscollection
// NB: libweb_rust matches its filter and runs its members, see Rust/src/html/options_collection.rs. A select element
//     keeps its options collection among the collections it keeps, which libweb_rust has C++ allocate.
class HTMLOptionsCollection final : public DOM::HTMLCollection {
    WEB_WRAPPABLE(HTMLOptionsCollection, DOM::HTMLCollection);
    GC_DECLARE_ALLOCATOR(HTMLOptionsCollection);

public:
    [[nodiscard]] static GC::Ref<HTMLOptionsCollection> create(HTMLSelectElement& select);
    virtual ~HTMLOptionsCollection() override;

    // The select element on which the collection is rooted.
    HTMLSelectElement& select();

private:
    explicit HTMLOptionsCollection(HTMLSelectElement& select);
};

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-setter
// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element:set-the-value-of-a-new-indexed-property
WebIDL::ExceptionOr<void> set_value_of_indexed_property_of_options(HTMLSelectElement& select, u32 index, Optional<GC::Ref<DOM::Element>> option);

}
