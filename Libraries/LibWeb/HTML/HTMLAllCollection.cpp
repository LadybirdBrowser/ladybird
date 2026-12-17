/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/HTML/HTMLAllCollection.h>

namespace Web::HTML {

extern "C" {

// Defined in Bindings/Rust/src/html/html_all_collection.rs.
void* web_html_all_collection_create(DOM::Document*);

DOM::HTMLCollection* web_html_all_collection_named_collection(DOM::Document*, FlatPtr name);
}

GC::Ref<HTMLAllCollection> HTMLAllCollection::create(DOM::Document& document)
{
    return GC::Ref { *static_cast<HTMLAllCollection*>(web_html_all_collection_create(&document)) };
}

// The HTMLCollection of the elements whose name or ID is the name, which getting the "all"-named element(s) returns
// where there is more than one.
// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-named
DOM::HTMLCollection* web_html_all_collection_named_collection(DOM::Document* document, FlatPtr name)
{
    // 2. Let subCollection be an HTMLCollection object rooted at the same Document as collection, whose filter matches only elements that are either:
    // 5. Otherwise, return subCollection.
    return DOM::HTMLCollection::create(*document, DOM::HTMLCollection::Scope::Descendants, { .filter = DOM::RustFFI::CollectionFilter::AllNamedElements, .name = Utf16FlyString { Utf16String::from_raw(name) } }).ptr();
}

}
