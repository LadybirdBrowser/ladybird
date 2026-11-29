/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibJS/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>

namespace Web::HTML {

WEB_API ErrorOr<NavigationParamsVariant> create_navigation_params_from_descriptor(JS::Realm&, LocalNavigable&, NavigationParamsVariantDescriptor);

}
