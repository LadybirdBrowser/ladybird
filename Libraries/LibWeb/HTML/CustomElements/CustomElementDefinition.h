/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-definition
// The custom element definitions of a CustomElementRegistry are implemented in
// Bindings/Rust/src/html/custom_element_registry.rs, which C++ reads them through.
class WEB_API CustomElementDefinition final : public GC::ForeignCell {
public:
    // The lifecycle callbacks of a definition, in the order that custom_element_registry.rs numbers them.
    enum class LifecycleCallback : u8 {
        ConnectedCallback,
        DisconnectedCallback,
        ConnectedMoveCallback,
        AdoptedCallback,
        AttributeChangedCallback,
        FormAssociatedCallback,
        FormResetCallback,
        FormDisabledCallback,
        FormStateRestoreCallback,
    };

    // The lifecycle callback with the callback name, one of CustomElementReactionNames.
    static LifecycleCallback lifecycle_callback_with_name(Utf16FlyString const& callback_name);

    Utf16FlyString name() const;
    Utf16FlyString local_name() const;

    WebIDL::CallbackType& constructor() const;
    GC::Ptr<WebIDL::CallbackType> lifecycle_callback(LifecycleCallback) const;

    bool observes_attribute(Utf16FlyString const& attribute_name) const;

    bool form_associated() const;
    bool disable_internals() const;
    bool disable_shadow() const;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-construction-stack
    struct ConstructionStackEntry {
        bool is_empty_stack { false };
        // NB: Null for an already constructed marker.
        GC::Ptr<DOM::Element> element;
    };
    void push_onto_construction_stack(DOM::Element&);
    void pop_construction_stack();
    ConstructionStackEntry last_entry_in_construction_stack() const;
    void replace_last_entry_in_construction_stack_with_already_constructed_marker();
};

}
