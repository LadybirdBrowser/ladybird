/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/DOMImplementation.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#interface-domimplementation
class DOMImplementation final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(DOMImplementation, dom_implementation)

public:
    [[nodiscard]] static GC::Ref<DOMImplementation> create(Document&);
};

}
