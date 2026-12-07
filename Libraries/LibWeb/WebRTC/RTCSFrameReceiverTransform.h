/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RTCSFrameReceiverTransform.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::WebRTC {

class RTCSFrameReceiverTransform final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCSFrameReceiverTransform, rtcs_frame_receiver_transform)
};

}
