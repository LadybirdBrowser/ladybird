/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/SourceSnapshotParams.h>
#include <LibWebCommon/HTML/PreparedNavigationDescriptor.h>

namespace Web::HTML {

WEB_API PreparedNavigationDescriptor create_prepared_navigation_descriptor(PreparedNavigation const&);
WEB_API PreparedNavigationDescriptor prepare_navigation_from_document(DOM::Document& source_document, URL::URL, ReferrerPolicy::ReferrerPolicy);

}
