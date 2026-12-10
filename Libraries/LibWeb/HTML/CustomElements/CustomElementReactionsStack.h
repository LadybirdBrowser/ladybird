/*
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibGC/Weak.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-reactions-stack
struct CustomElementReactionsStack {
    CustomElementReactionsStack() = default;
    ~CustomElementReactionsStack() = default;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#element-queue
    // Each item in the stack is an element queue, which is initially empty as well. Each item in an element queue is an element.
    // (The elements are not necessarily custom yet, since this queue is used for upgrades as well.)
    // NB: The element queues of the stack are kept end to end in one rooted list, with where each of them starts, so
    //     that neither a new queue nor an element added to one allocates. Only the queue at the top of the stack takes
    //     elements, so each queue is the elements from its start to the start of the next one.
    using ElementQueue = GC::RootVector<GC::Ptr<DOM::Element>, 4>;
    GC::RootVector<GC::Ptr<DOM::Element>> elements_of_element_queues;
    Vector<u32, 16> element_queue_starts;

    bool is_empty() const { return element_queue_starts.is_empty(); }

    void push_element_queue() { element_queue_starts.append(elements_of_element_queues.size()); }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#current-element-queue
    void add_to_current_element_queue(DOM::Element& element)
    {
        VERIFY(!is_empty());
        elements_of_element_queues.append(element);
    }

    // Pops the queue at the top of the stack, and moves its elements to `queue`.
    void pop_element_queue(ElementQueue& queue)
    {
        auto start = element_queue_starts.take_last();
        queue.append(elements_of_element_queues.data() + start, elements_of_element_queues.size() - start);
        // NB: The list keeps its storage for the next queues, unless it grew large and the stack is empty again.
        elements_of_element_queues.shrink(start, !element_queue_starts.is_empty() || elements_of_element_queues.capacity() <= 64);
    }

    // Whether the queue at the top of the stack has no elements.
    bool current_element_queue_is_empty() const { return elements_of_element_queues.size() == element_queue_starts.last(); }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#backup-element-queue
    // Each custom element reactions stack has an associated backup element queue, which an initially-empty element queue.
    Vector<GC::Weak<DOM::Element>> backup_element_queue;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#processing-the-backup-element-queue
    // To prevent reentrancy when processing the backup element queue, each custom element reactions stack also has a processing the backup element queue flag, initially unset.
    bool processing_the_backup_element_queue { false };
};

}
