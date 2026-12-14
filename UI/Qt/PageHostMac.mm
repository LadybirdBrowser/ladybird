/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibGfx/SharedImageBuffer.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/MacWindow.h>
#include <UI/Qt/Motion.h>
#include <UI/Qt/PageHost.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>

#include <QEvent>
#include <QPlatformSurfaceEvent>
#include <QScreen>
#include <QWindow>

#import <AppKit/AppKit.h>
#import <IOSurface/IOSurface.h>
#import <QuartzCore/QuartzCore.h>

// A CALayerHost shows the layer tree that another process commits into a CoreAnimation context, given the context's ID.
// It is not public API, so the class is looked up and checked before use.
@protocol LadybirdCoreAnimationLayerHost <NSObject>
@property uint32_t contextId;
@end

// CoreAnimation calls these handlers while it commits a transaction: before the new layer tree goes to the window
// server, and after it has gone but before the window shows it. Neither is public API.
typedef NS_ENUM(unsigned int, LadybirdTransactionPhase) {
    LadybirdTransactionPhasePreLayout,
    LadybirdTransactionPhasePreCommit,
    LadybirdTransactionPhasePostCommit,
};

@interface CATransaction (LadybirdCommitHandlers)
+ (void)addCommitHandler:(void (^)(void))block forPhase:(LadybirdTransactionPhase)phase;
@end

namespace Ladybird {

static CALayer* as_layer(void* layer)
{
    return static_cast<CALayer*>(layer);
}

static Class core_animation_layer_host_class()
{
    static Class layer_host_class = []() -> Class {
        Class layer_host_class = NSClassFromString(@"CALayerHost");
        if (!layer_host_class || ![layer_host_class isSubclassOfClass:CALayer.class])
            return nil;
        if (![layer_host_class instancesRespondToSelector:@selector(contextId)] || ![layer_host_class instancesRespondToSelector:@selector(setContextId:)])
            return nil;
        return layer_host_class;
    }();
    return layer_host_class;
}

bool PageHost::can_host_remote_layers()
{
    return core_animation_layer_host_class() != nil;
}

// The page layer lies in the native view that the host's widget is painted into, under every native view in it, so the
// host places the layer itself wherever that widget goes.
void PageHost::watch_widgets_that_place_the_page()
{
    for (auto& widget : m_widgets_that_place_the_page) {
        if (widget)
            widget->removeEventFilter(this);
    }
    m_widgets_that_place_the_page.clear();
    for (QWidget* widget = m_covered_widget; widget; widget = widget->parentWidget()) {
        widget->installEventFilter(this);
        m_widgets_that_place_the_page.append(widget);
        if (widget->isWindow())
            break;
    }
}

bool PageHost::eventFilter(QObject* watched, QEvent* event)
{
    switch (event->type()) {
    case QEvent::Move:
    case QEvent::Resize:
        update_layer_frames();
        break;
    case QEvent::ParentChange:
        watch_widgets_that_place_the_page();
        present_frame_of_shown_view();
        break;
    case QEvent::Show:
    case QEvent::Hide:
    case QEvent::WinIdChange:
        present_frame_of_shown_view();
        break;
    case QEvent::PlatformSurface:
        if (static_cast<QPlatformSurfaceEvent*>(event)->surfaceEventType() == QPlatformSurfaceEvent::SurfaceAboutToBeDestroyed && m_covered_widget && watched == m_covered_widget->nativeParentWidget())
            detach_page_layer_from_native_view();
        break;
    default:
        break;
    }
    return QObject::eventFilter(watched, event);
}

static void have_window_display_with_its_next_commit(QWidget& covered_widget)
{
    if (auto* native_parent = covered_widget.nativeParentWidget())
        appkit_view_of(*native_parent).window.viewsNeedDisplay = YES;
}

// A resize commits the window's new size before the page has a frame of that size, unless the commit waits for it. The
// Compositor holds its layers' changes from the first resize of a transaction, the commit waits for a frame that the
// page laid out at the new size before it sends the window's layer tree, and the Compositor lets its changes go after
// that, when the window server shows the two together.
//
// The commit waits no longer than a frame of the display, as the window could not resize any faster than the page lays
// out otherwise. A page that misses that frame is not waited for again until the resizing pauses, and lags behind it
// until then, as without the wait.
static constexpr auto HELD_FRAME_RELEASE_WAIT_LIMIT = AK::Duration::from_milliseconds(50);
static constexpr int FRAMES_WITHOUT_RESIZE_THAT_END_A_RESIZE = 4;

static AK::Duration display_frame_interval(QWidget const& widget)
{
    auto refresh_rate = widget.screen() ? widget.screen()->refreshRate() : 60.0;
    if (!(refresh_rate > 0))
        refresh_rate = 60.0;
    return AK::Duration::from_nanoseconds(static_cast<i64>(1'000'000'000.0 / refresh_rate));
}

void PageHost::synchronize_resize_with_remote_layer()
{
    if (m_remote_layer_context_id == 0 || m_synchronized_resize_token.has_value() || !m_covered_widget || !m_covered_widget->isVisible())
        return;

    auto now = MonotonicTime::now();
    auto frame_interval = display_frame_interval(*m_covered_widget);
    auto resizing_paused = now - m_last_resize_time >= AK::Duration::from_nanoseconds(frame_interval.to_nanoseconds() * FRAMES_WITHOUT_RESIZE_THAT_END_A_RESIZE);
    m_last_resize_time = now;
    if (resizing_paused)
        m_page_lags_behind_resize = false;
    if (m_page_lags_behind_resize)
        return;

    if (![CATransaction respondsToSelector:@selector(addCommitHandler:forPhase:)])
        return;

    static u64 s_next_token = 1;
    auto token = s_next_token++;
    m_synchronized_resize_token = token;
    HubConnection::the().async_page_host_begin_synchronized_resize(m_id, token);

    QPointer<PageHost> page_host { this };
    [CATransaction
        addCommitHandler:^{
            if (page_host)
                page_host->await_resized_frame_before_commit(token);
        }
                forPhase:LadybirdTransactionPhasePreCommit];
    [CATransaction
        addCommitHandler:^{
            if (page_host)
                page_host->release_resized_frame_with_commit(token);
        }
                forPhase:LadybirdTransactionPhasePostCommit];
}

void PageHost::await_resized_frame_before_commit(u64 token)
{
    if (!m_shown_view || !m_covered_widget)
        return;
    if (m_shown_view->m_viewport_push_pending) {
        m_shown_view->m_viewport_push_pending = false;
        m_shown_view->update_viewport_size();
    }
    HubConnection::the().async_page_host_await_synchronized_resize_frame(m_id, token, m_shown_view->m_viewport_size);

    auto deadline = MonotonicTime::now() + display_frame_interval(*m_covered_widget);
    for (;;) {
        auto message = HubConnection::the().wait_for_specific_endpoint_message_until<Messages::HubClient::PageHostDidHoldSynchronizedResizeFrame>(deadline);
        if (!message) {
            m_page_lags_behind_resize = true;
            return;
        }
        if (message->page_host_id() == m_id && message->token() == token)
            return;
    }
}

void PageHost::release_resized_frame_with_commit(u64 token)
{
    m_synchronized_resize_token = {};
    HubConnection::the().async_page_host_commit_synchronized_resize(m_id, token);

    auto deadline = MonotonicTime::now() + HELD_FRAME_RELEASE_WAIT_LIMIT;
    for (;;) {
        auto message = HubConnection::the().wait_for_specific_endpoint_message_until<Messages::HubClient::PageHostDidCommitSynchronizedResize>(deadline);
        if (!message || (message->page_host_id() == m_id && message->token() == token))
            return;
    }
}

void PageHost::remote_layer_changed(Compositing::RemoteLayerHostHandle host_handle)
{
    m_remote_layer_context_id = host_handle.kind == Compositing::RemoteLayerHostKind::CoreAnimationContext ? static_cast<u32>(host_handle.id) : 0;
    update_remote_layer_host();
    present_frame_of_shown_view();
}

// The host shows the remote layer once a frame has been shown in it. Until then, the page layer goes on showing the
// last frame it was given itself.
void PageHost::update_remote_layer_host()
{
    if (!m_page_layer)
        return;
    auto* page_layer = as_layer(m_page_layer);
    if (m_remote_layer_context_id == 0) {
        if (m_remote_layer_host) {
            [as_layer(m_remote_layer_host) removeFromSuperlayer];
            [as_layer(m_remote_layer_host) release];
            m_remote_layer_host = nullptr;
        }
        return;
    }

    auto* host = static_cast<CALayer<LadybirdCoreAnimationLayerHost>*>(m_remote_layer_host);
    if (!host || host.contextId != m_remote_layer_context_id) {
        auto* new_host = static_cast<CALayer<LadybirdCoreAnimationLayerHost>*>([[core_animation_layer_host_class() alloc] init]);
        new_host.anchorPoint = CGPointZero;
        new_host.contextId = m_remote_layer_context_id;
        new_host.actions = @ {
            @"bounds" : NSNull.null,
            @"position" : NSNull.null,
            @"hidden" : NSNull.null,
        };
        [page_layer addSublayer:new_host];
        if (host) {
            [host removeFromSuperlayer];
            [host release];
        }
        host = new_host;
        m_remote_layer_host = host;
    }
    host.frame = page_layer.bounds;
}

static constexpr CGFloat SWIPE_INDICATOR_DIAMETER = 40;
static constexpr CGFloat SWIPE_INDICATOR_TRAVEL = 16;

static CGPoint swipe_indicator_position(QWidget const& page_area, bool swipes_back, qreal progress)
{
    if (SystemAppearance::prefers_reduced_motion())
        progress = 1;
    auto distance_from_edge = SWIPE_INDICATOR_DIAMETER / 2 + SWIPE_INDICATOR_TRAVEL * progress;
    return CGPointMake(swipes_back ? distance_from_edge : page_area.width() - distance_from_edge, page_area.height() / 2.);
}

static void set_color_of_shape(CAShapeLayer* shape, NSString* key_path, QColor const& color)
{
    auto* cg_color = CGColorCreateSRGB(color.redF(), color.greenF(), color.blueF(), color.alphaF());
    [shape setValue:(id)cg_color forKey:key_path];
    CGColorRelease(cg_color);
}

static void crossfade_color_of_shape(CAShapeLayer* shape, NSString* key_path, QColor const& color)
{
    auto* crossfade = [CABasicAnimation animationWithKeyPath:key_path];
    crossfade.fromValue = [shape valueForKey:key_path];
    set_color_of_shape(shape, key_path, color);
    crossfade.toValue = [shape valueForKey:key_path];
    crossfade.duration = Motion::FAST / 1000.;
    [shape addAnimation:crossfade forKey:key_path];
}

// An activated indicator, which navigates if the fingers lift, shows the chrome's colors inverted.
static void set_swipe_indicator_colors(QWidget const& page_area, CAShapeLayer* indicator, bool activated, bool crossfade)
{
    auto palette = Theme::chrome_palette(page_area);
    auto fill = palette.color(activated ? QPalette::WindowText : QPalette::Window);
    auto stroke = palette.color(activated ? QPalette::Window : QPalette::WindowText);
    auto* chevron = static_cast<CAShapeLayer*>(indicator.sublayers.firstObject);
    auto* set_color = crossfade ? crossfade_color_of_shape : set_color_of_shape;
    set_color(indicator, @"fillColor", fill);
    set_color(chevron, @"strokeColor", stroke);
}

// The indicator is a sublayer of the page layer, which puts it above the page however that layer is stacked.
void PageHost::show_swipe_indicator(bool swipes_back, qreal progress)
{
    // The chevron is the back and forward icon of the chrome, 5 by 10 px on its 16 px grid. It is centered on its ink
    // rather than its bounds, as Material's chevrons are: its arms spread toward its open side and overlap at its tip,
    // which puts the middle of its ink 0.2 px of the grid toward the open side, so it moves that far toward its tip.
    static constexpr CGFloat icon_scale = 1.5;
    static constexpr CGFloat chevron_half_width = 2.5 * icon_scale;
    static constexpr CGFloat chevron_half_height = 5 * icon_scale;
    static constexpr CGFloat chevron_optical_shift = 0.2 * icon_scale;

    if (!ensure_page_layer_attached_to_native_view())
        return;

    [CATransaction begin];
    [CATransaction setDisableActions:YES];

    if (!m_swipe_indicator_layer) {
        auto* indicator = [[CAShapeLayer alloc] init];
        indicator.bounds = CGRectMake(0, 0, SWIPE_INDICATOR_DIAMETER, SWIPE_INDICATOR_DIAMETER);
        auto* circle = CGPathCreateWithEllipseInRect(indicator.bounds, nullptr);
        indicator.path = circle;
        indicator.shadowPath = circle;
        CGPathRelease(circle);
        indicator.shadowOpacity = 0.25;
        indicator.shadowRadius = 6;
        indicator.shadowOffset = CGSizeZero;

        auto* chevron = [CAShapeLayer layer];
        chevron.frame = indicator.bounds;
        chevron.lineWidth = 1.5 * icon_scale;
        chevron.lineCap = kCALineCapRound;
        chevron.lineJoin = kCALineJoinRound;
        chevron.fillColor = nil;
        [indicator addSublayer:chevron];
        m_swipe_indicator_layer = indicator;
    }

    auto* indicator = static_cast<CAShapeLayer*>(m_swipe_indicator_layer);
    auto* chevron = static_cast<CAShapeLayer*>(indicator.sublayers.firstObject);
    auto* page_layer = as_layer(m_page_layer);
    if (page_layer.sublayers.lastObject != indicator)
        [page_layer addSublayer:indicator];
    bool starts_swipe = m_swipe_indicator_state == SwipeIndicatorState::Hidden;
    if (starts_swipe) {
        [indicator removeAllAnimations];
        [chevron removeAllAnimations];

        auto* chevron_path = CGPathCreateMutable();
        auto center = SWIPE_INDICATOR_DIAMETER / 2;
        auto toward_tail = swipes_back ? 1 : -1;
        auto chevron_center_x = center - toward_tail * chevron_optical_shift;
        auto tail_x = chevron_center_x + toward_tail * chevron_half_width;
        CGPathMoveToPoint(chevron_path, nullptr, tail_x, center - chevron_half_height);
        CGPathAddLineToPoint(chevron_path, nullptr, chevron_center_x - toward_tail * chevron_half_width, center);
        CGPathAddLineToPoint(chevron_path, nullptr, tail_x, center + chevron_half_height);
        chevron.path = chevron_path;
        CGPathRelease(chevron_path);
    }

    bool activated = progress == 1;
    bool was_activated = m_swipe_indicator_state == SwipeIndicatorState::Activated;
    if (starts_swipe || activated != was_activated)
        set_swipe_indicator_colors(*m_covered_widget, indicator, activated, !starts_swipe);
    m_swipe_indicator_state = activated ? SwipeIndicatorState::Activated : SwipeIndicatorState::Shown;

    indicator.position = swipe_indicator_position(*m_covered_widget, swipes_back, progress);
    indicator.opacity = progress;

    [CATransaction commit];
    have_window_display_with_its_next_commit(*m_covered_widget);
}

// The activated indicator holds a moment once the swipe navigates and leaves, rather than along with the rest of
// AppKit's animation of the swipe. The fade is scheduled here so that nothing has to come back to start it.
void PageHost::confirm_swipe_indicator()
{
    if (!m_swipe_indicator_layer || !m_covered_widget)
        return;
    auto* indicator = static_cast<CAShapeLayer*>(m_swipe_indicator_layer);
    m_swipe_indicator_state = SwipeIndicatorState::Hidden;

    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    auto* fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
    fade.fromValue = @(indicator.opacity);
    fade.toValue = @0;
    fade.beginTime = [indicator convertTime:CACurrentMediaTime() fromLayer:nil] + Motion::FAST / 1000.;
    fade.duration = Motion::BASE / 1000.;
    fade.fillMode = kCAFillModeBackwards;
    indicator.opacity = 0;
    [indicator addAnimation:fade forKey:@"opacity"];
    [CATransaction commit];
    have_window_display_with_its_next_commit(*m_covered_widget);
}

// The indicator is of a swipe over the view that the host showed until now.
void PageHost::hide_swipe_indicator_at_once()
{
    if (!m_swipe_indicator_layer || m_swipe_indicator_state == SwipeIndicatorState::Hidden)
        return;
    auto* indicator = as_layer(m_swipe_indicator_layer);
    m_swipe_indicator_state = SwipeIndicatorState::Hidden;

    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    [indicator removeAllAnimations];
    indicator.opacity = 0;
    [CATransaction commit];
}

// An indicator let go of before it is activated goes back the way it came.
void PageHost::hide_swipe_indicator(bool swipes_back)
{
    if (!m_swipe_indicator_layer || !m_covered_widget)
        return;
    auto* indicator = static_cast<CALayer*>(m_swipe_indicator_layer);
    m_swipe_indicator_state = SwipeIndicatorState::Hidden;

    [CATransaction begin];
    [CATransaction setAnimationDuration:Motion::BASE / 1000.];
    [CATransaction setAnimationTimingFunction:[CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut]];
    indicator.position = swipe_indicator_position(*m_covered_widget, swipes_back, 0);
    indicator.opacity = 0;
    [CATransaction commit];
    have_window_display_with_its_next_commit(*m_covered_widget);
}

// Qt puts every native view of a window above the layer that it paints the window into, so the page layer, as a
// sublayer of that layer, lies above what Qt paints and under the native views: those of the tabs, which show nothing
// of their own over a page, and those of the chrome that floats over the page.
bool PageHost::ensure_page_layer_attached_to_native_view()
{
    if (!m_covered_widget)
        return false;
    auto* native_parent = m_covered_widget->nativeParentWidget();
    auto* content_layer = native_parent ? as_layer(appkit_content_layer(*native_parent)) : nil;
    if (!content_layer)
        return false;

    if (!m_page_layer) {
        auto* layer = [[CALayer alloc] init];
        layer.opaque = YES;
        // A remote layer can hold a frame larger than the view, as while the window shrinks.
        layer.masksToBounds = YES;
        // Without this every new frame would cross-fade in and geometry changes would slide.
        layer.actions = @ {
            @"contents" : NSNull.null,
            @"contentsRect" : NSNull.null,
            @"contentsScale" : NSNull.null,
            @"contentsGravity" : NSNull.null,
            @"bounds" : NSNull.null,
            @"position" : NSNull.null,
            @"hidden" : NSNull.null,
            @"backgroundColor" : NSNull.null,
        };
        m_page_layer = layer;
        update_remote_layer_host();
    }

    // The host has somewhere to show a remote layer from now on.
    if (can_host_remote_layers())
        create_in_hub();

    auto* layer = as_layer(m_page_layer);
    if (layer.superlayer != content_layer) {
        [layer removeFromSuperlayer];
        [content_layer addSublayer:layer];
    }
    update_layer_frames();
    update_page_layer_background_color();
    // Overlays are child widgets that Qt paints into the native view of the shown view, which lies above this layer
    // and shows nothing while the layer shows the page.
    layer.hidden = !m_covered_widget->isVisible() || (m_shown_view && m_shown_view->is_page_covered_by_overlay());
    if (m_page_dim_layer)
        as_layer(m_page_dim_layer).hidden = layer.hidden || as_layer(m_page_dim_layer).opacity <= 0;
    if (m_shown_view)
        m_shown_view->update_whether_qt_paints_view();
    return true;
}

void PageHost::present_frame_of_shown_view()
{
    if (!ensure_page_layer_attached_to_native_view())
        return;
    auto* layer = as_layer(m_page_layer);
    ScopeGuard update_for_new_contents = [this, layer, had_contents = layer.contents != nil] {
        if ((layer.contents != nil) != had_contents)
            update_page_layer_background_color();
        if (m_shown_view)
            m_shown_view->update_whether_qt_paints_view();
    };

    layer.contentsScale = m_shown_view ? m_shown_view->device_pixel_ratio() : m_covered_widget->devicePixelRatioF();

    auto paintable = m_shown_view ? m_shown_view->current_paintable() : Optional<WebContentView::Paintable> {};
    if (!paintable.has_value()) {
        if (!m_time_left_to_keep_frame_of_view_shown_before.isActive())
            layer.contents = nil;
        return;
    }
    m_time_left_to_keep_frame_of_view_shown_before.stop();
    // The Compositor showed the frame in the remote layer, which the host shows over this layer.
    if (!paintable->shared_image_buffer) {
        if (layer.contents != nil) {
            layer.contents = nil;
            have_window_display_with_its_next_commit(*m_covered_widget);
        }
        return;
    }

    auto const& iosurface_handle = paintable->shared_image_buffer->iosurface_handle();
    auto surface_width = static_cast<int>(iosurface_handle.width());
    auto surface_height = static_cast<int>(iosurface_handle.height());
    auto painted_width = min(paintable->bitmap_size.width(), surface_width);
    auto painted_height = min(paintable->bitmap_size.height(), surface_height);
    if (painted_width <= 0 || painted_height <= 0) {
        layer.contents = nil;
        return;
    }
    auto painted_unit_width = static_cast<CGFloat>(painted_width) / surface_width;
    auto painted_unit_height = static_cast<CGFloat>(painted_height) / surface_height;

    // The surface can be larger than what was painted into it (a live resize pads it), so only the painted part is
    // shown: unless frames are scaled to fit, one surface pixel per device pixel, anchored at the visual top-left.
    // Inside Qt's flipped view the y-axis of this layer points down, which turns both the top-left gravity constant
    // and the unit rectangle upside down.
    bool y_axis_points_down = [layer contentsAreFlipped];
    auto top_left_gravity = y_axis_points_down ? kCAGravityBottomLeft : kCAGravityTopLeft;
    layer.contentsGravity = m_shown_view->scales_frames_to_fit() ? kCAGravityResizeAspect : top_left_gravity;
    layer.contentsRect = y_axis_points_down
        ? CGRectMake(0, 0, painted_unit_width, painted_unit_height)
        : CGRectMake(0, 1 - painted_unit_height, painted_unit_width, painted_unit_height);
    layer.contents = (id)iosurface_handle.core_foundation_pointer();

    // Committing along with the window's display cycle keeps the page in the same transaction as any chrome Qt paints
    // in this turn of the event loop, the way Qt's own backing store flushes do.
    have_window_display_with_its_next_commit(*m_covered_widget);
}

void PageHost::update_layer_frames()
{
    auto* native_parent = m_covered_widget ? m_covered_widget->nativeParentWidget() : nullptr;
    if (!m_page_layer || !native_parent)
        return;
    auto position = m_covered_widget->mapTo(native_parent, QPoint { 0, 0 });
    as_layer(m_page_layer).frame = CGRectMake(position.x(), position.y(), m_covered_widget->width(), m_covered_widget->height());
    if (m_remote_layer_host)
        as_layer(m_remote_layer_host).frame = as_layer(m_page_layer).bounds;
    if (m_page_dim_layer)
        as_layer(m_page_dim_layer).frame = as_layer(m_page_layer).frame;
}

// The dim is a layer of its own right above the page, under the native views of the dialog and the other floating
// surfaces.
void PageHost::update_page_dim()
{
    auto dim = m_shown_view ? m_shown_view->page_dim() : 0;
    if (!m_page_dim_layer && dim <= 0)
        return;
    if (!ensure_page_layer_attached_to_native_view())
        return;

    auto* page_layer = as_layer(m_page_layer);
    if (!m_page_dim_layer) {
        auto* layer = [[CALayer alloc] init];
        layer.actions = @ {
            @"bounds" : NSNull.null,
            @"position" : NSNull.null,
            @"opacity" : NSNull.null,
            @"hidden" : NSNull.null,
        };
        auto* black = CGColorCreateSRGB(0, 0, 0, 0.22);
        layer.backgroundColor = black;
        CGColorRelease(black);
        m_page_dim_layer = layer;
    }
    auto* layer = as_layer(m_page_dim_layer);
    if (layer.superlayer != page_layer.superlayer || [page_layer.superlayer.sublayers indexOfObject:layer] != [page_layer.superlayer.sublayers indexOfObject:page_layer] + 1) {
        [layer removeFromSuperlayer];
        [page_layer.superlayer insertSublayer:layer above:page_layer];
    }
    layer.frame = page_layer.frame;
    layer.opacity = dim;
    layer.hidden = page_layer.hidden || dim <= 0;
    have_window_display_with_its_next_commit(*m_covered_widget);
}

void PageHost::update_page_layer_background_color()
{
    if (!m_page_layer || !m_covered_widget)
        return;
    auto* layer = as_layer(m_page_layer);
    // Before the first frame of the view it shows, the host shows the chrome's color.
    bool shows_frame = m_shown_view && (layer.contents != nil || (m_remote_layer_host && m_shown_view->current_paintable().has_value()));
    auto color = ChromeStyle::chrome_background(m_covered_widget->window()->palette());
    if (shows_frame) {
        auto page_color = m_shown_view->page_background_color();
        color = QColor(page_color.red(), page_color.green(), page_color.blue());
    }
    auto* background_color = CGColorCreateSRGB(color.redF(), color.greenF(), color.blueF(), 1.0);
    layer.backgroundColor = background_color;
    CGColorRelease(background_color);
}

void PageHost::detach_page_layer_from_native_view()
{
    if (m_page_layer)
        [as_layer(m_page_layer) removeFromSuperlayer];
    if (m_shown_view)
        m_shown_view->update_whether_qt_paints_view();
}

bool PageHost::page_layer_covers_widget() const
{
    auto* layer = as_layer(m_page_layer);
    return layer.superlayer != nil && !layer.hidden;
}

void PageHost::destroy_layers()
{
    if (!m_page_layer)
        return;
    auto* layer = as_layer(m_page_layer);
    layer.contents = nil;
    [layer removeFromSuperlayer];
    [layer release];
    m_page_layer = nullptr;
    if (m_remote_layer_host) {
        [as_layer(m_remote_layer_host) release];
        m_remote_layer_host = nullptr;
    }

    if (m_swipe_indicator_layer) {
        [as_layer(m_swipe_indicator_layer) removeFromSuperlayer];
        [as_layer(m_swipe_indicator_layer) release];
        m_swipe_indicator_layer = nullptr;
        m_swipe_indicator_state = SwipeIndicatorState::Hidden;
    }

    if (m_page_dim_layer) {
        [as_layer(m_page_dim_layer) removeFromSuperlayer];
        [as_layer(m_page_dim_layer) release];
        m_page_dim_layer = nullptr;
    }
}

}
