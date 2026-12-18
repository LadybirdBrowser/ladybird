/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashTable.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibCompositing/Types.h>
#include <LibGfx/DrmRenderNode.h>
#include <LibGfx/Forward.h>
#include <LibGfx/GpuDeviceIdentity.h>

#include <QObject>
#include <QPoint>
#include <QPointer>
#include <QRect>
#include <QSize>
#include <QTimer>
#include <QWidget>

class QImage;
class QWindow;

#ifdef AK_OS_MACOS
#    define LADYBIRD_QT_USE_IOSURFACE_LAYER 1
#elif defined(USE_DIRECTX)
#    define LADYBIRD_QT_USE_WIN32_PAGE_WINDOW 1
#elif defined(USE_VULKAN_DMABUF_IMAGES)
#    define LADYBIRD_QT_USE_VULKAN_WINDOW 1
#endif

namespace Ladybird {

class WaylandPageSurface;
class WebContentView;
enum class LayerUpdateStage : u8;

// The surface in the page area of a window. A view belongs to at most one page host, and the host shows one of its
// views. Where the Compositor has remote layers, the Hub gives the host one, which the Compositor commits the frames of
// the shown view into, so the host only has to place it. Elsewhere, the host shows the frames that the shown view is
// given in backing stores, in a window of its own over the covered widget where the window system has one for that.
//
// A host that is given another view to show keeps the frame it shows until that view has one, so the page area is never
// empty between two tabs. It keeps that frame only briefly, as it is of another tab than the selected one.
class PageHost final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    // The host covers the widget, and follows where it lies in its window.
    explicit PageHost(QWidget& covered_widget);
    virtual ~PageHost() override;

    static PageHost* find(u64 id);

    void add_view(WebContentView&);
    void remove_view(WebContentView&);
    // Without a view, the host shows nothing.
    void show_view(WebContentView*);
    bool shows(WebContentView const& view) const { return m_shown_view == &view; }
    void view_was_opened_in_hub(WebContentView&);
    // None while the Hub does not know the host.
    Optional<u64> id_in_hub() const { return m_exists_in_hub ? Optional<u64> { m_id } : Optional<u64> {}; }

    // The handle's kind is None when the host has no remote layer, and goes on showing backing stores.
    void did_set_remote_layer(Compositing::RemoteLayerHostHandle);

#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER) || defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
    void present_frame_of_shown_view();
#endif

#ifndef LADYBIRD_QT_USE_IOSURFACE_LAYER
    // Where Qt paints the page of the shown view, it paints the frame of this view until the shown view has one.
    WebContentView* view_shown_before_whose_frame_qt_paints() const;
#endif

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    void update_layer_frames();
    void update_page_layer_background_color();
    bool page_layer_covers_widget() const;
    void synchronize_resize_with_remote_layer();
    // The page is dimmed under a page dialog by as much as the shown view says.
    void update_page_dim();

    void show_swipe_indicator(bool swipes_back, qreal progress);
    void confirm_swipe_indicator();
    void hide_swipe_indicator(bool swipes_back);
#endif

#ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    // The page is shown in a window of the host's own, which the Compositor presents into and hides while it has no
    // frame for it. Qt paints the page of the view otherwise.
    bool page_window_shows_page_of(WebContentView const&) const;
    // An overlay that covers the page of a view is painted by Qt, which the page's window lies over, so the window shows
    // no page while the shown view has such an overlay.
    void overlays_of_view_may_have_changed(WebContentView&);
    void update_remote_layer_window_position();
    void set_clip_page_window_to_widget(bool);
#endif

#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    // The GPU that the hosts present on, when the window system says which one it presents on.
    static Optional<Gfx::GpuDeviceIdentity> presentation_gpu_device();
    static Optional<Gfx::DrmRenderNode> presentation_render_node();
    static Vector<u64> presentation_drm_format_modifiers();

    // The part of the covered widget that the page's window covers, in device pixels. Qt paints the rest of the page of
    // the shown view in that view.
    QRect rect_covered_by_page_window() const;
    // Hover-expanded chrome is painted by Qt over strips of the page, which the page's window leaves out.
    void shown_view_changed_hover_expanded_chrome() { update_vulkan_window_mask(); }

#    ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    // The compositor of the desktop may read a backing store that a page surface showed until it releases it. Such a
    // backing store goes back to its page once no page surface holds it, and this returns true.
    static bool keeps_backing_store_until_desktop_compositor_releases_it(u64 page_id, i32 bitmap_id);
    void view_let_go_of_backing_stores();
    void browser_window_commits_after_painting_page();
    // Shows an image over the page, at a position in the covered widget, and returns false where it cannot.
    bool show_image_over_page(QImage const&, QPoint position);
    void hide_image_over_page();
#    endif
#endif

private:
    // The Hub's side of the host asks the Compositor for the remote layer, and tells it which view's page to show there.
    void create_in_hub();
    void destroy_in_hub();
    void remote_layer_changed(Compositing::RemoteLayerHostHandle);

    // The Hub counts a view among those of the host unless Qt paints the page of that view itself.
    void tell_hub_whether_view_belongs_to_host(WebContentView&);
    void tell_hub_which_view_to_show();

    u64 m_id { 0 };
    QPointer<QWidget> m_covered_widget;
    Vector<WebContentView*> m_views;
    WebContentView* m_shown_view { nullptr };
    bool m_exists_in_hub { false };
    HashTable<WebContentView*> m_views_that_belong_to_host_in_hub;
    WebContentView* m_view_shown_in_hub { nullptr };
    // Runs while the host keeps a frame of the view it showed before, where the host shows backing stores. The
    // Compositor does the same for a remote layer.
    QTimer m_time_left_to_keep_frame_of_view_shown_before;
#ifndef LADYBIRD_QT_USE_IOSURFACE_LAYER
    WebContentView* m_view_shown_before { nullptr };
#endif

#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER) || defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW) || defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
    // The host places what shows the page itself, wherever its widget and the widgets that widget lies in go.
    virtual bool eventFilter(QObject*, QEvent*) override;
    void watch_widgets_that_place_the_page();
    Vector<QPointer<QWidget>> m_widgets_that_place_the_page;
#endif

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    static bool can_host_remote_layers();
    void detach_page_layer_from_native_view();
    bool ensure_page_layer_attached_to_native_view();
    void update_remote_layer_host();
    void hide_swipe_indicator_at_once();
    void await_resized_frame_before_commit(u64 token);
    void release_resized_frame_with_commit(u64 token);
    void destroy_layers();

    void* m_page_layer { nullptr };
    void* m_page_dim_layer { nullptr };
    void* m_swipe_indicator_layer { nullptr };
    enum class SwipeIndicatorState : u8 {
        Hidden,
        Shown,
        Activated,
    };
    SwipeIndicatorState m_swipe_indicator_state { SwipeIndicatorState::Hidden };

    // The Compositor commits the page's frames into a remote layer, which the page layer shows by the ID of its context.
    void* m_remote_layer_host { nullptr };
    u32 m_remote_layer_context_id { 0 };
    Optional<u64> m_synchronized_resize_token;
    MonotonicTime m_last_resize_time { MonotonicTime::now_coarse() };
    bool m_page_lags_behind_resize { false };
#endif

#if defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW) || defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
    static void for_each(Function<void(PageHost&)> const&);
#endif

#ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    void update_whether_host_has_page_window();
    void place_remote_layer_window(LayerUpdateStage);

    void* m_remote_layer_window { nullptr };
    WId m_remote_layer_window_parent { 0 };
    Optional<QPoint> m_remote_layer_window_position;
    bool m_clip_page_window_to_widget { false };
    Optional<QSize> m_page_window_clip;
#endif

#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    struct VulkanRenderer;
    struct VulkanWindow;
    struct VulkanWindowRenderer;

    void create_page_window();
    void destroy_page_window();
    void shown_view_changed();
    bool keeps_frame_of_view_shown_before() const;
    bool qt_paints_every_frame() const;
    void have_qt_paint_page();
    void place_page_surface_again();
    void covered_widget_was_shown();
    void covered_widget_was_hidden();

    void create_vulkan_window();
    void destroy_vulkan_window();
    void update_vulkan_window_mask();
    void update_vulkan_alpha_blending_support();
    bool vulkan_window_can_show_frame_of_shown_view() const;
    void update_vulkan_window_geometry();
    void set_vulkan_window_container_visible(bool);
    void fall_back_to_bitmap_rendering();
    void fall_back_from_vulkan_window();
    void vulkan_window_exposure_changed();
    bool vulkan_window_update_would_only_resize() const;
    void remap_unexposed_vulkan_window();

#    ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    bool create_page_surface();
    enum class PageSurfaceContent {
        Unchanged,
        MayHaveChanged,
    };
    void update_page_surface(PageSurfaceContent);
    void hide_page_surface();
    bool page_surface_can_show_frames() const;
    void give_up_on_page_surface();
    void fall_back_from_page_surface();
    void destroy_page_surface();
    void forget_backing_stores_of_view_that_left();
    static bool some_page_surface_holds_backing_store(u64 page_id, i32 bitmap_id);
    static void hand_back_backing_store_once_no_page_surface_holds_it(u64 page_id, i32 bitmap_id);
    static void hand_back_backing_stores_that_no_page_surface_holds();
    static void release_retired_backing_stores_no_longer_painted();
    HashTable<Gfx::SharedImageBuffer const*> backing_stores_of_views() const;
    QRect rect_shown_in_window() const;
    QPoint position_in_surface_of(QWindow const& parent, QPoint) const;

    // Shows the frames of the shown view on Wayland by handing their dma-bufs to the compositor of the desktop. Without
    // it, the page's window draws them in a swap chain of its own.
    OwnPtr<WaylandPageSurface> m_page_surface;

    bool m_page_surface_failed { false };
    // Where the page surface shows a frame, in device pixels of the covered widget.
    QRect m_page_surface_rect;
    // Where the page surface last showed a frame, in Wayland surface coordinates.
    QPoint m_page_surface_position;
#    endif

    VulkanWindow* m_vulkan_window { nullptr };
    QWidget* m_vulkan_window_container { nullptr };
    Optional<bool> m_vulkan_window_supports_alpha_blending;
    // Whether frames come in a format or layout that the page's window can never import.
    bool m_vulkan_window_cannot_import_frames { false };
    bool m_remapped_unexposed_vulkan_window { false };
    QTimer m_unexposed_vulkan_window_timer;
    // Waits for the browser window to be exposed again, before the page's window is mapped again.
    QObject* m_top_level_expose_watcher { nullptr };
    // The size of the page's last frame on screen, in device pixels.
    QSize m_presented_page_window_size;
    double m_presented_page_window_ratio { 1 };
    // Counts the changes to what the page's window shows, so that a present that would only resize it can be skipped.
    u64 m_page_window_content_serial { 0 };
    u64 m_presented_page_window_content_serial { 0 };
#endif
};

}
