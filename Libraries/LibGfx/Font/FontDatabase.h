/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16FlyString.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/Forward.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/File.h>
#include <LibIPC/Forward.h>

class FontClientEndpoint;

namespace Gfx {

// The installed fonts of this process, which libgfx_rust keeps. A process installs its fonts once, before anything asks
// for one. Any thread may ask.
namespace FontDatabase {

// Has the font service at the other end of the transport match and open the fonts.
ErrorOr<void> install_font_service(IPC::ChannelEnd<FontClientEndpoint> const&, IPC::File catalog, u64 catalog_size, u64 generation);
// Has this process load the fonts at a file:// or resource:// URI by itself, or without one, the fonts of the platform.
void install_fonts_of_this_process(Optional<StringView> uri = {});
bool is_installed();

// How many code points and styles the fallback fonts are remembered for.
size_t fallback_typeface_count();

}

}
