/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#concept-create-element
// NB: libweb_rust creates the element, see Rust/src/dom/element_factory.rs.
WebIDL::ExceptionOr<GC::Ref<Element>> create_element(Document& document, Utf16FlyString local_name, Optional<Utf16FlyString> namespace_, Optional<Utf16FlyString> prefix, Optional<Utf16FlyString> is_value, bool synchronous_custom_elements_flag, Variant<GC::Ptr<HTML::CustomElementRegistry>, Default> registry)
{
    auto qualified_name = QualifiedName { move(local_name), move(prefix), move(namespace_) };
    auto const* registry_or_null = registry.get_pointer<GC::Ptr<HTML::CustomElementRegistry>>();
    auto* element = RustFFI::rust_dom_create_an_element(&document, qualified_name.identity(), is_value.has_value() ? is_value->raw_identity() : 0,
        synchronous_custom_elements_flag, !registry_or_null, registry_or_null ? registry_or_null->ptr() : nullptr);
    return GC::Ref { static_cast<Element&>(*element) };
}

}
