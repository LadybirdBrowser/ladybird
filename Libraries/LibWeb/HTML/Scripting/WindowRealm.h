/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/HTML/CrossOriginIsolationMode.h>

namespace Web::HTML {

class BrowsingContext;
class Window;

WEB_API GC::Ref<GC::Cell> create_window_realm(GC::Ptr<Window>&, BrowsingContext&, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode);

}
