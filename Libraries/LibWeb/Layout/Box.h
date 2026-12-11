/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/Layout/Node.h>

namespace Web::Layout {

class WEB_API Box : public NodeWithStyle {
public:
    // The image the box shows: that of the generated content it owns the provider of once it is handed it, else its
    // element's, which a box that owns a provider it has yet to be handed may not have.
    Optional<HTML::ShownImage> shown_image() const;

    Box(DOM::Document&, BindToPreparedArenaSlot, Compositing::RustFFI::NodeSlotId, RustFFI::NodeKind);

private:
    virtual bool is_box() const final { return true; }
};

template<>
inline bool Node::fast_is<Box>() const { return is_box(); }

}
