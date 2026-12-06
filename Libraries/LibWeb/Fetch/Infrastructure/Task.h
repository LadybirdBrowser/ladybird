/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Variant.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/EventLoop/Task.h>

namespace Web::Fetch::Infrastructure {

// NB: A global object is held as its relevant settings object.
struct WEB_API TaskDestination : public Variant<Empty, GC::Ref<HTML::EnvironmentSettingsObject>, NonnullRefPtr<HTML::ParallelQueue>> {
    TaskDestination() = default;
    TaskDestination(Empty);
    TaskDestination(GC::Ref<HTML::EnvironmentSettingsObject>);
    TaskDestination(NonnullRefPtr<HTML::ParallelQueue>);

    void visit_edges(GC::Cell::Visitor&) const;

    // Whether tasks queued on this destination go to document or to its relevant global object.
    [[nodiscard]] bool is_for_document(DOM::Document const&) const;

    GC::Ptr<DOM::Document> document_override;
};

HTML::TaskID queue_fetch_task(TaskDestination, GC::Ref<GC::Function<void()>>);

}
