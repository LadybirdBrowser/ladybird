/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/Location.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::HTML {

class Location final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Location, location)

public:
    static GC::Ref<Location> create(RemoteWindow&);
};

}
