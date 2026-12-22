/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWebCommon/Bindings/RTCSFrameSenderTransform.h>

namespace Web::WebRTC {

class RTCSFrameSenderTransform final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCSFrameSenderTransform, rtcs_frame_sender_transform)
};

}
