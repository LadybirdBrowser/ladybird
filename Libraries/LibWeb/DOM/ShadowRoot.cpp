/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/Invalidation/AdoptedStyleSheetInvalidator.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetList.h>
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
    , m_style_scope(*this)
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
    set_style_node_id(0);
    set_style_engine_tree_scope(0);
}

void ShadowRoot::set_style_node_id(CSS::StyleNodeID style_node_id)
{
    m_core.style_node_id = style_node_id;
    // The layout arena keys layout tree update marks by identity alone, so one handed to this root holds none, whatever
    // the node that held it before left behind.
    if (auto* arena = document().layout_node_arena_if_created(); arena && style_node_id != 0)
        Layout::RustFFI::render_state_clear_layout_tree_update_marks(arena->host(), style_node_id.value());
}

// https://fullscreen.spec.whatwg.org/#dom-document-fullscreenelement
GC::Ptr<Element> ShadowRoot::retargeted_fullscreen_element() const
{
    // 1. If this is a shadow root and its host is not connected, then return null.
    if (!host() || !host()->is_connected())
        return nullptr;

    // 2. Let candidate be the result of retargeting fullscreen element against this.
    // NB: ShadowRoot does not have it's own top layer. But the algorithm says to get the fullscreen element from the
    //     top layer, so it's grabbed from this' document.
    auto* candidate = retarget(document().fullscreen_element().ptr(), const_cast<ShadowRoot*>(this));
    if (!candidate)
        return nullptr;

    // 3. If candidate and this are in the same tree, then return candidate.
    if (auto* retargeted_element = as<Element>(candidate); &retargeted_element->root() == &root())
        return retargeted_element;

    // 4. Return null.
    return nullptr;
}

// https://w3c.github.io/picture-in-picture/#dom-documentorshadowroot-pictureinpictureelement
GC::Ptr<Element> ShadowRoot::retargeted_picture_in_picture_element() const
{
    // 1. If this is a shadow root and its host is not connected, return null and abort these steps.
    if (!host() || !host()->is_connected())
        return nullptr;

    // 2. Let candidate be the result of retargeting Picture-in-Picture element against this.
    // NB: Only a document has its Picture-in-Picture element set, so this retargets the one of this' document.
    auto* candidate = as_if<Element>(retarget(document().picture_in_picture_element().ptr(), const_cast<ShadowRoot*>(this)));
    if (!candidate)
        return nullptr;

    // 3. If candidate and this are in the same tree, return candidate and abort these steps.
    if (&candidate->root() == &root())
        return candidate;

    // 4. Return null.
    return nullptr;
}

GC::Ptr<Element> ShadowRoot::active_element()
{
    return calculate_active_element(*this);
}

CSS::StyleSheetList& ShadowRoot::style_sheets()
{
    if (!m_style_sheets)
        m_style_sheets = CSS::StyleSheetList::create(m_style_scope);
    return *m_style_sheets;
}

CSS::StyleSheetList const& ShadowRoot::style_sheets() const
{
    return const_cast<ShadowRoot*>(this)->style_sheets();
}

void ShadowRoot::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_style_scope.visit_edges(visitor);
    visitor.visit(m_style_sheets);
    visitor.visit(m_adopted_style_sheets);
    m_anchor_name_map.visit_edges(visitor);
    for (auto const& [key, elements] : m_part_element_map) {
        for (auto const& element : elements)
            element.visit(visitor);
    }
}

GC::Ref<GC::ForeignCell> ShadowRoot::adopted_style_sheets() const
{
    if (!m_adopted_style_sheets)
        m_adopted_style_sheets = create_adopted_style_sheets_list(const_cast<ShadowRoot&>(*this));
    return *m_adopted_style_sheets;
}

void ShadowRoot::for_each_css_style_sheet(Function<void(CSS::StyleSheetState&)>&& callback) const
{
    for (auto& style_sheet : m_style_scope.style_sheets())
        callback(*style_sheet);

    if (m_adopted_style_sheets) {
        for_each_adopted_style_sheet(*m_adopted_style_sheets, [&](auto& style_sheet) {
            callback(style_sheet);
        });
    }
}

void ShadowRoot::for_each_active_css_style_sheet(Function<void(CSS::StyleSheetState&)> const& callback) const
{
    for (auto& style_sheet : m_style_scope.style_sheets()) {
        if (!style_sheet->disabled())
            callback(*style_sheet);
    }

    if (m_adopted_style_sheets) {
        for_each_adopted_style_sheet(*m_adopted_style_sheets, [&](auto& style_sheet) {
            if (!style_sheet.disabled())
                callback(style_sheet);
        });
    }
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

// https://drafts.csswg.org/css-shadow-1/#shadow-root-part-element-map
ShadowRoot::PartElementMap const& ShadowRoot::part_element_map() const
{
    // FIXME: dom_tree_version() is crude and invalidates more than necessary.
    //        Come up with a smarter way of invalidating this if it turns out to be slow.
    if (m_dom_tree_version_when_calculated_part_element_map != dom_tree_version()) {
        const_cast<ShadowRoot*>(this)->calculate_part_element_map();
        m_dom_tree_version_when_calculated_part_element_map = dom_tree_version();
    }
    return m_part_element_map;
}

// https://drafts.csswg.org/css-shadow-1/#calculate-the-part-element-map
void ShadowRoot::calculate_part_element_map()
{
    // To calculate the part element map of a shadow root, outerRoot:

    m_part_element_map.clear();

    // 1. For each descendant el within outerRoot:
    for_each_in_subtree_of_type<Element>([this](Element const& element) {
        // 1. For each name in el’s part name list, append el to outerRoot’s part element map[name].
        for (auto const& name : element.part_names())
            m_part_element_map.ensure(name).set({ const_cast<Element&>(element), {} });

        // 2. If el is a shadow host itself then let innerRoot be its shadow root.
        if (element.is_shadow_host()) {
            auto inner_root = element.shadow_root();

            // 3. Calculate innerRoot’s part element map.
            auto const& inner_map = inner_root->part_element_map();

            // 4. For each innerName/outerName in el’s forwarded part name list:
            element.for_each_exported_part([&](Utf16View inner_name_view, Utf16View outer_name_view) {
                // 1. If innerName is an ident:
                if (auto it = inner_map.find(inner_name_view); it != inner_map.end()) {
                    // 1. Let innerParts be innerRoot’s part element map[innerName]
                    // 2. Append the elements in innerParts to outerRoot’s part element map[outerName]
                    if (inner_name_view == outer_name_view) {
                        for (auto const& abstract_el : it->value)
                            m_part_element_map.ensure(it->key).set(abstract_el);
                    } else {
                        auto outer_name = Utf16FlyString::from_utf16(outer_name_view);
                        for (auto const& abstract_el : it->value)
                            m_part_element_map.ensure(outer_name).set(abstract_el);
                    }
                }
                // FIXME: 2. If innerName is a pseudo-element name, append innerRoot’s
                //        pseudo-element(s) with that name to outerRoot’s part element map[outerName].
            });
        }

        return TraversalDecision::Continue;
    });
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

void RustFFI::web_dom_shadow_root_detach_adopted_style_sheets(Node* shadow_root)
{
    for_each_adopted_style_sheet(AdoptedStyleSheetsAccess::adopted_style_sheets(as<ShadowRoot>(*shadow_root)), [&](CSS::StyleSheetState& sheet) {
        CSS::record_stylesheet_detached(sheet, *shadow_root);
    });
}

void RustFFI::web_dom_shadow_root_attach_adopted_style_sheets(Node* shadow_root)
{
    for_each_adopted_style_sheet(AdoptedStyleSheetsAccess::adopted_style_sheets(as<ShadowRoot>(*shadow_root)), [&](CSS::StyleSheetState& sheet) {
        CSS::record_stylesheet_attached(sheet, *shadow_root, nullptr);
        CSS::Invalidation::invalidate_style_after_adopting_style_sheet(*shadow_root, sheet);
    });
}

}

namespace Web::Bindings {

GC::Ref<CSS::StyleSheetList> style_sheets(DOM::ShadowRoot& shadow_root)
{
    return shadow_root.style_sheets();
}

}
