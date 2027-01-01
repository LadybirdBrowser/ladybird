/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/InspectorEdits.h>

extern "C" {
// Defined in Bindings/Rust/src/dom/inspector_edits.rs.
FlatPtr web_dom_inspector_markup(i64, bool outer);
i64 web_dom_inspector_set_outer_html(i64, FlatPtr html);
i64 web_dom_inspector_set_text(i64, FlatPtr text);
i64 web_dom_inspector_set_tag(i64, FlatPtr name);
i64 web_dom_inspector_set_attributes(i64, ReadonlySpan<Web::DOM::InspectorEdits::LentAttribute>, FlatPtr replaced);
i64 web_dom_inspector_create_child(i64);
i64 web_dom_inspector_move(i64, i64 parent, i64 sibling);
i64 web_dom_inspector_duplicate(i64);
i64 web_dom_inspector_remove(i64);
}

namespace Web::DOM::InspectorEdits {

static Optional<UniqueNodeID> node_from(i64 id)
{
    return id ? Optional<UniqueNodeID> { id } : OptionalNone {};
}

Optional<Utf16String> markup(UniqueNodeID id, Markup markup)
{
    auto raw = web_dom_inspector_markup(id.value(), markup == Markup::Outer);
    return raw ? Optional<Utf16String> { Utf16String::adopt_raw(raw) } : OptionalNone {};
}

Optional<UniqueNodeID> set_outer_html(UniqueNodeID id, Utf16String const& html)
{
    return node_from(web_dom_inspector_set_outer_html(id.value(), html.raw_identity()));
}

Optional<UniqueNodeID> set_text(UniqueNodeID id, Utf16String const& text)
{
    return node_from(web_dom_inspector_set_text(id.value(), text.raw_identity()));
}

Optional<UniqueNodeID> set_tag(UniqueNodeID id, Utf16FlyString const& name)
{
    return node_from(web_dom_inspector_set_tag(id.value(), name.raw_identity()));
}

Optional<UniqueNodeID> set_attributes(UniqueNodeID id, ReadonlySpan<LentAttribute> attributes, Optional<Utf16FlyString> const& replaced)
{
    return node_from(web_dom_inspector_set_attributes(id.value(), attributes, replaced.has_value() ? replaced->raw_identity() : 0));
}

Optional<UniqueNodeID> create_child(UniqueNodeID id)
{
    return node_from(web_dom_inspector_create_child(id.value()));
}

Optional<UniqueNodeID> move(UniqueNodeID id, UniqueNodeID parent, Optional<UniqueNodeID> sibling)
{
    return node_from(web_dom_inspector_move(id.value(), parent.value(), sibling.value_or(0).value()));
}

Optional<UniqueNodeID> duplicate(UniqueNodeID id)
{
    return node_from(web_dom_inspector_duplicate(id.value()));
}

Optional<UniqueNodeID> remove(UniqueNodeID id)
{
    return node_from(web_dom_inspector_remove(id.value()));
}

}
