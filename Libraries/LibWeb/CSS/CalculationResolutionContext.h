/*
 * Copyright (c) 2025, Callum Law <callumlaw1709@outlook.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibWeb/CSS/Angle.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/CSS/Frequency.h>
#include <LibWeb/CSS/Length.h>
#include <LibWeb/CSS/StyleValues/ComputationContext.h>
#include <LibWeb/CSS/Time.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::CSS {

struct CalculationResolutionContext {
    using PercentageBasis = Variant<Empty, Angle, Frequency, Length, Time>;

    PercentageBasis percentage_basis {};
    Optional<Length::ResolutionContext> length_resolution_context {};
    Optional<DOM::AbstractElement> abstract_element {};
};

}
