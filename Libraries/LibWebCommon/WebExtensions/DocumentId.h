/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

namespace Web::WebExtensions {

// A document keeps the same ID in runtime.getContexts() and in the messages it sends.
inline String document_id_for_api(HTML::CrossProcessId id)
{
    return MUST(String::formatted("{:016X}{:016X}", id.namespace_id, id.local_id));
}

}
