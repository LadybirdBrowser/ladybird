/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <Compositor/CanvasHost.h>
#include <Compositor/CompositorState.h>
#include <Compositor/CompositorWebContentServerEndpoint.h>
#include <LibCompositing/DisplayList/DisplayListCommandsGenerated.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCompositing/DisplayList/RegisteredImageFrames.h>
#include <LibCompositing/DisplayList/RegisteredTypefaces.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/Size.h>
#include <LibIPC/RawAttachment.h>

namespace Compositor {

// What C++ keeps of a WebContent process, and the handlers of the messages that C++ still takes, which are about the fonts
// and the image frames that it draws with. Rust has the connection.
class WebContentClient final : public CompositorWebContentServerStub {
    AK_MAKE_NONCOPYABLE(WebContentClient);
    AK_MAKE_NONMOVABLE(WebContentClient);
    AK_ALLOC_WITH_KMALLOC;

public:
    WebContentClient(CompositorState&, WebContentClientId);

    WebContentClientId id() const { return m_id; }
    CanvasHost& canvas_host() { return m_canvas_host; }
    Compositing::RegisteredImageFrames const& registered_image_frames() const { return m_registered_image_frames; }

    // Answers false if the process misbehaved.
    bool handle_message(ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>);

private:
    virtual void did_misbehave(StringView message_name, StringView reason) override;
    void did_misbehave(StringView reason);

    virtual void register_typeface(Compositing::TypefaceRegistration) override;
    virtual void unregister_typeface(u64 typeface_id) override;
    virtual void register_image_frames(Vector<Compositing::DisplayListImageFrameResource>) override;
    virtual void register_encoded_images(Vector<Compositing::EncodedImageResource>) override;
    virtual void unregister_image_frame(Compositing::ImageFrameResourceId) override;
    virtual void describe_display_list_fonts(Web::CompositorContextId, Vector<Compositing::DisplayListFontDescription>) override;
    virtual void describe_canvas_2d_fonts(Vector<Compositing::DisplayListFontDescription>) override;
    virtual void stage_rasterization(u64 token, Vector<Compositing::DisplayListFontDescription>, Vector<Compositing::ImageFrameResourceId>, Optional<Gfx::ShareableBitmap> target_bitmap) override;

    virtual ErrorOr<OwnPtr<IPC::MessageBuffer>> handle_raw(IPC::RawMessage&) override { VERIFY_NOT_REACHED(); }

    bool owns_context(Web::CompositorContextId);

    CompositorState& m_compositor_state;
    WebContentClientId m_id;
    bool m_has_misbehaved { false };
    Compositing::RegisteredTypefaces m_registered_typefaces;
    Compositing::RegisteredImageFrames m_registered_image_frames;
    CanvasHost m_canvas_host;
};

}
