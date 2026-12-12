/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/Utf16FlyString.h>
#include <LibWebCommon/Export.h>

namespace Web::ContentSecurityPolicy {

// The directive of a violation a fetch in the UI process found of a policy of its source, which another process hosts.
enum class RemoteViolationDirective : u8 {
    FrameSrc,
    ObjectSrc,
    FormAction,
    ConnectSrc,
    WorkerSrc,
    ImgSrc,
    MediaSrc,
};

[[nodiscard]] WEBCOMMON_API Optional<RemoteViolationDirective> remote_violation_directive_from_name(Utf16FlyString const&);
[[nodiscard]] WEBCOMMON_API Utf16FlyString const& remote_violation_directive_name(RemoteViolationDirective);

}

#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirectiveCodecs.h>
