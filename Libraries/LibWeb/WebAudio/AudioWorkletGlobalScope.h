/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/WorkletGlobalScope.h>

namespace Web::WebAudio {

// https://webaudio.github.io/web-audio-api/#AudioWorkletGlobalScope
class WEB_API AudioWorkletGlobalScope final : public HTML::WorkletGlobalScope {
    GC_CELL(AudioWorkletGlobalScope, HTML::WorkletGlobalScope);
    GC_DECLARE_ALLOCATOR(AudioWorkletGlobalScope);

public:
    static constexpr u8 event_target_core_flag = DOM::RustFFI::EVENT_TARGET_IS_AUDIO_WORKLET_GLOBAL_SCOPE;

    static GC::Ref<AudioWorkletGlobalScope> create();

    virtual ~AudioWorkletGlobalScope() override;

private:
    AudioWorkletGlobalScope();
};

}
