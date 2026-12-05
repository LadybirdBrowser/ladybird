/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/DOM/AbortSignal.h>

namespace Web::DOM {

extern "C" {
bool web_rust_abort_signal_aborted(AbortSignal const*);
JSValue web_rust_abort_signal_reason(AbortSignal const*);
bool web_rust_abort_signal_add_abort_algorithm(AbortSignal*, GC::Function<void()>*, u64* id);
void web_dom_run_abort_algorithm(GC::Function<void()>*);
}

bool AbortSignal::aborted() const
{
    return web_rust_abort_signal_aborted(this);
}

JS::Value AbortSignal::reason() const
{
    return JS::HostABI::value_from_abi(web_rust_abort_signal_reason(this));
}

Optional<AbortSignal::AbortAlgorithmID> AbortSignal::add_abort_algorithm(GC::Ref<GC::Function<void()>> algorithm)
{
    u64 id = 0;
    if (!web_rust_abort_signal_add_abort_algorithm(this, algorithm.ptr(), &id))
        return {};
    return id;
}

void web_dom_run_abort_algorithm(GC::Function<void()>* algorithm)
{
    algorithm->function()();
}

}
