/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/HTML/ErrorEvent.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/WebAudio/AudioWorkletNode.h>

namespace Web::WebAudio {

extern "C" void web_audio_worklet_queue_processor_error(AudioWorkletNode*, DOM::EventTarget*, DOM::EventTarget*, FlatPtr lent_message);

void web_audio_worklet_queue_processor_error(AudioWorkletNode* node, DOM::EventTarget* target, DOM::EventTarget* global, FlatPtr lent_message)
{
    auto& global_settings_object = HTML::relevant_settings_object(HTML::relevant_window_or_worker_global_scope(*global));
    auto message = Utf16String::from_raw(lent_message);
    HTML::queue_global_task(HTML::Task::Source::DOMManipulation, global_settings_object,
        GC::create_function(GC::Heap::the(), GC::captures(*node, *target, *global, move(message)), [](AudioWorkletNode&, DOM::EventTarget& target, DOM::EventTarget& global, Utf16String& message) {
            auto time_stamp = HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(HTML::relevant_window_or_worker_global_scope(global)));
            auto event = HTML::create_error_event(time_stamp, HTML::EventNames::processorerror, message);
            target.dispatch_event(event);
        }));
}

}
