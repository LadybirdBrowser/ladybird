/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/AdoptedStyleSheets.h>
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
    static_assert(offsetof(ShadowRoot, m_user_agent_internal) == sizeof(RustFFI::ShadowRootPrefix));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(ShadowRoot, m_shadow_root_core) >= sizeof(DocumentFragment));
    static_assert(alignof(ShadowRoot) == alignof(RustFFI::ShadowRootObject));
    document().register_shadow_root({}, *this);
}

ShadowRoot::~ShadowRoot() = default;

void ShadowRoot::finalize()
{
    Base::finalize();
    document().unregister_shadow_root({}, *this);
    document().remove_shadow_root_needing_slot_assignment({}, *this);
}

void ShadowRoot::adopted_from(Document& old_document)
{
    Base::adopted_from(old_document);

    // The document tracks its shadow roots for document-wide walks (media invalidation, user style changes,
    // tree-scoped name lookups), so adoption has to move this shadow root to the new document's list.
    old_document.unregister_shadow_root({}, *this);
    document().register_shadow_root({}, *this);
    // NB: Unlike a new root, this one may bring sheets along.
    document().note_style_sheet_set_change();
    if (m_shadow_root_core.flags & RustFFI::SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT) {
        old_document.remove_shadow_root_needing_slot_assignment({}, *this);
        document().add_shadow_root_needing_slot_assignment({}, *this);
    }

    // Identities belong to one document's engine, so the root and its scope have to be minted
    // again in the new one. Its sheets are re-adopted through the CSSOM, which is what attaches
    // them to the new identities. Attaching a sheet names even a disconnected root, so the old
    // document's node table may still hold it.
    CSS::StyleEngineFFI::style_engine_unregister_style_node(old_document.style_computer().style_engine().host(), style_node_id().value());
    m_core.style_node_id = 0;
    set_style_engine_tree_scope(0);
}

GC::Ptr<Element> ShadowRoot::active_element()
{
    return calculate_active_element(*this);
}

void ShadowRoot::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_adopted_style_sheets);
    m_anchor_name_map.visit_edges(visitor);
}

GC::Ref<GC::ForeignCell> ShadowRoot::adopted_style_sheets() const
{
    if (!m_adopted_style_sheets)
        m_adopted_style_sheets = create_adopted_style_sheets_list(const_cast<ShadowRoot&>(*this));
    return *m_adopted_style_sheets;
}

void ShadowRoot::did_start_needing_slot_assignment()
{
    document().add_shadow_root_needing_slot_assignment({}, *this);
}

void ShadowRoot::assign_slottables_if_needed()
{
    // AD-HOC: Assigned nodes are recomputed lazily, see Rust/src/dom/slots.rs.
    document().remove_shadow_root_needing_slot_assignment({}, *this);
    RustFFI::rust_dom_assign_slottables_if_needed(this);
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

// NB: What adopting a shadow root does with its adopted style sheets, see Rust/src/dom/adopt.rs.
void RustFFI::web_dom_shadow_root_clear_adopted_style_sheets(Node* shadow_root)
{
    clear_adopted_style_sheets(AdoptedStyleSheetsAccess::adopted_style_sheets(as<ShadowRoot>(*shadow_root)));
}

}
