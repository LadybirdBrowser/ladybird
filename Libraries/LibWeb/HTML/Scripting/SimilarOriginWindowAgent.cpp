/*
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>

namespace Web::HTML {

NonnullOwnPtr<SimilarOriginWindowAgent> SimilarOriginWindowAgent::create(GC::Heap& heap)
{
    // See 'creating an agent' step in: https://html.spec.whatwg.org/multipage/webappapis.html#obtain-similar-origin-window-agent
    auto agent = adopt_own(*new SimilarOriginWindowAgent(CanBlock::No));
    agent->event_loop = heap.allocate<HTML::EventLoop>(HTML::EventLoop::Type::Window);
    return agent;
}

SimilarOriginWindowAgent::SimilarOriginWindowAgent(CanBlock can_block)
    : Agent(can_block)
{
}

}
