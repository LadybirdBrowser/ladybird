/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Invalidation/PseudoClassInvalidator.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>

namespace Web::CSS::Invalidation {

static void republish_focus_within(GC::Ptr<DOM::Node> from)
{
    if (from)
        StyleEngineFFI::style_engine_republish_focus_within_chain(from.ptr());
}

// A state that propagates to ancestors is a statement about the subtree below them, so moving a
// subtree that holds one moves the state: the chain above where it was stops holding it and the
// chain above where it landed starts, and no feature of any element in either chain moved to say
// so. The source has not moved relative to itself, so each element is asked its own answer rather
// than being told a transition.
void invalidate_style_after_subtree_place_changed(DOM::Node& subtree, GC::Ptr<DOM::Node> old_parent)
{
    auto source = subtree.document().focused_area();
    if (!source || !StyleEngineFFI::style_engine_subtree_holds_focus_within_source(&subtree, source.ptr()))
        return;
    republish_focus_within(source);
    republish_focus_within(old_parent);
}

}
