/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {

enum class Important : u8 {
    No,
    Yes,
};

struct StyleProperty {
    Important important { Important::No };
    PropertyID property_id;
    RustStyleValueHandle value;
};

}
