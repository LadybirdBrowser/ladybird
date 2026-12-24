/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/NavigablePresenter.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/Pointers.h>

namespace Web {

// What Bindings/Rust/src/page/pointers asks of the documents and navigables of a page.
extern "C" {

GC::ForeignCell* web_page_pointers_of_document(DOM::Document*);
void web_page_for_each_pointers(DOM::Document*, void* context, void (*callback)(void* context, GC::ForeignCell*));
void web_page_content_pointers(DOM::Node*, ContentPointers&);

GC::ForeignCell* web_page_pointers_of_document(DOM::Document* document)
{
    auto navigable = document->navigable();
    return navigable ? navigable->event_handler().pointers_if_created().ptr() : nullptr;
}

void web_page_for_each_pointers(DOM::Document* document, void* context, void (*callback)(void* context, GC::ForeignCell*))
{
    auto navigable = document->navigable();
    if (!navigable)
        return;
    for (auto const& hosted_navigable : navigable->page().hosted_navigables()) {
        if (auto pointers = hosted_navigable->event_handler().pointers_if_created())
            callback(context, pointers.ptr());
    }
}

void web_page_content_pointers(DOM::Node* node, ContentPointers& content)
{
    auto* container = as_if<HTML::NavigableContainer>(*node);
    auto content_navigable = container ? HTML::content_navigable(*container) : nullptr;
    if (!content_navigable)
        return;
    if (auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable)) {
        content.pointers = &local_navigable->event_handler().pointers();
        content.has_user_scroll_in_flight = local_navigable->has_scrolling_work(HTML::ScrollingWork::HasUserScrollInFlight);
    } else {
        content.is_in_another_process = true;
    }
}

GC::ForeignCell* web_page_event_handler_of_document(DOM::Node* document)
{
    auto navigable = as<DOM::Document>(*document).navigable();
    if (!navigable || navigable->active_document().ptr() != document)
        return nullptr;
    return &navigable->event_handler().pointers();
}

GC::ForeignCell* web_page_key_input_facts(DOM::Node* node, DOM::RustFFI::KeyInputFacts* facts)
{
    auto& document = as<DOM::Document>(*node);
    auto& page = document.page();
    *facts = {
        .focused_navigable = bit_cast<size_t>(page.focused_navigable().ptr()),
        .fully_active = document.is_fully_active(),
    };
    auto hosted_navigable = page.hosted_focused_navigable();
    return hosted_navigable ? &hosted_navigable->event_handler().pointers() : nullptr;
}

void web_dom_element_set_being_activated(DOM::Element* element, bool activated)
{
    element->set_being_activated(activated);
}

void web_page_set_node_and_ancestors_being_activated(DOM::Node* node, bool activated)
{
    // https://drafts.csswg.org/selectors-4/#useraction-pseudos
    for (auto* ancestor = node; ancestor; ancestor = ancestor->flat_tree_parent()) {
        if (auto* element = as_if<DOM::Element>(*ancestor)) {
            element->set_being_activated(activated);
            if (element->rendered_in_top_layer())
                break;
        }
    }
}

void web_page_note_press_event(DOM::Document* document, PressEvent event)
{
    auto navigable = document->navigable();
    if (!navigable)
        return;
    auto& page = navigable->page();
    switch (event) {
    case PressEvent::GoesToContent:
        page.stop_dimming_for_find_in_page();
        break;
    case PressEvent::IsTracked:
        page.set_mouse_event_tracking_navigable(*navigable);
        break;
    case PressEvent::TakesFocus:
        page.set_focused_navigable(*navigable);
        break;
    case PressEvent::ChangesKeyboardScrollTarget:
        page.invalidate_compositor_keyboard_scroll_state_for_document(*document);
        break;
    }
}

void web_page_note_hover_may_be_stale(DOM::Document* document)
{
    if (auto navigable = document->navigable())
        HTML::main_thread_event_loop().note_hover_may_be_stale(*navigable);
}

bool web_compositor_context_of_document(DOM::Document* document, CompositorContextOfDocument& context)
{
    auto navigable = document->navigable();
    if (!navigable || !navigable->has_compositor_context())
        return false;
    auto& page = document->page();
    context = { page.has_compositor_host() ? page.compositor_host().compositor_connection() : nullptr, navigable->compositor_context().id(), page.client().device_pixels_per_css_pixel() };
    return true;
}

// NB: Layout reads can remove scrolling boxes before their updated tree reaches the compositor.
//     Only treat the compositor's display list as outdated when it refers to an older tree structure.
bool web_page_compositor_display_list_is_outdated(DOM::Document* document)
{
    auto local_root = document->navigable()->local_root();
    if (!local_root->needs_to_record_display_list() && !local_root->has_recording_in_flight())
        return false;
    auto compositor_structural_epoch = local_root->presenter().compositor_display_list_structural_epoch();
    auto root_document = local_root->active_document();
    if (!compositor_structural_epoch.has_value() || !root_document || !root_document->has_paint_state())
        return false;
    Layout::ForcedReadScope read { *root_document };
    return *compositor_structural_epoch != Layout::RustFFI::render_state_visual_context_tree_structural_epoch(root_document->layout_node_arena().host(), read);
}

void web_page_adopt_async_scroll_offsets(DOM::Document* document)
{
    if (auto navigable = document->navigable())
        navigable->adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness::FromCompositor);
}

GC::ForeignCell* web_page_scrolling_of_compositor_context(DOM::Document* document, CompositorContextId id)
{
    auto navigable = EventHandler::local_navigable_with_compositor_context(document->page(), id);
    return navigable ? &navigable->scrolling() : nullptr;
}

void web_page_set_caret_hit_test_debug_rect(DOM::Document* document, CSSPixelRect const* rect)
{
    document->set_caret_hit_test_debug_rect(rect ? Optional<CSSPixelRect> { *rect } : OptionalNone {});
}

void web_page_forward_hover_to_remote_content(DOM::Node* container, CSSPixelPoint const* position, CSSPixelPoint screen_position, u32 buttons, u32 modifiers)
{
    auto content_navigable = HTML::content_navigable(as<HTML::NavigableContainer>(*container));
    container->document().page().client().forward_hover_to_remote_navigable(content_navigable->id(), position ? Optional<CSSPixelPoint> { *position } : OptionalNone {}, screen_position, buttons, modifiers);
}
}

}
