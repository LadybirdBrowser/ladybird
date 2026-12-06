/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::DOM {

WEBCOMMON_API Vector<URL::Origin> internal_ancestor_origin_objects_list_given_parent(URL::Origin const& document_origin, URL::Origin const& parent_origin, Vector<URL::Origin> const& ancestor_origins, ReferrerPolicy::ReferrerPolicy);

}
