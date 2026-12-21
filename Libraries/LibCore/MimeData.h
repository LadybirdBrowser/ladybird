/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/StringView.h>
#include <LibCore/Export.h>

namespace Core {

CORE_API Optional<StringView> mime_type_from_filename(StringView);
CORE_API StringView guess_mime_type_based_on_filename(StringView);
CORE_API StringView mime_type_for_upload(StringView);
CORE_API Optional<StringView> common_extension_for_mime_type(StringView);

}
