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
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>

namespace Web::HTML {

WEB_API ErrorOr<GC::Ref<NavigationParams>> create_navigation_params_from_document(JS::Realm&, LocalNavigable&, Bindings::NavigationTimingType, NavigationDocument&);
WEB_API ErrorOr<GC::Ref<Fetch::Infrastructure::ResponseView>> create_pdf_navigation_response_from_descriptor(JS::Realm&, LocalNavigable&, NavigationResponseDescriptor, Optional<NavigationFetchTimingInfoDescriptor>);

}
