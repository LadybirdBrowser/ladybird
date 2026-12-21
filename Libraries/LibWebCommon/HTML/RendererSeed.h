/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>

namespace Web::HTML {

// Shared by the Hub and one renderer process.
using RendererSeed = Array<u8, 32>;

WEBCOMMON_API RendererSeed generate_renderer_seed();
WEBCOMMON_API URL::Origin::OpaqueData::Nonce derive_sandboxed_origin_nonce(RendererSeed const&, CrossProcessId document_id);
WEBCOMMON_API EnvironmentId derive_environment_id(RendererSeed const&, CrossProcessId document_id);

}
