/*
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CustomPropertyRegistration.h>
#include <LibWeb/DOM/Document.h>

namespace Web::CSS {

// https://drafts.css-houdini.org/css-properties-values-api/#calculation-of-computed-values
NonnullRefPtr<StyleValue const> compute_registered_custom_property_initial_value(DOM::Document const& document, CustomPropertyRegistration const& registration)
{
    if (registration.computed_initial_value)
        return *registration.computed_initial_value;

    RefPtr<StyleValue const> computed_initial_value = registration.initial_value;
    if (!computed_initial_value)
        computed_initial_value = StyleValue::create_guaranteed_invalid();

    // If the registration’s syntax is the universal syntax definition, the computed value is the same as for
    // unregistered custom properties (either the specified value with variables substituted, or the guaranteed-invalid
    // value).
    // Otherwise...
    else if (!registration.syntax.is_universal()) {
        auto viewport_rect = document.viewport_rect();
        computed_initial_value = StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_compute_registered_custom_property_initial_value(
            registration.initial_value->rust_style_value_data(), viewport_rect.width().to_double(), viewport_rect.height().to_double(), document.serialized_base_url().bytes(),
            &const_cast<CustomPropertyRegistration&>(registration).computed_initial_value_depends_on_viewport_metrics));
    }

    const_cast<CustomPropertyRegistration&>(registration).computed_initial_value = computed_initial_value;
    return computed_initial_value.release_nonnull();
}

}
