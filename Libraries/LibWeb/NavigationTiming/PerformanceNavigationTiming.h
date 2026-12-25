/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>
#include <LibWeb/ResourceTiming/PerformanceResourceTiming.h>
#include <LibWebCommon/Bindings/PerformanceNavigationTiming.h>

namespace Web::NavigationTiming {

// https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming
class PerformanceNavigationTiming final : public ResourceTiming::PerformanceResourceTiming {
    WEB_RUST_INTERFACE(PerformanceNavigationTiming, performance_navigation_timing)
};

}
