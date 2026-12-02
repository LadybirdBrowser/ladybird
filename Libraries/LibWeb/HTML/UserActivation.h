/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/UserActivation.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/interaction.html#useractivation
// UserActivation is implemented in Bindings/Rust/src/html/user_activation.rs.
class UserActivation final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(UserActivation, user_activation)

public:
    [[nodiscard]] static GC::Ref<UserActivation> create(Window&);
};

}
