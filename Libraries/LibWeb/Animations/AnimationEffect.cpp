/*
 * Copyright (c) 2023-2024, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/DOM/Element.h>

namespace Web::Animations {

extern "C" {

// Declared in Bindings/Rust/src/animations/animation_effect.rs.
void web_animation_effect_visit_host_cells(RustFFI::AnimationEffectCell const*, void* visitor);
}

void EffectRef::visit_edges(GC::Cell::Visitor& visitor) const
{
    if (auto* effect = static_cast<GC::Cell*>(RustFFI::animations_effect_object_cell(&record()))) {
        visitor.visit(effect);
        return;
    }
    visitor.visit(target());
}

void web_animation_effect_visit_host_cells(RustFFI::AnimationEffectCell const* record, void* visitor)
{
    auto& cell_visitor = *static_cast<GC::Cell::Visitor*>(visitor);
    EffectRef effect { *record };
    if (auto animation = effect.associated_animation(); animation.has_value())
        animation->visit_edges(cell_visitor);
    cell_visitor.visit(effect.target());
}

}
