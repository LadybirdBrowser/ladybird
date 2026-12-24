/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/Task.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>

namespace Web::Fetch::Infrastructure {

TaskDestination::TaskDestination(Empty empty)
    : Variant(empty)
{
}

TaskDestination::TaskDestination(GC::Ref<HTML::EnvironmentSettingsObject> settings_object)
    : Variant(settings_object)
{
    // AD-HOC: SVG images share a Window. Track it's document so that it can be made active when executing the task.
    if (auto* window = as_if<HTML::Window>(settings_object->global_object_impl()); window && window->associated_document().is_decoded_svg())
        document_override = window->associated_document();
}

TaskDestination::TaskDestination(NonnullRefPtr<HTML::ParallelQueue> parallel_queue)
    : Variant(move(parallel_queue))
{
}

void TaskDestination::visit_edges(GC::Cell::Visitor& visitor) const
{
    visitor.visit(static_cast<Variant const&>(*this));
    visitor.visit(document_override);
}

bool TaskDestination::is_for_document(DOM::Document const& document) const
{
    if (document_override)
        return document_override.ptr() == &document;
    auto const* settings_object = get_pointer<GC::Ref<HTML::EnvironmentSettingsObject>>();
    return settings_object && settings_object->ptr() == &HTML::relevant_settings_object(document);
}

// https://fetch.spec.whatwg.org/#queue-a-fetch-task
HTML::TaskID queue_fetch_task(TaskDestination task_destination, GC::Ref<GC::Function<void()>> algorithm)
{
    VERIFY(!task_destination.has<Empty>());

    // 1. If taskDestination is a parallel queue, then enqueue algorithm to taskDestination.
    if (auto* parallel_queue = task_destination.get_pointer<NonnullRefPtr<HTML::ParallelQueue>>())
        return (*parallel_queue)->enqueue(algorithm);

    // 2. Otherwise, queue a global task on the networking task source with taskDestination and algorithm.
    auto scope_guard = SVG::ScopedSVGImageDocument::create_if_needed(task_destination.document_override, SVG::ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage);

    return HTML::queue_global_task(HTML::Task::Source::Networking, *task_destination.get<GC::Ref<HTML::EnvironmentSettingsObject>>(), algorithm);
}

}
