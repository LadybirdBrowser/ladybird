/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Selection.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/TextAffinity.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::Selection {

// The callback through which the selection algorithms in Rust, see Rust/src/selection/core.rs, tell the rest of the
// engine that the range of a selection changed, which DOM::Node registers with the other DOM hooks.
struct RustSelectionHooks {
    static void selection_range_changed(DOM::Node* document, DOM::AbstractRange* old_range, DOM::AbstractRange* new_range);
};

// https://w3c.github.io/selection-api/#selection-interface
// The state and the algorithms of a selection are in Rust, in Bindings/Rust/src/selection/selection.rs. The C++ code
// holds selections as this, and reaches their state through the accessors below.
class WEB_API Selection final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Selection, selection)

public:
    [[nodiscard]] static GC::Ref<Selection> create(GC::Ref<DOM::Document>);

    // https://w3c.github.io/selection-api/#dfn-direction
    enum class Direction : u8 {
        Forwards,
        Backwards,
        Directionless,
    };

    GC::Ptr<DOM::Node> anchor_node() const;
    unsigned anchor_offset() const;
    GC::Ptr<DOM::Node> focus_node() const;
    unsigned focus_offset() const;
    bool is_collapsed() const;
    void add_range(GC::Ref<DOM::Range>);
    void remove_all_ranges();
    WebIDL::ExceptionOr<void> collapse(GC::Ptr<DOM::Node>, unsigned offset);
    WebIDL::ExceptionOr<void> collapse_to_start();
    WebIDL::ExceptionOr<void> collapse_to_end();
    WebIDL::ExceptionOr<void> extend(GC::Ref<DOM::Node>, unsigned offset);
    WebIDL::ExceptionOr<void> set_base_and_extent(GC::Ref<DOM::Node> anchor_node, unsigned anchor_offset, GC::Ref<DOM::Node> focus_node, unsigned focus_offset);
    WebIDL::ExceptionOr<void> select_all_children(GC::Ref<DOM::Node>);
    bool contains_node(GC::Ref<DOM::Node>, bool allow_partial_containment) const;

    Utf16String to_string() const;

    // Non-standard convenience accessor for the selection's range.
    GC::Ptr<DOM::Range> range() const;
    Optional<Utf16String> try_form_control_selected_text_for_stringifier() const;

    // Non-standard accessor for the selection's document.
    GC::Ref<DOM::Document> document() const;

    // Non-standard
    GC::Ptr<DOM::Position> cursor_position() const;

    // Non-standard: which visual line the focus renders on when it sits at a soft wrap boundary. Reset to
    // Downstream by every selection mutation; internal caret navigation assigns it after moving.
    TextAffinity focus_affinity() const;
    void set_focus_affinity(TextAffinity);

    // Non-standard: repeated vertical moves preserve the inline-axis coordinate chosen by the first move. A
    // non-vertical move clears it so the next vertical sequence starts from the caret's new visual position.
    Optional<CSSPixels> preferred_inline_coordinate() const;
    void set_preferred_inline_coordinate(Optional<CSSPixels>);

    // Non-standard
    void scroll_focus_into_view();
    void move_offset_to_next_character(bool collapse_selection);
    void move_offset_to_previous_character(bool collapse_selection);
    void move_offset_to_next_word(bool collapse_selection);
    void move_offset_to_previous_word(bool collapse_selection);
    void move_offset_to_next_line(bool collapse_selection);
    void move_offset_to_previous_line(bool collapse_selection);
};

}
