/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>

namespace Web::Animations {

void visit_host_cell(void* visitor, void* cell, RustFFI::HostCellKind kind)
{
    auto& cell_visitor = *static_cast<GC::Cell::Visitor*>(visitor);
    switch (kind) {
    case RustFFI::HostCellKind::Cell:
        cell_visitor.visit(static_cast<GC::Cell*>(cell));
        return;
    case RustFFI::HostCellKind::Element:
        cell_visitor.visit(static_cast<DOM::Element*>(cell));
        return;
    }
    VERIFY_NOT_REACHED();
}

extern "C" {

// What Bindings/Rust/src/animations asks of the host.
enum class StyleUpdateScope : u8 {
    Element,
    Document,
};
void web_animation_update_style_of_element(DOM::Node*, bool has_pseudo_element, u8 pseudo_element, StyleUpdateScope);
}

// NB: Script observes a CSS animation or transition with the style of its owning element computed, and the play state
//     of an animation, or the animations of a node, with the style of the node document computed.
// https://drafts.csswg.org/css-conditional-5/#animated-containers
// NB: Whether an element around or inside the node has a style that a size container query decides, which the size of
//     the container decides once layout settles it.
static bool style_around_node_depends_on_size_container_query(DOM::Node& node)
{
    // NB: The elements around are those the style inherits through, such as the slot a slotted element is assigned to.
    Optional<DOM::AbstractElement> inheriting_element;
    if (auto* element = as_if<DOM::Element>(node)) {
        inheriting_element = DOM::AbstractElement { *element };
    } else if (auto* shadow_root = as_if<DOM::ShadowRoot>(node)) {
        if (host_of(*shadow_root)->style_depends_on_size_container_query())
            return true;
        inheriting_element = DOM::AbstractElement { *host_of(*shadow_root) };
    }
    if (inheriting_element.has_value()) {
        for (auto ancestor = inheriting_element->element_to_inherit_style_from(); ancestor.has_value(); ancestor = ancestor->element_to_inherit_style_from()) {
            if (ancestor->element().style_depends_on_size_container_query())
                return true;
        }
    }
    bool depends = false;
    node.for_each_in_inclusive_subtree_of_type<DOM::Element>([&](DOM::Element const& element) {
        if (!element.style_depends_on_size_container_query())
            return TraversalDecision::Continue;
        depends = true;
        return TraversalDecision::Break;
    });
    return depends;
}

void web_animation_update_style_of_element(DOM::Node* node, bool has_pseudo_element, u8 pseudo_element, StyleUpdateScope scope)
{
    if (scope == StyleUpdateScope::Document) {
        auto& document = node->document();
        document.update_style();
        // Styles that size container queries decide depend on the sizes of their containers, which only layout settles.
        if (!document.layout_is_up_to_date() && style_around_node_depends_on_size_container_query(*node))
            document.update_layout(DOM::UpdateLayoutReason::GetAnimations);
        return;
    }
    DOM::AbstractElement owning_element { as<DOM::Element>(*node), has_pseudo_element ? static_cast<CSS::PseudoElement>(pseudo_element) : Optional<CSS::PseudoElement> {} };
    node->document().update_style_for_element(owning_element, DOM::Document::StyleUpdateMode::OnlyIfNeeded);
}

// NB: What the timelines associated with a document ask of it and of its layout.
extern "C" {

// Declared in Rust/src/animations.
RustFFI::DocumentAnimations* web_animation_document_animations(DOM::Document*);
bool web_animation_document_is_in_hidden_navigable(DOM::Document*);
void web_animation_request_rendering_update(DOM::Document*);
void web_animation_schedule_wakeup(DOM::Document*, double delay_ms);
RustFFI::FfiDocumentClock web_animation_document_clock(DOM::Document*);
void web_animation_prepare_to_take_frame_in(DOM::Document*);
}

RustFFI::DocumentAnimations* web_animation_document_animations(DOM::Document* document)
{
    return &document->document_animations();
}

bool web_animation_document_is_in_hidden_navigable(DOM::Document* document)
{
    auto navigable = document->navigable();
    return navigable && navigable->has_inclusive_ancestor_with_visibility_hidden();
}

void web_animation_request_rendering_update(DOM::Document* document)
{
    set_rendering_pending(*document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document->page().client().request_frame_for(*document);
}

void web_animation_schedule_wakeup(DOM::Document* document, double delay_ms)
{
    document->schedule_compositor_animation_wakeup(delay_ms);
}

void web_animation_prepare_to_take_frame_in(DOM::Document* document)
{
    HTML::main_thread_event_loop().observe_intersections_in_layout_in_flight_of(*document);
}

RustFFI::FfiDocumentClock web_animation_document_clock(DOM::Document* document)
{
    auto& settings = document->relevant_settings_object();
    return {
        .now = HighResolutionTime::relative_high_resolution_time(HighResolutionTime::unsafe_shared_current_time(), settings),
        .task_generation = settings.responsible_event_loop().task_generation(),
        .navigation_start_time = HighResolutionTime::relative_high_resolution_time(document->load_timing_info().navigation_start_time, settings),
    };
}

// NB: What the timeline records ask of the document a timeline is associated with.
extern "C" WEB_API void web_animation_note_rendering_trace_event(u8 const* event, size_t length);

extern "C" WEB_API void web_animation_note_rendering_trace_event(u8 const* event, size_t length)
{
    HTML::note_rendering_trace_event(StringView { reinterpret_cast<char const*>(event), length });
}

}

extern "C" WEB_API bool ladybird_animations_document_is_active(void* document);

extern "C" WEB_API bool ladybird_animations_document_is_active(void* document)
{
    return static_cast<Web::DOM::Document const*>(document)->is_active();
}
