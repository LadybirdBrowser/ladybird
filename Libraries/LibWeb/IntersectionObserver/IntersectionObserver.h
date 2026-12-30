/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web::DOM::RustFFI {

struct IntersectionObservationFacts;

}

namespace Web::IntersectionObserver {

// The facts of the document that the intersection observations of a rendering update read, see
// intersection_observation_facts() in Rust/src/dom/hooks.rs.
DOM::Node* intersection_observation_facts(DOM::Node* document, DOM::Node* observer_document, DOM::RustFFI::IntersectionObservationFacts*);

}
