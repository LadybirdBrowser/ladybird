/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/EventTarget.h>

namespace Web::Bindings {

// The EventTarget that an object of an interface implemented in Rust owns, whose wrappers are the object's
// (Libraries/LibWeb/Bindings/Rust/src/bindings/event_target.rs).
class RustEventTarget final : public DOM::EventTarget {
    WEB_NON_IDL_WRAPPABLE(RustEventTarget, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(RustEventTarget);

public:
    static GC::Ref<RustEventTarget> create();

private:
    RustEventTarget();

    virtual void visit_edges(Visitor&) override;

    DOM::RustFFI::RustEventTargetCore m_core {};
};

}
