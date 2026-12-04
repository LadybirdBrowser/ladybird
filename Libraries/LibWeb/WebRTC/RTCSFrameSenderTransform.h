/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/Wrappable.h>

namespace Web::WebRTC {

class RTCSFrameSenderTransform final : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(RTCSFrameSenderTransform, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(RTCSFrameSenderTransform);

public:
    static GC::Ref<RTCSFrameSenderTransform> create();
    virtual ~RTCSFrameSenderTransform() override;

private:
    explicit RTCSFrameSenderTransform();
};

}
