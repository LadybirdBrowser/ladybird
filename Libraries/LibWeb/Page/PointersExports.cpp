/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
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
    auto content_navigable = container ? container->content_navigable() : nullptr;
    if (!content_navigable)
        return;
    if (auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable)) {
        content.pointers = &local_navigable->event_handler().pointers();
        content.ignores_input = local_navigable->event_handler().should_ignore_device_input_event();
    } else {
        content.is_in_another_process = true;
    }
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
}

}
