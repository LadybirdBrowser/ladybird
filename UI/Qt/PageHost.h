/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashTable.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibCompositing/Types.h>

#include <QObject>
#include <QPoint>
#include <QPointer>
#include <QTimer>
#include <QWidget>

#ifdef AK_OS_MACOS
#    define LADYBIRD_QT_USE_IOSURFACE_LAYER 1
#elif defined(USE_DIRECTX)
#    define LADYBIRD_QT_USE_WIN32_PAGE_WINDOW 1
#elif defined(USE_VULKAN_DMABUF_IMAGES)
#    define LADYBIRD_QT_USE_VULKAN_WINDOW 1
#endif

namespace Ladybird {

class WebContentView;
enum class LayerUpdateStage : u8;

// The surface in the page area of a window. A view belongs to at most one page host, and the host shows one of its
// views. Where the Compositor has remote layers, the Hub gives the host one, which the Compositor commits the frames of
// the shown view into, so the host only has to place it. Elsewhere, the host shows the frames that the shown view is
// given in backing stores.
//
// A host that is given another view to show keeps the frame it shows until that view has one, so the page area is never
// empty between two tabs. It keeps that frame only briefly, as it is of another tab than the selected one.
class PageHost final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    // Whether the tabs of a window belong to one host, which covers the page area of the window, rather than each to
    // a host of its own.
#if defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
    static constexpr bool IS_SHARED_BY_TABS_OF_A_WINDOW = true;
#else
    static constexpr bool IS_SHARED_BY_TABS_OF_A_WINDOW = false;
#endif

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

    // The handle's kind is None when the host has no remote layer, and goes on showing backing stores.
    void did_set_remote_layer(Compositing::RemoteLayerHostHandle);

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    void present_frame_of_shown_view();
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
    // Qt paints the page of a view itself while something that Qt paints lies over that page, so the Compositor does
    // not show the page in the host's window meanwhile.
    void view_changed_whether_qt_paints_over_its_page(WebContentView&);
    void update_remote_layer_window_position();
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

#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER) || defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW)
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

#ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    static void for_each(Function<void(PageHost&)> const&);
    void update_whether_host_has_page_window();
    void place_remote_layer_window(LayerUpdateStage);

    void* m_remote_layer_window { nullptr };
    WId m_remote_layer_window_parent { 0 };
    Optional<QPoint> m_remote_layer_window_position;
#endif
};

}
