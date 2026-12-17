/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLAllCollection.h>

namespace Web::HTML {

extern "C" {

// Defined in Bindings/Rust/src/html/html_all_collection.rs.
void* web_html_all_collection_create(DOM::Document*);
}

GC::Ref<HTMLAllCollection> HTMLAllCollection::create(DOM::Document& document)
{
    return GC::Ref { *static_cast<HTMLAllCollection*>(web_html_all_collection_create(&document)) };
}

}
