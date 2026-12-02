/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/QuickSort.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/MutationObserver.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>

namespace Web::DOM {

extern "C" {
// Defined in Bindings/Rust/src/dom/mutation_observer.rs.
u64 web_mutation_observer_creation_index(MutationObserver*);
void web_mutation_observer_notify(JSVM*, MutationObserver*);

// Called by Bindings/Rust/src/dom/mutation_observer.rs.
u64 web_mutation_observer_take_creation_index(JS::Object* global_object);
}

u64 web_mutation_observer_take_creation_index(JS::Object* global_object)
{
    auto& relevant_agent = HTML::relevant_similar_origin_window_agent(*global_object);
    return relevant_agent.mutation_observer_counter++;
}

// https://dom.spec.whatwg.org/#queue-a-mutation-observer-compound-microtask
void queue_mutation_observer_microtask(HTML::SimilarOriginWindowAgent& surrounding_agent)
{
    // 1. If the surrounding agent’s mutation observer microtask queued is true, then return.
    if (surrounding_agent.mutation_observer_microtask_queued)
        return;

    // 2. Set the surrounding agent’s mutation observer microtask queued to true.
    surrounding_agent.mutation_observer_microtask_queued = true;

    // 3. Queue a microtask to notify mutation observers.
    // NB: The surrounding agent is the agent of the main thread, the only one that has a DOM, so the microtask finds it
    //     there.
    VERIFY(&surrounding_agent == &Bindings::main_thread_similar_origin_window_agent());
    HTML::queue_a_microtask(nullptr, GC::create_function(GC::Heap::the(), [] {
        auto& surrounding_agent = Bindings::main_thread_similar_origin_window_agent();

        // https://dom.spec.whatwg.org/#notify-mutation-observers
        // 1. Set the surrounding agent’s mutation observer microtask queued to false.
        surrounding_agent.mutation_observer_microtask_queued = false;

        // 2. Let notifyList be the result of sorting the surrounding agent’s pending mutation observers in ascending
        //    order, with a being less than b if a’s creation index is less than b’s creation index.
        // 3. Empty the surrounding agent’s pending mutation observers.
        auto notify_list = move(surrounding_agent.pending_mutation_observers);
        quick_sort(notify_list, [](auto const& a, auto const& b) {
            return web_mutation_observer_creation_index(a.ptr()) < web_mutation_observer_creation_index(b.ptr());
        });

        // 4. Let signalSet be a clone of the surrounding agent’s signal slots.
        // 5. Empty the surrounding agent’s signal slots.
        auto signal_set = move(surrounding_agent.signal_slots);

        // 6. For each mo of notifyList:
        for (auto& mutation_observer : notify_list) {
            // NB: Steps 6.1 to 6.4 run in Rust.
            web_mutation_observer_notify(JS::HostABI::vm_to_abi(JS::VM::the()), mutation_observer.ptr());
        }

        // 7. For each slot of signalSet, fire an event named slotchange, with its bubbles attribute set to true, at slot.
        for (auto& slot : signal_set) {
            EventInit event_init;
            event_init.bubbles = true;
            slot->dispatch_event(Event::create(HTML::EventNames::slotchange, event_init, HighResolutionTime::current_high_resolution_time(HTML::relevant_global_object(*slot))));
        }
    }));
}

}
