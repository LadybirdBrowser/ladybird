/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/worklets.html#workletglobalscope
// NOTE: The IDL interface does not inherit from EventTarget; deriving from DOM::EventTarget here is
//       internal plumbing so worklet scopes fit the machinery that types "a global" as an event
//       target (MessagePort creation, relevant-global helpers). No EventTarget API is exposed.
class WEB_API WorkletGlobalScope : public DOM::EventTarget {
    GC_CELL(WorkletGlobalScope, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(WorkletGlobalScope);

public:
    static constexpr u8 event_target_core_flag = DOM::RustFFI::EVENT_TARGET_IS_WORKLET_GLOBAL_SCOPE;

    virtual ~WorkletGlobalScope() override;

protected:
    WorkletGlobalScope();
};

}
