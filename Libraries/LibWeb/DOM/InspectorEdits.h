/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

// The edits of the DOM that DevTools asks for, which answer with the node they leave the user at, or nothing where they
// do not apply. See Bindings/Rust/src/dom/inspector_edits.rs, which callers outside LibWeb cannot link against directly.
namespace Web::DOM::InspectorEdits {

enum class Markup : bool {
    Inner,
    Outer,
};

// Mirrors LentAttribute in Bindings/Rust/src/dom/inspector_edits.rs, with the raw identities of the strings.
struct LentAttribute {
    FlatPtr name;
    FlatPtr value;
};

WEB_API Optional<Utf16String> markup(UniqueNodeID, Markup);
WEB_API Optional<UniqueNodeID> set_outer_html(UniqueNodeID, Utf16String const& html);
WEB_API Optional<UniqueNodeID> set_text(UniqueNodeID, Utf16String const& text);
WEB_API Optional<UniqueNodeID> set_tag(UniqueNodeID, Utf16FlyString const& name);

// Sets the attributes, in place of the one named `replaced` if there is one.
WEB_API Optional<UniqueNodeID> set_attributes(UniqueNodeID, ReadonlySpan<LentAttribute>, Optional<Utf16FlyString> const& replaced);

WEB_API Optional<UniqueNodeID> create_child(UniqueNodeID);
WEB_API Optional<UniqueNodeID> move(UniqueNodeID, UniqueNodeID parent, Optional<UniqueNodeID> sibling);
WEB_API Optional<UniqueNodeID> duplicate(UniqueNodeID);
WEB_API Optional<UniqueNodeID> remove(UniqueNodeID);

}
