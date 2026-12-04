/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RTCError.h>
#include <LibWeb/WebIDL/DOMException.h>

namespace Web::WebRTC {

class RTCError final : public WebIDL::DOMException {
    WEB_WRAPPABLE(RTCError, WebIDL::DOMException);
    GC_DECLARE_ALLOCATOR(RTCError);

public:
    [[nodiscard]] static GC::Ref<RTCError> create();
    virtual ~RTCError() override;

private:
    RTCError();
};

}
