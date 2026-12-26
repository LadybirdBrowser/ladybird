/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/SerializationRecords.h>

namespace Web::HTML {

struct MessageDescriptor {
    SerializedTransferRecord serialize_with_transfer_result;
    Variant<Utf16String, URL::Origin> target_origin;
    URL::Origin source_origin;
    Optional<CrossProcessId> source_navigable_id;
};

struct PostedMessageDescriptor {
    SerializedTransferRecord serialize_with_transfer_result;
    Variant<Utf16String, URL::Origin> target_origin;
    EnvironmentId incumbent_settings_id;
    // Another environment the posting process shows that is same origin with the incumbent settings object.
    Optional<EnvironmentId> same_origin_settings_id;
    Optional<CrossProcessId> source_navigable_id;
};

}

#include <LibWebCommon/HTML/PostedMessageDescriptorCodecs.h>
