/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>

namespace Web::HTML {

class WEB_API DedicatedWorkerGlobalScope
    : public WorkerGlobalScope {
    WEB_WRAPPABLE(DedicatedWorkerGlobalScope, WorkerGlobalScope);
    GC_DECLARE_ALLOCATOR(DedicatedWorkerGlobalScope);

public:
    virtual ~DedicatedWorkerGlobalScope() override;

    GC::Ref<MessagePort> internal_port() const { return *m_internal_port; }

    void close();

    WebIDL::ExceptionOr<WebIDL::UnsignedLong> request_animation_frame(GC::Ref<WebIDL::CallbackType>);
    WebIDL::ExceptionOr<void> cancel_animation_frame(WebIDL::UnsignedLong handle);

    // https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#concept-AnimationFrameProvider-supported
    bool is_supported() const;

    // Requests a near-term "update the rendering of that dedicated worker" pass:
    // run pending animation frame callbacks and commit OffscreenCanvas frames.
    void schedule_rendering_update();

    void display_ticked();
    void display_tick_was_refused();

    virtual void finalize() override;

private:
    explicit DedicatedWorkerGlobalScope(GC::Ref<Web::Page>);

    virtual void initialize_web_interfaces_impl() override;
    virtual void visit_edges(Cell::Visitor&) override;

    AnimationFrameCallbackDriver& animation_frame_callback_driver();
    bool has_animation_frame_callbacks() const;
    void start_rendering_update_timer();
    void run_scheduled_rendering_update();
    void run_rendering_update();

    GC::Ptr<AnimationFrameCallbackDriver> m_animation_frame_callback_driver;
    GC::Ptr<Platform::Timer> m_rendering_update_timer;
    bool m_rendering_update_is_scheduled { false };
};

}
