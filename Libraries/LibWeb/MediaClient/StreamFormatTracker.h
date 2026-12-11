/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/kmalloc.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// Follows the format of a stream through the sequence-level headers in its frames, which the client in Rust reads. The
// NAL units of H.264 and H.265 frames are in Annex B framing.
class WEB_API StreamFormatTracker {
    AK_MAKE_NONCOPYABLE(StreamFormatTracker);
    AK_MAKE_NONMOVABLE(StreamFormatTracker);
    AK_ALLOC_WITH_KMALLOC;

public:
    static NonnullOwnPtr<StreamFormatTracker> create(Media::CodecID);
    ~StreamFormatTracker();

    // Takes what a frame's headers say about the format.
    void apply_frame_data(ReadonlyBytes);
    // The size of the pictures that the latest frames decode to, once the headers applied have said it.
    Optional<Gfx::IntSize> picture_size() const;

private:
    explicit StreamFormatTracker(RustFFI::StreamFormatTracker*);

    RustFFI::StreamFormatTracker* m_tracker { nullptr };
};

}
