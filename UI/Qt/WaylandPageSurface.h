/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Function.h>
#include <AK/HashTable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/OwnPtr.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibGfx/Forward.h>
#include <LibGfx/LinuxDmaBufHandle.h>

#include <QObject>
#include <QPoint>
#include <QPointer>
#include <QRect>
#include <QSize>

#include <sys/types.h>

class QImage;
class QScreen;
class QWindow;

struct wl_buffer;
struct wl_compositor;
struct wl_shm;
struct wl_subcompositor;
struct wl_subsurface;
struct wl_surface;
struct wp_presentation;
struct wp_presentation_feedback;
struct wp_viewport;
struct wp_viewporter;
struct zwp_linux_buffer_params_v1;
struct zwp_linux_dmabuf_v1;

namespace Ladybird {

enum class ImageOverPage : u8;

// A Wayland subsurface of the browser window that shows the page's frames by attaching the dma-bufs the Compositor
// painted them into, so that the compositor of the desktop composites, or even scans out, the frames as they are.
class WaylandPageSurface : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    static OwnPtr<WaylandPageSurface> create();
    virtual ~WaylandPageSurface() override;

    Optional<QRect> surface_rect(QWindow const&, QPoint logical_position, QRect logical_clip, QRect device_pixel_target);

    struct Frame {
        Gfx::SharedImageBuffer const& shared_image_buffer;
        Gfx::LinuxDmaBufHandle const& dmabuf;
        // The modifier to give the compositor the dma-buf with, which it has said it can import.
        u64 modifier { 0 };
        // The page whose backing store the frame is in. Each page numbers its backing stores from the same start.
        u64 page_id { 0 };
        i32 bitmap_id { -1 };
        // The part of the dma-buf to show, in its pixels.
        QRect source;
        // Where to show it, in Wayland surface coordinates.
        QPoint position;
        QSize destination;
        // What changed since the surface last showed a frame of the page, in the pixels of the dma-buf.
        QRect damage;
    };

    enum class PresentResult {
        Presented,
        // The buffer for the frame is still being created, or the window has no surface for the moment;
        // on_ready_to_present is called once the frame can be presented.
        Pending,
        // The compositor cannot show this dma-buf.
        Failed,
    };
    PresentResult present(QWindow& parent, Frame const&);
    // Whether the frame would show a different part of its buffer, or show it somewhere else, than the surface does.
    bool would_change_placement(Frame const&) const;
    // Whether the last present takes effect only once the parent commits, because it moved the surface or because the
    // surface is synchronized.
    bool needs_parent_commit() const { return m_position_needs_parent_commit || m_is_synchronized; }
    void hide();
    // Whether the surface shows a frame, or will once the parent commits.
    bool is_showing() const { return m_is_attached; }

    // Lets go of the buffers of every backing store not listed, once the compositor no longer shows them.
    void forget_buffers_except(HashTable<Gfx::SharedImageBuffer const*> const& backing_stores);

    // A synchronized surface shows what it commits only when the parent commits next, so that both change on screen
    // together. Otherwise, it shows each commit at once.
    void set_synchronized(bool);
    bool is_synchronized() const { return m_is_synchronized; }
    // Counts what the page surface commits, so that a commit after the parent's last one can be told apart.
    u64 commit_count() const { return m_commit_count; }

    // Whether the compositor may still read the buffer that shows this backing store.
    bool holds_backing_store(u64 page_id, i32 bitmap_id) const;

    // An image over the page changes on screen with the parent's next commit.
    bool show_overlay(ImageOverPage, QWindow& parent, QImage const&, QPoint logical_position);
    void hide_overlay(ImageOverPage);
    void hide_overlays();

    struct HeldBackingStore {
        u64 page_id;
        i32 bitmap_id;
        dev_t device;
        ino_t inode;
    };
    // Keeps the held wl_buffers alive independently of this surface, until their actual release events arrive.
    void retire_buffers(Function<Function<void()>(HeldBackingStore const&)> make_release_callback);

    Function<void(u64 page_id, i32 bitmap_id)> on_backing_store_released;
    Function<void()> on_ready_to_present;
    // The display started a refresh at this time, and starts one every interval from then on.
    Function<void(MonotonicTime refresh_time, AK::Duration refresh_interval)> on_display_refreshed;

private:
    struct Globals {
        wl_compositor* compositor { nullptr };
        wl_subcompositor* subcompositor { nullptr };
        wp_viewporter* viewporter { nullptr };
        zwp_linux_dmabuf_v1* dmabuf { nullptr };
        wl_shm* shm { nullptr };
        // Null if the compositor does not tell when it shows a frame, or tells it in the time of another clock.
        wp_presentation* presentation { nullptr };
    };

    enum class BufferState {
        Creating,
        Ready,
        Failed,
    };

    struct Buffer {
        AK_ALLOC_WITH_KMALLOC;

        WaylandPageSurface* surface { nullptr };
        // Null once the backing store is gone, while the compositor still shows the buffer.
        Gfx::SharedImageBuffer const* shared_image_buffer { nullptr };
        dev_t device { 0 };
        ino_t inode { 0 };
        u64 page_id { 0 };
        i32 bitmap_id { -1 };
        u32 drm_format { 0 };
        u64 modifier { 0 };
        BufferState state { BufferState::Creating };
        zwp_linux_buffer_params_v1* params { nullptr };
        wl_buffer* buffer { nullptr };
        // Attached since the compositor last released it.
        bool is_held_by_compositor { false };
        Function<void()> on_retired_buffer_released;
    };

    explicit WaylandPageSurface(Globals);

    virtual bool eventFilter(QObject*, QEvent*) override;

    Buffer* buffer_for(Frame const&);
    void destroy_buffer(Buffer&);
    void retire_buffer(size_t index);
    static bool forget_buffer_nobody_waits_for(Buffer&);
    bool ensure_subsurface(QWindow& parent);
    bool is_attached_to(wl_surface*) const;
    void destroy_subsurface();

    static void buffer_created(void*, zwp_linux_buffer_params_v1*, wl_buffer*);
    static void buffer_failed(void*, zwp_linux_buffer_params_v1*);
    static void buffer_released(void*, wl_buffer*);
    static void overlay_buffer_released(void*, wl_buffer*);

    void ask_when_next_commit_is_shown();
    void forget_presentation_feedback();

    Globals m_globals;
    wl_surface* m_surface { nullptr };
    wp_viewport* m_viewport { nullptr };
    wl_subsurface* m_subsurface { nullptr };

    QPointer<QWindow> m_parent;
    QPointer<QScreen> m_screen;
    double m_screen_device_pixel_ratio { 0 };
    int m_output_scale { 1 };
    wl_surface* m_parent_surface { nullptr };
    u32 m_parent_surface_id { 0 };

    Optional<QPoint> m_position;
    bool m_position_needs_parent_commit { false };
    Buffer const* m_presented_buffer { nullptr };
    u64 m_presented_page_id { 0 };
    QRect m_presented_source;
    QSize m_presented_destination;
    bool m_is_synchronized { false };
    bool m_is_attached { false };
    u64 m_commit_count { 0 };
    wp_presentation_feedback* m_presentation_feedback { nullptr };

    Vector<NonnullOwnPtr<Buffer>> m_buffers;

    struct Overlay {
        wl_surface* surface { nullptr };
        wp_viewport* viewport { nullptr };
        wl_subsurface* subsurface { nullptr };
        bool is_attached { false };
    };
    static void hide_overlay(Overlay&);

    // One for each ImageOverPage, in its order.
    Array<Overlay, 2> m_overlays;
    // The compositor may read these until it releases them.
    Vector<wl_buffer*> m_overlay_buffers;
};

}
