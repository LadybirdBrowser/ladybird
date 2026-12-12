/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirective.h>

namespace Web::ContentSecurityPolicy {

#define ENUMERATE_REMOTE_VIOLATION_DIRECTIVES(X) \
    X(FrameSrc)                                  \
    X(ObjectSrc)                                 \
    X(FormAction)                                \
    X(ConnectSrc)                                \
    X(WorkerSrc)                                 \
    X(ImgSrc)                                    \
    X(MediaSrc)

Optional<RemoteViolationDirective> remote_violation_directive_from_name(Utf16FlyString const& name)
{
#define __ENUMERATE_REMOTE_VIOLATION_DIRECTIVE(directive) \
    if (name == Directives::Names::directive)             \
        return RemoteViolationDirective::directive;
    ENUMERATE_REMOTE_VIOLATION_DIRECTIVES(__ENUMERATE_REMOTE_VIOLATION_DIRECTIVE)
#undef __ENUMERATE_REMOTE_VIOLATION_DIRECTIVE
    return {};
}

Utf16FlyString const& remote_violation_directive_name(RemoteViolationDirective directive)
{
    switch (directive) {
#define __ENUMERATE_REMOTE_VIOLATION_DIRECTIVE(directive) \
    case RemoteViolationDirective::directive:             \
        return Directives::Names::directive;
        ENUMERATE_REMOTE_VIOLATION_DIRECTIVES(__ENUMERATE_REMOTE_VIOLATION_DIRECTIVE)
#undef __ENUMERATE_REMOTE_VIOLATION_DIRECTIVE
    }
    VERIFY_NOT_REACHED();
}

}
