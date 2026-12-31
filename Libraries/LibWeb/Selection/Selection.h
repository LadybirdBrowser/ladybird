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
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::Selection {

// https://w3c.github.io/selection-api/#selection-interface
// The state and the algorithms of a selection are in Rust, in Bindings/Rust/src/selection/selection.rs. The C++ code
// holds selections as this, and reaches their state through the accessors below.
class WEB_API Selection final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Selection, selection)

public:
    [[nodiscard]] static GC::Ref<Selection> create(GC::Ref<DOM::Document>);

    GC::Ptr<DOM::Node> anchor_node() const;
    unsigned anchor_offset() const;
    GC::Ptr<DOM::Node> focus_node() const;
    unsigned focus_offset() const;
    bool is_collapsed() const;
    // The offset must be in the node.
    void collapse(DOM::Node&, unsigned offset);

    // Non-standard convenience accessor for the selection's range.
    GC::Ptr<DOM::Range> range() const;

    // Non-standard accessor for the selection's document.
    GC::Ref<DOM::Document> document() const;
};

}
