/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell CharacterData.h, which Rust/build.rs generates, ends by including this.

#include <AK/Utf16String.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>

namespace Web::DOM {

inline Utf16String const& data_of(CharacterData const& character_data)
{
    return reinterpret_cast<RustFFI::CharacterDataPrefix const&>(character_data).core.data;
}

WEB_API void set_data(CharacterData&, Utf16String const&);

}
