/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/MutationObserver.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

struct SimilarOriginWindowAgent;

}

namespace Web::DOM {

// https://dom.spec.whatwg.org/#mutationobserver
// The state and the algorithms of an observer are in Rust, in Bindings/Rust/src/dom/mutation_observer.rs. The surrounding
// agent's pending mutation observers hold them as this.
class MutationObserver final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MutationObserver, mutation_observer)
};

WEB_API void queue_mutation_observer_microtask(HTML::SimilarOriginWindowAgent&);

}
