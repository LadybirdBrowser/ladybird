/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentOrShadowRoot.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Utils.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>

namespace Web::DOM {

GC::Ref<ShadowRoot> ShadowRoot::create(Document& document, Element& host, ShadowRootMode mode)
{
    auto& shadow_root = *RustFFI::rust_dom_create_shadow_root(&document, &host, mode == ShadowRootMode::Closed);
    return GC::CellConstructionHook<ShadowRoot>::construct_payload(shadow_root);
}

// NB: libweb_rust made the prefix of the shadow root, with its node document, its host and whether it is closed.
ShadowRoot::ShadowRoot(RustMadePrefix prefix)
    : DocumentFragment(prefix)
{
    // NB: libweb_rust reads a shadow root as the ShadowRootPrefix it starts with.
    static_assert(offsetof(ShadowRoot, m_shadow_root_core) == offsetof(RustFFI::ShadowRootPrefix, core));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(ShadowRoot, m_shadow_root_core) >= sizeof(DocumentFragment));
    static_assert(alignof(ShadowRoot) == alignof(RustFFI::ShadowRootObject));
}

ShadowRoot::~ShadowRoot() = default;

void ShadowRoot::finalize()
{
    Base::finalize();
    RustFFI::rust_dom_shadow_root_finalize(this);
}

GC::Ptr<Element> ShadowRoot::active_element()
{
    return calculate_active_element(*this);
}

void ShadowRoot::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_anchor_name_map.visit_edges(visitor);
}

// https://dom.spec.whatwg.org/#dom-documentorshadowroot-customelementregistry
GC::Ptr<HTML::CustomElementRegistry> ShadowRoot::custom_element_registry() const
{
    // 1. If this is a document, then return this’s custom element registry.
    // NB: Impossible.

    // 2. Assert: this is a ShadowRoot node.
    // 3. Return this’s custom element registry.
    return m_shadow_root_core.custom_element_registry;
}

}
