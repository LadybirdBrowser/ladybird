/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Environments.h>

// What the Rust implementation of IndexedDB asks of LibWeb's C++ code, declared on the Rust side in
// Libraries/LibWeb/Bindings/Rust/src/indexed_db/cpp.rs.

using namespace Web;

extern "C" {

void web_rust_indexed_db_close_collected_connections();
void web_indexed_db_enqueue_close_collected_connections();
void web_indexed_db_queue_a_database_task(void* cell, void (*steps)(void*));
void* web_indexed_db_current_event_loop();
bool web_indexed_db_responsible_document_is_fully_active(HTML::EnvironmentSettingsObject*);
}

void web_indexed_db_enqueue_close_collected_connections()
{
    GC::Heap::the().enqueue_post_gc_task([] {
        web_rust_indexed_db_close_collected_connections();
    });
}

// https://w3c.github.io/IndexedDB/#queue-a-database-task
void web_indexed_db_queue_a_database_task(void* cell, void (*steps)(void*))
{
    GC::Ref<GC::Cell> function = *static_cast<GC::Cell*>(cell);
    // NB: The task's captures, which the collector traces, keep the function alive until the steps run.
    HTML::queue_a_task(HTML::Task::Source::DatabaseAccess, nullptr, nullptr, GC::create_function(GC::Heap::the(), GC::captures(function, steps), [](auto& function, auto& steps) {
        steps(function.ptr());
    }));
}

void* web_indexed_db_current_event_loop()
{
    return &HTML::current_event_loop();
}

bool web_indexed_db_responsible_document_is_fully_active(HTML::EnvironmentSettingsObject* settings_object)
{
    auto document = settings_object->responsible_document();
    return !document || document->is_fully_active();
}
