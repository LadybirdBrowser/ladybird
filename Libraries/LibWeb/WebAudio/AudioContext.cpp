/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Page/Page.h>

namespace Web::WebAudio {

extern "C" u64 web_audio_context_playback_group(DOM::EventTarget*);
extern "C" double web_audio_realtime_context_performance_now(DOM::EventTarget*);

u64 web_audio_context_playback_group(DOM::EventTarget* global)
{
    return as<HTML::Window>(*global).page().client().audio_context_playback_group().value();
}

double web_audio_realtime_context_performance_now(DOM::EventTarget* global) { return HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(as<HTML::Window>(*global))); }

}
