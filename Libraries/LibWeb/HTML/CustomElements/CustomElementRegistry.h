/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/CustomElementRegistry.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/custom-elements.html#customelementregistry
// CustomElementRegistry and its custom element definitions are implemented in
// Bindings/Rust/src/html/custom_element_registry.rs.
class WEB_API CustomElementRegistry final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(CustomElementRegistry, custom_element_registry)

public:
    [[nodiscard]] static GC::Ref<CustomElementRegistry> create_global(DOM::Document&);

    bool is_scoped() const;
    void append_scoped_document(GC::Ref<DOM::Document>);

    GC::Ptr<CustomElementDefinition> get_definition_with_name_and_local_name(Utf16FlyString const& name, Utf16FlyString const& local_name) const;
    GC::Ptr<CustomElementDefinition> get_definition_from_new_target(JS::FunctionObject const& new_target) const;
};

GC::Ptr<CustomElementRegistry> look_up_a_custom_element_registry(DOM::Node const&);
GC::Ptr<CustomElementDefinition> look_up_a_custom_element_definition(GC::Ptr<CustomElementRegistry> registry, Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& local_name, Optional<Utf16FlyString> const& is);

bool is_a_global_custom_element_registry(GC::Ptr<CustomElementRegistry>);

}
