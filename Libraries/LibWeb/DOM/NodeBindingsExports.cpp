/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentOrShadowRoot.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>

// NB: The engine functions that the Rust bindings of the members that several node interfaces share, those of the
//     DocumentOrShadowRoot mixin among them, call. The Rust bindings check the this value and pass the start of its
//     cell, the DOM::Node.

namespace Web::DOM {

extern "C" {

// Called by the Rust bindings of the node interfaces.
Element* web_dom_active_element(Node* document_or_shadow_root);

Element* web_dom_active_element(Node* document_or_shadow_root)
{
    if (auto* document = as_if<Document>(*document_or_shadow_root))
        return const_cast<Element*>(document->active_element());
    return calculate_active_element(as<ShadowRoot>(*document_or_shadow_root)).ptr();
}
}

}
