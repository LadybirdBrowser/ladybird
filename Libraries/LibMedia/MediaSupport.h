/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibMedia/ContainerID.h>
#include <LibMedia/Export.h>
#include <LibMediaCodecs/CodecParameters.h>

namespace Media {

MEDIA_API Optional<ParsedCodec> codec_implied_by_file_container(ContainerMimeType);

}
