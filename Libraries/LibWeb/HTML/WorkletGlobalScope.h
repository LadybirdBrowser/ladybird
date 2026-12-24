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
    WEB_WRAPPABLE(WorkletGlobalScope, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(WorkletGlobalScope);

public:
    virtual ~WorkletGlobalScope() override;

protected:
    WorkletGlobalScope();
};

}
