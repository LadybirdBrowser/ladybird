/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::DOM {

class DOMTokenList : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(DOMTokenList, dom_token_list)

public:
    void add(Utf16View);
    void remove(Utf16View);
    void toggle(Utf16View, bool force);
};

}
