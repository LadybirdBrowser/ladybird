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
    WEB_WRAPPABLE(AudioWorkletGlobalScope, HTML::WorkletGlobalScope);
    GC_DECLARE_ALLOCATOR(AudioWorkletGlobalScope);

public:
    static GC::Ref<AudioWorkletGlobalScope> create();

    virtual ~AudioWorkletGlobalScope() override;

    virtual void initialize_web_interfaces_impl() override;

private:
    AudioWorkletGlobalScope();
};

}
