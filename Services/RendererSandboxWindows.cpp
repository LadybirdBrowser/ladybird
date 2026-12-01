/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCrypto/OpenSSL.h>
#include <LibSandbox/Sandbox.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <Services/RendererSandbox.h>

namespace RendererSandbox {

ErrorOr<void> apply_sandbox(StringView)
{
    // A renderer runs on a token that is refused whatever is opened by name. On Windows, that includes what OpenSSL
    // seeds its random numbers through: an interface that the system looks up in the registry on every use, and
    // refuses this process from its start. So OpenSSL is given seeds from where everything else here gets its
    // random numbers.
    TRY(Crypto::seed_random_numbers_from_the_system());

    return Sandbox::enter(sandbox_policy(WebView::s_ladybird_resource_root));
}

}
