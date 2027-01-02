/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/kmalloc.h>
#include <LibCore/Handle.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/PageId.h>

class CompositorWebContentClientEndpoint;

namespace Web::Compositor {

// Shared memory made for a message that Rust writes and posts.
struct FfiSharedBuffer {
    u8* data;
    size_t size;
    // A descriptor of the memory of its own, which the caller takes over.
    Core::Handle::NativeType descriptor;
    void* owner;
};

// What the owner of a connection hears of it.
class CompositorConnectionClient {
public:
    virtual ~CompositorConnectionClient() = default;

    virtual void compositor_was_lost() = 0;
    virtual void compositor_forwarded_mouse_event(PageId, MouseEvent) { }
    virtual void compositor_forwarded_pinch_event(PageId, PinchEvent) { }
    virtual void compositor_finished_keyboard_scroll([[maybe_unused]] u64 dispatch_id, [[maybe_unused]] bool performed_default_action, [[maybe_unused]] Optional<u64> user_input_scroll_count_with_nothing_to_scroll) { }
    // Has the Browser connect the media server of this process to the compositor.
    virtual void request_video_presentation_channel() { }
};

// The connection of a thread to the compositor. The object behind the pointer is in Rust/src/compositor/connection.rs,
// and what else C++ calls of it is in CompositorRustFFI.h.
class WEB_API CompositorConnection {
    AK_ALLOC_WITH_KMALLOC;
    AK_MAKE_NONCOPYABLE(CompositorConnection);
    AK_MAKE_NONMOVABLE(CompositorConnection);

public:
    // The client has to outlive the connection, or have it stop telling the client.
    static ErrorOr<NonnullRefPtr<CompositorConnection>> create(IPC::ChannelEnd<CompositorWebContentClientEndpoint> const&, CompositorConnectionClient&, u64 registration = 0);

    void ref() const;
    void unref() const;

    CompositorConnection() = delete;
    ~CompositorConnection() = delete;

    bool is_open() const;
    bool can_reach_compositor() const;
    void stop_telling_client() const;
    // Has the Paint thread present frames through this connection from now on.
    void present_frames() const;
    void after_context_registration(u64) const;
    void set_delay_before_decoding_still_images_smaller_for_testing(Optional<u32> delay_in_milliseconds) const;
};

}
