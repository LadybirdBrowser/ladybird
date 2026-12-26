/*
 * Copyright (c) 2024-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Function.h>
#include <AK/QuickSort.h>
#include <AK/ScopeGuard.h>
#include <AK/StdLibExtras.h>
#include <AK/kmalloc.h>
#include <LibCompositing/Scrolling/SmoothScrollAnimation.h>
#include <LibCore/EventLoop.h>
#include <LibWebView/HistoryStore.h>
#include <UI/Qt/AllTabsPopover.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeLayout.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ExtensionSidePanel.h>
#if defined(USE_DIRECTX)
#    include <UI/Qt/FloatingSurfaceLayer.h>
#endif
#include <UI/Qt/Icon.h>
#include <UI/Qt/LadybirdButton.h>
#include <UI/Qt/SessionStore.h>
#if defined(AK_OS_MACOS)
#    include <UI/Qt/MacWindow.h>
#endif
#include <UI/Qt/HiddenPageSizing.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/Motion.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/TabBar.h>
#include <UI/Qt/Theme.h>
#if defined(LADYBIRD_HAS_WAYLAND_CLIENT)
#    include <UI/Qt/WaylandWindow.h>
#endif
#include <UI/Qt/WheelInput.h>
#include <UI/Qt/WindowControlButton.h>
#include <UI/Qt/WindowControlsReveal.h>

#include <QAbstractAnimation>
#include <QApplication>
#include <QContextMenuEvent>
#include <QCursor>
#include <QDataStream>
#include <QDrag>
#include <QDragEnterEvent>
#include <QDragLeaveEvent>
#include <QDragMoveEvent>
#include <QDropEvent>
#include <QEasingCurve>
#include <QEvent>
#include <QFontMetrics>
#include <QGraphicsDropShadowEffect>
#include <QGraphicsOpacityEffect>
#include <QGraphicsPixmapItem>
#include <QGraphicsScene>
#include <QHBoxLayout>
#include <QKeyEvent>
#include <QLabel>
#include <QLayoutItem>
#include <QLinearGradient>
#include <QMenu>
#include <QMimeData>
#include <QMouseEvent>
#include <QPaintEvent>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QStaticText>
#include <QStyle>
#include <QStyleOptionButton>
#include <QStyleOptionToolButton>
#include <QStylePainter>
#include <QTimer>
#include <QToolButton>
#include <QVBoxLayout>
#include <QVariant>
#include <QVariantAnimation>
#include <QWheelEvent>
#include <QWindow>
#include <QtMath>

namespace Ladybird {

static constexpr auto LADYBIRD_TAB_MIME_TYPE = "application/x-ladybird-tab";
static constexpr int HORIZONTAL_TAB_STRIP_HEIGHT = 35;
// Horizontal tabs reach the bottom of the strip, where the selected tab joins the toolbar below it. What belongs to the
// tabs, such as their contents and the new tab button, is centered on the middle of the selected tab, 20 px down the
// strip. What belongs to the window, such as the window controls and the Ladybird button, is centered on the traffic
// lights' line, 18 px down the strip.
static constexpr int HORIZONTAL_TAB_HEIGHT = HORIZONTAL_TAB_STRIP_HEIGHT;
static constexpr int HORIZONTAL_TAB_TOP_INSET = 1;
// NB: This is where the 12 px traffic lights are centered, at their inset from the window's top.
static constexpr int HORIZONTAL_WINDOW_ITEM_CENTER = 18;
// The window controls sit at the bottom of the strip, centered on the window items' line.
static constexpr int HORIZONTAL_WINDOW_CONTROL_HEIGHT = 2 * (HORIZONTAL_TAB_STRIP_HEIGHT - HORIZONTAL_WINDOW_ITEM_CENTER);
// The first item on the strip is as far from the window's edge as the traffic lights are from its corner on macOS.
static constexpr int HORIZONTAL_TAB_STRIP_LEADING_MARGIN = use_native_macos_window_controls() ? NATIVE_MACOS_WINDOW_CONTROLS_INSET : 13;
// The window controls run to the window's edge.
static constexpr int HORIZONTAL_TAB_STRIP_TRAILING_MARGIN = use_native_macos_window_controls() ? 8 : 0;
static constexpr int HORIZONTAL_TAB_FAVICON_ONLY_WIDTH = 20;
static constexpr int HORIZONTAL_TAB_PADDED_MIN_WIDTH = 32;
// One notch of the mouse wheel scrolls the horizontal strip this far.
static constexpr int HORIZONTAL_TAB_STRIP_WHEEL_SCROLL_STEP = 112;
// After the pointer leaves the tab bar, the tabs keep their locked widths for this long.
static constexpr int TAB_WIDTH_UNLOCK_DELAY_MS = 300;
static constexpr qreal ATTENTION_DOT_RADIUS = 3.5;
// A tab that hasn't loaded, such as one discarded to save memory, loads its page once it's selected.
static constexpr qreal UNLOADED_TAB_FAVICON_OPACITY = 0.5;
// While the strip scrolls, its ends fade into the strip over this width.
static constexpr int HORIZONTAL_TAB_STRIP_FADE_WIDTH = 28;
// Below this content width, a horizontal tab shows its favicon alone.
static constexpr int HORIZONTAL_TAB_MIN_CONTENT_WIDTH_FOR_TITLE = 48;
static constexpr int HORIZONTAL_TAB_MAX_WIDTH = 232;
static constexpr int HORIZONTAL_TAB_MIN_WIDTH_SMALL = HORIZONTAL_TAB_FAVICON_ONLY_WIDTH;
static constexpr int HORIZONTAL_TAB_MIN_WIDTH_MEDIUM = 112;
static constexpr int HORIZONTAL_TAB_MIN_WIDTH_LARGE = HORIZONTAL_TAB_MAX_WIDTH;
// A pinned tab's tile shows only its favicon. In the sidebar, the tiles sit in a grid of this many columns.
static constexpr int PINNED_TAB_COLUMNS = 4;
static constexpr int HORIZONTAL_PINNED_TAB_WIDTH = 44;
// The line between the sidebar's pinned tiles and its other tabs, with the room around it.
static constexpr int PINNED_TABS_SEPARATOR_HEIGHT = 16;
// Rows in the sidebar are 30 px, a point apart.
static constexpr int VERTICAL_TAB_HEIGHT = 31;
static constexpr qreal VERTICAL_TAB_RADIUS = 6;
static constexpr qreal COLLAPSED_VERTICAL_TAB_RADIUS = 7;
static constexpr int VERTICAL_TABS_COLLAPSED_WIDTH = browser_chrome_layout_policy().collapsed_sidebar_width;
static constexpr int VERTICAL_TABS_DEFAULT_EXPANDED_WIDTH = browser_chrome_layout_policy().expanded_sidebar_width;
static constexpr int VERTICAL_TABS_MIN_EXPANDED_WIDTH = 190;
static constexpr int VERTICAL_TABS_MAX_EXPANDED_WIDTH = 400;
static constexpr int VERTICAL_TABS_RESIZE_HIT_AREA_WIDTH = 5;
static constexpr int VERTICAL_TABS_COLLAPSED_SIDE_MARGIN = 6;
static constexpr int VERTICAL_TABS_EXPANDED_SIDE_MARGIN = 3;
// A collapsed sidebar's tab is a card as far from the sidebar's edge as an open sidebar's tab, and its favicon sits where
// the open sidebar's tab has it, so the tabs only grow as the sidebar opens.
static constexpr int COLLAPSED_VERTICAL_TAB_CARD_INSET = 2;
// In the collapsed sidebar, the line below the pinned tabs is as long as the toolbar's separator beside it. In the open
// sidebar, it is inset as far from the tabs' cards.
static constexpr int COLLAPSED_VERTICAL_TAB_CARD_WIDTH = VERTICAL_TABS_COLLAPSED_WIDTH - (2 * VERTICAL_TABS_COLLAPSED_SIDE_MARGIN) - (2 * COLLAPSED_VERTICAL_TAB_CARD_INSET);
static constexpr int PINNED_TABS_SEPARATOR_INSET = (COLLAPSED_VERTICAL_TAB_CARD_WIDTH - ChromeStyle::SEPARATOR_LENGTH) / 2;
static constexpr int VERTICAL_TAB_CONTENT_LEADING_INSET = 10;
static constexpr int VERTICAL_TABS_TOP_MARGIN = 8;
static constexpr int VERTICAL_TABS_TOGGLE_BUTTON_SIZE = 32;
// Beside the collapsed sidebar, the toggle sits in the toolbar and is as large as the toolbar's buttons.
static constexpr QSize COLLAPSED_VERTICAL_TABS_TOGGLE_BUTTON_SIZE { 32, 28 };
// The collapsed sidebar's corner below the toolbar, beside the page, is as round as the page's own corners.
static constexpr int TAB_CARD_SHAPE_HORIZONTAL_INSET = 5;
// A vertical tab's card fills its row, but for the point between it and the next.
static constexpr int TAB_CARD_SHAPE_TOP_INSET = 0;
static constexpr int TAB_CARD_SHAPE_BOTTOM_INSET = 1;
// The sidebar's tab bar leaves this much room above its first tab and below its last.
static constexpr int VERTICAL_TAB_BAR_END_ROOM = 2;
// Between the cards on either side of it, the line has as much room above it as below it.
static constexpr int PINNED_TABS_SEPARATOR_ROOM = TAB_CARD_SHAPE_BOTTOM_INSET + PINNED_TABS_SEPARATOR_HEIGHT + TAB_CARD_SHAPE_TOP_INSET;
static_assert(PINNED_TABS_SEPARATOR_ROOM % 2 == 1);
// The rows of pinned tiles are as far apart as their columns.
static constexpr int PINNED_TILE_ROW_PITCH = VERTICAL_TAB_HEIGHT - TAB_CARD_SHAPE_BOTTOM_INSET + (2 * TAB_CARD_SHAPE_HORIZONTAL_INSET);
// With everything in the sidebar, the toolbar's rows and footer keep this far from the sidebar's edges, like its tabs.
static constexpr int SIDEBAR_CONTENT_INSET = 8;
// The gap between the address field's row and the sidebar's tabs below it.
static constexpr int SIDEBAR_TOOLBAR_TABS_GAP = 4;
// With everything in the sidebar, the toolbar's contents fade out of its row at the start of the sidebar's opening, and
// the sidebar's own fade in at its end. Closing the sidebar plays this backwards.
static constexpr int TOOLBAR_ROW_FADE_DURATION = 80;
static constexpr int SIDEBAR_CONTENTS_FADE_DURATION = 120;
// A horizontal tab's card holds its contents. It is inset from the tab on every side.
static constexpr qreal HORIZONTAL_TAB_CARD_SHAPE_HORIZONTAL_INSET = 3;
// NB: The card is as low in the tab as the selected tab's body is, so the contents of both share the strip's line.
static constexpr int HORIZONTAL_TAB_CARD_SHAPE_TOP_INSET = 5;
static constexpr int HORIZONTAL_TAB_CARD_SHAPE_BOTTOM_INSET = 1;
// The selected tab fills its whole tab, with rounded top corners, and joins the toolbar with an inverted curve at the
// foot of each side.
static constexpr qreal HORIZONTAL_SELECTED_TAB_RADIUS = 8;
// The selected tab's top sits this far below the top of the other tabs, 5 px down the strip, while its contents stay
// centered with theirs.
static constexpr int HORIZONTAL_SELECTED_TAB_TOP_INSET = 4;
static constexpr qreal HORIZONTAL_TAB_FOOT_RADIUS = 8;
// A dragged tab is drawn as a card with a shadow. Its image leaves room for the shadow.
static constexpr int TAB_DRAG_IMAGE_MARGIN = 48;
// A tab starts to be dragged once the mouse has moved this far with the button down.
static constexpr int TAB_DRAG_START_DISTANCE = 4;
// How far off the tab strip a dragged tab can be pulled, or dropped, and still stay in it.
static constexpr int TAB_DETACH_DISTANCE = 40;
// A closing tab fades out over this much of the time the other tabs take to close the gap it leaves.
static constexpr qreal CLOSING_TAB_FADE_PORTION = 0.4;
// The first and last tabs are this much wider, on the outer side, to make room for their feet at the ends of the tab bar.
static constexpr int HORIZONTAL_TAB_END_ROOM = 8;
static_assert(HORIZONTAL_TAB_END_ROOM >= HORIZONTAL_TAB_FOOT_RADIUS);
// Each end of a tab's content is about as far from the tab's side as it is from the tab's top: the favicon 7 px in from
// the left, and the close button's glyph 11 px in from the right.
static constexpr int HORIZONTAL_TAB_CONTENT_LEFT_PADDING = 4;
static constexpr int HORIZONTAL_TAB_CONTENT_RIGHT_PADDING = 2;
static constexpr int HORIZONTAL_TAB_CONTENT_GAP = 8;
// The buttons after the tabs each take a slot of this size. The new tab button is a little smaller, in the middle of its
// slot, and draws its icon smaller.
static constexpr int HORIZONTAL_NEW_TAB_BUTTON_SIZE = 28;
static constexpr int HORIZONTAL_NEW_TAB_BUTTON_FILL_SIZE = 26;
// NB: The new tab button takes clicks from around its fill as well.
static constexpr int HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE = 32;
static constexpr int HORIZONTAL_NEW_TAB_BUTTON_ICON_SIZE = 14;
static constexpr qreal HORIZONTAL_NEW_TAB_BUTTON_RADIUS = 6;
// The strip always keeps this much free after the new tab button, before the window controls or the window's edge, so
// there is somewhere to grab the window by however many tabs are open.
static constexpr int HORIZONTAL_TAB_STRIP_DRAG_SPACE = 44;
// The new tab button's slot starts this far after the last tab, not counting the last tab's room for its foot, which
// puts its fill 8 px after the tab, just clear of a selected tab's foot.
static constexpr int HORIZONTAL_NEW_TAB_BUTTON_GAP = 7;
// The all-tabs button follows the Ladybird button, a little apart from it, and is as tall as the Ladybird button's
// tile.
static constexpr int ALL_TABS_BUTTON_LEADING_GAP = 6;
static constexpr QSize ALL_TABS_BUTTON_SIZE { 28, 26 };
// The all-tabs button keeps 24 px clear to the first tab's straight side after it. That tab's foot reaches into the
// gap.
static constexpr int LADYBIRD_BUTTONS_TRAILING_GAP = 24;
// The open sidebar's toggle sits at the edge of its top row toward the page, a little further from the page than the
// tabs below it. At the sidebar's narrowest, it keeps this much clear of the all-tabs button.
// NB: The gap matches the toolbar's spacing, so the buttons keep their distance as they move between the sidebar's
//     header and the toolbar.
static constexpr int SIDEBAR_TOGGLE_MINIMUM_GAP = 2;
static constexpr int SIDEBAR_TOGGLE_PAGE_SIDE_MARGIN = 5;
static constexpr qreal HORIZONTAL_TAB_SEPARATOR_WIDTH = 1;
static constexpr qreal HORIZONTAL_TAB_SEPARATOR_HEIGHT = 16;
static constexpr int TAB_CONTENT_HORIZONTAL_INSET = 8;
static constexpr int VERTICAL_TABS_HOVER_COLLAPSE_POLL_INTERVAL_MS = 250;
// A tab's close button is a smaller square than its speaker button, and both draw their icons at the same size. The
// close button takes clicks from the whole height of its tab, in a slot a little wider than its square.
static constexpr int TAB_CLOSE_BUTTON_SIZE = 18;
static constexpr QSize TAB_CLOSE_BUTTON_HIT_SIZE { 20, 28 };
static constexpr int TAB_AUDIO_BUTTON_SIZE = 20;
static constexpr int TAB_BUTTON_ICON_SIZE = 14;
static constexpr qreal TAB_BUTTON_RADIUS = 4;
// A tab's favicon or title ends this far before its speaker, microphone, camera, or close button.
static constexpr int TAB_CONTENT_BUTTON_GAP = 6;
// A horizontal tab's speaker, or its microphone or camera without one, ends this far before the close button's slot.
static constexpr int HORIZONTAL_TAB_CLOSE_BUTTON_GAP = 2;
// The camera's glyph runs almost to the sides of its box, where the microphone's and the speaker's leave room, so the
// camera stands apart from them, as far as the microphone's glyph is from the speaker's.
static constexpr int CAMERA_INDICATOR_GAP_BEFORE_MICROPHONE = 4;
static constexpr int CAMERA_INDICATOR_GAP_BEFORE_SPEAKER = 2;
static constexpr int DROP_PREVIEW_DURATION_MS = 150;
static constexpr int TAB_TITLE_FADE_WIDTH = 24;
// In the sidebar's rows, the speaker is a larger button with a larger icon, so that it matches the close button's weight.
static constexpr int SIDEBAR_ROW_AUDIO_BUTTON_SIZE = 22;
static constexpr int SIDEBAR_ROW_AUDIO_ICON_SIZE = 16;
static constexpr int SIDEBAR_ROW_BUTTON_GAP = 4;
// The close button of a tab that is neither selected nor hovered is dimmed, so that a row of them steps back.
static constexpr qreal QUIET_TAB_CLOSE_BUTTON_OPACITY_LIGHT = 0.75;
static constexpr qreal QUIET_TAB_CLOSE_BUTTON_OPACITY_DARK = 0.55;
// In the collapsed sidebar, the close button, the speaker, the microphone, and the camera are round badges on the
// favicon's corners, reaching a little past them.
static constexpr int RAIL_BADGE_SIZE = 18;
static constexpr int RAIL_BADGE_CLOSE_ICON_SIZE = 12;
static constexpr int RAIL_BADGE_AUDIO_ICON_SIZE = 13;
static constexpr QPoint RAIL_BADGE_CORNER_OUTSET { 2, 1 };
// While a tab loads, its favicon shrinks to this size inside the loading ring.
static constexpr int LOADING_FAVICON_SIZE = 10;
static constexpr auto VERTICAL_TABS_EXPANDED_PROPERTY = "verticalTabsExpanded";
static constexpr auto VERTICAL_TABS_BUTTON_PROPERTY = "verticalTabsButton";
static constexpr auto VERTICAL_TABS_POSITION_PROPERTY = "verticalTabsPosition";
static constexpr auto VERTICAL_TABS_RESIZE_HANDLE_HOVERED_PROPERTY = "hovered";
static constexpr auto VERTICAL_TABS_RESIZE_HANDLE_ACTIVE_PROPERTY = "active";

static void set_dynamic_property_if_needed(QWidget& widget, char const* property, QVariant const& value)
{
    if (widget.property(property) == value)
        return;

    widget.setProperty(property, value);
    widget.style()->unpolish(&widget);
    widget.style()->polish(&widget);
    widget.update();
}

static QPointer<TabWidget> s_active_tab_drag_source;
static QPointer<Tab> s_active_tab_dragged_tab;
static QPointer<TabWidget> s_pending_tab_drop_target;
static int s_pending_tab_drop_index { -1 };
// A tab dragged in a window of its own stays in that window's strip, rather than leaving a gap there.
static bool s_dragged_tab_has_own_window { false };

static bool compositor_moves_dragged_windows()
{
#if defined(LADYBIRD_HAS_WAYLAND_CLIENT)
    return wayland_compositor_moves_dragged_windows();
#else
    return false;
#endif
}

static void show_window_context_menu(QWidget& widget, QPoint global_position)
{
    if (auto* top_level_window = as_if<BrowserWindow>(widget.window()))
        top_level_window->show_window_context_menu(global_position);
}

static bool window_has_chrome_in_titlebar(QWidget& widget)
{
    auto* top_level_window = qobject_cast<BrowserWindow*>(widget.window());
    return !top_level_window || top_level_window->has_chrome_in_titlebar();
}

static bool target_can_accept_tab_drop(QWidget& target, QDropEvent& event)
{
    if (!s_active_tab_drag_source)
        return false;
    if (!event.mimeData()->hasFormat(LADYBIRD_TAB_MIME_TYPE))
        return false;

    auto* source_window = qobject_cast<BrowserWindow*>(s_active_tab_drag_source->window());
    auto* target_window = qobject_cast<BrowserWindow*>(target.window());
    if (!source_window || !target_window)
        return false;

    return source_window->is_private() == target_window->is_private();
}

static void clear_layout(QLayout& layout)
{
    while (auto* item = layout.takeAt(0))
        delete item;
}

static constexpr int vertical_tabs_side_margin(bool expanded)
{
    return expanded ? VERTICAL_TABS_EXPANDED_SIDE_MARGIN : VERTICAL_TABS_COLLAPSED_SIDE_MARGIN;
}

static constexpr int vertical_tabs_horizontal_margin_width(TabLayout tab_layout)
{
    return vertical_tabs_side_margin(tab_layout != TabLayout::VerticalCollapsed) * 2;
}

static constexpr int vertical_tab_width(int available_width, TabLayout tab_layout)
{
    if (available_width > 0)
        return available_width;
    auto width = tab_layout == TabLayout::VerticalCollapsed ? VERTICAL_TABS_COLLAPSED_WIDTH : VERTICAL_TABS_DEFAULT_EXPANDED_WIDTH;
    return width - vertical_tabs_horizontal_margin_width(tab_layout);
}

static int saved_vertical_tabs_expanded_width()
{
    return Application::settings().tab_settings().vertical_tabs_expanded_width.value_or(VERTICAL_TABS_DEFAULT_EXPANDED_WIDTH);
}

static char const* vertical_tabs_position_property_value(WebView::VerticalTabsPosition position)
{
    switch (position) {
    case WebView::VerticalTabsPosition::Left:
        return "left";
    case WebView::VerticalTabsPosition::Right:
        return "right";
    }
    VERIFY_NOT_REACHED();
}

static QRectF tab_card_shape_rect(QRectF const& rect)
{
    return rect.adjusted(TAB_CARD_SHAPE_HORIZONTAL_INSET, TAB_CARD_SHAPE_TOP_INSET, -TAB_CARD_SHAPE_HORIZONTAL_INSET, -TAB_CARD_SHAPE_BOTTOM_INSET);
}

static HorizontalTabEndRoom settled_horizontal_tab_end_room(int index, int count)
{
    return { index == 0 ? static_cast<qreal>(HORIZONTAL_TAB_END_ROOM) : 0, index == count - 1 ? static_cast<qreal>(HORIZONTAL_TAB_END_ROOM) : 0 };
}

static int qt_horizontal_scroll_offset(QTabBar const& tab_bar)
{
    // NB: QTabBar scrolls the strip to reveal the selected tab even with its scroll buttons disabled. Its tab
    //     rectangles include that shift. We use the first tab's position to recover the unscrolled layout so we can
    //     apply our own scroll offset.
    return max(0, -tab_bar.tabRect(0).left());
}

static QRect horizontal_tab_rect_in_strip(QTabBar const& tab_bar, int index)
{
    return tab_bar.tabRect(index).translated(qt_horizontal_scroll_offset(tab_bar), 0);
}

static int horizontal_tab_at_strip_position(QTabBar const& tab_bar, QPoint position_in_strip)
{
    return tab_bar.tabAt(position_in_strip - QPoint(qt_horizontal_scroll_offset(tab_bar), 0));
}

// How much of its padding a horizontal tab keeps, from all of it at the padded width down to none at the minimum width.
static qreal horizontal_tab_padding_scale(QRectF const& rect, HorizontalTabEndRoom end_room)
{
    auto width = rect.width() - end_room.left - end_room.right;
    return clamp((width - HORIZONTAL_TAB_FAVICON_ONLY_WIDTH) / static_cast<qreal>(HORIZONTAL_TAB_PADDED_MIN_WIDTH - HORIZONTAL_TAB_FAVICON_ONLY_WIDTH), 0.0, 1.0);
}

static QRectF horizontal_tab_card_shape_rect(QRectF const& rect, HorizontalTabEndRoom end_room = {})
{
    auto inset = HORIZONTAL_TAB_CARD_SHAPE_HORIZONTAL_INSET * horizontal_tab_padding_scale(rect, end_room);
    auto left_inset = inset + end_room.left;
    auto right_inset = inset + end_room.right;
    return rect.adjusted(left_inset, HORIZONTAL_TAB_CARD_SHAPE_TOP_INSET, -right_inset, -HORIZONTAL_TAB_CARD_SHAPE_BOTTOM_INSET);
}

// The selected horizontal tab's outline, from the bottom of its left foot, over the top of its body, to the bottom of its
// right foot. Filling it closes it along the bottom edge, where the tab meets the toolbar.
static QPainterPath horizontal_selected_tab_path(QRectF const& body)
{
    auto top_radius = HORIZONTAL_SELECTED_TAB_RADIUS;
    auto flare = HORIZONTAL_TAB_FOOT_RADIUS;
    auto left = body.left();
    auto right = body.right();

    QPainterPath path;
    path.moveTo(left - flare, body.bottom());
    path.arcTo(QRectF(left - (2 * flare), body.bottom() - (2 * flare), 2 * flare, 2 * flare), 270, 90);
    path.lineTo(left, body.top() + top_radius);
    path.arcTo(QRectF(left, body.top(), 2 * top_radius, 2 * top_radius), 180, -90);
    path.lineTo(right - top_radius, body.top());
    path.arcTo(QRectF(right - (2 * top_radius), body.top(), 2 * top_radius, 2 * top_radius), 90, -90);
    path.lineTo(right, body.bottom() - flare);
    path.arcTo(QRectF(right, body.bottom() - (2 * flare), 2 * flare, 2 * flare), 180, 90);
    return path;
}

static void paint_selected_horizontal_tab(QPainter& painter, QPalette const& palette, QRectF const& body, QPainterPath const& path, bool dragging)
{
    auto const& chrome = Theme::chrome(palette);
    if (Theme::has_increased_contrast()) {
        painter.fillPath(path, chrome.toolbar);
        painter.strokePath(path.translated(0, -0.5), QPen(chrome.divider, 1));
        return;
    }

    auto dark = Theme::is_dark(palette);
    if (!dragging) {
        // Approximate a 3 px blur with concentric strokes. Only the outside half shows beyond the opaque tab.
        auto shadow = dark ? QColor(0, 0, 0) : QColor(21, 23, 40);
        auto outline = path.translated(0, 1);
        constexpr Array<double, 4> weights { 0.25, 0.16, 0.07, 0.02 };
        for (size_t i = 0; i < weights.size(); ++i) {
            shadow.setAlphaF((dark ? 0.53 : 0.17) * weights[i]);
            painter.strokePath(outline, QPen(shadow, 2 * i + 1));
        }
    }
    painter.fillPath(path, ChromeStyle::horizontal_toolbar_top(palette));

    // The silver edge and the shading under it fade to nothing before the corners.
    auto edge = body.adjusted(HORIZONTAL_SELECTED_TAB_RADIUS, 0, -HORIZONTAL_SELECTED_TAB_RADIUS, 0);
    if (edge.isEmpty())
        return;
    QLinearGradient fade(edge.topLeft(), edge.topRight());
    auto paint_row = [&](int row, QColor color) {
        // The rows don't overlap, so applying the highlight opacity here avoids an intermediate layer.
        color.setAlphaF(color.alphaF() * 0.5);
        fade.setColorAt(0.5, color);
        color.setAlpha(0);
        fade.setColorAt(0, color);
        fade.setColorAt(1, color);
        painter.fillRect(QRectF(edge.left(), edge.top() + row, edge.width(), 1), fade);
    };
    paint_row(0, dark ? QColor(252, 253, 255, 133) : QColor(148, 155, 169, 128));
    for (int row = 1; row < 6; ++row) {
        auto shade = dark ? QColor(242, 244, 255) : QColor(226, 228, 234);
        shade.setAlphaF((dark ? 0.07 : 0.44) * (6 - row) / 5);
        paint_row(row, shade);
    }
}

// The hovered horizontal tab's outline: the selected tab's body, with its rounded top corners but without its feet.
static QPainterPath horizontal_hovered_tab_path(QRectF const& body)
{
    auto top_radius = HORIZONTAL_SELECTED_TAB_RADIUS;
    auto left = body.left();
    auto right = body.right();

    QPainterPath path;
    path.moveTo(left, body.bottom());
    path.lineTo(left, body.top() + top_radius);
    path.arcTo(QRectF(left, body.top(), 2 * top_radius, 2 * top_radius), 180, -90);
    path.lineTo(right - top_radius, body.top());
    path.arcTo(QRectF(right - (2 * top_radius), body.top(), 2 * top_radius, 2 * top_radius), 90, -90);
    path.lineTo(right, body.bottom());
    path.closeSubpath();
    return path;
}

// Whether a horizontal tab's favicon fits before its close button, where the button starts at the given place.
static bool horizontal_tab_has_room_for_favicon_before(qreal close_button_left, qreal content_left)
{
    return close_button_left - HORIZONTAL_TAB_CONTENT_GAP >= content_left + TAB_ICON_SIZE;
}

static constexpr int camera_indicator_gap(bool has_microphone, bool has_speaker)
{
    if (has_microphone)
        return CAMERA_INDICATOR_GAP_BEFORE_MICROPHONE;
    if (has_speaker)
        return CAMERA_INDICATOR_GAP_BEFORE_SPEAKER;
    return 0;
}

// The width of a tab's speaker, microphone, and camera side by side, at their size in a horizontal tab or a pinned tile.
static constexpr int tab_indicators_width(bool has_speaker, bool has_microphone, bool has_camera)
{
    auto width = (has_speaker ? TAB_AUDIO_BUTTON_SIZE : 0) + (has_microphone ? TAB_BUTTON_ICON_SIZE : 0);
    if (has_camera)
        width += camera_indicator_gap(has_microphone, has_speaker) + TAB_BUTTON_ICON_SIZE;
    return width;
}

// The narrowest a horizontal tab with a speaker, a microphone, or a camera gets, so that its favicon still fits beside
// them and the close button, and the tab can be told apart. At this width the tab keeps all of its padding and its close
// button's slot, and update_tab_button_geometry() puts the buttons at the end of its content: the close button, then the
// speaker, then the microphone, then the camera. Without a speaker, the microphone or the camera next to the close
// button sits in the middle of the speaker's slot.
// NB: paintEvent() ends the favicon's QRect TAB_CONTENT_BUTTON_GAP before the first button, and a QRect's right edge is
//     its last pixel, so one pixel less than that gap is empty.
static constexpr int horizontal_tab_min_width_with_media_indicators(bool has_speaker, bool has_microphone, bool has_camera)
{
    auto indicators_width = tab_indicators_width(has_speaker, has_microphone, has_camera);
    if (!has_speaker)
        indicators_width += (TAB_AUDIO_BUTTON_SIZE - TAB_BUTTON_ICON_SIZE) / 2;
    return static_cast<int>(2 * HORIZONTAL_TAB_CARD_SHAPE_HORIZONTAL_INSET) + HORIZONTAL_TAB_CONTENT_LEFT_PADDING
        + TAB_ICON_SIZE + (TAB_CONTENT_BUTTON_GAP - 1) + indicators_width + HORIZONTAL_TAB_CLOSE_BUTTON_GAP
        + TAB_CLOSE_BUTTON_HIT_SIZE.width() + HORIZONTAL_TAB_CONTENT_RIGHT_PADDING;
}
static_assert(horizontal_tab_min_width_with_media_indicators(true, false, false) == 75);
static_assert(horizontal_tab_min_width_with_media_indicators(false, true, false) == 72);
static_assert(horizontal_tab_min_width_with_media_indicators(false, false, true) == 72);
static_assert(horizontal_tab_min_width_with_media_indicators(true, true, false) == 89);
static_assert(horizontal_tab_min_width_with_media_indicators(true, false, true) == 91);
static_assert(horizontal_tab_min_width_with_media_indicators(false, true, true) == 90);
static_assert(horizontal_tab_min_width_with_media_indicators(true, true, true) == 107);
// NB: At each of those widths the tab is padded, and its close button has room beside its favicon, so it shows.
static_assert(horizontal_tab_min_width_with_media_indicators(false, true, false) >= HORIZONTAL_TAB_PADDED_MIN_WIDTH);
static_assert(horizontal_tab_min_width_with_media_indicators(false, true, false) - static_cast<int>(2 * HORIZONTAL_TAB_CARD_SHAPE_HORIZONTAL_INSET)
        - HORIZONTAL_TAB_CONTENT_LEFT_PADDING - HORIZONTAL_TAB_CONTENT_RIGHT_PADDING
    >= TAB_ICON_SIZE + HORIZONTAL_TAB_CONTENT_GAP + TAB_CLOSE_BUTTON_HIT_SIZE.width());

// The narrowest the selected horizontal tab gets, so that it shows its favicon beside its close button.
static constexpr int HORIZONTAL_SELECTED_TAB_MIN_WIDTH = static_cast<int>(2 * HORIZONTAL_TAB_CARD_SHAPE_HORIZONTAL_INSET)
    + HORIZONTAL_TAB_CONTENT_LEFT_PADDING + TAB_ICON_SIZE + HORIZONTAL_TAB_CONTENT_GAP + TAB_CLOSE_BUTTON_HIT_SIZE.width()
    + HORIZONTAL_TAB_CONTENT_RIGHT_PADDING;
static_assert(HORIZONTAL_SELECTED_TAB_MIN_WIDTH == 56);
static_assert(HORIZONTAL_SELECTED_TAB_MIN_WIDTH >= HORIZONTAL_TAB_PADDED_MIN_WIDTH);
static_assert(HORIZONTAL_SELECTED_TAB_MIN_WIDTH <= horizontal_tab_min_width_with_media_indicators(false, true, false));

// The indicators of a horizontal pinned tab take its favicon's place, and the tab grows to fit them all, with as much
// room around them as the microphone and the speaker have in its usual width.
static constexpr int horizontal_pinned_tab_width_with_indicators(int indicators_width)
{
    return HORIZONTAL_PINNED_TAB_WIDTH + max(0, indicators_width - tab_indicators_width(true, true, false));
}
static_assert(horizontal_pinned_tab_width_with_indicators(tab_indicators_width(true, false, true)) == 46);
static_assert(horizontal_pinned_tab_width_with_indicators(tab_indicators_width(true, true, true)) == 62);

// The selected tab, once it is too narrow for its favicon beside its close button, shows the close button in its
// favicon's place, so that it can still be closed with a click. A tab playing audio or using the microphone or the
// camera shows that there instead.
static bool horizontal_tab_close_button_replaces_favicon(QRectF const& content_rect, QWidget const& close_button, bool is_selected, bool has_media_indicator)
{
    if (!is_selected || has_media_indicator)
        return false;
    auto has_room_for_both = horizontal_tab_has_room_for_favicon_before(content_rect.right() - close_button.width(), content_rect.left());
    // NB: A tab's padding shrinks as fast as the tab does, so the width of its content can stay at the close button's
    //     width as the tab grows. It is rounded, so that the button doesn't blink out on a frame where it is a little
    //     less.
    return !has_room_for_both && qRound(content_rect.width()) >= close_button.width();
}

// Where the close button that stands in for the favicon starts. It slides from the middle of the tab's content to its
// end as the tab grows, and reaches the end as the favicon fits beside it.
static int horizontal_tab_close_button_x_in_favicon_place(QRectF const& content_rect, QWidget const& close_button)
{
    auto slack = content_rect.width() - close_button.width();
    auto slide = 0.5 + (0.5 * clamp(slack / (TAB_ICON_SIZE + HORIZONTAL_TAB_CONTENT_GAP), 0.0, 1.0));
    return qRound(content_rect.left() + (slack * slide));
}

// The selected horizontal tab's body: the whole width of the tab, from just below its top down to the toolbar.
static QRectF horizontal_selected_tab_body_rect(QRectF const& tab_rect, HorizontalTabEndRoom end_room)
{
    return { tab_rect.left() + end_room.left, tab_rect.top() + HORIZONTAL_SELECTED_TAB_TOP_INSET, tab_rect.width() - end_room.left - end_room.right, tab_rect.height() - HORIZONTAL_SELECTED_TAB_TOP_INSET };
}

static QRect tab_card_shape_rect(QRect const& rect)
{
    return rect.adjusted(TAB_CARD_SHAPE_HORIZONTAL_INSET, TAB_CARD_SHAPE_TOP_INSET, -TAB_CARD_SHAPE_HORIZONTAL_INSET, -TAB_CARD_SHAPE_BOTTOM_INSET);
}

static QColor tab_hover_surface(QColor color, qreal hover_progress)
{
    color.setAlphaF(color.alphaF() * static_cast<float>(hover_progress));
    return color;
}

static QColor horizontal_tab_hover_surface(QPalette const& palette, qreal hover_progress)
{
    return tab_hover_surface(Theme::chrome(palette).strip_hover, hover_progress);
}

// NB: The sidebar is lighter than the tab strip, so tabs on it take the same hover fill as the toolbar's buttons.
static QColor vertical_tab_hover_surface(QPalette const& palette, qreal hover_progress)
{
    return tab_hover_surface(Theme::chrome(palette).hover, hover_progress);
}

static QColor horizontal_tab_separator(QPalette const& palette)
{
    return Theme::chrome(palette).separator;
}

// In the sidebar, the selected tab is raised: a card in the toolbar's color, with a fine outline and a soft shadow.
static void paint_selected_vertical_tab(QPainter& painter, QPalette const& palette, QRectF const& shape_rect, qreal radius)
{
    // NB: On a dark sidebar a card of the toolbar's color barely stands out, so there the selected tab is lit instead.
    //     The fill is enough there, and a ring would stack up with the other outlines in the sidebar. With increased
    //     contrast, it is outlined like the active tab.
    if (Theme::is_dark(palette)) {
        painter.setPen(Qt::NoPen);
        painter.setBrush(QColor(255, 255, 255, 38));
        painter.drawRoundedRect(shape_rect, radius, radius);
        if (auto edge = Theme::chrome(palette).active_tab_edge; edge.alpha() > 0) {
            painter.setPen(QPen(edge, 1));
            painter.setBrush(Qt::NoBrush);
            painter.drawRoundedRect(shape_rect.adjusted(0.5, 0.5, -0.5, -0.5), radius - 0.5, radius - 0.5);
        }
        return;
    }

    auto shadow = QColor(0, 0, 0, 20);
    auto outline = QColor(0, 0, 0, 15);

    painter.setPen(Qt::NoPen);
    // NB: The shadow falls 1 px down and blurs 2 px, drawn as two layers.
    auto shadow_rect = shape_rect.translated(0, 1);
    painter.setBrush(QColor(shadow.red(), shadow.green(), shadow.blue(), shadow.alpha() / 2));
    painter.drawRoundedRect(shadow_rect.adjusted(-1, -1, 1, 1), radius + 1, radius + 1);
    painter.drawRoundedRect(shadow_rect, radius, radius);
    painter.setBrush(outline);
    painter.drawRoundedRect(shape_rect.adjusted(-1, -1, 1, 1), radius + 1, radius + 1);
    painter.setBrush(Theme::chrome(palette).toolbar);
    painter.drawRoundedRect(shape_rect, radius, radius);
}

static QRectF collapsed_vertical_tab_shape_rect(QRectF const& rect)
{
    return rect.adjusted(COLLAPSED_VERTICAL_TAB_CARD_INSET, TAB_CARD_SHAPE_TOP_INSET, -COLLAPSED_VERTICAL_TAB_CARD_INSET, -TAB_CARD_SHAPE_BOTTOM_INSET);
}

static QRect collapsed_vertical_tab_shape_rect(QRect const& rect)
{
    return rect.adjusted(COLLAPSED_VERTICAL_TAB_CARD_INSET, TAB_CARD_SHAPE_TOP_INSET, -COLLAPSED_VERTICAL_TAB_CARD_INSET, -TAB_CARD_SHAPE_BOTTOM_INSET);
}

class NewTabButton final : public QToolButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit NewTabButton(TabBar& tab_bar, QWidget* parent)
        : QToolButton(parent)
        , m_tab_bar(tab_bar)
    {
    }

private:
    virtual void enterEvent(QEnterEvent* event) override
    {
        QToolButton::enterEvent(event);
        update();
    }

    virtual void leaveEvent(QEvent* event) override
    {
        QToolButton::leaveEvent(event);
        update();
    }

    // NB: On the strip, the new tab button's fill is smaller than the button, which takes clicks from around it too.
    QRectF horizontal_button_fill_rect() const
    {
        if (objectName() != "LadybirdNewTabButton")
            return QRectF(rect());
        // Center the fill in the bottom square of the hit area.
        auto nominal_rect = QRectF(
            (width() - HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE) / 2.0,
            height() - HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE,
            HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE,
            HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE);
        auto fill_inset = (HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE - HORIZONTAL_NEW_TAB_BUTTON_FILL_SIZE) / 2.0;
        return nominal_rect.adjusted(fill_inset, fill_inset, -fill_inset, -fill_inset);
    }

    virtual void paintEvent(QPaintEvent* event) override
    {
        if (!property(VERTICAL_TABS_BUTTON_PROPERTY).toBool()) {
            QToolButton::paintEvent(event);
            return;
        }

        auto expanded = property(VERTICAL_TABS_EXPANDED_PROPERTY).toBool();

        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing, true);

        auto is_horizontal_new_tab_button = m_tab_bar.tab_layout() == TabLayout::Horizontal;
        auto shape_rect = expanded
            ? tab_card_shape_rect(QRectF(rect()))
            : (is_horizontal_new_tab_button
                      ? horizontal_button_fill_rect()
                      : collapsed_vertical_tab_shape_rect(QRectF(rect())));
        // NB: The horizontal new tab button is a rounded square like the toolbar's buttons, while the sidebar's is rounded
        //     like the tabs above it.
        auto radius = is_horizontal_new_tab_button ? HORIZONTAL_NEW_TAB_BUTTON_RADIUS : (expanded ? VERTICAL_TAB_RADIUS : COLLAPSED_VERTICAL_TAB_RADIUS);
        QPainterPath tab_path;
        tab_path.addRoundedRect(shape_rect, radius, radius);
        // NB: Hovered and pressed, the button looks like the toolbar's buttons, though in the shape of a tab.
        auto hovered = underMouse() && rect().contains(mapFromGlobal(QCursor::pos()));
        if (auto colors = ChromeStyle::control_frame_colors(*this); colors.has_value()) {
            // NB: Hovered but not pressed, it lights up like the tabs beside it.
            if (hovered && !isDown())
                colors->background = is_horizontal_new_tab_button ? horizontal_tab_hover_surface(Theme::chrome_palette(*this), 1.0) : vertical_tab_hover_surface(Theme::chrome_palette(*this), 1.0);
            painter.setBrush(colors->background);
            painter.setPen(colors->border.alpha() > 0 ? QPen(colors->border, 1) : QPen(Qt::NoPen));
            painter.drawPath(tab_path);
        }

        auto contents_rect = shape_rect.toAlignedRect().adjusted(VERTICAL_TAB_CONTENT_LEADING_INSET, 0, -TAB_CONTENT_HORIZONTAL_INSET, 0);
        // NB: The buttons on the strip draw their icons at their own sizes.
        auto icon_size = is_horizontal_new_tab_button ? iconSize() : QSize(TAB_ICON_SIZE, TAB_ICON_SIZE);
        QRect icon_rect {
            expanded ? contents_rect.left() - ((icon_size.width() - TAB_ICON_SIZE) / 2) : (is_horizontal_new_tab_button ? (width() - icon_size.width()) / 2 : rect().center().x() - (icon_size.width() / 2)),
            contents_rect.top() + ((contents_rect.height() - icon_size.height()) / 2),
            icon_size.width(),
            icon_size.height(),
        };
        if (!is_horizontal_new_tab_button && !expanded)
            painter.translate(1.0, 0);
        icon().paint(&painter, icon_rect);
    }

    TabBar& m_tab_bar;
};

// The buttons after the Ladybird button, such as the all-tabs button and the sidebar's toggle, are rounded squares with
// no outline, which fill in under the pointer.
class ChromeHeaderButton final : public QToolButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    using QToolButton::QToolButton;

    // NB: A style sheet that sets a button's minimum or maximum size resets both once the button leaves the widgets it
    //     styles, such as the toolbar beside the collapsed sidebar. A button with a size of its own keeps it as its
    //     size hint, which no style sheet changes.
    void set_size(QSize size)
    {
        m_size = size;
        setFixedSize(size);
    }

    virtual QSize sizeHint() const override { return m_size.isValid() ? m_size : QToolButton::sizeHint(); }

private:
    virtual void paintEvent(QPaintEvent*) override
    {
        QStyleOptionToolButton option;
        initStyleOption(&option);

        QStylePainter painter(this);
        ChromeStyle::paint_control_frame(painter, *this);
        painter.drawComplexControl(QStyle::CC_ToolButton, option);
    }

    QSize m_size;
};

class TabDragCancellationFilter final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    TabDragCancellationFilter() = default;
    TabDragCancellationFilter(QObject& parent, Function<void()> on_cancel)
        : QObject(&parent)
        , m_on_cancel(move(on_cancel))
    {
    }

    bool was_canceled() const { return m_was_canceled; }

private:
    virtual bool eventFilter(QObject*, QEvent* event) override
    {
        // NB: Escape is also a shortcut, which would take the key before it is pressed in any widget.
        if (event->type() != QEvent::KeyPress && event->type() != QEvent::ShortcutOverride)
            return false;
        if (static_cast<QKeyEvent*>(event)->key() != Qt::Key_Escape)
            return false;
        if (!m_on_cancel) {
            m_was_canceled = true;
            return false;
        }
        // NB: Accepting the shortcut override has Escape pressed as a key, which is where the drag is canceled. That key
        //     press is then taken, so it doesn't also reach the page or the address field.
        event->accept();
        if (event->type() == QEvent::ShortcutOverride)
            return true;
        m_was_canceled = true;
        m_on_cancel();
        return true;
    }

    Function<void()> m_on_cancel;
    bool m_was_canceled { false };
};

// The card a tab dragged within its strip is drawn as, above the rest of the window.
class TabDragCard final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    TabDragCard(QWidget& parent, QPixmap pixmap)
        : QWidget(&parent)
        , m_pixmap(AK::move(pixmap))
    {
        setAttribute(Qt::WA_TransparentForMouseEvents);
        resize(m_pixmap.deviceIndependentSize().toSize());
#if defined(USE_DIRECTX)
        // The card is dragged over the sidebar, which is in a layer.
        new FloatingSurfaceLayer(*this, nullptr, 0);
#endif
    }

private:
    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.drawPixmap(0, 0, m_pixmap);
    }

    QPixmap m_pixmap;
};

class TabBar::WheelScrollAnimation final : public QAbstractAnimation {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit WheelScrollAnimation(TabBar& tab_bar)
        : QAbstractAnimation(&tab_bar)
        , m_tab_bar(tab_bar)
    {
    }

    int destination_offset() const { return state() == Running ? m_destination_offset : m_tab_bar.m_scroll_offset; }

    void scroll_to(int offset)
    {
        m_destination_offset = offset;
        Gfx::FloatPoint destination { offset, 0 };
        if (state() == Running) {
            m_animation->retarget(destination, AK::Duration::from_milliseconds(currentTime()));
        } else {
            // NB: The tab strip's offsets are already in logical pixels.
            m_animation.emplace(Gfx::FloatPoint { m_tab_bar.m_scroll_offset, 0 }, destination, 1.0, Compositing::ScrollAnimationKind::Wheel);
            start();
        }
    }

private:
    // NB: Qt supplies the frame times. The shared wheel animation determines when it is complete.
    virtual int duration() const override { return -1; }

    virtual void updateCurrentTime(int milliseconds) override
    {
        auto sample = m_animation->sample(AK::Duration::from_milliseconds(milliseconds));
        m_tab_bar.set_scroll_offset(qRound(sample.offset.x()));
        if (sample.complete)
            stop();
    }

    TabBar& m_tab_bar;
    Optional<Compositing::SmoothScrollAnimation> m_animation;
    int m_destination_offset { 0 };
};

TabBar::TabBar(TabWidget* tab_widget)
    : QTabBar(tab_widget)
    , m_tab_widget(tab_widget)
    , m_wheel_scroll_animation(new WheelScrollAnimation(*this))
{
    setMouseTracking(true);
    setAcceptDrops(true);
    setFocusPolicy(Qt::NoFocus);
    setIconSize({ 16, 16 });
    setMinimumHeight(HORIZONTAL_TAB_HEIGHT);
    recreate_icons();

    m_tab_width_unlock_timer = new QTimer(this);
    m_tab_width_unlock_timer->setSingleShot(true);
    m_tab_width_unlock_timer->setInterval(TAB_WIDTH_UNLOCK_DELAY_MS);
    QObject::connect(m_tab_width_unlock_timer, &QTimer::timeout, this, [this] {
        m_locked_tab_width = {};
        // NB: QTabBar keeps its tabs' sizes until something changes them, and a font change is what lays them out anew.
        QEvent font_change(QEvent::FontChange);
        changeEvent(&font_change);
        refresh_tab_layout();
    });

    m_loading_ring_animation = new QVariantAnimation(this);
    m_loading_ring_animation->setDuration(ChromeStyle::LOADING_RING_PERIOD_MS);
    m_loading_ring_animation->setStartValue(0.0);
    m_loading_ring_animation->setEndValue(1.0);
    m_loading_ring_animation->setLoopCount(-1);
    // NB: Each frame repaints only the loading tabs, and checks again, so the ring also stops turning when the last loading
    //     tab is closed.
    connect(m_loading_ring_animation, &QVariantAnimation::valueChanged, this, [this] {
        auto any_tab_loading = false;
        for (int index = 0; index < count(); ++index) {
            if (loading_ring_opacity(index) <= 0)
                continue;
            any_tab_loading = true;
            update(visual_tab_rect(index));
        }
        if (!any_tab_loading || !isVisible())
            update_loading_ring_animation();
    });

    m_hover_animation = new QVariantAnimation(this);
    m_hover_animation->setDuration(Motion::FAST);
    m_hover_animation->setEasingCurve(Motion::enter_easing());
    connect(m_hover_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_hover_progress = value.toReal();
        update();
    });
    connect(m_hover_animation, &QVariantAnimation::finished, this, [this] {
        if (m_hover_progress <= 0.0)
            m_hover_animation_tab_index = -1;
    });

    m_selection_animation = new QVariantAnimation(this);
    m_selection_animation->setDuration(Motion::FAST);
    m_selection_animation->setEasingCurve(Motion::enter_easing());
    m_selection_animation->setStartValue(0.0);
    m_selection_animation->setEndValue(1.0);
    connect(m_selection_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_selection_progress = value.toReal();
        update_tab_button_geometry();
        update();
    });
    // NB: The tab the selection moved from is kept until the tabs have also settled, as the lines beside it stay hidden
    //     until then.
    connect(m_selection_animation, &QVariantAnimation::finished, this, [this] {
        if (m_layout_animation_progress >= 1.0)
            m_previously_selected_tab = nullptr;
        update();
    });
    QPointer<Tab> selected_tab;
    connect(this, &QTabBar::currentChanged, this, [this, selected_tab](int index) mutable {
        auto* tab = m_tab_widget ? m_tab_widget->tab(index) : nullptr;
        // NB: A selection that moves because its tab closed fades from the picture of the closing tab, if there is one.
        m_previously_selected_tab = selected_tab;
        selected_tab = tab;

        if (selected_tab != m_previously_selected_tab)
            emit selection_changed();

        if ((!m_previously_selected_tab && !m_closing_tab.has_value()) || !isVisible()) {
            m_selection_animation->stop();
            m_selection_progress = 1.0;
            return;
        }
        m_selection_animation->stop();
        // NB: The animation only reports its start value on its first step, after the tab bar may have repainted.
        m_selection_progress = 0.0;
        m_selection_animation->start();
    });

    m_layout_animation = new QVariantAnimation(this);
    m_layout_animation->setDuration(Motion::BASE);
    m_layout_animation->setEasingCurve(Motion::move_easing());
    m_layout_animation->setStartValue(0.0);
    m_layout_animation->setEndValue(1.0);
    connect(m_layout_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_layout_animation_progress = value.toReal();
        update_tab_button_geometry();
        if (m_tab_widget) {
            // NB: While tabs close, the tabs after them slide back from beyond where the tabs will end, so the bar
            //     keeps room for them.
            if (horizontal_tabs_end_offset() > 0 || m_layout_animation_progress >= 1.0)
                m_tab_widget->update_tab_layout();
            else
                m_tab_widget->place_horizontal_new_tab_button();
        }
        update();
    });
    connect(m_layout_animation, &QVariantAnimation::finished, this, [this] {
        m_closing_tab.clear();
        m_opening_tabs.clear();
        // NB: A tab that opened but is still narrower than its place, as when it makes room for a dropped tab, shows its
        //     buttons now that it is no longer opening.
        update_tab_button_geometry();
        if (m_selection_animation->state() != QAbstractAnimation::Running)
            m_previously_selected_tab = nullptr;
        update();
    });

    m_drop_preview_animation = new QVariantAnimation(this);
    m_drop_preview_animation->setDuration(DROP_PREVIEW_DURATION_MS);
    m_drop_preview_animation->setEasingCurve(QEasingCurve::OutCubic);
    m_drop_preview_animation->setStartValue(0.0);
    m_drop_preview_animation->setEndValue(1.0);
    connect(m_drop_preview_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_drop_preview_progress = value.toReal();
        if (m_drop_preview_start.strip_growth != m_drop_preview_target.strip_growth) {
            updateGeometry();
            if (m_tab_widget && tab_layout() == TabLayout::Horizontal)
                m_tab_widget->update_tab_layout();
        }
        update_tab_button_geometry();
        update();
    });

    connect(this, &QTabBar::currentChanged, this, [this](int index) {
        // NB: The selected horizontal tab has a larger minimum width (see tabSizeHint()).
        if (tab_layout() == TabLayout::Horizontal)
            refresh_tab_layout();
        ensure_tab_visible(index);
        update_tab_button_geometry();
    });
}

void TabBar::set_available_width(int width)
{
    if (m_available_width != width) {
        m_available_width = width;
        refresh_tab_layout();
    }
}

void TabBar::set_tab_layout(TabLayout tab_layout)
{
    if (m_tab_layout == tab_layout)
        return;

    m_wheel_scroll_animation->stop();
    m_tab_layout = tab_layout;
    m_scroll_offset = 0;
    m_locked_tab_width = {};

    if (m_tab_layout == TabLayout::Horizontal) {
        setShape(QTabBar::RoundedNorth);
        setMinimumSize({ 0, HORIZONTAL_TAB_HEIGHT });
        setMaximumWidth(QWIDGETSIZE_MAX);
        setSizePolicy(QSizePolicy::Preferred, QSizePolicy::Fixed);
        setUsesScrollButtons(false);
    } else {
        setShape(vertical_tabs_are_on_right() ? QTabBar::RoundedEast : QTabBar::RoundedWest);
        setMinimumSize({ 0, 0 });
        setMaximumWidth(QWIDGETSIZE_MAX);
        setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Preferred);
        setUsesScrollButtons(false);
    }

    refresh_tab_layout();
}

void TabBar::set_horizontal_tab_min_width_preset(WebView::HorizontalTabMinWidthPreset preset)
{
    if (m_horizontal_tab_min_width_preset == preset)
        return;

    m_horizontal_tab_min_width_preset = preset;
    if (tab_layout() != TabLayout::Horizontal)
        return;

    m_locked_tab_width = {};
    m_tab_width_unlock_timer->stop();
    refresh_tab_layout();
    ensure_tab_visible(currentIndex());
}

void TabBar::set_pinned_tabs_in_rows(bool in_rows)
{
    if (m_pinned_tabs_in_rows == in_rows)
        return;

    m_pinned_tabs_in_rows = in_rows;
    refresh_tab_layout();
}

void TabBar::set_vertical_tabs_position(WebView::VerticalTabsPosition position)
{
    if (m_vertical_tabs_position == position)
        return;

    m_vertical_tabs_position = position;
    if (m_tab_layout != TabLayout::Horizontal)
        setShape(vertical_tabs_are_on_right() ? QTabBar::RoundedEast : QTabBar::RoundedWest);
    refresh_tab_layout();
}

void TabBar::lock_tab_widths()
{
    if (tab_layout() != TabLayout::Horizontal)
        return;

    auto pinned_count = pinned_tab_count();
    if (pinned_count >= count())
        return;

    m_locked_tab_width = m_locked_tab_width.value_or(horizontal_tab_share());
    m_tab_width_unlock_timer->stop();
}

void TabBar::refresh_tab_layout()
{
    if (m_tab_widget && m_tab_widget->tab_updates_deferred())
        return;

    // NB: Qt lays the tabs out only as the bar resizes, but their size can change while the bar's does not, such as when
    //     the sidebar collapses to the width its tab bar had in the open layout.
    QResizeEvent resize_event(size(), size());
    QTabBar::resizeEvent(&resize_event);
    set_scroll_offset(m_scroll_offset);
    updateGeometry();
    update_tab_button_geometry();
    update();
}

int TabBar::pinned_tab_count() const
{
    if (!m_tab_widget)
        return 0;

    // While a tab is being taken, its page leaves the stack before its tab-bar entry, so a missing page ends the count.
    int pinned_count = 0;
    while (pinned_count < count()) {
        auto* tab = m_tab_widget->tab(pinned_count);
        if (!tab || !tab->is_pinned())
            break;
        ++pinned_count;
    }
    return pinned_count;
}

void TabBar::recreate_icons()
{
    m_fallback_tab_icon = create_chrome_icon(ChromeIcon::Globe, Theme::chrome_palette(*this));
    update();
}

QSize TabBar::sizeHint() const
{
    if (tab_layout() != TabLayout::Horizontal)
        return vertical_size_hint(count()) + QSize(0, qRound(current_strip_growth()));
    return QTabBar::sizeHint();
}

QSize TabBar::minimumSizeHint() const
{
    // However many tabs are pinned, one row is enough: Pinned tabs that don't fit in half the bar scroll with the rest.
    if (tab_layout() != TabLayout::Horizontal)
        return { vertical_tab_width(m_available_width, tab_layout()), count() > 0 ? (2 * VERTICAL_TAB_BAR_END_ROOM) + VERTICAL_TAB_HEIGHT : 0 };
    return QTabBar::minimumSizeHint();
}

QSize TabBar::tabSizeHint(int index) const
{
    QSize hint;

    if (tab_layout() != TabLayout::Horizontal) {
        hint.setWidth(vertical_tab_width(m_available_width, tab_layout()));
        hint.setHeight(VERTICAL_TAB_HEIGHT);
        return hint;
    }

    if (auto count = this->count(); count > 0) {
        auto pinned_count = pinned_tab_count();
        // The first and last tabs also take room for their feet at the ends of the tab bar.
        auto end_room = (index == 0 ? HORIZONTAL_TAB_END_ROOM : 0) + (index == count - 1 ? HORIZONTAL_TAB_END_ROOM : 0);
        if (index < pinned_count) {
            hint.setWidth(horizontal_pinned_tab_width(index) + end_room);
            hint.setHeight(HORIZONTAL_TAB_HEIGHT);
            return hint;
        }

        // NB: While the widths are locked, the tabs keep the share they had.
        auto width = max(horizontal_tab_min_width(index), m_locked_tab_width.value_or(horizontal_tab_share()));
        hint.setWidth(width + end_room);
    } else {
        hint = QTabBar::tabSizeHint(index);
    }

    hint.setHeight(HORIZONTAL_TAB_HEIGHT);
    return hint;
}

int TabBar::horizontal_tab_min_width(int index) const
{
    auto has_speaker = tab_audio_button(index) != nullptr;
    auto has_microphone = microphone_indicator(index) != nullptr;
    auto has_camera = camera_indicator(index) != nullptr;
    if (has_speaker || has_microphone || has_camera)
        return horizontal_tab_min_width_with_media_indicators(has_speaker, has_microphone, has_camera);
    if (index == currentIndex())
        return HORIZONTAL_SELECTED_TAB_MIN_WIDTH;
    return HORIZONTAL_TAB_FAVICON_ONLY_WIDTH;
}

int TabBar::horizontal_pinned_tab_width(int index) const
{
    auto indicators_width = tab_indicators_width(tab_audio_button(index) != nullptr, microphone_indicator(index) != nullptr, camera_indicator(index) != nullptr);
    return horizontal_pinned_tab_width_with_indicators(indicators_width);
}

int TabBar::horizontal_pinned_tabs_width() const
{
    auto pinned_count = pinned_tab_count();
    auto width = 0;
    for (int index = 0; index < pinned_count; ++index)
        width += horizontal_pinned_tab_width(index);
    return width;
}

// The width of each unpinned horizontal tab that is wider than its own minimum. The unpinned tabs share whatever width
// the pinned tiles and the room at the ends leave, and a tab whose minimum is larger than its share keeps its minimum,
// so that the others share what it leaves.
int TabBar::horizontal_tab_share() const
{
    auto pinned_count = pinned_tab_count();
    auto available_width = (m_available_width > 0 ? m_available_width : this->width()) - (2 * HORIZONTAL_TAB_END_ROOM);
    auto remaining_width = available_width - horizontal_pinned_tabs_width();
    auto configured_min_width = horizontal_tab_min_width_from_preset(available_width);
    auto sharing_count = count() - pinned_count;
    if (sharing_count <= 0 || remaining_width / sharing_count <= configured_min_width)
        return configured_min_width;

    Vector<int, 8> larger_min_widths;
    for (int index = pinned_count; index < count(); ++index) {
        if (auto min_width = horizontal_tab_min_width(index); min_width > configured_min_width)
            larger_min_widths.append(min_width);
    }
    quick_sort(larger_min_widths, [](int a, int b) { return a > b; });
    for (auto min_width : larger_min_widths) {
        if (min_width <= remaining_width / sharing_count)
            break;
        remaining_width -= min_width;
        --sharing_count;
    }

    auto share = sharing_count > 0 ? remaining_width / sharing_count : 0;
    return clamp(share, configured_min_width, HORIZONTAL_TAB_MAX_WIDTH);
}

int TabBar::horizontal_tab_min_width_from_preset(int available_width) const
{
    available_width = max(available_width, HORIZONTAL_TAB_FAVICON_ONLY_WIDTH);
    switch (m_horizontal_tab_min_width_preset) {
    case WebView::HorizontalTabMinWidthPreset::Small:
        return HORIZONTAL_TAB_MIN_WIDTH_SMALL;
    case WebView::HorizontalTabMinWidthPreset::Medium:
        return min(HORIZONTAL_TAB_MIN_WIDTH_MEDIUM, available_width);
    case WebView::HorizontalTabMinWidthPreset::Large:
        return min(HORIZONTAL_TAB_MIN_WIDTH_LARGE, available_width);
    }
    VERIFY_NOT_REACHED();
}

void TabBar::resizeEvent(QResizeEvent* event)
{
    QTabBar::resizeEvent(event);
    set_scroll_offset(m_scroll_offset);
    ensure_tab_visible(currentIndex());
    update_tab_button_geometry();
}

// A tab moved between windows takes its microphone and camera indicators with it.
void TabBar::tabInserted(int index)
{
    QTabBar::tabInserted(index);
    update_capture_indicators();
    if (m_tab_widget)
        emit m_tab_widget->tabs_changed();
}

void TabBar::tabRemoved(int index)
{
    QTabBar::tabRemoved(index);
    update_capture_indicators();
    if (m_tab_widget)
        emit m_tab_widget->tabs_changed();
}

void TabBar::tabLayoutChange()
{
    QTabBar::tabLayoutChange();
    if (m_tab_widget && m_tab_widget->tab_updates_deferred())
        return;
    update_layout_animation();
    set_scroll_offset(m_scroll_offset);
    update_tab_button_geometry();
}

bool TabBar::event(QEvent* event)
{
    // The separators between tabs are mixed from the tab strip's color, which follows the window's activity.
    if (event->type() == QEvent::WindowActivate || event->type() == QEvent::WindowDeactivate)
        update();

    // The ring stops turning while the tab bar is hidden, so it has to start again for tabs still loading when it is shown.
    if (event->type() == QEvent::Show)
        update_loading_ring_animation();

    return QTabBar::event(event);
}

Optional<ToolTipContent> TabBar::tooltip_at(QPoint position) const
{
    auto hovered_tab = tab_index_at(position);
    if (hovered_tab < 0)
        return {};

    auto* tab = m_tab_widget ? m_tab_widget->tab(hovered_tab) : nullptr;

    // A title too long for its tab shows in full, with the site, in a tooltip.
    if (tab && m_tabs_with_cut_titles.contains(tab)) {
        auto text = tabText(hovered_tab);
        // A URL without a host (about:blank, e.g.) has no site to show.
        if (auto url = tab->url(); url.host().has_value() && !url.serialized_host().is_empty())
            text = qformatted("{}\n{}", ak_string_from_qstring(text), url.serialized_host());
        return ToolTipContent { .text = AK::move(text), .rect = visual_tab_rect(hovered_tab) };
    }

    if (auto text = tabToolTip(hovered_tab); !text.isEmpty())
        return ToolTipContent { .text = AK::move(text), .rect = {} };
    return {};
}

void TabBar::paintEvent(QPaintEvent*)
{
    QPainter painter(this);
    painter.setRenderHint(QPainter::Antialiasing, true);

    auto is_vertical = tab_layout() != TabLayout::Horizontal;
    auto is_collapsed_vertical = tab_layout() == TabLayout::VerticalCollapsed;
    auto dragged_index = dragged_tab_index();
    auto hover_progress_of = [&](int index) {
        if (index == m_tab_painted_unselected)
            return 0.0;
        return index == m_hover_animation_tab_index ? m_hover_progress : (index == m_hovered_tab_index ? 1.0 : 0.0);
    };
    auto region = pinned_region();
    auto pinned_count = is_vertical ? region.count : pinned_tab_count();
    // While tabs make way for a pinned tab dragged in from another window, the pinned tabs can take up another row.
    auto pinned_region_growth = qRound(current_pinned_region_growth());
    auto fixed_height = region.scrolls ? 0 : region.height + pinned_region_growth;
    // NB: Without pinned tabs in the way, the unpinned tabs also use the room above them.
    auto unpinned_clip_top = fixed_height > 0 ? VERTICAL_TAB_BAR_END_ROOM + fixed_height : 0;
    QRect unpinned_clip { 0, unpinned_clip_top, width(), max(0, height() - unpinned_clip_top) };

    // Titles are shaped once and kept for as long as some tab shows them, since resizing the window repaints the tab
    // bar on every step without changing any title.
    // NB: QFont equality ignores the DPI, so the titles are also shaped again when the tab bar moves to a screen of
    //     another DPI.
    auto title_font = ChromeStyle::chrome_title_font();
    if (m_tab_title_texts_font != title_font || m_tab_title_texts_dpi != logicalDpiY()) {
        m_tab_title_texts.clear();
        m_tab_title_texts_font = title_font;
        m_tab_title_texts_dpi = logicalDpiY();
    }
    QHash<QString, QStaticText> title_texts;
    HashTable<Tab const*> tabs_with_cut_titles;
    auto title_line_height = QFontMetricsF(title_font).height();

    // In an inactive window, the tabs' titles drop to the muted color.
    auto const& chrome = Theme::chrome(*this);
    auto tab_text_color = ChromeStyle::window_activity(*this) == ChromeStyle::WindowActivity::Inactive ? chrome.muted : chrome.text;

    if (auto rect = closing_tab_rect(); !rect.isEmpty()) {
        painter.save();
        // NB: The closing tab narrows from its end, which is rounded like the top corners of a tab. Its bottom reaches
        //     past the clip's rounded corners, as the selected tab joins the toolbar there.
        QPainterPath clip;
        clip.addRoundedRect(QRectF(rect).adjusted(0, 0, 0, HORIZONTAL_SELECTED_TAB_RADIUS), HORIZONTAL_SELECTED_TAB_RADIUS, HORIZONTAL_SELECTED_TAB_RADIUS);
        painter.setClipPath(clip);
        // The closing tab fades out well before the gap it leaves closes, so none of it is seen cut short.
        painter.setOpacity(max(0.0, 1.0 - (m_layout_animation_progress / CLOSING_TAB_FADE_PORTION)));
        painter.drawPixmap(rect.topLeft(), m_closing_tab->image);
        painter.restore();
    }

    if (!is_vertical) {
        // NB: The hovered tabs are filled before any tab is painted, so a selected tab's foot is drawn over the hovered
        //     tab beside it.
        auto paint_hover_shape = [&](int index) {
            if (index < 0 || index >= count() || index == dragged_index)
                return;
            auto hover_progress = hover_progress_of(index);
            if (hover_progress <= 0.0 || selection_of(index) >= 1.0)
                return;
            auto tab_rect = shifted_tab_rect(index);
            if (!tab_rect.isValid() || tab_rect.right() < 0 || tab_rect.left() > width())
                return;
            auto body_rect = horizontal_selected_tab_body_rect(QRectF(tab_rect), horizontal_tab_end_room(index));
            if (body_rect.width() < 2 * HORIZONTAL_SELECTED_TAB_RADIUS)
                return;
            painter.setBrush(horizontal_tab_hover_surface(Theme::chrome_palette(*this), hover_progress));
            painter.setPen(Qt::NoPen);
            painter.drawPath(horizontal_hovered_tab_path(body_rect));
        };
        paint_hover_shape(m_hover_animation_tab_index);
        if (m_hovered_tab_index != m_hover_animation_tab_index)
            paint_hover_shape(m_hovered_tab_index);
    }

    auto previously_selected_index = m_previously_selected_tab && m_tab_widget ? m_tab_widget->index_of(m_previously_selected_tab) : -1;
    for (int index = 0; index < count(); ++index) {
        // The tab being dragged follows the cursor as the drag's image, leaving a gap where it would be dropped.
        if (index == dragged_index)
            continue;

        // Unpinned tabs scroll under the pinned ones, so they never paint over them. The clips that each tab's title sets
        // later intersect with this one, rather than replacing it.
        if (is_vertical) {
            if (index >= pinned_count)
                painter.setClipRect(unpinned_clip);
            else
                painter.setClipping(false);
        } else {
            painter.setClipping(false);
        }

        auto tab_rect = shifted_tab_rect(index);
        if (!tab_rect.isValid())
            continue;
        if (is_vertical && (tab_rect.bottom() < 0 || tab_rect.top() > height()))
            continue;
        if (!is_vertical && (tab_rect.right() < 0 || tab_rect.left() > width()))
            continue;

        bool is_selected = index == currentIndex();
        auto selection = selection_of(index);
        auto hover_progress = hover_progress_of(index);
        bool is_hovered = hover_progress > 0.0;
        // A pinned tab is a tile that shows only its favicon, except where the pinned tabs keep their rows.
        auto is_pinned_tile = index < pinned_count && pinned_tabs_are_tiles();

        QRectF shape_rect;
        if (is_collapsed_vertical)
            shape_rect = collapsed_vertical_tab_shape_rect(QRectF(tab_rect));
        else if (!is_vertical)
            shape_rect = horizontal_tab_card_shape_rect(QRectF(tab_rect), horizontal_tab_end_room(index));
        else
            shape_rect = tab_card_shape_rect(QRectF(tab_rect));
        QRectF horizontal_body_rect;
        if (!is_vertical)
            horizontal_body_rect = horizontal_selected_tab_body_rect(QRectF(tab_rect), horizontal_tab_end_room(index));
        QPainterPath tab_path;
        // NB: A tab too narrow for the selected tab's rounded corners, such as one just opening, has no room for its shape.
        if (!is_vertical && selection > 0.0 && horizontal_body_rect.width() < 2 * HORIZONTAL_SELECTED_TAB_RADIUS)
            selection = 0.0;
        if (!is_vertical && selection > 0.0)
            tab_path = horizontal_selected_tab_path(horizontal_body_rect);
        auto vertical_tab_radius = is_collapsed_vertical ? COLLAPSED_VERTICAL_TAB_RADIUS : VERTICAL_TAB_RADIUS;
        if (is_vertical)
            tab_path.addRoundedRect(shape_rect, vertical_tab_radius, vertical_tab_radius);

        // Horizontal tabs are divided by lines, except around the selected tab and the hovered one, and between pinned
        // tabs. The last tab has none after it.
        if (!is_vertical) {
            auto next_index = index + 1;
            auto next_is_pinned = next_index < pinned_count;
            // NB: The lines beside the tabs the selection moves between stay hidden until the tabs have settled, so none
            //     shows over a tab still being selected or not, nor over one opening or closing.
            auto selection_is_settling = m_selection_animation->state() == QAbstractAnimation::Running || m_layout_animation_progress < 1.0;
            auto beside_selection_change = selection > 0.0 || selection_of(next_index) > 0.0 || index == previously_selected_index || next_index == previously_selected_index;
            auto separator_opacity = selection_is_settling && beside_selection_change ? 0.0 : 1.0 - max(hover_progress, hover_progress_of(next_index));
            if (next_index < count() && index != currentIndex() && next_index != currentIndex() && !next_is_pinned && separator_opacity > 0.0) {
                auto separator_center_y = shape_rect.center().y();
                // NB: The separator sits just inside the edge between two tabs. This keeps it on whole device pixels.
                auto separator_x = horizontal_body_rect.right() - 1;
                QRectF separator_rect { separator_x, separator_center_y - (HORIZONTAL_TAB_SEPARATOR_HEIGHT / 2.0), HORIZONTAL_TAB_SEPARATOR_WIDTH, HORIZONTAL_TAB_SEPARATOR_HEIGHT };
                painter.save();
                painter.setOpacity(separator_opacity);
                painter.fillRect(separator_rect, horizontal_tab_separator(Theme::chrome_palette(*this)));
                painter.restore();
            }
        }

        // NB: The hovered horizontal tabs were filled before any tab was painted.
        if (selection < 1.0 && is_hovered && is_vertical) {
            painter.setBrush(vertical_tab_hover_surface(Theme::chrome_palette(*this), hover_progress));
            painter.setPen(Qt::NoPen);
            painter.drawPath(tab_path);
        } else if (selection < 1.0 && is_vertical && !is_collapsed_vertical && is_pinned_tile) {
            // The pinned tiles at the top of the sidebar are always filled, so they read as a grid of buttons. The fill
            // fades as they move into the collapsed sidebar's column, where they are not.
            painter.setBrush(vertical_tab_hover_surface(Theme::chrome_palette(*this), 1.0 - region.collapsedness));
            painter.setPen(Qt::NoPen);
            painter.drawPath(tab_path);
        }
        if (selection > 0.0) {
            painter.save();
            painter.setOpacity(selection);
            if (is_vertical) {
                paint_selected_vertical_tab(painter, Theme::chrome_palette(*this), shape_rect, vertical_tab_radius);
            } else {
                paint_selected_horizontal_tab(painter, Theme::chrome_palette(*this), horizontal_body_rect, tab_path, m_rendering_drag_image);
            }
            painter.restore();
        }

        auto ring_opacity = loading_ring_opacity(index);

        auto icon = tabIcon(index);
        auto* tab_for_index = m_tab_widget ? m_tab_widget->tab(index) : nullptr;
        auto needs_attention = tab_for_index && tab_for_index->needs_attention() && !is_selected;
        auto favicon_shrink = tab_for_index ? tab_for_index->loading_favicon_shrink() : 0;
        auto favicon_opacity = tab_for_index && !tab_for_index->is_loaded() ? UNLOADED_TAB_FAVICON_OPACITY : 1.0;
        auto paint_icon = [&](QRect const& icon_rect, Optional<QRect> favicon_clip = {}) {
            if (tab_for_index && !tab_for_index->is_loaded()) {
                ChromeStyle::paint_unloaded_ring(painter, Theme::chrome_palette(*this), QRectF(icon_rect).center());
            } else if (ring_opacity > 0) {
                painter.save();
                painter.setOpacity(ring_opacity);
                ChromeStyle::paint_loading_ring(painter, Theme::chrome_palette(*this), QRectF(icon_rect).center(), ChromeStyle::LoadingRingSize::Favicon, tab_for_index && tab_for_index->is_waiting_for_response() ? ChromeStyle::LoadingPhase::WaitingForResponse : ChromeStyle::LoadingPhase::Receiving);
                painter.restore();
            }
            // NB: The fallback globe is drawn on a chrome icon's larger canvas, with room around it, so it is painted at
            //     that size to be about as large as a favicon.
            auto overhang = (CHROME_ICON_CANVAS_SIZE - TAB_ICON_SIZE) / 2;
            auto const& shown_icon = icon.isNull() ? m_fallback_tab_icon : icon;
            auto shown_rect = icon.isNull() ? icon_rect.adjusted(-overhang, -overhang, overhang, overhang) : icon_rect;
            painter.save();
            painter.setOpacity(favicon_opacity);
            if (favicon_clip.has_value())
                painter.setClipRect(*favicon_clip, Qt::IntersectClip);
            if (favicon_shrink > 0) {
                // While the tab loads, the favicon shrinks to fit inside the ring, so a square favicon never touches it.
                auto scale = 1 - ((1 - (static_cast<qreal>(LOADING_FAVICON_SIZE) / TAB_ICON_SIZE)) * favicon_shrink);
                auto pixmap = shown_icon.pixmap(shown_rect.size(), devicePixelRatioF());
                QRectF target { QPointF(), QSizeF(shown_rect.size()) * scale };
                target.moveCenter(QRectF(shown_rect).center());
                painter.save();
                painter.setRenderHint(QPainter::SmoothPixmapTransform);
                painter.drawPixmap(target, pixmap, QRectF(pixmap.rect()));
                painter.restore();
            } else {
                shown_icon.paint(&painter, shown_rect);
            }
            painter.restore();

            // A tab with news has a dot on its favicon's corner, cut out of the strip around it.
            if (needs_attention) {
                QPointF dot_center { icon_rect.right() + 0.5, icon_rect.bottom() + 0.5 };
                painter.save();
                painter.setRenderHint(QPainter::Antialiasing);
                painter.setPen(Qt::NoPen);
                auto backing = is_vertical ? ChromeStyle::chrome_sidebar_background(Theme::chrome_palette(*this)) : ChromeStyle::chrome_tab_strip_background(Theme::chrome_palette(*this));
                auto hover_surface = is_vertical ? vertical_tab_hover_surface(Theme::chrome_palette(*this), 1.0) : horizontal_tab_hover_surface(Theme::chrome_palette(*this), 1.0);
                painter.setBrush(is_hovered ? hover_surface : backing);
                painter.drawEllipse(dot_center, ATTENTION_DOT_RADIUS + 1.5, ATTENTION_DOT_RADIUS + 1.5);
                painter.setBrush(Theme::accent());
                painter.drawEllipse(dot_center, ATTENTION_DOT_RADIUS, ATTENTION_DOT_RADIUS);
                painter.restore();
            }
        };

        if (is_collapsed_vertical || is_pinned_tile) {
            // A tab that shows only an icon has its title cut entirely.
            if (auto* tab = m_tab_widget ? m_tab_widget->tab(index) : nullptr; tab && !tabText(index).isEmpty())
                tabs_with_cut_titles.set(tab);

            // The speaker, the microphone, and the camera take the favicon's place on a pinned tile.
            if (is_pinned_tile && (tab_audio_button(index) || capture_indicator_count(index) > 0))
                continue;

            auto icon_center = shape_rect.center();
            QRect icon_rect {
                qRound(icon_center.x()) - (TAB_ICON_SIZE / 2),
                qRound(icon_center.y()) - (TAB_ICON_SIZE / 2),
                TAB_ICON_SIZE,
                TAB_ICON_SIZE,
            };
            paint_icon(icon_rect);
            continue;
        }

        // A tab that opens lays out its contents at the width it grows to, and shows as much of them as it has grown
        // into.
        auto layout_rect = tab_rect;
        if (!is_vertical && is_growing_horizontal_tab(index, tab_rect)) {
            layout_rect.setWidth(visual_tab_rect(index).width());
            painter.setClipRect(shape_rect, Qt::IntersectClip);
        }
        auto contents_rect = is_vertical
            ? shape_rect.toAlignedRect().adjusted(VERTICAL_TAB_CONTENT_LEADING_INSET, 0, -TAB_CONTENT_HORIZONTAL_INSET, 0)
            : horizontal_tab_contents_rect(index, layout_rect).toAlignedRect();
        // The camera, the microphone, and the speaker sit after the title, with the close button.
        for (auto* indicator : { static_cast<QWidget*>(camera_indicator(index)), static_cast<QWidget*>(microphone_indicator(index)), static_cast<QWidget*>(tab_audio_button(index)) }) {
            if (indicator && indicator->isVisible())
                contents_rect.setRight(min(contents_rect.right(), indicator->geometry().left() - TAB_CONTENT_BUTTON_GAP));
        }
        // NB: A horizontal tab keeps its close button's slot whether the button shows or not, so that the title ends at
        //     the same place either way.
        if (auto* right_button = tab_close_button(index)) {
            auto keeps_slot = !is_vertical && horizontal_tab_has_room_for_favicon_before(right_button->x(), contents_rect.left());
            if (right_button->isVisible() || keeps_slot)
                contents_rect.setRight(min(contents_rect.right(), right_button->geometry().left() - TAB_CONTENT_BUTTON_GAP));
        }

        if (!is_vertical && contents_rect.width() < HORIZONTAL_TAB_MIN_CONTENT_WIDTH_FOR_TITLE) {
            // A tab too narrow for its title has it cut entirely.
            if (auto* tab = m_tab_widget ? m_tab_widget->tab(index) : nullptr; tab && !tabText(index).isEmpty())
                tabs_with_cut_titles.set(tab);
            auto* close_button = tab_close_button(index);
            auto close_button_replaces_favicon = close_button && close_button->isVisible()
                && horizontal_tab_close_button_replaces_favicon(horizontal_tab_contents_rect(index, layout_rect), *close_button, is_selected, tab_audio_button(index) || capture_indicator_count(index) > 0);
            // NB: A tab too narrow for its favicon next to its mute button shows the mute button alone, rather than
            //     drawing the favicon over it.
            if (contents_rect.width() < TAB_ICON_SIZE && !close_button_replaces_favicon)
                continue;
            QRect icon_rect {
                contents_rect.left() + max(0, (contents_rect.width() - TAB_ICON_SIZE) / 2),
                contents_rect.top() + ((contents_rect.height() - TAB_ICON_SIZE) / 2),
                TAB_ICON_SIZE,
                TAB_ICON_SIZE,
            };
            // NB: As the close button slides from the favicon's place to the end of the tab, the favicon comes into
            //     view in the room the button leaves before it. The loading ring and the attention dot around the
            //     favicon come into view with it, but are never drawn over the button.
            Optional<QRect> favicon_clip;
            if (close_button_replaces_favicon) {
                painter.setClipRect(QRect { tab_rect.left(), tab_rect.top(), close_button->x() - tab_rect.left(), tab_rect.height() }, Qt::IntersectClip);
                favicon_clip = contents_rect;
            }
            paint_icon(icon_rect, favicon_clip);
            continue;
        }

        QRect icon_rect {
            contents_rect.left(),
            contents_rect.top() + ((contents_rect.height() - TAB_ICON_SIZE) / 2),
            TAB_ICON_SIZE,
            TAB_ICON_SIZE,
        };
        paint_icon(icon_rect);
        contents_rect.setLeft(icon_rect.right() + HORIZONTAL_TAB_CONTENT_GAP);

        auto title = tabText(index);
        auto paint_title = [&] {
            painter.setFont(title_font);

            auto title_text = m_tab_title_texts.value(title);
            if (title_text.text().isEmpty() && !title.isEmpty()) {
                auto single_line_title = title;
                single_line_title.replace(QLatin1Char('\n'), QLatin1Char(' '));
                title_text.setText(single_line_title);
                title_text.setTextFormat(Qt::PlainText);
                title_text.prepare(QTransform(), title_font);
            }
            title_texts.insert(title, title_text);

            // NB: A static text's height includes the font's leading, but a title is centered on its ascent and descent.
            auto title_size = title_text.size();
            QPointF title_position(contents_rect.left(), contents_rect.top() + ((contents_rect.height() - title_line_height) / 2));

            painter.save();
            painter.setPen(tab_text_color);
            painter.setOpacity(is_vertical && m_tab_widget ? m_tab_widget->vertical_tab_title_opacity() : 1.0);

            // A title too long for its tab fades out toward the tab's end, rather than being cut short with an ellipsis.
            // NB: Compare in fractional pixels, so a title that just fits is not taken for one that does not.
            if (auto* tab = m_tab_widget ? m_tab_widget->tab(index) : nullptr; tab && title_size.width() > contents_rect.width())
                tabs_with_cut_titles.set(tab);
            if (title_size.width() > contents_rect.width()) {
                QRect fade_rect(contents_rect.right() + 1 - TAB_TITLE_FADE_WIDTH, contents_rect.top(), TAB_TITLE_FADE_WIDTH, contents_rect.height());
                if (contents_rect.width() > TAB_TITLE_FADE_WIDTH) {
                    // The fading end gets a clip of its own below, which intersects the tab's clip rather than this one.
                    painter.save();
                    painter.setClipRect(contents_rect.adjusted(0, 0, -TAB_TITLE_FADE_WIDTH, 0), Qt::IntersectClip);
                    painter.drawStaticText(title_position, title_text);
                    painter.restore();
                }

                // NB: Qt draws text with a gradient pen far more slowly than with a solid one, so only the fading end is
                //     drawn offscreen and faded out there.
                auto device_transform = painter.deviceTransform();
                auto image_rect = device_transform.mapRect(QRectF(fade_rect)).toAlignedRect();
                QImage fade_image(image_rect.size(), QImage::Format_ARGB32_Premultiplied);
                // NB: An image takes Qt's default DPI, which can differ from this tab bar's, and a painter lays static
                //     text out again for a font of another DPI. Give the image this tab bar's DPI, or the glyphs of the
                //     fading end land at other places than those of the rest of the title.
                fade_image.setDotsPerMeterX(qRound(logicalDpiX() / 0.0254));
                fade_image.setDotsPerMeterY(qRound(logicalDpiY() / 0.0254));
                fade_image.fill(Qt::transparent);
                {
                    QPainter fade_painter(&fade_image);
                    // Translate by whole device pixels. Converting the offset to logical pixels and back can change
                    // which subpixel position Qt picks for a glyph.
                    fade_painter.setTransform(device_transform * QTransform::fromTranslate(-image_rect.x(), -image_rect.y()));
                    fade_painter.setFont(title_font);
                    fade_painter.setPen(tab_text_color);
                    fade_painter.drawStaticText(title_position, title_text);

                    QLinearGradient fade(fade_rect.left(), 0, fade_rect.left() + fade_rect.width(), 0);
                    fade.setColorAt(0.0, Qt::black);
                    fade.setColorAt(1.0, Qt::transparent);
                    fade_painter.setCompositionMode(QPainter::CompositionMode_DestinationIn);
                    fade_painter.fillRect(fade_rect, fade);
                }
                // NB: A title narrower than the fade starts fading at its start, never over the icon before it.
                painter.setClipRect(fade_rect.intersected(contents_rect), Qt::IntersectClip);
                fade_image.setDevicePixelRatio(device_transform.m11());
                auto image_origin = device_transform.inverted().map(QPointF(image_rect.topLeft()));
                painter.drawImage(image_origin, fade_image);
            } else {
                painter.setClipRect(contents_rect, Qt::IntersectClip);
                painter.drawStaticText(title_position, title_text);
            }
            painter.restore();
        };
        paint_title();
    }

    m_tab_title_texts = AK::move(title_texts);
    m_tabs_with_cut_titles = AK::move(tabs_with_cut_titles);

    painter.setClipping(false);
    // While the strip scrolls, it fades out at each end that has more tabs beyond it.
    if (!is_vertical) {
        auto strip = ChromeStyle::chrome_tab_strip_background(Theme::chrome_palette(*this));
        auto paint_fade = [&](int x, bool fades_right) {
            QLinearGradient fade(x, 0, x + HORIZONTAL_TAB_STRIP_FADE_WIDTH, 0);
            auto transparent_strip = strip;
            transparent_strip.setAlpha(0);
            fade.setColorAt(fades_right ? 0.0 : 1.0, transparent_strip);
            fade.setColorAt(fades_right ? 1.0 : 0.0, strip);
            painter.fillRect(QRect(x, 0, HORIZONTAL_TAB_STRIP_FADE_WIDTH, height()), fade);
        };
        if (m_scroll_offset > 0)
            paint_fade(0, false);
        if (m_scroll_offset < max_scroll_offset())
            paint_fade(width() - HORIZONTAL_TAB_STRIP_FADE_WIDTH, true);
    }
    if (is_vertical && (region.count > 0 || pinned_region_growth > 0)) {
        auto room_top = VERTICAL_TAB_BAR_END_ROOM + region.height + pinned_region_growth - PINNED_TABS_SEPARATOR_HEIGHT - TAB_CARD_SHAPE_BOTTOM_INSET - (region.scrolls ? m_scroll_offset : 0);
        QRect tabs_rect { vertical_tabs_left(), 0, vertical_bar_width(), VERTICAL_TAB_HEIGHT };
        auto cards_rect = is_collapsed_vertical ? collapsed_vertical_tab_shape_rect(tabs_rect) : tab_card_shape_rect(tabs_rect);
        QRect separator_rect { cards_rect.left() + PINNED_TABS_SEPARATOR_INSET, room_top + (PINNED_TABS_SEPARATOR_ROOM / 2), cards_rect.width() - (2 * PINNED_TABS_SEPARATOR_INSET), 1 };
        painter.fillRect(separator_rect, ChromeStyle::chrome_separator(Theme::chrome_palette(*this)));
    }
}

void TabBar::contextMenuEvent(QContextMenuEvent* event)
{
    if (!m_tab_widget)
        return;

    auto tab_index = tab_index_at(event->pos());
    if (tab_index < 0) {
        show_window_context_menu(*this, event->globalPos());
        return;
    }

    m_pressed_tab = nullptr;
    if (auto* tab = m_tab_widget->tab(tab_index))
        execute_context_menu(*tab->context_menu(), event->globalPos());
}

void TabBar::dragEnterEvent(QDragEnterEvent* event)
{
    if (!m_tab_widget || !target_can_accept_tab_drop(*m_tab_widget, *event)) {
        event->ignore();
        return;
    }

    event->setDropAction(Qt::MoveAction);
    event->accept();
}

void TabBar::dragLeaveEvent(QDragLeaveEvent* event)
{
    hide_drop_preview();
    QTabBar::dragLeaveEvent(event);
}

void TabBar::dragMoveEvent(QDragMoveEvent* event)
{
    if (!m_tab_widget || !target_can_accept_tab_drop(*m_tab_widget, *event)) {
        hide_drop_preview();
        event->ignore();
        return;
    }

    update_drop_preview(event->position().toPoint());
    event->setDropAction(Qt::MoveAction);
    event->accept();
}

void TabBar::dropEvent(QDropEvent* event)
{
    if (!m_tab_widget || !target_can_accept_tab_drop(*m_tab_widget, *event)) {
        hide_drop_preview();
        event->ignore();
        return;
    }

    s_pending_tab_drop_target = m_tab_widget;
    s_pending_tab_drop_index = drop_index_at(event->position().toPoint());

    // NB: The drop preview stays up until the tab has actually moved, so the other tabs never jump back to their old
    //     places first.
    event->setDropAction(Qt::MoveAction);
    event->accept();
}

bool TabBar::eventFilter(QObject* watched, QEvent* event)
{
    if (event->type() == QEvent::MouseButtonPress && qobject_cast<TabBarButton*>(watched))
        m_wheel_scroll_animation->stop();

    // NB: Qt drops the pointer's moves over the microphone and camera indicators rather than passing them on to the tab
    //     bar, so the indicators keep their tab hovered like the buttons do.
    auto hovered_tab_for_button = [this](QObject* button) {
        for (int index = 0; index < count(); ++index) {
            if (tab_audio_button(index) == button || tab_close_button(index) == button || microphone_indicator(index) == button || camera_indicator(index) == button)
                return index;
        }
        return -1;
    };

    if (auto hovered_tab = hovered_tab_for_button(watched); hovered_tab >= 0) {
        if (event->type() == QEvent::Enter || event->type() == QEvent::MouseMove) {
            set_hovered_tab_index(hovered_tab);
        } else if (event->type() == QEvent::Leave) {
            auto cursor_position = mapFromGlobal(QCursor::pos());
            set_hovered_tab_index(tab_index_at(cursor_position));
        }
    }

    return QTabBar::eventFilter(watched, event);
}

void TabBar::mousePressEvent(QMouseEvent* event)
{
    m_wheel_scroll_animation->stop();
    auto pressed_tab = tab_index_at(event->pos());
    m_pressed_tab = (m_tab_widget && pressed_tab >= 0) ? m_tab_widget->tab(pressed_tab) : nullptr;

    if (pressed_tab >= 0) {
        auto rect_of_current_tab = visual_tab_rect(pressed_tab);
        m_position_in_selected_tab_while_dragging = event->pos() - rect_of_current_tab.topLeft();
        m_drag_start_position = event->pos();
    }

    // NB: QTabBar finds the pressed tab without our scroll offset, so we select it ourselves.
    if (pressed_tab >= 0 && event->button() == Qt::LeftButton) {
        setCurrentIndex(pressed_tab);
    } else if (event->button() == Qt::LeftButton && start_window_move()) {
        event->accept();
        return;
    }

    if (m_pressed_tab)
        event->accept();
    else
        event->ignore();
}

void TabBar::mouseMoveEvent(QMouseEvent* event)
{
    if (m_strip_drag_card) {
        update_strip_drag(event->pos());
        event->accept();
        return;
    }

    set_hovered_tab_index(tab_index_at(event->pos()));

    if (count() == 0) {
        if (tab_layout() == TabLayout::Horizontal)
            QTabBar::mouseMoveEvent(event);
        return;
    }

    if (m_pressed_tab && event->buttons().testFlag(Qt::LeftButton)) {
        auto pressed_tab_index = m_tab_widget ? m_tab_widget->index_of(m_pressed_tab) : -1;
        if (pressed_tab_index < 0 || pressed_tab_index != currentIndex()) {
            m_pressed_tab = nullptr;
        } else if ((event->pos() - m_drag_start_position).manhattanLength() >= TAB_DRAG_START_DISTANCE) {
            start_tab_drag(pressed_tab_index);
            event->accept();
            return;
        }
    }

    if (m_pressed_tab)
        event->accept();
    else
        event->ignore();
}

void TabBar::enterEvent(QEnterEvent* event)
{
    m_tab_width_unlock_timer->stop();
    QTabBar::enterEvent(event);
}

void TabBar::leaveEvent(QEvent* event)
{
    if (m_locked_tab_width.has_value())
        m_tab_width_unlock_timer->start();

    set_hovered_tab_index(-1);
    QTabBar::leaveEvent(event);
}

void TabBar::mouseReleaseEvent(QMouseEvent* event)
{
    if (m_strip_drag_card && event->button() == Qt::LeftButton) {
        auto dragged_tab = s_active_tab_dragged_tab;
        auto drop_index = drop_index_at(event->pos());
        end_strip_drag();
        if (auto* source_window = qobject_cast<BrowserWindow*>(window()); source_window && dragged_tab) {
            if (auto current_index = source_window->tab_index(dragged_tab); current_index >= 0)
                source_window->move_tab_to_window(current_index, *source_window, drop_index);
        }
        clear_drop_preview();
        event->accept();
        return;
    }

    auto pressed_tab = m_pressed_tab;
    m_pressed_tab = nullptr;

    if (event->button() == Qt::MiddleButton && pressed_tab && m_tab_widget) {
        if (auto index = m_tab_widget->index_of(pressed_tab); index >= 0 && tab_index_at(event->pos()) == index) {
            lock_tab_widths();
            emit tabCloseRequested(index);
            event->accept();
            return;
        }
    }

    if (tab_layout() == TabLayout::Horizontal)
        QTabBar::mouseReleaseEvent(event);

    if (pressed_tab)
        event->accept();
}

void TabBar::mouseDoubleClickEvent(QMouseEvent* event)
{
    if (window_has_chrome_in_titlebar(*this) && tab_index_at(event->pos()) < 0 && event->button() == Qt::LeftButton) {
        toggle_window_maximized();
        event->accept();
        return;
    }

    QTabBar::mouseDoubleClickEvent(event);
}

void TabBar::wheelEvent(QWheelEvent* event)
{
    // Scrolling moves the tabs when they overflow, and never switches tabs.
    auto scroll_limit = max_scroll_offset();
    if (scroll_limit <= 0) {
        event->ignore();
        return;
    }

    auto is_horizontal = tab_layout() == TabLayout::Horizontal;
    // NB: On a horizontal strip, both a vertical wheel and a sideways swipe scroll the tabs.
    auto dominant_delta = [&](QPoint delta) {
        if (!is_horizontal)
            return delta.y();
        return abs(delta.x()) > abs(delta.y()) ? delta.x() : delta.y();
    };
    auto pixel_delta = dominant_delta(event->pixelDelta());
    auto angle_delta = dominant_delta(event->angleDelta());

    auto animate = is_horizontal && !wheel_event_scrolls_continuously(*event) && !SystemAppearance::prefers_reduced_motion();
    // NB: A wheel tick adds to the pending destination so reversing the wheel subtracts from the remaining travel.
    auto previous_destination = animate ? min(m_wheel_scroll_animation->destination_offset(), scroll_limit) : m_scroll_offset;
    auto destination = previous_destination;
    if (pixel_delta != 0) {
        destination -= pixel_delta;
    } else if (angle_delta != 0) {
        auto scroll_delta = angle_delta * (is_horizontal ? HORIZONTAL_TAB_STRIP_WHEEL_SCROLL_STEP : VERTICAL_TAB_HEIGHT) / 120;
        if (scroll_delta == 0)
            scroll_delta = angle_delta > 0 ? 1 : -1;
        destination -= scroll_delta;
    }

    if (!animate && (destination != previous_destination || event->phase() == Qt::ScrollBegin))
        m_wheel_scroll_animation->stop();
    destination = clamp(destination, 0, scroll_limit);
    if (destination == previous_destination) {
        event->ignore();
        return;
    }

    if (animate)
        m_wheel_scroll_animation->scroll_to(destination);
    else
        set_scroll_offset(destination);
    event->accept();
}

Optional<int> TabBar::dragged_tab_index() const
{
    if (!m_tab_widget || s_active_tab_drag_source != m_tab_widget || !s_active_tab_dragged_tab || s_dragged_tab_has_own_window)
        return {};
    if (auto index = m_tab_widget->index_of(s_active_tab_dragged_tab); index >= 0)
        return index;
    return {};
}

bool TabBar::dragging_pinned_tab() const
{
    return s_active_tab_dragged_tab && s_active_tab_dragged_tab->is_pinned();
}

// Where the tab at a position sits once a tab dragged in from another window takes the slot in its own group. That tab
// needs a gap of its own. Vertical tabs make room by moving the tabs after the gap down. The horizontal strip grows to
// hold it, up to the width available to the tabs. The pinned tiles keep their width, and the unpinned tabs narrow only
// once the strip can not grow any further.
QRect TabBar::incoming_drop_layout_rect(int position, int slot) const
{
    if (count() == 0)
        return {};

    auto pinned_count = pinned_tab_count() + (dragging_pinned_tab() ? 1 : 0);
    if (tab_layout() != TabLayout::Horizontal)
        return vertical_tab_rect(position, pinned_region_for(pinned_count));

    // The pinned tab that comes in keeps the width it has in its own window.
    auto incoming_pinned_tab_width = HORIZONTAL_PINNED_TAB_WIDTH;
    if (dragging_pinned_tab() && s_active_tab_drag_source) {
        if (auto index = s_active_tab_drag_source->index_of(s_active_tab_dragged_tab); index >= 0)
            incoming_pinned_tab_width = s_active_tab_drag_source->tab_bar()->horizontal_pinned_tab_width(index);
    }
    auto pinned_place_width = [&](int place) {
        if (place == slot)
            return incoming_pinned_tab_width;
        return horizontal_pinned_tab_width(place < slot ? place : place - 1);
    };
    auto pinned_width = horizontal_pinned_tabs_width() + (dragging_pinned_tab() ? incoming_pinned_tab_width : 0);

    auto unpinned_count = count() + 1 - pinned_count;
    auto first_tab_rect = visual_tab_rect(0);
    auto strip_width = visual_tab_rect(count() - 1).right() + 1 - first_tab_rect.left() - (2 * HORIZONTAL_TAB_END_ROOM);
    auto available_width = (m_available_width > 0 ? m_available_width : width()) - (2 * HORIZONTAL_TAB_END_ROOM);
    auto widest_strip_width = pinned_width + (unpinned_count * m_locked_tab_width.value_or(HORIZONTAL_TAB_MAX_WIDTH));
    strip_width = max(strip_width, min(widest_strip_width, available_width));
    auto width_for_unpinned_tabs = strip_width - pinned_width;
    auto configured_min_width = static_cast<qreal>(horizontal_tab_min_width_from_preset(available_width));
    qreal unpinned_width = unpinned_count > 0 ? max(configured_min_width, static_cast<qreal>(width_for_unpinned_tabs) / unpinned_count) : 0.0;

    qreal left = first_tab_rect.left() + HORIZONTAL_TAB_END_ROOM + (max(0, position - pinned_count) * unpinned_width);
    for (int place = 0; place < min(position, pinned_count); ++place)
        left += pinned_place_width(place);
    qreal width = position < pinned_count ? pinned_place_width(position) : unpinned_width;
    // NB: The first and last places also take room for their feet at the ends of the tab bar.
    if (position == 0) {
        left -= HORIZONTAL_TAB_END_ROOM;
        width += HORIZONTAL_TAB_END_ROOM;
    }
    if (position == count())
        width += HORIZONTAL_TAB_END_ROOM;
    return QRectF { left, static_cast<qreal>(first_tab_rect.top()), width, static_cast<qreal>(first_tab_rect.height()) }.toRect();
}

// Returns the index that a tab dropped at the given position ends up at.
int TabBar::drop_slot_at(QPoint const& position) const
{
    if (count() == 0)
        return 0;

    // A drag never moves a tab across the boundary between the pinned and unpinned tabs, so only the dragged tab's own
    // group has slots for it. Of those, the slot is the one whose place is nearest.
    auto pinned_count = pinned_tab_count();
    auto dragging_pinned = dragging_pinned_tab();
    auto nearest_slot = [](int first_slot, int last_slot, QPointF point, auto const& rect_for_slot) {
        auto best_slot = first_slot;
        auto best_distance = NumericLimits<qreal>::max();
        for (auto slot = first_slot; slot <= last_slot; ++slot) {
            auto offset = QRectF(rect_for_slot(slot)).center() - point;
            if (auto distance = QPointF::dotProduct(offset, offset); distance < best_distance) {
                best_distance = distance;
                best_slot = slot;
            }
        }
        return best_slot;
    };

    if (auto dragged_index = dragged_tab_index(); dragged_index.has_value()) {
        auto dragged_tab_rect = visual_tab_rect(*dragged_index);
        if (dragged_tab_rect.isEmpty())
            return *dragged_index;

        // Follow the center of the dragged tab rather than the cursor, so that a neighbor makes way once the dragged
        // tab covers half of it.
        auto center = QRectF(QPointF(position - m_position_in_selected_tab_while_dragging), QSizeF(dragged_tab_rect.size())).center();
        auto first_slot = dragging_pinned ? 0 : pinned_count;
        auto last_slot = dragging_pinned ? pinned_count - 1 : count() - 1;
        return nearest_slot(first_slot, last_slot, center, [this](int slot) { return visual_tab_rect(slot); });
    }

    auto first_slot = dragging_pinned ? 0 : pinned_count;
    auto last_slot = dragging_pinned ? pinned_count : count();
    return nearest_slot(first_slot, last_slot, QPointF(position), [this](int slot) { return incoming_drop_layout_rect(slot, slot); });
}

// Returns the index to insert a tab dropped at the given position at. It counts the dragged tab in its old place, as
// moving it out of the way comes first.
int TabBar::drop_index_at(QPoint const& position) const
{
    auto drop_slot = drop_slot_at(position);
    auto dragged_index = dragged_tab_index();
    return dragged_index.has_value() && drop_slot > *dragged_index ? drop_slot + 1 : drop_slot;
}

void TabBar::update_drop_preview(QPoint const& position)
{
    set_drop_slot(drop_slot_at(position));
}

void TabBar::hide_drop_preview()
{
    set_drop_slot({});
}

void TabBar::set_drop_slot(Optional<int> slot)
{
    if (m_drop_slot == slot)
        return;

    m_drop_slot = slot;
    m_drop_preview_start = current_drop_preview();
    m_drop_preview_target = drop_preview_for_slot(slot);
    m_drop_preview_progress = 0.0;
    m_drop_preview_animation->stop();
    // With reduced motion, the other tabs jump into place.
    m_drop_preview_animation->setDuration(SystemAppearance::prefers_reduced_motion() ? 0 : DROP_PREVIEW_DURATION_MS);
    m_drop_preview_animation->start();
}

void TabBar::clear_drop_preview()
{
    m_drop_preview_animation->stop();
    auto strip_had_grown = current_strip_growth() != 0;
    m_drop_slot = {};
    m_drop_preview_start = {};
    m_drop_preview_target = {};
    m_drop_preview_progress = 1.0;
    updateGeometry();
    if (strip_had_grown && m_tab_widget && tab_layout() == TabLayout::Horizontal)
        m_tab_widget->update_tab_layout();
    update_tab_button_geometry();
    update();
}

TabBar::DropPreview TabBar::drop_preview_for_slot(Optional<int> slot) const
{
    DropPreview preview;
    preview.tab_shifts.resize(count());
    if (!slot.has_value())
        return preview;

    auto move_to = [&](int index, QRect const& target) {
        auto tab_rect = visual_tab_rect(index);
        preview.tab_shifts[index] = {
            .x_offset = static_cast<qreal>(target.left() - tab_rect.left()),
            .y_offset = static_cast<qreal>(target.top() - tab_rect.top()),
            .width_delta = static_cast<qreal>(target.width() - tab_rect.width()),
            .height_delta = static_cast<qreal>(target.height() - tab_rect.height()),
        };
    };

    // The tabs between the dragged tab and its drop slot move over by one place to fill the dragged tab's place.
    if (auto dragged_index = dragged_tab_index(); dragged_index.has_value()) {
        if (tab_layout() != TabLayout::Horizontal) {
            for (int index = *dragged_index + 1; index <= *slot; ++index)
                move_to(index, visual_tab_rect(index - 1));
            for (int index = *slot; index < *dragged_index; ++index)
                move_to(index, visual_tab_rect(index + 1));
            return preview;
        }

        // Horizontal tabs differ in width, so each keeps its own and moves by the width of the dragged tab.
        auto body_rect = [&](int index) {
            auto end_room = settled_horizontal_tab_end_room(index, count());
            return QRectF(visual_tab_rect(index)).adjusted(end_room.left, 0, -end_room.right, 0);
        };
        auto dragged_tab_width = body_rect(*dragged_index).width();
        auto move_by_dragged_tab_width = [&](int index, int place) {
            auto end_room = settled_horizontal_tab_end_room(place, count());
            auto offset = place < index ? -dragged_tab_width : dragged_tab_width;
            move_to(index, body_rect(index).translated(offset, 0).adjusted(-end_room.left, 0, end_room.right, 0).toRect());
        };
        for (int index = *dragged_index + 1; index <= *slot; ++index)
            move_by_dragged_tab_width(index, index - 1);
        for (int index = *slot; index < *dragged_index; ++index)
            move_by_dragged_tab_width(index, index + 1);
        return preview;
    }

    // A tab dragged in from another window opens a gap at its slot.
    for (int index = 0; index < count(); ++index)
        move_to(index, incoming_drop_layout_rect(index < *slot ? index : index + 1, *slot));
    if (tab_layout() != TabLayout::Horizontal) {
        auto region = pinned_region();
        auto incoming_region = pinned_region_for(region.count + (dragging_pinned_tab() ? 1 : 0));
        preview.pinned_region_growth = incoming_region.height - region.height;
        preview.strip_growth = preview.pinned_region_growth + (dragging_pinned_tab() ? 0 : VERTICAL_TAB_HEIGHT);
    } else if (count() > 0) {
        preview.strip_growth = max(0, incoming_drop_layout_rect(count(), *slot).right() - visual_tab_rect(count() - 1).right());
    }
    return preview;
}

TabBar::DropPreview TabBar::current_drop_preview() const
{
    DropPreview preview;
    for (int index = 0; index < count(); ++index)
        preview.tab_shifts.append(current_tab_shift(index));
    preview.strip_growth = current_strip_growth();
    preview.pinned_region_growth = current_pinned_region_growth();
    return preview;
}

TabBar::TabShift TabBar::current_tab_shift(int index) const
{
    auto shift_in = [index](DropPreview const& preview) {
        if (index < 0 || static_cast<size_t>(index) >= preview.tab_shifts.size())
            return TabShift {};
        return preview.tab_shifts[index];
    };

    auto start = shift_in(m_drop_preview_start);
    auto target = shift_in(m_drop_preview_target);
    auto interpolate = [this](qreal from, qreal to) { return from + ((to - from) * m_drop_preview_progress); };
    return {
        .x_offset = interpolate(start.x_offset, target.x_offset),
        .y_offset = interpolate(start.y_offset, target.y_offset),
        .width_delta = interpolate(start.width_delta, target.width_delta),
        .height_delta = interpolate(start.height_delta, target.height_delta),
    };
}

qreal TabBar::current_strip_growth() const
{
    auto start = m_drop_preview_start.strip_growth;
    return start + ((m_drop_preview_target.strip_growth - start) * m_drop_preview_progress);
}

qreal TabBar::current_pinned_region_growth() const
{
    auto start = m_drop_preview_start.pinned_region_growth;
    return start + ((m_drop_preview_target.pinned_region_growth - start) * m_drop_preview_progress);
}

// Returns where a tab is drawn, which differs from its place in the layout while tabs move aside for a dragged tab.
void TabBar::update_layout_animation()
{
    if (!m_tab_widget || tab_layout() != TabLayout::Horizontal)
        return;

    HashMap<Tab const*, QRect> targets;
    HashMap<Tab const*, HorizontalTabEndRoom> target_end_rooms;
    for (int index = 0; index < count(); ++index) {
        if (auto* tab = m_tab_widget->tab(index)) {
            targets.set(tab, horizontal_tab_rect_in_strip(*this, index));
            target_end_rooms.set(tab, settled_horizontal_tab_end_room(index, count()));
        }
    }

    // Only opening and closing tabs move the others. Resizing the window or a title changing does not.
    auto tabs_were_added_or_removed = count() != m_settled_tab_count && m_settled_tab_count > 0;
    auto can_animate = isVisible() && !dragged_tab_index().has_value() && !m_drop_slot.has_value() && !SystemAppearance::prefers_reduced_motion();
    // NB: A closing tab shrinks away only while the tabs move to close the gap it leaves.
    if (tabs_were_added_or_removed && !(count() < m_settled_tab_count && can_animate))
        m_closing_tab.clear();
    if (tabs_were_added_or_removed && can_animate) {
        HashMap<Tab const*, QRect> start_rects;
        HashMap<Tab const*, HorizontalTabEndRoom> start_end_rooms;
        HashTable<Tab const*> opening_tabs;
        for (auto const& [tab, target] : targets) {
            // A tab starts where it is drawn now, or as nothing at its place if it is new.
            auto settled = m_settled_tab_rects.get(tab);
            if (!settled.has_value()) {
                start_rects.set(tab, QRect { target.left(), target.top(), 0, target.height() });
                start_end_rooms.set(tab, *target_end_rooms.get(tab));
                opening_tabs.set(tab);
                continue;
            }
            // NB: A tab that was still opening keeps opening.
            if (m_layout_animation_progress < 1.0 && m_opening_tabs.contains(tab))
                opening_tabs.set(tab);
            // NB: A tab that becomes or stops being the first or last one gains or loses the room at the end of the strip
            //     as it moves, so what of it is drawn stays in place.
            auto settled_end_room = m_settled_tab_end_rooms.get(tab).value_or({});
            auto start_end_room = m_layout_animation_start_end_rooms.get(tab);
            if (m_layout_animation_progress < 1.0 && start_end_room.has_value()) {
                auto p = m_layout_animation_progress;
                start_end_rooms.set(tab, { start_end_room->left + ((settled_end_room.left - start_end_room->left) * p), start_end_room->right + ((settled_end_room.right - start_end_room->right) * p) });
            } else {
                start_end_rooms.set(tab, settled_end_room);
            }
            auto start = m_layout_animation_start_rects.get(tab);
            if (m_layout_animation_progress < 1.0 && start.has_value()) {
                auto p = m_layout_animation_progress;
                auto mix = [p](int a, int b) { return qRound(a + ((b - a) * p)); };
                start_rects.set(tab, QRect { mix(start->left(), settled->left()), mix(start->top(), settled->top()), mix(start->width(), settled->width()), mix(start->height(), settled->height()) });
            } else {
                start_rects.set(tab, *settled);
            }
        }
        m_layout_animation_start_rects = AK::move(start_rects);
        m_layout_animation_start_end_rooms = AK::move(start_end_rooms);
        m_opening_tabs = AK::move(opening_tabs);
        m_layout_animation_progress = 0.0;
        m_layout_animation->stop();
        m_layout_animation->start();
    } else {
        m_opening_tabs.remove_all_matching([&](auto* tab) { return !targets.contains(tab); });
    }

    m_settled_tab_rects = AK::move(targets);
    m_settled_tab_end_rooms = AK::move(target_end_rooms);
    m_settled_tab_count = count();
}

QRect TabBar::animated_tab_rect(int index, QRect const& target) const
{
    if (m_layout_animation_progress >= 1.0 || !m_tab_widget || tab_layout() != TabLayout::Horizontal)
        return target;
    auto* tab = m_tab_widget->tab(index);
    if (!tab)
        return target;
    auto start = m_layout_animation_start_rects.get(tab);
    if (!start.has_value())
        return target;

    // NB: The start is where the tab was in the tab bar, before any scrolling.
    auto from = start->translated(-m_scroll_offset, 0).adjusted(0, HORIZONTAL_TAB_TOP_INSET, 0, 0);
    auto p = m_layout_animation_progress;
    auto mix = [p](int a, int b) { return qRound(a + ((b - a) * p)); };
    return { mix(from.left(), target.left()), mix(from.top(), target.top()), mix(from.width(), target.width()), mix(from.height(), target.height()) };
}

HorizontalTabEndRoom TabBar::horizontal_tab_end_room(int index) const
{
    auto settled = settled_horizontal_tab_end_room(index, count());
    if (m_layout_animation_progress >= 1.0 || !m_tab_widget)
        return settled;
    auto* tab = m_tab_widget->tab(index);
    if (!tab)
        return settled;
    auto start = m_layout_animation_start_end_rooms.get(tab);
    if (!start.has_value())
        return settled;
    auto p = m_layout_animation_progress;
    return { start->left + ((settled.left - start->left) * p), start->right + ((settled.right - start->right) * p) };
}

void TabBar::did_replace_tab(Tab const& old_tab, Tab& new_tab)
{
    for (auto* tab : { &m_previously_selected_tab, &m_pressed_tab }) {
        if (*tab == &old_tab)
            *tab = &new_tab;
    }

    // The tab that stands in for the old one is where the old one was, so the next change of the strip doesn't animate
    // it as a new tab.
    auto move_entry = [&](auto& map) {
        if (auto value = map.take(&old_tab); value.has_value())
            map.set(&new_tab, value.release_value());
    };
    move_entry(m_settled_tab_rects);
    move_entry(m_settled_tab_end_rooms);
    move_entry(m_layout_animation_start_rects);
    move_entry(m_layout_animation_start_end_rooms);
    if (m_opening_tabs.remove(&old_tab))
        m_opening_tabs.set(&new_tab);

    // The old tab's indicators go with it, which no removal or insertion of a tab reports here.
    update_capture_indicators();
}

void TabBar::prepare_for_tab_removal(int index)
{
    m_closing_tab.clear();
    if (tab_layout() != TabLayout::Horizontal || !isVisible() || SystemAppearance::prefers_reduced_motion() || dragged_tab_index().has_value() || count() <= 1)
        return;
    auto rect = shifted_tab_rect(index);
    if (rect.isEmpty())
        return;

    auto device_pixel_ratio = devicePixelRatioF();
    QPixmap image(rect.size() * device_pixel_ratio);
    image.setDevicePixelRatio(device_pixel_ratio);
    image.fill(Qt::transparent);
    {
        // NB: The closing tab is pictured as it looks unselected, and without its buttons, so that only the tab the
        //     selection moves to looks selected as it fades out.
        QPainter painter(&image);
        m_tab_painted_unselected = index;
        render(&painter, QPoint(), QRegion(rect), {});
        m_tab_painted_unselected = -1;
    }
    m_closing_tab = ClosingTab { AK::move(image), rect.translated(m_scroll_offset, 0) };
}

// The closing tab shrinks toward its start as the tabs after it close the gap.
QRect TabBar::closing_tab_rect() const
{
    if (!m_closing_tab.has_value() || m_layout_animation_progress >= 1.0)
        return {};
    auto rect = m_closing_tab->rect.translated(-m_scroll_offset, 0);
    rect.setWidth(qRound(rect.width() * (1.0 - m_layout_animation_progress)));
    return rect;
}

// NB: Only a tab that opens grows in. The tabs that widen to fill the room a closing tab leaves lay out their contents
//     at the width they have on each frame, and keep showing their buttons.
bool TabBar::is_growing_horizontal_tab(int index, QRect const& tab_rect) const
{
    auto* tab = m_tab_widget ? m_tab_widget->tab(index) : nullptr;
    if (!tab || !m_opening_tabs.contains(tab))
        return false;
    return tab_rect.width() < visual_tab_rect(index).width();
}

// How selected a tab looks, while the selection cross-fades from one tab to another.
qreal TabBar::selection_of(int index) const
{
    if (index == m_tab_painted_unselected)
        return 0.0;
    auto previously_selected_index = m_previously_selected_tab && m_tab_widget ? m_tab_widget->index_of(m_previously_selected_tab) : -1;
    if (index == currentIndex())
        return m_selection_animation->state() == QAbstractAnimation::Running ? m_selection_progress : 1.0;
    if (index == previously_selected_index)
        return 1.0 - m_selection_progress;
    return 0.0;
}

// A horizontal tab's content is padded within its card, or within its body once it is selected. It moves between the
// two as the selection cross-fades.
QRectF TabBar::horizontal_tab_contents_rect(int index, QRect const& tab_rect) const
{
    // NB: A tab's contents keep their place as it is selected, while only its background grows around them.
    auto end_room = horizontal_tab_end_room(index);
    auto card = horizontal_tab_card_shape_rect(QRectF(tab_rect), end_room);
    auto padding_scale = horizontal_tab_padding_scale(QRectF(tab_rect), end_room);
    return card.adjusted(HORIZONTAL_TAB_CONTENT_LEFT_PADDING * padding_scale, 0, -HORIZONTAL_TAB_CONTENT_RIGHT_PADDING * padding_scale, 0);
}

int TabBar::horizontal_tabs_end_offset() const
{
    // NB: The strip also ends further along while it grows to hold a tab dragged in from another window.
    auto drop_preview_growth = qRound(current_strip_growth());
    if (count() == 0 || m_layout_animation_progress >= 1.0)
        return drop_preview_growth;
    // NB: A tab that opens starts out as nothing, so the tab before it may end further along.
    auto animated_end = closing_tab_rect().isEmpty() ? NumericLimits<int>::min() : closing_tab_rect().right();
    auto settled_end = NumericLimits<int>::min();
    for (int index = 0; index < count(); ++index) {
        auto target = visual_tab_rect(index);
        animated_end = max(animated_end, animated_tab_rect(index, target).right());
        settled_end = max(settled_end, target.right());
    }
    return animated_end - settled_end + drop_preview_growth;
}

QRect TabBar::shifted_tab_rect(int index) const
{
    auto tab_rect = animated_tab_rect(index, visual_tab_rect(index));
    auto shift = current_tab_shift(index);
    return {
        qRound(tab_rect.left() + shift.x_offset),
        qRound(tab_rect.top() + shift.y_offset),
        qRound(tab_rect.width() + shift.width_delta),
        qRound(tab_rect.height() + shift.height_delta),
    };
}

// The card a dragged tab is drawn as. A horizontal tab's card is the selected tab's body, which starts a little below
// the top of the tab, and leaves out the room for its foot at either end of the strip. A vertical tab's card is the
// selected tab's own card, which is inset from the tab's row.
QRect TabBar::tab_drag_card_rect(int index) const
{
    auto tab_rect = visual_tab_rect(index);
    switch (tab_layout()) {
    case TabLayout::Horizontal:
        return horizontal_selected_tab_body_rect(QRectF(tab_rect), horizontal_tab_end_room(index)).toAlignedRect();
    case TabLayout::VerticalCollapsed:
        return collapsed_vertical_tab_shape_rect(tab_rect);
    case TabLayout::VerticalExpanded:
        return tab_card_shape_rect(tab_rect);
    }
    VERIFY_NOT_REACHED();
}

qreal TabBar::tab_drag_card_radius() const
{
    switch (tab_layout()) {
    case TabLayout::Horizontal:
        return HORIZONTAL_SELECTED_TAB_RADIUS;
    case TabLayout::VerticalCollapsed:
        return COLLAPSED_VERTICAL_TAB_RADIUS;
    case TabLayout::VerticalExpanded:
        return VERTICAL_TAB_RADIUS;
    }
    VERIFY_NOT_REACHED();
}

QPixmap TabBar::render_tab_drag_pixmap(int index)
{
    auto tab_rect = tab_drag_card_rect(index);
    auto radius = tab_drag_card_radius();
    auto device_pixel_ratio = devicePixelRatioF();
    auto dark = Theme::is_dark(*this);

    // The card: the tab on the toolbar color, rounded all around and outlined.
    QPixmap card(tab_rect.size() * device_pixel_ratio);
    card.setDevicePixelRatio(device_pixel_ratio);
    card.fill(Qt::transparent);
    {
        QPainter painter(&card);
        painter.setRenderHint(QPainter::Antialiasing);
        QPainterPath shape;
        shape.addRoundedRect(QRectF(QPointF(), tab_rect.size()), radius, radius);
        painter.setClipPath(shape);
        painter.fillPath(shape, Theme::chrome(*this).toolbar);
        m_rendering_drag_image = true;
        render(&painter, QPoint(), QRegion(tab_rect), QWidget::DrawChildren);
        m_rendering_drag_image = false;
        painter.setClipping(false);
        painter.setPen(QPen(dark ? QColor(255, 255, 255, 26) : QColor(0, 0, 0, 36), 1));
        painter.setBrush(Qt::NoBrush);
        painter.drawRoundedRect(QRectF(QPointF(), tab_rect.size()).adjusted(0.5, 0.5, -0.5, -0.5), radius - 0.5, radius - 0.5);
    }

    // The card casts a tight shadow and a wider, softer one beneath it.
    auto image_size = tab_rect.size() + QSize(2 * TAB_DRAG_IMAGE_MARGIN, 2 * TAB_DRAG_IMAGE_MARGIN);
    QPixmap lifted(image_size * device_pixel_ratio);
    lifted.setDevicePixelRatio(device_pixel_ratio);
    lifted.fill(Qt::transparent);
    struct Shadow {
        qreal blur;
        qreal offset;
        qreal alpha;
    };
    Array<Shadow, 2> const shadows { Shadow { 16, 6, dark ? 0.30 : 0.12 }, Shadow { 2, 1, dark ? 0.36 : 0.18 } };
    for (auto const& shadow : shadows) {
        QGraphicsScene scene;
        auto* item = scene.addPixmap(card);
        auto* effect = new QGraphicsDropShadowEffect;
        effect->setBlurRadius(ChromeStyle::drop_shadow_blur_radius(shadow.blur));
        effect->setOffset(0, shadow.offset);
        effect->setColor(QColor(0, 0, 0, qRound(shadow.alpha * 255)));
        item->setGraphicsEffect(effect);
        auto source = QRectF(-TAB_DRAG_IMAGE_MARGIN, -TAB_DRAG_IMAGE_MARGIN, image_size.width(), image_size.height());
        QPainter painter(&lifted);
        painter.setRenderHint(QPainter::Antialiasing);
        scene.render(&painter, QRectF(QPointF(), image_size), source);
    }
    return lifted;
}

void TabBar::start_tab_drag(int index)
{
    if (!m_tab_widget || !m_tab_widget->tab(index))
        return;

    start_strip_drag(index);
}

// The tab comes loose from its strip and follows the pointer freely, until it is dropped on a tab strip or, anywhere
// else, opens in a window of its own.
void TabBar::drag_tab_loose(Tab& tab, QPixmap card)
{
    hide_drop_preview();

    QPointer<TabBar> tab_bar = this;
    QPointer<Tab> dragged_tab = &tab;
    auto* drag = new QDrag(QApplication::instance());
    auto* mime_data = new QMimeData;
    mime_data->setData(LADYBIRD_TAB_MIME_TYPE, QByteArray {});
    drag->setMimeData(mime_data);
    drag->setPixmap(card);
    drag->setHotSpot(tab_drag_hot_spot());

    s_active_tab_drag_source = m_tab_widget;
    s_active_tab_dragged_tab = dragged_tab;
    s_pending_tab_drop_target = nullptr;
    s_pending_tab_drop_index = -1;
    update_tab_button_geometry();
    update();

    TabDragCancellationFilter cancellation_filter;

    // Qt installs its own drag event filter in exec(). Install ours afterward so Escape is observed before Qt consumes it.
    QTimer::singleShot(0, &cancellation_filter, [&cancellation_filter]() {
        QApplication::instance()->installEventFilter(&cancellation_filter);
    });

#if defined(AK_OS_MACOS)
    auto action = execute_appkit_tab_drag(*this, *drag);
#else
    auto action = drag->exec(Qt::MoveAction, Qt::MoveAction);
#endif
    QApplication::instance()->removeEventFilter(&cancellation_filter);

    // NB: On Wayland, a drag dropped where no window takes it ends just as one canceled with Escape does, and the
    //     compositor keeps the Escape key to itself. A tab dropped away from every tab strip is detached, as it is
    //     elsewhere, so a drag canceled there with Escape detaches its tab too.
    auto was_canceled = cancellation_filter.was_canceled();

    auto drop_target = s_pending_tab_drop_target;

    // The drag runs an event loop of its own, in which a page can close the window this tab bar is in.
    if (!tab_bar) {
        s_active_tab_drag_source = nullptr;
        s_active_tab_dragged_tab = nullptr;
        s_pending_tab_drop_target = nullptr;
        s_pending_tab_drop_index = -1;
        if (drop_target)
            drop_target->tab_bar()->clear_drop_preview();
        return;
    }

    if (auto* source_window = qobject_cast<BrowserWindow*>(window()); source_window && dragged_tab) {
        if (auto current_index = source_window->tab_index(dragged_tab); current_index >= 0) {
            if (action == Qt::MoveAction && drop_target) {
                if (auto* target_window = qobject_cast<BrowserWindow*>(drop_target->window()))
                    source_window->move_tab_to_window(current_index, *target_window, s_pending_tab_drop_index);
            } else if (!drop_target && !was_canceled && m_tab_widget->count() > 1) {
                source_window->detach_tab_to_new_window(current_index, QCursor::pos());
            }
        }
    }

    s_active_tab_drag_source = nullptr;
    s_active_tab_dragged_tab = nullptr;
    s_pending_tab_drop_target = nullptr;
    s_pending_tab_drop_index = -1;
    m_pressed_tab = nullptr;

    // The dropped tab has taken its place in the target's layout by now, so the tabs can go back to their own places.
    clear_drop_preview();
    if (drop_target && drop_target != m_tab_widget)
        drop_target->tab_bar()->clear_drop_preview();
}

QPoint TabBar::tab_drag_hot_spot() const
{
    return m_position_in_selected_tab_while_dragging - m_tab_drag_card_offset + QPoint(TAB_DRAG_IMAGE_MARGIN, TAB_DRAG_IMAGE_MARGIN);
}

void TabBar::start_strip_drag(int index)
{
    // NB: The card is drawn once, before the tab is dragged, since the strip leaves a gap where the dragged tab is, and
    //     the other tabs move about it from then on. It shows the tab fully selected, even if the drag started while
    //     its selection was still fading in.
    if (m_selection_animation->state() == QAbstractAnimation::Running) {
        m_selection_animation->stop();
        m_selection_progress = 1.0;
        if (m_layout_animation_progress >= 1.0)
            m_previously_selected_tab = nullptr;
    }
    m_tab_drag_pixmap = render_tab_drag_pixmap(index);
    m_tab_drag_card_offset = tab_drag_card_rect(index).topLeft() - visual_tab_rect(index).topLeft();
    m_strip_drag_card = new TabDragCard(*window(), m_tab_drag_pixmap);

    s_active_tab_drag_source = m_tab_widget;
    s_active_tab_dragged_tab = m_tab_widget->tab(index);
    s_pending_tab_drop_target = nullptr;
    s_pending_tab_drop_index = -1;

    m_strip_drag_card->show();
    m_strip_drag_card->raise();
    auto cancel = [this] {
        end_strip_drag();
        clear_drop_preview();
    };
    connect(this, &TabBar::selection_changed, m_strip_drag_card, cancel);
    m_strip_drag_cancellation_filter = new TabDragCancellationFilter(*this, AK::move(cancel));
    QApplication::instance()->installEventFilter(m_strip_drag_cancellation_filter);

    update_tab_button_geometry();
    update();
    update_strip_drag(mapFromGlobal(QCursor::pos()));
}

void TabBar::update_strip_drag(QPoint position)
{
    auto dragged_tab = s_active_tab_dragged_tab;
    if (!dragged_tab || m_tab_widget->index_of(dragged_tab) < 0) {
        end_strip_drag();
        clear_drop_preview();
        return;
    }

    if (!m_tab_widget->tab_drop_area_contains(*this, position)) {
        auto card = m_tab_drag_pixmap;
        end_strip_drag();
        if (compositor_moves_dragged_windows())
            drag_tab_in_own_window(*dragged_tab);
        else
            drag_tab_loose(*dragged_tab, AK::move(card));
        return;
    }

    // The card follows the pointer along the strip, or in both directions across the grid of pinned tiles.
    auto card_rect = tab_drag_card_rect(m_tab_widget->index_of(dragged_tab));
    auto card_position = position - m_position_in_selected_tab_while_dragging + m_tab_drag_card_offset;
    if (tab_layout() == TabLayout::Horizontal)
        card_position.setY(card_rect.top());
    else if (!dragged_tab->is_pinned() || !pinned_tabs_are_tiles())
        card_position.setX(card_rect.left());
    m_strip_drag_card->move(mapTo(window(), card_position) - QPoint(TAB_DRAG_IMAGE_MARGIN, TAB_DRAG_IMAGE_MARGIN));
    update_drop_preview(position);
}

void TabBar::end_strip_drag()
{
    if (!m_strip_drag_card)
        return;

    delete m_strip_drag_card;
    m_strip_drag_card = nullptr;
    m_tab_drag_pixmap = {};
    // NB: This can run from within the filter itself, as Escape cancels the drag.
    m_strip_drag_cancellation_filter->deleteLater();
    QApplication::instance()->removeEventFilter(m_strip_drag_cancellation_filter);
    m_strip_drag_cancellation_filter = nullptr;

    s_active_tab_drag_source = nullptr;
    s_active_tab_dragged_tab = nullptr;
    m_pressed_tab = nullptr;
    update_tab_button_geometry();
    update();
}

// The tab leaves the strip in a window of its own, which the compositor moves with the pointer until it is dropped. A
// tab that is alone in its window takes the whole window along.
// NB: Qt attaches the window to the drag before it starts the drag, and Mutter only moves a window attached that early
//     once it is first shown. So there, a window that was already shown stays in place, though its tab still lands
//     wherever it is dropped.
void TabBar::drag_tab_in_own_window(Tab& tab)
{
    auto* source_window = qobject_cast<BrowserWindow*>(window());
    if (!source_window)
        return;

    hide_drop_preview();

    QPointer<Tab> dragged_tab = &tab;
    auto* dragged_window = source_window;
    if (m_tab_widget->count() > 1)
        dragged_window = &source_window->detach_tab_to_new_window(source_window->tab_index(&tab), QCursor::pos(), BrowserWindow::DetachedWindowFollowsPointer::Yes);

    auto& tab_widget = dragged_window->tab_widget();
    auto* tab_bar = tab_widget.tab_bar();
    auto tab_rect = tab_bar->visual_tab_rect(tab_widget.index_of(&tab));
    auto position_in_tab = QPoint(
        min(m_position_in_selected_tab_while_dragging.x(), tab_rect.width() - 1),
        min(m_position_in_selected_tab_while_dragging.y(), tab_rect.height() - 1));
    auto position_in_window = tab_bar->mapTo(dragged_window, tab_rect.topLeft() + position_in_tab);

    // NB: Qt has the compositor move the window this mime data names with the pointer, at this position in the window.
    QByteArray window_data;
    QDataStream window_stream(&window_data, QIODevice::WriteOnly);
    window_stream << reinterpret_cast<qintptr>(dragged_window->windowHandle());
    QByteArray position_data;
    QDataStream position_stream(&position_data, QIODevice::WriteOnly);
    position_stream << position_in_window;

    auto* mime_data = new QMimeData;
    mime_data->setData(LADYBIRD_TAB_MIME_TYPE, QByteArray {});
    mime_data->setData(QStringLiteral("application/x-qt-mainwindowdrag-window"), window_data);
    mime_data->setData(QStringLiteral("application/x-qt-mainwindowdrag-position"), position_data);

    // The window itself shows what is being dragged, so the drag has no image.
    QPixmap no_image(1, 1);
    no_image.fill(Qt::transparent);

    auto* drag = new QDrag(QApplication::instance());
    drag->setMimeData(mime_data);
    drag->setPixmap(no_image);

    s_active_tab_drag_source = &tab_widget;
    s_active_tab_dragged_tab = dragged_tab;
    s_dragged_tab_has_own_window = true;
    s_pending_tab_drop_target = nullptr;
    s_pending_tab_drop_index = -1;

    auto action = drag->exec(Qt::MoveAction, Qt::MoveAction);

    auto drop_target = s_pending_tab_drop_target;
    auto drop_index = s_pending_tab_drop_index;
    s_active_tab_drag_source = nullptr;
    s_active_tab_dragged_tab = nullptr;
    s_dragged_tab_has_own_window = false;
    s_pending_tab_drop_target = nullptr;
    s_pending_tab_drop_index = -1;

    // A tab dropped on another window's strip joins that window. Dropped anywhere else, it stays in its own window.
    // NB: Moving the window's last tab away closes the window, which may be the one this tab bar is in.
    // The drag runs an event loop of its own, in which the tab can move to another window, and its window close.
    auto* window_of_tab = dragged_tab ? qobject_cast<BrowserWindow*>(dragged_tab->window()) : nullptr;
    if (action == Qt::MoveAction && drop_target && window_of_tab && drop_target != &window_of_tab->tab_widget()) {
        if (auto* target_window = qobject_cast<BrowserWindow*>(drop_target->window())) {
            if (auto current_index = window_of_tab->tab_index(dragged_tab); current_index >= 0)
                window_of_tab->move_tab_to_window(current_index, *target_window, drop_index);
        }
    }
    if (drop_target)
        drop_target->tab_bar()->clear_drop_preview();
}

void TabBar::start_hover_animation(int tab_index, qreal target_progress)
{
    if (!m_hover_animation)
        return;

    if (tab_index < 0) {
        m_hover_animation->stop();
        m_hover_animation_tab_index = -1;
        m_hover_progress = 0.0;
        update();
        return;
    }

    m_hover_animation->stop();
    auto start_progress = (m_hover_animation_tab_index == tab_index) ? m_hover_progress : 0.0;
    m_hover_animation_tab_index = tab_index;
    m_hover_animation->setStartValue(start_progress);
    m_hover_animation->setEndValue(target_progress);
    m_hover_animation->start();
}

qreal TabBar::loading_ring_opacity(int index) const
{
    if (!m_tab_widget || index < 0 || index >= count())
        return 0;
    auto* tab = m_tab_widget->tab(index);
    return tab ? tab->loading_ring_opacity() : 0;
}

// The ring only needs repainting while a tab is loading and the tab bar can be seen.
void TabBar::update_loading_ring_animation()
{
    if (m_tab_widget && m_tab_widget->tab_updates_deferred())
        return;

    auto any_tab_loading = false;
    for (int index = 0; index < count() && !any_tab_loading; ++index)
        any_tab_loading = loading_ring_opacity(index) > 0;

    auto should_run = any_tab_loading && isVisible();
    if (should_run && m_loading_ring_animation->state() != QAbstractAnimation::Running)
        m_loading_ring_animation->start();
    else if (!should_run && m_loading_ring_animation->state() != QAbstractAnimation::Stopped)
        m_loading_ring_animation->stop();
    update();
}

TabBarButton* TabBar::tab_close_button(int index) const
{
    return tabData(index).value<TabButtons>().close;
}

void TabBar::set_tab_close_button(int index, TabBarButton* button)
{
    set_tab_button(index, &TabButtons::close, button);
}

TabBarButton* TabBar::tab_audio_button(int index) const
{
    return tabData(index).value<TabButtons>().audio;
}

void TabBar::set_tab_audio_button(int index, TabBarButton* button)
{
    set_tab_button(index, &TabButtons::audio, button);
}

void TabBar::set_tab_button(int index, TabBarButton* TabButtons::* member, TabBarButton* button)
{
    auto buttons = tabData(index).value<TabButtons>();
    auto*& slot = buttons.*member;
    if (slot) {
        slot->hide();
        slot->deleteLater();
    }
    if (button) {
        button->setParent(this);
        button->lower();
    }
    // NB: Qt elides each tab's title to position registered buttons. We position these buttons ourselves.
    slot = button;
    setTabData(index, QVariant::fromValue(buttons));
}

void TabBar::update_capture_indicators()
{
    if (m_tab_widget && m_tab_widget->tab_updates_deferred())
        return;

    auto indicators_changed = false;
    for (auto device : WebView::CAPTURE_DEVICES) {
        HashTable<Tab const*> capturing_tabs;
        for (int index = 0; index < count(); ++index) {
            if (auto* tab = m_tab_widget ? m_tab_widget->tab(index) : nullptr; tab && tab->is_loaded() && tab->view().tab_indicator_visible(WebView::tab_indicator_of(device)))
                capturing_tabs.set(tab);
        }

        auto& indicators = m_capture_indicators.ensure(device);
        indicators.remove_all_matching([&](Tab const* tab, TabCaptureIndicator* indicator) {
            if (capturing_tabs.contains(tab))
                return false;
            indicator->hide();
            indicator->deleteLater();
            indicators_changed = true;
            return true;
        });

        for (auto const* tab : capturing_tabs) {
            if (!indicators.contains(tab)) {
                indicators.set(tab, new TabCaptureIndicator(device, this));
                indicators_changed = true;
            }
        }
    }

    // NB: A horizontal tab with a microphone or a camera has a larger minimum width, and a pinned one with them and a
    //     speaker is wider (see tabSizeHint()).
    if (indicators_changed && tab_layout() == TabLayout::Horizontal) {
        if (m_tab_widget)
            m_tab_widget->update_tab_layout();
        refresh_tab_layout();
        return;
    }
    update_tab_button_geometry();
    update();
}

TabCaptureIndicator* TabBar::capture_indicator(int index, WebView::CaptureDevice device) const
{
    auto* tab = m_tab_widget ? m_tab_widget->tab(index) : nullptr;
    if (!tab)
        return nullptr;
    auto indicators = m_capture_indicators.get(device);
    if (!indicators.has_value())
        return nullptr;
    return indicators->get(tab).value_or(nullptr);
}

int TabBar::capture_indicator_count(int index) const
{
    auto indicator_count = 0;
    for (auto device : WebView::CAPTURE_DEVICES) {
        if (capture_indicator(index, device))
            ++indicator_count;
    }
    return indicator_count;
}

// The width of the tabs, which the bar reaches past on the page's side, where the selected tab joins the page's frame.
int TabBar::vertical_bar_width() const
{
    auto tab_width = vertical_tab_width(m_available_width, tab_layout());
    if (auto bar_width = width(); bar_width > 0)
        return min(bar_width, tab_width);
    return tab_width;
}

int TabBar::vertical_tabs_left() const
{
    return vertical_tabs_are_on_right() ? max(0, width() - vertical_bar_width()) : 0;
}

TabBar::PinnedRegion TabBar::pinned_region() const
{
    return pinned_region_for(pinned_tab_count());
}

TabBar::PinnedRegion TabBar::pinned_region_for(int pinned_count) const
{
    PinnedRegion region;
    if (tab_layout() == TabLayout::Horizontal)
        return region;

    region.count = pinned_count;
    if (region.count == 0)
        return region;

    auto bar_width = vertical_bar_width();
    if (!pinned_tabs_are_tiles()) {
        region.columns = 1;
        region.tile_width = bar_width;
        region.row_pitch = VERTICAL_TAB_HEIGHT;
    } else {
        // The tiles stretch to fill each row.
        region.columns = PINNED_TAB_COLUMNS;
        region.tile_width = bar_width / region.columns;
        region.row_pitch = PINNED_TILE_ROW_PITCH;
    }

    auto rows = (region.count + region.columns - 1) / region.columns;
    auto grid_height = ((rows - 1) * region.row_pitch) + VERTICAL_TAB_HEIGHT;
    // NB: The sidebar keeps its open layout while it closes, and takes it at once as it opens, so the tiles move
    //     between their grid at the open sidebar's width and the column at the collapsed sidebar's width as it toggles.
    //     A tile that followed the sidebar's width on the way would grow before it shrinks.
    if (pinned_tabs_are_tiles() && m_tab_widget && m_tab_widget->vertical_tabs_are_toggling()) {
        region.collapsedness = m_tab_widget->vertical_tabs_toggle_collapsedness();
        region.tile_width = m_tab_widget->vertical_tabs_toggle_open_tab_width() / region.columns;
        region.collapsed_row_width = m_tab_widget->vertical_tabs_toggle_collapsed_tab_width();
        region.height = qRound(grid_height + (((region.count * VERTICAL_TAB_HEIGHT) - grid_height) * region.collapsedness)) + PINNED_TABS_SEPARATOR_HEIGHT;
    } else {
        region.height = grid_height + PINNED_TABS_SEPARATOR_HEIGHT;
    }
    region.scrolls = region.height > height() / 2;
    return region;
}

bool TabBar::pinned_tabs_are_tiles() const
{
    return tab_layout() == TabLayout::Horizontal || (tab_layout() == TabLayout::VerticalExpanded && !m_pinned_tabs_in_rows);
}

QRect TabBar::visual_tab_rect(int index) const
{
    if (tab_layout() == TabLayout::Horizontal)
        return horizontal_tab_rect_in_strip(*this, index).translated(-m_scroll_offset, 0).adjusted(0, HORIZONTAL_TAB_TOP_INSET, 0, 0);

    if (index < 0 || index >= count())
        return {};
    return vertical_tab_rect(index, pinned_region());
}

QRect TabBar::vertical_tab_rect(int index, PinnedRegion const& region) const
{
    // While the pinned tabs stay in place, only the unpinned list scrolls, under them.
    if (index < region.count) {
        auto row = index / region.columns;
        auto column = index % region.columns;
        auto scroll_offset = region.scrolls ? m_scroll_offset : 0;
        QRect tile { vertical_tabs_left() + (column * region.tile_width), VERTICAL_TAB_BAR_END_ROOM + (row * region.row_pitch) - scroll_offset, region.tile_width, VERTICAL_TAB_HEIGHT };
        if (region.collapsedness <= 0)
            return tile;
        QRect row_in_column { vertical_tabs_left(), VERTICAL_TAB_BAR_END_ROOM + (index * VERTICAL_TAB_HEIGHT) - scroll_offset, region.collapsed_row_width, VERTICAL_TAB_HEIGHT };
        auto mix = [&](int a, int b) { return qRound(a + ((b - a) * region.collapsedness)); };
        return { mix(tile.left(), row_in_column.left()), mix(tile.top(), row_in_column.top()), mix(tile.width(), row_in_column.width()), VERTICAL_TAB_HEIGHT };
    }

    auto unpinned_index = index - region.count;
    return { vertical_tabs_left(), VERTICAL_TAB_BAR_END_ROOM + region.height + (unpinned_index * VERTICAL_TAB_HEIGHT) - m_scroll_offset, vertical_bar_width(), VERTICAL_TAB_HEIGHT };
}

int TabBar::tab_index_at(QPoint const& position) const
{
    if (tab_layout() == TabLayout::Horizontal) {
        if (position.x() < 0 || position.x() >= width())
            return -1;
        auto index = horizontal_tab_at_strip_position(*this, position + QPoint(m_scroll_offset, 0));
        // NB: The room for the selected tab's foot at either end of the strip is not part of the tab, so a press there
        //     drags the window, as one elsewhere on the empty strip does.
        if (index >= 0) {
            auto body = horizontal_selected_tab_body_rect(QRectF(visual_tab_rect(index)), horizontal_tab_end_room(index));
            if (position.x() < body.left() || position.x() >= body.right())
                return -1;
        }
        return index;
    }

    if (position.x() < 0 || position.x() >= width() || position.y() < 0 || position.y() >= height())
        return -1;

    auto region = pinned_region();
    auto y = position.y() - VERTICAL_TAB_BAR_END_ROOM;
    if (y < 0)
        return -1;
    auto pinned_y = y + (region.scrolls ? m_scroll_offset : 0);
    if (pinned_y < region.height) {
        if (pinned_y >= region.height - PINNED_TABS_SEPARATOR_HEIGHT)
            return -1;
        // NB: Tiles on their way between the grid and the column are found by where they are drawn. Where they overlap,
        //     the later tile is drawn on top, so it is found first.
        if (region.collapsedness > 0) {
            for (int index = region.count - 1; index >= 0; --index) {
                if (vertical_tab_rect(index, region).contains(position))
                    return index;
            }
            return -1;
        }
        auto x = position.x() - vertical_tabs_left();
        if (x < 0 || x >= region.columns * region.tile_width)
            return -1;
        auto row = pinned_y / region.row_pitch;
        if (pinned_y - (row * region.row_pitch) >= VERTICAL_TAB_HEIGHT)
            return -1;
        auto column = min(x / region.tile_width, region.columns - 1);
        auto index = (row * region.columns) + column;
        return index < region.count ? index : -1;
    }

    auto index = region.count + ((y - region.height + m_scroll_offset) / VERTICAL_TAB_HEIGHT);
    if (index >= count())
        return -1;

    if (!visual_tab_rect(index).contains(position))
        return -1;

    return index;
}

QSize TabBar::vertical_size_hint(int tab_count) const
{
    auto region = pinned_region();
    return { vertical_tab_width(m_available_width, tab_layout()), (2 * VERTICAL_TAB_BAR_END_ROOM) + region.height + (max(0, tab_count - region.count) * VERTICAL_TAB_HEIGHT) };
}

bool TabBar::vertical_tabs_are_on_right() const
{
    return m_vertical_tabs_position == WebView::VerticalTabsPosition::Right;
}

int TabBar::max_scroll_offset() const
{
    if (tab_layout() == TabLayout::Horizontal)
        return count() > 0 ? max(0, horizontal_tab_rect_in_strip(*this, count() - 1).right() + 1 - width()) : 0;
    auto region = pinned_region();
    return max(0, (2 * VERTICAL_TAB_BAR_END_ROOM) + region.height + ((count() - region.count) * VERTICAL_TAB_HEIGHT) - height());
}

void TabBar::set_scroll_offset(int offset)
{
    auto clamped_offset = max(0, min(offset, max_scroll_offset()));
    if (m_scroll_offset == clamped_offset)
        return;

    m_scroll_offset = clamped_offset;
    update_tab_button_geometry();
    update();
}

void TabBar::ensure_tab_visible(int index)
{
    if (index < 0 || index >= count())
        return;

    m_wheel_scroll_animation->stop();
    if (tab_layout() == TabLayout::Horizontal) {
        // A tab scrolled into view clears the fade at the end it comes from, unless it is the first or the last.
        auto tab_rect = horizontal_tab_rect_in_strip(*this, index);
        auto left = tab_rect.left() - (index > 0 ? HORIZONTAL_TAB_STRIP_FADE_WIDTH : 0);
        auto right = tab_rect.right() + 1 + (index < count() - 1 ? HORIZONTAL_TAB_STRIP_FADE_WIDTH : 0);
        if (left < m_scroll_offset)
            set_scroll_offset(left);
        else if (right > m_scroll_offset + width())
            set_scroll_offset(right - width());
        return;
    }

    // A pinned tab that stays in place is always in view.
    auto region = pinned_region();
    if (index < region.count && !region.scrolls)
        return;

    // Where the tab sits in the part of the bar that scrolls.
    auto tab_top = index < region.count
        ? (index / region.columns) * region.row_pitch
        : region.height + ((index - region.count) * VERTICAL_TAB_HEIGHT) - region.fixed_height();
    auto tab_bottom = tab_top + VERTICAL_TAB_HEIGHT;
    auto visible_height = height() - (2 * VERTICAL_TAB_BAR_END_ROOM) - region.fixed_height();

    if (tab_top < m_scroll_offset)
        set_scroll_offset(tab_top);
    else if (tab_bottom > m_scroll_offset + visible_height)
        set_scroll_offset(tab_bottom - visible_height);
}

void TabBar::set_hovered_tab_index(int index)
{
    if (m_hovered_tab_index == index)
        return;

    m_hovered_tab_index = index;
    update_tab_button_geometry();
    // A tab's hover fill fades in, but disappears at once when the pointer leaves.
    start_hover_animation(index, 1.0);
    update();
}

void TabBar::update_tab_button_geometry()
{
    if (m_tab_widget && m_tab_widget->tab_updates_deferred())
        return;

    auto prepare_button = [&](QWidget* button, TabBarButton::Placement placement) {
        if (!button)
            return;
        button->installEventFilter(this);
        if (auto* tab_bar_button = qobject_cast<TabBarButton*>(button))
            tab_bar_button->set_placement(placement);
        else if (auto* capture_indicator = qobject_cast<TabCaptureIndicator*>(button))
            capture_indicator->set_placement(placement);
    };

    // The camera, the microphone, and the speaker take the favicon's place, side by side in the middle of a pinned
    // tile's card. A card too narrow for all of them leaves the speaker out, so that it never hides which tabs use the
    // microphone or the camera. Returns whether the speaker shows.
    auto center_indicators_in = [](TabCaptureIndicator* camera, TabCaptureIndicator* microphone, QWidget* speaker, QRectF const& card) {
        auto size_of = [](QWidget const& widget) { return widget.size().isEmpty() ? widget.sizeHint() : widget.size(); };
        auto shows_speaker = speaker && tab_indicators_width(true, microphone != nullptr, camera != nullptr) <= card.width();
        auto left = card.center().x() - (tab_indicators_width(shows_speaker, microphone != nullptr, camera != nullptr) / 2.0);
        for (auto* indicator : { static_cast<QWidget*>(camera), static_cast<QWidget*>(microphone), shows_speaker ? speaker : nullptr }) {
            if (!indicator)
                continue;
            auto indicator_size = size_of(*indicator);
            QRect indicator_geometry { qRound(left), qRound(card.center().y() - (indicator_size.height() / 2.0)), indicator_size.width(), indicator_size.height() };
            if (indicator->geometry() != indicator_geometry)
                indicator->setGeometry(indicator_geometry);
            left += indicator_size.width();
            if (indicator == camera)
                left += camera_indicator_gap(microphone != nullptr, shows_speaker);
        }
        return shows_speaker;
    };

    // The buttons of a horizontal tab are centered on its card, rather than on the whole tab.
    auto button_y_in = [](QWidget* button, QRectF const& card) {
        auto button_height = button->size().isEmpty() ? button->sizeHint().height() : button->height();
        return qRound(card.center().y() - (button_height / 2.0));
    };

    auto dragged_index = dragged_tab_index();

    if (tab_layout() == TabLayout::Horizontal) {
        auto pinned_count = pinned_tab_count();
        // Buttons are widgets above the tab bar's painting, so the fade at a scrolling end can't cover them. They hide
        // there instead.
        auto visible_left = m_scroll_offset > 0 ? HORIZONTAL_TAB_STRIP_FADE_WIDTH : 0;
        auto visible_right = width() - (m_scroll_offset < max_scroll_offset() ? HORIZONTAL_TAB_STRIP_FADE_WIDTH : 0);
        auto is_in_view = [&](QWidget* button) {
            return button->x() >= visible_left && button->x() + button->width() <= visible_right;
        };
        for (int index = 0; index < count(); ++index) {
            auto is_dragged = index == dragged_index;
            auto tab_rect = shifted_tab_rect(index);
            auto shape_rect = horizontal_tab_card_shape_rect(QRectF(tab_rect), horizontal_tab_end_room(index));
            QWidget* left_button = tab_audio_button(index);
            prepare_button(left_button, TabBarButton::Placement::Tab);
            auto* microphone = microphone_indicator(index);
            prepare_button(microphone, TabBarButton::Placement::Tab);
            auto* camera = camera_indicator(index);
            prepare_button(camera, TabBarButton::Placement::Tab);

            if (index < pinned_count) {
                auto shows_speaker = center_indicators_in(camera, microphone, left_button, shape_rect);
                for (auto* indicator : { static_cast<QWidget*>(camera), static_cast<QWidget*>(microphone), left_button }) {
                    if (!indicator)
                        continue;
                    auto is_shown = indicator != left_button || shows_speaker;
                    if (auto visible = is_shown && !is_dragged && is_in_view(indicator); indicator->isVisible() != visible)
                        indicator->setVisible(visible);
                }
                continue;
            }

            auto is_selected = index == currentIndex();
            auto content_rect = horizontal_tab_contents_rect(index, tab_rect);
            // NB: A tab shows its buttons once it has grown to its width.
            auto is_growing = is_growing_horizontal_tab(index, tab_rect);

            // The close button ends the tab's content, and shows on every tab, so nothing on a tab changes as it is
            // hovered.
            auto* close_button = tab_close_button(index);
            prepare_button(close_button, TabBarButton::Placement::Tab);
            auto trailing_edge = qRound(content_rect.right());
            if (close_button) {
                QPoint close_button_position { trailing_edge - close_button->width(), button_y_in(close_button, shape_rect) };
                // NB: A tab too narrow for its favicon beside the close button, such as one opening or closing, or one
                //     of many in a full strip, has none, unless it is selected (see
                //     horizontal_tab_close_button_replaces_favicon()).
                auto has_room = horizontal_tab_has_room_for_favicon_before(close_button_position.x(), content_rect.left());
                auto replaces_favicon = horizontal_tab_close_button_replaces_favicon(content_rect, *close_button, is_selected, left_button || microphone || camera);
                if (replaces_favicon)
                    close_button_position.setX(horizontal_tab_close_button_x_in_favicon_place(content_rect, *close_button));
                if (close_button->pos() != close_button_position)
                    close_button->move(close_button_position);
                auto show_close_button = !is_dragged && !is_growing && (has_room || replaces_favicon) && is_in_view(close_button);
                // NB: A close button that stood in the favicon's place hides at once as its tab is deselected, rather
                //     than fading out over the favicon.
                if (!show_close_button && !has_room && close_button->isVisible())
                    close_button->hide();
                close_button->set_tab_emphasized(is_selected || index == m_hovered_tab_index);
                // NB: A close button that takes the favicon's place shows at once, rather than fading in where the
                //     favicon has already gone.
                close_button->set_revealed(show_close_button, replaces_favicon ? TabBarButton::Reveal::AtOnce : TabBarButton::Reveal::Fade);
                if (has_room)
                    trailing_edge = close_button_position.x() - HORIZONTAL_TAB_CLOSE_BUTTON_GAP;
            }

            // The speaker of a tab playing audio sits left of the close button's slot, then the microphone and the
            // camera of a tab using them, which start from the speaker's slot without it. A tab too narrow for all of
            // them leaves the speaker out, so that it never hides which tabs use the microphone or the camera.
            auto speaker_slot_left = trailing_edge - TAB_AUDIO_BUTTON_SIZE;
            auto shows_speaker = left_button && trailing_edge - tab_indicators_width(true, microphone != nullptr, camera != nullptr) >= content_rect.left();
            if (left_button) {
                QPoint position { trailing_edge - left_button->width(), button_y_in(left_button, shape_rect) };
                if (left_button->pos() != position)
                    left_button->move(position);
                if (auto visible = shows_speaker && !is_dragged && !is_growing && is_in_view(left_button); left_button->isVisible() != visible)
                    left_button->setVisible(visible);
            }
            // Without the speaker, the first of them sits in the middle of the speaker's slot.
            auto x = shows_speaker ? left_button->x() : speaker_slot_left + ((TAB_AUDIO_BUTTON_SIZE + TAB_BUTTON_ICON_SIZE) / 2);
            for (auto* indicator : { microphone, camera }) {
                if (!indicator)
                    continue;
                x -= indicator->width();
                if (indicator == camera)
                    x -= camera_indicator_gap(microphone != nullptr, shows_speaker);
                QPoint position { x, button_y_in(indicator, shape_rect) };
                if (indicator->pos() != position)
                    indicator->move(position);
                if (auto visible = !is_dragged && !is_growing && is_in_view(indicator); indicator->isVisible() != visible)
                    indicator->setVisible(visible);
            }
        }
        return;
    }

    // Keep this out of paintEvent(): setVisible(), setGeometry(), and raise()
    // dirty child widgets, and doing that while painting can schedule another
    // tab bar repaint before the current one has finished flushing.
    auto place_expanded_button = [&](int index, QWidget* button, QRect shape_rect) {
        if (!button)
            return;
        prepare_button(button, TabBarButton::Placement::SidebarRow);
        if (auto* tab_bar_button = qobject_cast<TabBarButton*>(button))
            tab_bar_button->set_tab_emphasized(index == m_hovered_tab_index || index == currentIndex());

        auto button_size = button->size();
        if (button_size.isEmpty())
            button_size = button->sizeHint();
        if (button_size.isEmpty())
            return;

        // The close button's circle shares its center with the round end of the card it sits in. The speaker sits
        // before the close button while it shows, and in its place otherwise. The microphone sits before the speaker,
        // and the camera before the microphone or the speaker, while they show, and each takes the speaker's place
        // otherwise.
        // NB: A QRect's right() is its last column, one short of its right edge.
        auto* close_button = tab_close_button(index);
        auto* speaker = tab_audio_button(index);
        auto* microphone = microphone_indicator(index);
        auto end_radius = shape_rect.height() / 2;
        auto x = shape_rect.right() + 1 - end_radius - (button_size.width() / 2);
        if (button != close_button && close_button && close_button->isVisible())
            x = close_button->x() - SIDEBAR_ROW_BUTTON_GAP - ((SIDEBAR_ROW_AUDIO_BUTTON_SIZE + button_size.width()) / 2);
        QWidget* indicator_after = nullptr;
        if (button == microphone)
            indicator_after = speaker;
        else if (button == camera_indicator(index))
            indicator_after = microphone && microphone->isVisible() ? static_cast<QWidget*>(microphone) : speaker;
        if (indicator_after && indicator_after->isVisible()) {
            x = indicator_after->x() - button_size.width();
            if (button == camera_indicator(index))
                x -= camera_indicator_gap(indicator_after == microphone, indicator_after == speaker);
        }

        // The expanded layout is also used at narrow widths during hover expansion. Keep buttons from covering the
        // favicon while the sidebar grows.
        auto icon_left = shape_rect.left() + VERTICAL_TAB_CONTENT_LEADING_INSET;
        auto has_room_for_icon = x - 6 >= icon_left + TAB_ICON_SIZE;

        // NB: Move a button before showing it. Shown where it was, under the pointer, it would take a hover that it
        //     keeps at its new place until the pointer moves.
        auto did_update_button = false;
        auto y = shape_rect.top() + ((shape_rect.height() - button_size.height()) / 2);
        QRect button_geometry { { x, y }, button_size };
        if (button->geometry() != button_geometry) {
            button->setGeometry(button_geometry);
            did_update_button = true;
        }

        // NB: Every row shows its close button, but for while the sidebar opens or closes, as the titles fade.
        auto is_toggling = m_tab_widget && m_tab_widget->vertical_tabs_are_toggling();
        auto should_be_visible = index != dragged_index && has_room_for_icon && (button != close_button || !is_toggling);
        if (button->isVisible() != should_be_visible) {
            button->setVisible(should_be_visible);
            did_update_button = true;
        }

        if (did_update_button)
            button->raise();
    };

    auto place_collapsed_button = [&](int index, QWidget* button, QRect shape_rect) {
        if (!button)
            return;
        prepare_button(button, TabBarButton::Placement::RailBadge);

        auto button_size = button->size();
        if (button_size.isEmpty())
            button_size = button->sizeHint();
        if (button_size.isEmpty())
            return;

        // The close button sits on the favicon's top left corner, the speaker on its bottom right corner, the microphone
        // on its bottom left corner, and the camera on its top right corner.
        auto icon_center = QRectF(shape_rect).center();
        QPoint icon_top_left { qRound(icon_center.x()) - (TAB_ICON_SIZE / 2), qRound(icon_center.y()) - (TAB_ICON_SIZE / 2) };
        auto is_close_button = button == tab_close_button(index);
        auto badge_center = icon_top_left + QPoint(TAB_ICON_SIZE, TAB_ICON_SIZE) + RAIL_BADGE_CORNER_OUTSET;
        if (is_close_button)
            badge_center = icon_top_left - RAIL_BADGE_CORNER_OUTSET;
        else if (button == microphone_indicator(index))
            badge_center = icon_top_left + QPoint(-RAIL_BADGE_CORNER_OUTSET.x(), TAB_ICON_SIZE + RAIL_BADGE_CORNER_OUTSET.y());
        else if (button == camera_indicator(index))
            badge_center = icon_top_left + QPoint(TAB_ICON_SIZE + RAIL_BADGE_CORNER_OUTSET.x(), -RAIL_BADGE_CORNER_OUTSET.y());
        auto button_position = badge_center - QPoint(button_size.width() / 2, button_size.height() / 2);

        // NB: As above, move the button before showing it.
        bool did_update_button = false;
        QRect button_geometry { button_position, button_size };
        if (button->geometry() != button_geometry) {
            button->setGeometry(button_geometry);
            did_update_button = true;
        }

        auto should_be_visible = index != dragged_index
            && (!is_close_button || (index == m_hovered_tab_index && !m_tab_widget->can_expand_vertical_tabs_on_hover()));
        if (button->isVisible() != should_be_visible) {
            button->setVisible(should_be_visible);
            did_update_button = true;
        }

        if (did_update_button)
            button->raise();
    };

    auto region = pinned_region();
    for (int index = 0; index < count(); ++index) {
        auto tab_rect = shifted_tab_rect(index);
        if (!tab_rect.isValid())
            continue;

        auto* close_button = tab_close_button(index);
        QWidget* speaker = tab_audio_button(index);
        auto* microphone = microphone_indicator(index);
        auto* camera = camera_indicator(index);

        // An unpinned tab scrolled under the pinned tabs keeps its buttons out of sight.
        if (region.count > 0 && !region.scrolls && index >= region.count && tab_rect.top() < region.height) {
            for (auto* button : { static_cast<QWidget*>(close_button), speaker, static_cast<QWidget*>(microphone), static_cast<QWidget*>(camera) }) {
                if (button && button->isVisible())
                    button->setVisible(false);
            }
            continue;
        }

        if (tab_layout() == TabLayout::VerticalCollapsed) {
            auto shape_rect = collapsed_vertical_tab_shape_rect(tab_rect);
            place_collapsed_button(index, speaker, shape_rect);
            place_collapsed_button(index, close_button, shape_rect);
            place_collapsed_button(index, microphone, shape_rect);
            place_collapsed_button(index, camera, shape_rect);
        } else if (index < region.count && pinned_tabs_are_tiles()) {
            prepare_button(speaker, TabBarButton::Placement::Tab);
            prepare_button(microphone, TabBarButton::Placement::Tab);
            prepare_button(camera, TabBarButton::Placement::Tab);
            auto shows_speaker = center_indicators_in(camera, microphone, speaker, tab_rect);
            for (auto* indicator : { static_cast<QWidget*>(camera), static_cast<QWidget*>(microphone), speaker }) {
                if (!indicator)
                    continue;
                auto visible = index != dragged_index && (indicator != speaker || shows_speaker);
                if (indicator->isVisible() != visible)
                    indicator->setVisible(visible);
            }
        } else {
            auto shape_rect = tab_card_shape_rect(tab_rect);
            place_expanded_button(index, close_button, shape_rect);
            place_expanded_button(index, speaker, shape_rect);
            place_expanded_button(index, microphone, shape_rect);
            place_expanded_button(index, camera, shape_rect);
        }
    }
}

void TabBar::toggle_window_maximized()
{
    auto* top_level_window = window();
    if (top_level_window->isMaximized())
        top_level_window->showNormal();
    else
        top_level_window->showMaximized();
}

bool TabBar::start_window_move()
{
    auto* handle = window()->windowHandle();
    if (!handle)
        return false;
#if defined(AK_OS_MACOS)
    if (start_appkit_window_drag(*this))
        return true;
#endif
    return handle->startSystemMove();
}

TabWidget::TabWidget(WebView::IsPrivate is_private, QWidget* parent)
    : QWidget(parent)
    , m_show_all_tabs_button(Application::settings().appearance().show_all_tabs_button)
    , m_show_sidebar_button(Application::settings().appearance().show_sidebar_button)
    , m_show_home_button(Application::settings().appearance().show_home_button)
{
    // NB: The window is marked as private before any chrome inside it is made.
    if (is_private == WebView::IsPrivate::Yes)
        Theme::mark_private_window(*window());
    if (auto* top_level_window = window(); top_level_window != this)
        top_level_window->installEventFilter(this);

    m_vertical_tabs_expanded_width = saved_vertical_tabs_expanded_width();

    m_tab_bar = new TabBar(this);
    setAcceptDrops(true);

    m_tab_bar->setDocumentMode(true);
    m_tab_bar->setElideMode(Qt::TextElideMode::ElideRight);
    m_tab_bar->setMovable(false);
    m_tab_bar->setExpanding(false);
    m_tab_bar->setUsesScrollButtons(false);
    m_tab_bar->setDrawBase(false);
    m_tab_bar->installEventFilter(this);

    m_toolbar = new WindowToolbar(is_private, this);
    m_toolbar->installEventFilter(this);
    m_toolbar->sidebar_footer().installEventFilter(this);
    m_stacked_widget = new QStackedWidget(this);
    m_page_host = make<PageHost>(*m_stacked_widget);
    m_page_column = new QWidget(this);
    m_page_column->installEventFilter(this);
    m_toolbar_placeholder = new QWidget(m_page_column);
    m_page_column_layout = new QVBoxLayout(m_page_column);
    m_page_column_layout->setSpacing(0);
    m_page_column_layout->setContentsMargins(0, 0, 0, 0);
    m_bookmarks_bar = new BookmarksBarContainer(*m_toolbar, *m_stacked_widget, m_page_column);
    m_bookmarks_bar->bar().installEventFilter(this);
    m_notification_bar_column = new QWidget(m_page_column);
    m_notification_bar_column->setSizePolicy(QSizePolicy::Preferred, QSizePolicy::Fixed);
    m_notification_bar_column_layout = new QVBoxLayout(m_notification_bar_column);
    m_notification_bar_column_layout->setSpacing(0);
    m_notification_bar_column_layout->setContentsMargins(0, 0, 0, 0);
    if (Application::browser_options().disable_sandbox == WebView::DisableSandbox::Yes)
        show_notification_bar(NotificationBarSlot::SandboxOff, "The sandbox is off. Websites are less isolated from your computer.");
    update_cpu_painting_bar();

    m_ladybird_button = new LadybirdButton(is_private, this);

    m_new_tab_button = new NewTabButton(*m_tab_bar, this);
    m_new_tab_button->setObjectName("LadybirdNewTabButton");
    m_new_tab_button->setFixedSize(32, 32);
    m_new_tab_button->setFocusPolicy(Qt::NoFocus);
    m_new_tab_button->installEventFilter(this);

    // The all-tabs button follows the sidebar's side, and sits beside the Ladybird button with horizontal tabs.
    auto* all_tabs_button = new ChromeHeaderButton(this);
    all_tabs_button->set_size(ALL_TABS_BUTTON_SIZE);
    m_all_tabs_button = all_tabs_button;
    m_all_tabs_button->setObjectName("LadybirdAllTabsButton");
    m_all_tabs_button->setAutoRaise(true);
    m_all_tabs_button->setIconSize(QSize(16, 16));
    m_all_tabs_button->setFocusPolicy(Qt::NoFocus);
    m_all_tabs_button->setToolTip(qformatted("All Tabs  {}", Application::the().search_tabs_action()->shortcut().toString(QKeySequence::NativeText)));
    // The button stays pressed while the list is open.
    m_all_tabs_button->setCheckable(true);
    QObject::connect(m_all_tabs_button, &QToolButton::clicked, this, [this] {
        // NB: The button only stays checked while the list is open, which showing it sees to.
        m_all_tabs_button->setChecked(m_all_tabs_popover && m_all_tabs_popover->isVisible());
        show_all_tabs();
    });

    m_bookmarks_menu_button = new ChromeHeaderButton(this);
    m_bookmarks_menu_button->setObjectName("LadybirdSidebarBookmarksButton");
    m_bookmarks_menu_button->set_size(ALL_TABS_BUTTON_SIZE);
    m_bookmarks_menu_button->setAutoRaise(true);
    m_bookmarks_menu_button->setIconSize({ 16, 16 });
    m_bookmarks_menu_button->setFocusPolicy(Qt::NoFocus);
    m_bookmarks_menu_button->setToolTip("Bookmarks");
    m_bookmarks_menu_button->setAccessibleName("Bookmarks");
    m_bookmarks_menu_button->setCheckable(true);
    m_bookmarks_menu = &Application::bookmarks().create_menu(*m_bookmarks_menu_button);
    QObject::connect(m_bookmarks_menu_button, &QToolButton::clicked, this, [this] {
        // Keep the button's position while its menu is in use, even if hover expansion was about to start.
        m_vertical_tabs_hover_expand_timer->stop();
        // Like the all-tabs list, the menu rises above its footer button and opens toward the page.
        auto position = m_bookmarks_menu_button->mapToGlobal(QPoint(0, -m_bookmarks_menu->sizeHint().height() - 4));
        m_bookmarks_menu->popup(position);
    });
    QObject::connect(m_bookmarks_menu, &QMenu::aboutToShow, m_bookmarks_menu_button, [this] {
        m_bookmarks_menu_button->setChecked(true);
    });
    QObject::connect(m_bookmarks_menu, &QMenu::aboutToHide, m_bookmarks_menu_button, [this] {
        m_bookmarks_menu_button->setChecked(false);
    });
    m_bookmarks_menu_button->hide();

    // The buttons move together on the left. With the sidebar on the right, only the all-tabs button follows it.
    m_ladybird_buttons = new QWidget(this);
    auto* ladybird_buttons_layout = new QHBoxLayout(m_ladybird_buttons);
    // Keep the Ladybird button at the start of the group while the layout gives up the all-tabs button's space.
    ladybird_buttons_layout->setAlignment(Qt::AlignLeft);
    ladybird_buttons_layout->setContentsMargins(0, 0, 0, 0);
    // NB: The Ladybird button's room for its focus ring takes part of the gap after it.
    ladybird_buttons_layout->setSpacing(ALL_TABS_BUTTON_LEADING_GAP - LADYBIRD_BUTTON_FOCUS_RING_ROOM);
    ladybird_buttons_layout->addWidget(m_ladybird_button, 0, Qt::AlignVCenter);
    ladybird_buttons_layout->addWidget(m_all_tabs_button, 0, Qt::AlignVCenter);
    m_ladybird_buttons->setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Fixed);

    // The toolbar keeps room for the Ladybird button while a picture stands in for it.
    auto ladybird_button_size_policy = m_ladybird_button->sizePolicy();
    ladybird_button_size_policy.setRetainSizeWhenHidden(true);
    m_ladybird_button->setSizePolicy(ladybird_button_size_policy);

    // NB: The room around and between the buttons is empty chrome, which moves the window like the rest of it.
    m_ladybird_buttons->setProperty(WINDOW_DRAG_REGION_PROPERTY, true);

    if constexpr (use_native_macos_window_controls()) {
        // NB: The room for the traffic lights takes in the gap after them, so the gap goes along with them.
        m_window_controls = create_window_controls_spacer(*this, "LadybirdTabStripWindowControls", { NATIVE_MACOS_WINDOW_CONTROLS_WIDTH + LADYBIRD_BUTTON_TRAFFIC_LIGHTS_GAP - LADYBIRD_BUTTON_FOCUS_RING_ROOM, HORIZONTAL_TAB_HEIGHT });
    } else {
        auto window_control_buttons = create_window_control_buttons(*this, "LadybirdTabStripWindowControls", { 16, 16 }, { HORIZONTAL_WINDOW_CONTROL_HEIGHT, HORIZONTAL_WINDOW_CONTROL_HEIGHT });
        m_window_controls = window_control_buttons.container;
        m_minimize_window_button = window_control_buttons.minimize;
        m_maximize_window_button = window_control_buttons.maximize;
        m_close_window_button = window_control_buttons.close;
        m_window_controls_reveal = new WindowControlsReveal(*this, *m_page_column);
    }

    recreate_icons();

    m_tab_bar_row = new QWidget(this);
    m_tab_bar_row->setProperty(MOVES_WINDOW_ON_PRESS_PROPERTY, true);
    m_tab_bar_row->setObjectName("LadybirdTabStrip");
    m_tab_bar_row->setAcceptDrops(true);
    m_tab_bar_row_layout = new QHBoxLayout(m_tab_bar_row);
    m_tab_bar_row->installEventFilter(this);
    // NB: The tab bar is given a fixed width that fills the row whenever there are enough tabs, so the row's minimum
    //     width would be the window's current width. Keep it out of the window's minimum size, or the window could only
    //     be narrowed by the row's few spare pixels at each step of a resize. The tab bar is fitted to the new width,
    //     and update_tab_layout() gives the row the minimum width its controls need.
    m_tab_bar_row->setSizePolicy(QSizePolicy::Ignored, m_tab_bar_row->sizePolicy().verticalPolicy());

    m_vertical_tabs_content = new QWidget(this);
    m_vertical_tabs_content_layout = new QHBoxLayout(m_vertical_tabs_content);
    m_vertical_tabs_content_layout->setSpacing(0);
    m_vertical_tabs_content_layout->setContentsMargins(0, 0, 0, 0);
    m_vertical_tabs_content->installEventFilter(this);

    m_vertical_tab_bar_column = new QWidget(this);
    m_vertical_tab_bar_column->setProperty(MOVES_WINDOW_ON_PRESS_PROPERTY, true);
    m_vertical_tab_bar_column->setObjectName("LadybirdVerticalTabBar");
    m_vertical_tab_bar_column->setAcceptDrops(true);
#if defined(AK_OS_MACOS)
    m_vertical_tab_bar_column->setAttribute(Qt::WA_DontCreateNativeAncestors);
    m_vertical_tab_bar_column->setAttribute(Qt::WA_NativeWindow);
#endif
    m_vertical_tab_bar_column_layout = new QVBoxLayout(m_vertical_tab_bar_column);
    m_vertical_tab_bar_column->setProperty(VERTICAL_TABS_RESIZE_HANDLE_HOVERED_PROPERTY, false);
    m_vertical_tab_bar_column->setProperty(VERTICAL_TABS_RESIZE_HANDLE_ACTIVE_PROPERTY, false);
    m_vertical_tab_bar_column->installEventFilter(this);
#if defined(USE_DIRECTX)
    // The sidebar expands over the page on hover. The layer comes after the filter that paints the column, so that it
    // sees the column's paints first.
    new FloatingSurfaceLayer(*m_vertical_tab_bar_column, nullptr, 0);
#endif
    m_bookmarks_bar->set_sidebar(*m_vertical_tab_bar_column);
    m_bookmarks_menu_button->setParent(m_vertical_tab_bar_column);

    m_vertical_tabs_toggle_button = new ChromeHeaderButton(m_vertical_tab_bar_column);
    m_vertical_tabs_toggle_button->setObjectName("LadybirdVerticalTabsToggleButton");
    // The toolbar button has its own visibility setting, separate from the View menu action.
    connect(m_vertical_tabs_toggle_button, &QToolButton::clicked, this, [this] {
        if (on_vertical_tabs_toggle_requested)
            on_vertical_tabs_toggle_requested();
    });
    update_vertical_tabs_toggle_text();

    m_vertical_tabs_toggle_button->setAutoRaise(true);
    m_vertical_tabs_toggle_button->setFocusPolicy(Qt::NoFocus);
    m_vertical_tabs_toggle_button->setIconSize({ 16, 16 });
    m_vertical_tabs_toggle_button->set_size({ VERTICAL_TABS_TOGGLE_BUTTON_SIZE, VERTICAL_TABS_TOGGLE_BUTTON_SIZE });

    m_vertical_tabs_content_separator = new QWidget(this);
    m_vertical_tabs_content_separator->setObjectName("LadybirdVerticalTabsContentSeparator");
    m_vertical_tabs_content_separator->setAttribute(Qt::WA_TransparentForMouseEvents);
    m_vertical_tabs_content_separator->hide();

    m_collapsed_sidebar_top_edge = new QWidget(this);
    m_collapsed_sidebar_top_edge->setAttribute(Qt::WA_TransparentForMouseEvents);
    m_collapsed_sidebar_top_edge->setAutoFillBackground(true);
    m_collapsed_sidebar_top_edge->hide();

    m_vertical_tabs_reserved_space = new QWidget(m_vertical_tabs_content);
    m_vertical_tabs_reserved_space->setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Expanding);
    // NB: While the sidebar narrows, the room it leaves shows the strip until the page takes it.
    m_vertical_tabs_reserved_space->setAutoFillBackground(true);

    m_vertical_tabs_resize_handle = new QWidget(this);
    m_vertical_tabs_resize_handle->setObjectName("LadybirdVerticalTabsResizeHandle");
#if defined(AK_OS_MACOS)
    m_vertical_tabs_resize_handle->setAttribute(Qt::WA_DontCreateNativeAncestors);
    m_vertical_tabs_resize_handle->setAttribute(Qt::WA_NativeWindow);
#endif
    m_vertical_tabs_resize_handle->setCursor(Qt::SizeHorCursor);
    m_vertical_tabs_resize_handle->installEventFilter(this);
    m_vertical_tabs_resize_handle->hide();

    m_vertical_tabs_hover_expand_timer = new QTimer(this);
    m_vertical_tabs_hover_expand_timer->setSingleShot(true);
    m_vertical_tabs_hover_expand_timer->setTimerType(Qt::PreciseTimer);
    connect(m_vertical_tabs_hover_expand_timer, &QTimer::timeout, this, [this]() {
        if (cursor_is_over_vertical_tabs())
            set_vertical_tabs_hover_expanded(true);
    });

    m_vertical_tabs_hover_expand_animation = new QVariantAnimation(this);
    m_vertical_tabs_hover_expand_animation->setEasingCurve(QEasingCurve::OutCubic);
    m_vertical_tabs_hover_expand_animation->setStartValue(0.0);
    m_vertical_tabs_hover_expand_animation->setEndValue(1.0);
    connect(m_vertical_tabs_hover_expand_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_vertical_tabs_hover_expand_progress = value.toReal();
        update_tab_layout();
        update_vertical_tabs_content_overlay();
    });

    m_vertical_tabs_hover_collapse_timer = new QTimer(this);
    m_vertical_tabs_hover_collapse_timer->setInterval(VERTICAL_TABS_HOVER_COLLAPSE_POLL_INTERVAL_MS);
    connect(m_vertical_tabs_hover_collapse_timer, &QTimer::timeout, this, [this]() {
        update_vertical_tabs_hover_expanded();
    });

    m_main_layout = new QVBoxLayout(this);
    m_main_layout->setSpacing(0);
    m_main_layout->setContentsMargins(0, 0, 0, 0);
    rebuild_layout();
    update_chrome_style();

    connect(m_tab_bar, &QTabBar::currentChanged, this, [this](int index) {
        // The tab being left keeps its omnibox's editing session for when it is shown again.
        if (auto* previous_tab = qobject_cast<Tab*>(m_stacked_widget->currentWidget()); previous_tab && m_stacked_widget->indexOf(previous_tab) != index)
            previous_tab->park_location_editing();

        // Showing a tab shows its waiting permission prompt, which is placed below the tab's location field, so the
        // field moves into the toolbar first.
        m_toolbar->bind(as_if<Tab>(m_stacked_widget->widget(index)));

        if (index >= 0 && index < m_stacked_widget->count())
            m_stacked_widget->setCurrentIndex(index);

        m_bookmarks_bar->bind(as_if<Tab>(m_stacked_widget->widget(index)));
        emit current_tab_changed(index);

        // The all-tabs list closes as another tab is selected, such as a new tab opened in front of it. Tabs opened or
        // closed behind it only change its rows.
        if (m_all_tabs_popover && m_all_tabs_popover->isVisible())
            m_all_tabs_popover->close();
        update_vertical_tabs_content_separator();
        update_vertical_tabs_overlay_geometry();
        update_vertical_tabs_resize_handle();
        update_vertical_tabs_content_overlay();
    });

    connect(m_tab_bar, &QTabBar::tabCloseRequested, this, &TabWidget::tab_close_requested);

    connect(m_tab_bar, &QTabBar::tabMoved, this, [this](int from, int to) {
        ScopeGuard guard { [&]() { m_stacked_widget->blockSignals(false); } };
        m_stacked_widget->blockSignals(true);

        auto* widget = m_stacked_widget->widget(from);
        m_stacked_widget->removeWidget(widget);
        m_stacked_widget->insertWidget(to, widget);
        m_stacked_widget->setCurrentIndex(m_tab_bar->currentIndex());
    });

    if constexpr (!use_native_macos_window_controls()) {
        connect(m_minimize_window_button, &QToolButton::clicked, this, [this] {
            window()->showMinimized();
        });
        connect(m_maximize_window_button, &QToolButton::clicked, this, [this] {
            toggle_window_maximized();
        });
        connect(m_close_window_button, &QToolButton::clicked, this, [this] {
            window()->close();
        });
    }
}

void TabWidget::add_tab(Tab* widget, QString const& label)
{
    insert_tab(m_tab_bar->count(), widget, label);
}

ScopeGuard<Function<void()>> TabWidget::defer_tab_updates()
{
    VERIFY(!m_tab_updates_deferred);
    m_tab_updates_deferred = true;
    auto layout_was_enabled = m_stacked_widget->layout()->isEnabled();
    m_stacked_widget->layout()->setEnabled(false);
    return ScopeGuard<Function<void()>> { [this, layout_was_enabled] {
        m_stacked_widget->layout()->setEnabled(layout_was_enabled);
        m_tab_updates_deferred = false;
        update_tab_button_visibility();
        update_tab_layout();
        place_toolbar_over_page_column();
        m_tab_bar->update_capture_indicators();
        m_tab_bar->update_loading_ring_animation();
    } };
}

// Sizing the hidden page's view alone doesn't hold: The page itself still has its placeholder geometry, and the next
// pass of the page's own layout pulls the view back to it. So, give the whole page the current page's geometry, laid
// out now — and only then push the view's viewport.
// NB: A page that already had a real size is left alone. Sizing it would have it lay out anew, and wake its WebContent,
//     at every step of a window resize, for a size it would never show. It takes the window's size when it is shown.
static void size_page_like(Tab& page, Tab const& current)
{
    if (page.has_had_real_size())
        return;
    size_hidden_page_like(page, current);
    page.view().push_viewport_size();

    // NB: The current view takes several sizes in one turn of the event loop as the chrome around it settles, so the
    //     page has its real size only once the turn is over.
    if (current.isVisible()) {
        Core::deferred_invoke([page = QPointer<Tab>(&page)] {
            if (page)
                page->did_get_real_size();
        });
    }
}

void TabWidget::insert_tab(int index, Tab* widget, QString const& label)
{
    update_all_tabs_entries_soon();

    if (widget->is_loaded()) {
        // A page inserted behind the current one stays at Qt's default geometry until it's selected, and a load can
        // start into it long before that. Size its view like the current page's view first, so the page's first layout
        // sees the real viewport.
        if (auto* current = as_if<Tab>(m_stacked_widget->currentWidget()); current && current != widget && current->is_loaded())
            size_page_like(*widget, *current);
        did_get_view_of(*widget);
    } else {
        connect(widget, &Tab::loaded, this, [this, widget] { did_get_view_of(*widget); }, Qt::SingleShotConnection);
    }

    m_stacked_widget->insertWidget(index, widget);
    m_tab_bar->insertTab(index, label);
    if (!m_tab_updates_deferred)
        place_toolbar_over_page_column();

    update_tab_layout();
    update_tab_button_visibility();

    // A tab moved here from another window can already be loading.
    m_tab_bar->update_loading_ring_animation();
}

Tab* TabWidget::replace_tab(int index, Tab* widget)
{
    auto* old_widget = as_if<Tab>(m_stacked_widget->widget(index));
    if (!old_widget)
        return nullptr;

    update_all_tabs_entries_soon();

    m_stacked_widget->removeWidget(old_widget);
    forget_view_of(*old_widget);
    m_toolbar->release_location_edit(*old_widget);

    if (widget->is_loaded())
        did_get_view_of(*widget);
    else
        connect(widget, &Tab::loaded, this, [this, widget] { did_get_view_of(*widget); }, Qt::SingleShotConnection);
    m_stacked_widget->insertWidget(index, widget);
    if (m_tab_bar->currentIndex() >= 0)
        m_stacked_widget->setCurrentIndex(m_tab_bar->currentIndex());
    m_tab_bar->did_replace_tab(*old_widget, *widget);
    emit tab_replaced(*old_widget, *widget);

    m_tab_bar->update();
    m_tab_bar->update_loading_ring_animation();
    return old_widget;
}

void TabWidget::remove_tab(int index)
{
    take_tab(index);
}

Tab* TabWidget::take_tab(int index)
{
    auto* widget = m_stacked_widget->widget(index);
    if (!widget)
        return nullptr;

    update_all_tabs_entries_soon();

    m_tab_bar->prepare_for_tab_removal(index);
    m_stacked_widget->removeWidget(widget);
    forget_view_of(*as<Tab>(widget));
    m_toolbar->release_location_edit(*as<Tab>(widget));

    m_tab_bar->set_tab_close_button(index, nullptr);
    m_tab_bar->set_tab_audio_button(index, nullptr);
    m_tab_bar->removeTab(index);

    if (m_tab_bar->count() > 0 && m_tab_bar->currentIndex() >= 0)
        m_stacked_widget->setCurrentIndex(m_tab_bar->currentIndex());

    update_tab_layout();
    update_tab_button_visibility();
    return as<Tab>(widget);
}

void TabWidget::set_current_tab(Tab* widget)
{
    if (auto index = m_stacked_widget->indexOf(widget); index >= 0)
        set_current_index(index);
}

// A tab that hasn't loaded has no view, and gets one once it loads.
void TabWidget::did_get_view_of(Tab& tab)
{
    tab.view().installEventFilter(this);
    m_page_host->add_view(tab.view());
}

// NB: The view of a tab that leaves stays in the page host, which may still show its page, until it joins the page
//     host of another window or goes away. The page area would be empty otherwise until another tab is shown in it.
void TabWidget::forget_view_of(Tab& tab)
{
    dismiss_context_menu(*tab.context_menu());
    if (tab.is_loaded())
        tab.view().removeEventFilter(this);
    disconnect(&tab, &Tab::loaded, this, nullptr);
}

void TabWidget::show_page_of(Tab* tab)
{
    if (!tab || !tab->is_loaded()) {
        m_page_host->show_view(nullptr);
        return;
    }
    m_page_host->add_view(tab->view());
    m_page_host->show_view(&tab->view());
}

int TabWidget::index_of(Tab* widget) const
{
    return m_stacked_widget->indexOf(widget);
}

void TabWidget::set_new_tab_action(QAction* action)
{
    disconnect(m_new_tab_button, &QToolButton::clicked, nullptr, nullptr);

    if (!action)
        return;

    m_new_tab_button->setToolTip(qformatted("New Tab  {}", action->shortcut().toString(QKeySequence::NativeText)));
    connect(m_new_tab_button, &QToolButton::clicked, action, &QAction::trigger);
}

void TabWidget::set_tab_bar_visible(bool visible)
{
    if (m_tab_bar_visible == visible)
        return;

    m_tab_bar_visible = visible;

    if (!m_tab_bar_visible)
        set_vertical_tabs_hover_expanded(false);
    m_notification_bar_column->setVisible(m_tab_bar_visible);

    update_tab_chrome_visibility();
    update_tab_layout();
    // NB: The collapsed sidebar's buttons sit in the toolbar, which a layout built while the tab bar was hidden left
    //     without them.
    place_toolbar_sidebar_buttons();
}

// The notification bars stack in the order of their slots.
void TabWidget::show_notification_bar(NotificationBarSlot slot, QString const& message, Vector<NotificationBar::Button> buttons, Function<void()> on_close)
{
    hide_notification_bar(slot);

    int index = 0;
    for (size_t i = 0; i < to_underlying(slot); ++i) {
        if (m_notification_bars[i])
            ++index;
    }

    auto* bar = new NotificationBar(*m_notification_bar_column, message, AK::move(buttons), AK::move(on_close));
    m_notification_bar_column_layout->insertWidget(index, bar);
    m_notification_bars[to_underlying(slot)] = bar;
}

void TabWidget::hide_notification_bar(NotificationBarSlot slot)
{
    auto*& bar = m_notification_bars[to_underlying(slot)];
    if (!bar)
        return;

    m_notification_bar_column_layout->removeWidget(bar);
    bar->hide();
    bar->deleteLater();
    bar = nullptr;
}

void TabWidget::update_cpu_painting_bar()
{
    if (!Application::the().shows_cpu_painting_bar()) {
        hide_notification_bar(NotificationBarSlot::CpuPainting);
        return;
    }
    if (m_notification_bars[to_underlying(NotificationBarSlot::CpuPainting)])
        return;

    Vector<NotificationBar::Button> buttons;
    buttons.append({ "Report a bug", [this] {
                        auto* browser_window = qobject_cast<BrowserWindow*>(window());
                        if (!browser_window)
                            return;
                        browser_window->new_tab_from_url(Application::the().new_bug_report_url(), Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab());
                    } });
    show_notification_bar(NotificationBarSlot::CpuPainting, "Pages are painted on the CPU, which can be slow.", AK::move(buttons), [] {
        Application::the().dismiss_cpu_painting_bar();
    });
}

void TabWidget::set_window_controls_visible(bool visible)
{
    auto changed = m_window_controls_visible != visible;
    m_window_controls_visible = visible;
    update_toolbar_window_controls_visibility();
    update_tab_chrome_visibility();
    update_tab_layout();
    // NB: The sidebar's top row and a strip with controls on the left keep room for the controls when they are shown.
    if (changed && (m_tab_bar->tab_layout() != TabLayout::Horizontal || (!use_native_macos_window_controls() && window_controls_on_left())))
        rebuild_layout();
}

void TabWidget::window_control_buttons_changed()
{
    // The open sidebar may have widened to fit the earlier window controls.
    m_vertical_tabs_expanded_width = saved_vertical_tabs_expanded_width();
    rebuild_layout();
}

void TabWidget::set_vertical_tabs_enabled(bool enabled)
{
    if (m_vertical_tabs_enabled == enabled)
        return;

    m_vertical_tabs_enabled = enabled;
    if (!m_vertical_tabs_enabled)
        set_vertical_tabs_hover_expanded(false);
    m_toolbar->set_vertical_tabs_enabled(enabled);
    rebuild_layout();
}

void TabWidget::set_everything_in_sidebar(bool everything_in_sidebar)
{
    if (m_everything_in_sidebar == everything_in_sidebar)
        return;
    m_everything_in_sidebar = everything_in_sidebar;
    // NB: The sidebar's top row holds other things now, which may need more room.
    apply_vertical_tabs_expanded_width(m_vertical_tabs_expanded_width);
    rebuild_layout();
}

// With everything in the sidebar, the open sidebar holds the toolbar. The collapsed sidebar leaves it across the top of
// the window, as without.
bool TabWidget::toolbar_is_in_sidebar() const
{
    if (!m_everything_in_sidebar || !m_vertical_tabs_enabled || !m_vertical_tabs_expanded)
        return false;
    // NB: While the sidebar opens or closes, the toolbar moves once its contents have faded out of where it was.
    if (toggle_moves_toolbar())
        return m_toggling_toolbar_in_sidebar;
    return true;
}

void TabWidget::set_vertical_tabs_expanded(bool expanded)
{
    if (m_vertical_tabs_collapse_pending && !expanded)
        return;
    if (m_vertical_tabs_expanded == expanded && !m_vertical_tabs_collapse_pending)
        return;

    m_vertical_tabs_toggle_shows_expanded = expanded;
    update_vertical_tabs_toggle_text();

    auto animate = m_vertical_tabs_enabled && m_tab_bar_visible && isVisible() && !SystemAppearance::prefers_reduced_motion();
    if (m_vertical_tabs_toggle_animation)
        m_vertical_tabs_toggle_animation->stop();
    m_vertical_tabs_toggling = false;
    m_vertical_tabs_collapse_pending = false;

    if (!animate) {
        m_vertical_tabs_expanded = expanded;
        set_vertical_tabs_hover_expanded(false);
        rebuild_layout();
        float_sidebar_buttons_while_toggling();
        slide_page_with_toggling_sidebar();
        return;
    }

    // The sidebar keeps its open layout while it narrows, and switches to the collapsed one at the end. Opening, it
    // switches at once and widens over the page.
    m_vertical_tabs_toggle_from_width = current_vertical_tabs_width();
    m_vertical_tabs_toggle_layout_width = vertical_tabs_layout_width();
    m_vertical_tabs_toggle_to_width = expanded ? vertical_tabs_expanded_width() : VERTICAL_TABS_COLLAPSED_WIDTH;
    set_vertical_tabs_hover_expanded(false);
    if (expanded)
        m_vertical_tabs_expanded = true;
    else
        m_vertical_tabs_collapse_pending = true;
    m_vertical_tabs_toggling = true;
    m_vertical_tabs_toggle_progress = 0.0;
    m_toggling_toolbar_in_sidebar = !expanded;
    // NB: The pictures of the buttons are taken where they are, before the layout changes.
    float_sidebar_buttons_while_toggling();
    rebuild_layout();
    float_sidebar_buttons_while_toggling();

    if (!m_vertical_tabs_toggle_animation) {
        m_vertical_tabs_toggle_animation = new QVariantAnimation(this);
        m_vertical_tabs_toggle_animation->setDuration(Motion::SLOW);
        m_vertical_tabs_toggle_animation->setEasingCurve(Motion::move_easing());
        m_vertical_tabs_toggle_animation->setStartValue(0.0);
        m_vertical_tabs_toggle_animation->setEndValue(1.0);
        connect(m_vertical_tabs_toggle_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_vertical_tabs_toggle_progress = value.toReal();
            m_vertical_tab_bar_column->update();
            update_tab_layout();
            // NB: The pinned tiles move with the toggle, even on a step that leaves the tabs' width as it was.
            m_tab_bar->refresh_tab_layout();
            float_sidebar_buttons_while_toggling();
            slide_page_with_toggling_sidebar();
            place_sidebar_toggle_in_corner();
            update_vertical_tabs_content_overlay();
        });
        connect(m_vertical_tabs_toggle_animation, &QVariantAnimation::finished, this, [this] {
            m_vertical_tabs_toggling = false;
            if (m_vertical_tabs_collapse_pending) {
                m_vertical_tabs_collapse_pending = false;
                m_vertical_tabs_expanded = false;
            }
            rebuild_layout();
            float_sidebar_buttons_while_toggling();
            slide_page_with_toggling_sidebar();
        });
    }
    m_vertical_tabs_toggle_animation->start();
}

static void set_picture_opacity(QWidget& picture, qreal opacity)
{
    auto& effect = static_cast<QGraphicsOpacityEffect&>(*picture.graphicsEffect());
    effect.setOpacity(opacity);
    // QWidget::render() draws a child whose graphics effect is fully opaque at twice its offset in the target.
    effect.setEnabled(opacity < 1);
}

// On the left, the Ladybird and all-tabs buttons sit after the window controls, followed by the sidebar's toggle, in the toolbar
// beside the collapsed sidebar. While the sidebar opens or closes, no layout holds them, so pictures of them stand in: The
// Ladybird and all-tabs buttons keep their place, and the toggle rides the sidebar's edge. With everything in the sidebar,
// the all-tabs button fades with the toolbar's row, and the toggle stays in its corner and needs no picture. The pictures
// lie on a strip in the color of what is around them, which the page slides under.
// Custom window controls on the sidebar's side keep their place on the strip as well, clear of its narrowing layout.
// NB: The page is native, and would cover pictures that aren't. The strip is native and opaque, as transparent native
//     views over the page leave trails of what moves below them.
void TabWidget::float_sidebar_buttons_while_toggling()
{
    auto controls_float = !use_native_macos_window_controls() && vertical_tabs_hold_window_controls();
    auto floats = m_vertical_tabs_toggling;
    if (!floats) {
        if (!m_floating_buttons_strip)
            return;
        m_floating_buttons_strip->hide();
        m_ladybird_button->show();
        m_all_tabs_button->setVisible(m_show_all_tabs_button);
        return;
    }

    if (!m_floating_buttons_strip) {
        m_floating_buttons_strip = new QWidget(this);
        m_floating_buttons_strip->setAttribute(Qt::WA_TransparentForMouseEvents);
        m_floating_buttons_strip->setAutoFillBackground(true);
#if defined(AK_OS_MACOS)
        m_floating_buttons_strip->setAttribute(Qt::WA_DontCreateNativeAncestors);
        m_floating_buttons_strip->setAttribute(Qt::WA_NativeWindow);
#elif defined(USE_DIRECTX)
        new FloatingSurfaceLayer(*m_floating_buttons_strip, nullptr, 0);
#endif
    }
    // The strip goes from the color of the open sidebar's top row to that of the toolbar beside the collapsed sidebar.
    auto open_color = ChromeStyle::chrome_sidebar_background(Theme::chrome_palette(*this));
    auto collapsed_color = Theme::chrome(*this).toolbar;
    auto collapsedness = vertical_tabs_toggle_collapsedness();
    auto mix = [&](float open, float collapsed) { return open + ((collapsed - open) * collapsedness); };
    auto strip_palette = m_floating_buttons_strip->palette();
    strip_palette.setColor(QPalette::Window, QColor::fromRgbF(mix(open_color.redF(), collapsed_color.redF()), mix(open_color.greenF(), collapsed_color.greenF()), mix(open_color.blueF(), collapsed_color.blueF())));
    m_floating_buttons_strip->setPalette(strip_palette);

    // NB: The pictures are taken once, where the buttons were in place. A toggle that is reversed midway keeps them.
    auto take_pictures = !m_floating_buttons_strip->isVisible();
    auto make_image = [&](QLabel*& image, QWidget& button) {
        if (!image) {
            image = new QLabel(m_floating_buttons_strip);
            image->setAttribute(Qt::WA_TransparentForMouseEvents);
            image->setGraphicsEffect(new QGraphicsOpacityEffect(image));
            set_picture_opacity(*image, 1);
        } else if (!take_pictures) {
            return;
        }
        auto device_pixel_ratio = button.devicePixelRatioF();
        QPixmap picture(button.size() * device_pixel_ratio);
        picture.setDevicePixelRatio(device_pixel_ratio);
        picture.fill(Qt::transparent);
        button.render(&picture, QPoint(), QRegion(), QWidget::DrawChildren);
        image->setPixmap(picture);
        image->setFixedSize(button.size());
    };

    if (controls_float) {
        auto& controls = m_vertical_tabs_collapse_pending ? *m_window_controls : m_toolbar->window_controls();
        make_image(m_floating_window_controls, controls);
        m_window_controls->hide();
    }

    if (m_floating_window_controls)
        m_floating_window_controls->setVisible(controls_float);

    auto toolbar_height = WindowToolbar::toolbar_height(should_show_window_controls_in_tab_toolbar());
    auto center_y = [&](QWidget const& image) { return (toolbar_height - image.height()) / 2; };

    if (vertical_tabs_are_on_right()) {
        // The tab buttons and any window controls stay anchored to the window's right edge.
        if (m_floating_ladybird_button)
            m_floating_ladybird_button->hide();

        m_ladybird_button->show();
        make_image(m_floating_all_tabs_button, *m_all_tabs_button);
        make_image(m_floating_sidebar_toggle, *m_vertical_tabs_toggle_button);

        m_all_tabs_button->hide();
        m_vertical_tabs_toggle_button->hide();
        m_floating_all_tabs_button->setVisible(m_show_all_tabs_button);
        m_floating_sidebar_toggle->setVisible(m_show_sidebar_button);
        set_picture_opacity(*m_floating_all_tabs_button, 1);

        auto& all_tabs = *m_floating_all_tabs_button;
        auto& toggle = *m_floating_sidebar_toggle;

        auto gap = m_toolbar->trailing_sidebar_slot().layout()->spacing();
        auto toggle_x = m_show_all_tabs_button ? all_tabs.width() : 0;
        if (m_show_all_tabs_button && m_show_sidebar_button)
            toggle_x += gap;
        auto buttons_width = toggle_x + (m_show_sidebar_button ? toggle.width() : 0);
        auto strip_left = width() - m_toolbar->trailing_sidebar_slot_right_inset(m_window_controls_visible) - buttons_width;
        all_tabs.move(0, center_y(all_tabs));
        toggle.move(toggle_x, center_y(toggle));

        if (controls_float) {
            auto& controls = *m_floating_window_controls;
            controls.move(width() - vertical_tabs_side_margin(true) - controls.width() - strip_left, center_y(controls));
        }

        m_floating_buttons_strip->setGeometry(strip_left, 0, width() - strip_left, toolbar_height);
        m_floating_buttons_strip->setVisible(buttons_width > 0 || controls_float);
        m_floating_buttons_strip->raise();
        return;
    }

    make_image(m_floating_ladybird_button, *m_ladybird_button);
    make_image(m_floating_all_tabs_button, *m_all_tabs_button);
    make_image(m_floating_sidebar_toggle, *m_vertical_tabs_toggle_button);

    // NB: Once the toolbar is in the sidebar, the footer shows the real all-tabs button, which fades with it.
    auto moves_toolbar = toggle_moves_toolbar();
    auto button_is_in_footer = moves_toolbar && m_toggling_toolbar_in_sidebar;
    auto toggle_floats = m_show_sidebar_button && !sidebar_toggle_stays_in_corner();
    m_ladybird_button->hide();
    m_all_tabs_button->setVisible(m_show_all_tabs_button && button_is_in_footer);
    m_vertical_tabs_toggle_button->setVisible(m_show_sidebar_button && !toggle_floats);
    m_floating_ladybird_button->show();
    m_floating_all_tabs_button->setVisible(m_show_all_tabs_button && !button_is_in_footer);
    m_floating_sidebar_toggle->setVisible(toggle_floats);

    auto opacity = moves_toolbar ? clamp(1 - (static_cast<qreal>(sidebar_opening_time()) / TOOLBAR_ROW_FADE_DURATION), 0.0, 1.0) : 1.0;
    set_picture_opacity(*m_floating_all_tabs_button, opacity);

    auto column_origin = m_vertical_tab_bar_column->mapTo(this, QPoint());

    auto& ladybird = *m_floating_ladybird_button;
    auto& all_tabs = *m_floating_all_tabs_button;
    auto& toggle = *m_floating_sidebar_toggle;

    if (controls_float)
        m_floating_window_controls->move(vertical_tabs_side_margin(true), center_y(*m_floating_window_controls));

    auto ladybird_x = sidebar_ladybird_button_inset(vertical_tabs_hold_window_controls()) - LADYBIRD_BUTTON_FOCUS_RING_ROOM;
    auto all_tabs_x = ladybird_x + ladybird.width() + m_ladybird_buttons->layout()->spacing();
    auto after_leading_buttons_x = m_show_all_tabs_button ? all_tabs_x + all_tabs.width() : ladybird_x + ladybird.width();
    auto toggle_x = max(after_leading_buttons_x + m_toolbar->sidebar_slot().layout()->spacing(), current_vertical_tabs_width() - vertical_tabs_side_margin(true) - SIDEBAR_TOGGLE_PAGE_SIDE_MARGIN - toggle.width());
    ladybird.move(ladybird_x, center_y(ladybird));
    all_tabs.move(all_tabs_x, center_y(all_tabs));
    toggle.move(toggle_x, center_y(toggle));
    auto strip_width = toggle_floats ? toggle_x + toggle.width() : button_is_in_footer ? ladybird_x + ladybird.width()
                                                                                       : after_leading_buttons_x;
    m_floating_buttons_strip->setGeometry(column_origin.x(), column_origin.y(), strip_width, toolbar_height);
    m_floating_buttons_strip->show();
    m_floating_buttons_strip->raise();
}

// While the sidebar on the left opens or closes, the page and its toolbar slide along with the sidebar's edge, so neither
// is covered by the sidebar nor left apart from it. The page keeps the width it has beside the collapsed sidebar,
// reaching past the window's edge where the sidebar is wider, so it resizes only once: as the sidebar starts to close, or
// once it is open.
// NB: The sidebar on the right widens over the page instead, as sliding the toolbar to the left would take the window
//     controls and the navigation buttons under the window's edge.
bool TabWidget::slides_page_with_toggling_sidebar() const
{
    return m_vertical_tabs_toggling && !vertical_tabs_are_on_right();
}

void TabWidget::slide_page_with_toggling_sidebar()
{
    if (!slides_page_with_toggling_sidebar()) {
        m_toolbar->set_leading_room(0);
        m_toolbar->set_contents_opacity(1);
        m_toolbar->set_field_clip({});
        if (m_toolbar_row_backdrop)
            m_toolbar_row_backdrop->hide();
        return;
    }
    if (toggle_moves_toolbar()) {
        move_toolbar_with_toggling_sidebar();
        return;
    }
    // NB: The toolbar's contents start where they sit beside the collapsed sidebar, until the sidebar's edge reaches them.
    auto toggle_size = m_show_sidebar_button && !sidebar_toggle_stays_in_corner() ? COLLAPSED_VERTICAL_TABS_TOGGLE_BUTTON_SIZE : QSize {};
    m_toolbar->set_leading_room(max(0, m_toolbar->lead_beside_collapsed_sidebar(*m_ladybird_buttons, toggle_size, m_window_controls_visible) - current_vertical_tabs_width()));
    auto page_width = m_vertical_tabs_content->width() - min(m_vertical_tabs_toggle_from_width, m_vertical_tabs_toggle_to_width);
    m_page_column->setGeometry(current_vertical_tabs_width(), 0, page_width, m_vertical_tabs_content->height());
}

// With everything in the sidebar, the open sidebar holds the toolbar, and the collapsed one leaves it in its row across
// the top of the window. As the sidebar opens, the row's contents fade out, the sidebar widens over the page while the
// row shrinks to nothing and the page slides up with the row's bottom edge, and the sidebar's own contents fade in.
// Closing the sidebar does the same backwards. Nothing moves from one place to the other, and the page is only moved
// until it resizes at the end.
bool TabWidget::toggle_moves_toolbar() const
{
    return m_vertical_tabs_toggling && m_everything_in_sidebar && m_vertical_tabs_enabled && !vertical_tabs_are_on_right();
}

// How far the sidebar is into opening, in milliseconds. Closing, this counts down.
int TabWidget::sidebar_opening_time() const
{
    auto elapsed = m_vertical_tabs_toggle_animation && m_vertical_tabs_toggle_animation->state() == QAbstractAnimation::Running
        ? m_vertical_tabs_toggle_animation->currentTime()
        : 0;
    return m_vertical_tabs_collapse_pending ? Motion::SLOW - elapsed : elapsed;
}

int TabWidget::toolbar_row_height_while_toggling() const
{
    return qRound(m_toolbar->height_in_row() * vertical_tabs_toggle_collapsedness());
}

void TabWidget::move_toolbar_with_toggling_sidebar()
{
    auto opening_time = sidebar_opening_time();
    if (auto in_sidebar = opening_time >= TOOLBAR_ROW_FADE_DURATION; in_sidebar != m_toggling_toolbar_in_sidebar) {
        m_toggling_toolbar_in_sidebar = in_sidebar;
        // NB: This comes back here once the toolbar has moved.
        rebuild_layout();
        float_sidebar_buttons_while_toggling();
        return;
    }

    // NB: The page reaches past the window's bottom edge while it is below the row, so it resizes only at the end.
    auto row_height = toolbar_row_height_while_toggling();
    auto page_left = min(m_vertical_tabs_toggle_from_width, m_vertical_tabs_toggle_to_width);
    m_page_column->setGeometry(page_left, row_height, m_vertical_tabs_content->width() - page_left, m_vertical_tabs_content->height());

    // NB: The tabs move down to make room for the toolbar in the sidebar, along with the row's bottom edge.
    update_vertical_tabs_column_margins();
    m_vertical_tab_bar_column_layout->activate();

    if (!m_toggling_toolbar_in_sidebar) {
        m_toolbar->setGeometry(0, 0, width(), m_toolbar->height_in_row());
        m_toolbar->stackUnder(m_vertical_tab_bar_column);
        // NB: The row's contents stay where they are beside the collapsed sidebar, whose buttons are in the sidebar now.
        auto toggle_size = m_show_sidebar_button && !sidebar_toggle_stays_in_corner() ? COLLAPSED_VERTICAL_TABS_TOGGLE_BUTTON_SIZE : QSize {};
        m_toolbar->set_leading_room(m_toolbar->lead_beside_collapsed_sidebar(*m_ladybird_buttons, toggle_size, m_window_controls_visible));
        m_toolbar->set_contents_opacity(clamp(1 - (static_cast<qreal>(opening_time) / TOOLBAR_ROW_FADE_DURATION), 0.0, 1.0));
        // NB: The field's panel is above the page, which slides up over the row.
        m_toolbar->set_field_clip(QRect(mapTo(window(), QPoint()), QSize(width(), row_height)));
        if (m_toolbar_row_backdrop)
            m_toolbar_row_backdrop->hide();
        return;
    }

    // NB: The sidebar's contents are where they will be in the open sidebar, and its widening edge uncovers them.
    auto open_width = max(m_vertical_tabs_toggle_from_width, m_vertical_tabs_toggle_to_width);
    auto side_margin = vertical_tabs_side_margin(true);
    auto contents_width = open_width - (2 * side_margin);
    auto top_row_bottom = m_vertical_tab_bar_column_layout->itemAt(0)->geometry().bottom() + 1;
    m_toolbar->setGeometry(side_margin, top_row_bottom, contents_width, m_toolbar->sizeHint().height());
    auto& navigation_buttons = m_toolbar->navigation_buttons();
    auto navigation_buttons_size = navigation_buttons.sizeHint();
    auto navigation_buttons_right = open_width - side_margin - SIDEBAR_TOGGLE_PAGE_SIDE_MARGIN;
    navigation_buttons.setGeometry(navigation_buttons_right - navigation_buttons_size.width(), (top_row_bottom - navigation_buttons_size.height()) / 2, navigation_buttons_size.width(), navigation_buttons_size.height());
    auto& footer = m_toolbar->sidebar_footer();
    auto footer_height = footer.sizeHint().height();
    auto footer_bottom = m_vertical_tab_bar_column->height() - m_vertical_tab_bar_column_layout->contentsMargins().bottom();
    footer.setGeometry(side_margin, footer_bottom - footer_height, contents_width, footer_height);
    auto fade_in_start = Motion::SLOW - SIDEBAR_CONTENTS_FADE_DURATION;
    m_toolbar->set_contents_opacity(clamp(static_cast<qreal>(opening_time - fade_in_start) / SIDEBAR_CONTENTS_FADE_DURATION, 0.0, 1.0));
    m_toolbar->set_field_clip({});

    // The row that the toolbar has left shrinks above the page.
    if (!m_toolbar_row_backdrop) {
        m_toolbar_row_backdrop = new QWidget(this);
        m_toolbar_row_backdrop->setAutoFillBackground(true);
    }
    auto backdrop_palette = m_toolbar_row_backdrop->palette();
    backdrop_palette.setColor(QPalette::Window, Theme::chrome(*this).toolbar);
    m_toolbar_row_backdrop->setPalette(backdrop_palette);
    m_toolbar_row_backdrop->setGeometry(0, 0, width(), row_height);
    m_toolbar_row_backdrop->show();
    m_toolbar_row_backdrop->stackUnder(m_vertical_tab_bar_column);
}

// While the sidebar collapses, its tab titles fade out at the start of its narrowing.
qreal TabWidget::vertical_tab_title_opacity() const
{
    if (!m_vertical_tabs_collapse_pending || !m_vertical_tabs_toggle_animation || m_vertical_tabs_toggle_animation->state() != QAbstractAnimation::Running)
        return 1;
    return max(0.0, 1 - (static_cast<qreal>(m_vertical_tabs_toggle_animation->currentTime()) / Motion::EXIT));
}

void TabWidget::set_vertical_tabs_expand_on_hover(bool expand_on_hover)
{
    if (m_vertical_tabs_expand_on_hover == expand_on_hover)
        return;

    m_vertical_tabs_expand_on_hover = expand_on_hover;
    if (!m_vertical_tabs_expand_on_hover)
        set_vertical_tabs_hover_expanded(false);
    rebuild_layout();
}

void TabWidget::set_vertical_tabs_position(WebView::VerticalTabsPosition position)
{
    if (m_vertical_tabs_position == position)
        return;

    m_vertical_tabs_position = position;
    set_vertical_tabs_hover_expanded(false);
    rebuild_layout();
}

bool TabWidget::event(QEvent* event)
{
    // NB: The chrome's colors follow the color scheme as well as the palette, and a color scheme change can leave the
    //     palette as it was, so that only a ThemeChange arrives.
    if (auto type = event->type(); type == QEvent::PaletteChange || type == QEvent::ApplicationPaletteChange || type == QEvent::ThemeChange) {
        recreate_icons();
        update_chrome_style();
    } else if (type == QEvent::WindowStateChange) {
        update_window_button_icons();
    } else if (type == QEvent::WindowActivate || type == QEvent::WindowDeactivate) {
        // An inactive window's tab titles and strip icons drop to the muted color.
        recreate_icons();
        m_tab_bar->update();
        m_ladybird_button->update();
    } else if (type == QEvent::Leave) {
        defer_update_vertical_tabs_hover_expanded();
    }

    return QWidget::event(event);
}

void TabWidget::dragEnterEvent(QDragEnterEvent* event)
{
    accept_tab_drag(event, this);
}

void TabWidget::dragLeaveEvent(QDragLeaveEvent* event)
{
    m_tab_bar->hide_drop_preview();
    QWidget::dragLeaveEvent(event);
}

void TabWidget::dragMoveEvent(QDragMoveEvent* event)
{
    accept_tab_drag(event, this);
}

// A tab dropped elsewhere in the tab strip's area, such as past the new tab button, lands at the nearest end of the
// strip.
void TabWidget::dropEvent(QDropEvent* event)
{
    accept_tab_drop(event, m_tab_bar->drop_index_at(m_tab_bar->mapFrom(this, event->position().toPoint())));
}

bool TabWidget::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_tab_bar && (event->type() == QEvent::Move || event->type() == QEvent::Resize))
        place_horizontal_new_tab_button();

    if (watched == m_vertical_tab_bar_column && event->type() == QEvent::Resize)
        place_sidebar_toggle_in_corner();

    // NB: The toolbar is still being made while the window gives its first events to this filter.
    if (event->type() == QEvent::LayoutRequest && m_toolbar && watched == &m_toolbar->sidebar_footer()) {
        auto footer_width = m_toolbar->sidebar_footer().minimumSizeHint().width() + (2 * vertical_tabs_side_margin(true));
        if (footer_width != m_sidebar_footer_width) {
            m_sidebar_footer_width = footer_width;
            if (m_everything_in_sidebar)
                update_tab_layout();
        }
    }

    if (watched == m_vertical_tab_bar_column && event->type() == QEvent::Paint) {
        paint_vertical_tabs_column();
        return true;
    }

    // The tab bar paints the selected tab and its feet over this line.
    if (watched == m_tab_bar_row && event->type() == QEvent::Paint) {
        QPainter painter(m_tab_bar_row);
        painter.fillRect(0, m_tab_bar_row->height() - 1, m_tab_bar_row->width(), 1, Theme::chrome(*this).divider);
        return true;
    }

    if (watched == m_tab_bar_row || watched == m_vertical_tab_bar_column) {
        auto* tab_strip = static_cast<QWidget*>(watched);

        switch (event->type()) {
        case QEvent::DragEnter:
        case QEvent::DragMove:
            accept_tab_drag(static_cast<QDragMoveEvent*>(event), tab_strip);
            return true;
        case QEvent::DragLeave:
            m_tab_bar->hide_drop_preview();
            return true;
        case QEvent::Drop: {
            auto* drop_event = static_cast<QDropEvent*>(event);
            accept_tab_drop(drop_event, m_tab_bar->drop_index_at(m_tab_bar->mapFrom(tab_strip, drop_event->position().toPoint())));
            return true;
        }
        default:
            break;
        }
    }

    if (is<BookmarksBar>(watched) && (event->type() == QEvent::Show || event->type() == QEvent::Hide))
        update_vertical_tabs_content_separator();

    if (watched == window() && event->type() == QEvent::Leave)
        defer_update_vertical_tabs_hover_expanded();

    // The window's top margin can change without moving the tab bar within the strip.
    if (event->type() == QEvent::ContentsRectChange && watched == window() && m_new_tab_button)
        place_horizontal_new_tab_button();

    if (event->type() == QEvent::Resize) {
        if (auto* current = as_if<Tab>(m_stacked_widget->currentWidget()); current && current->is_loaded() && watched == &current->view())
            size_hidden_pages_like_the_current_one();
    }

    if (watched == m_vertical_tabs_resize_handle) {
        auto reset_resize_handle = [this] {
            m_is_resizing_vertical_tabs = false;
            m_vertical_tabs_resize_handle->releaseMouse();
            QApplication::restoreOverrideCursor();
            set_resize_handle_property(VERTICAL_TABS_RESIZE_HANDLE_ACTIVE_PROPERTY, false);
        };

        if (event->type() == QEvent::Enter) {
            set_resize_handle_property(VERTICAL_TABS_RESIZE_HANDLE_HOVERED_PROPERTY, true);
        } else if (event->type() == QEvent::Leave) {
            if (!m_is_resizing_vertical_tabs)
                set_resize_handle_property(VERTICAL_TABS_RESIZE_HANDLE_HOVERED_PROPERTY, false);
        } else if (event->type() == QEvent::MouseButtonDblClick) {
            auto* mouse_event = static_cast<QMouseEvent*>(event);
            if (mouse_event->button() == Qt::LeftButton && m_vertical_tabs_expanded) {
                apply_vertical_tabs_expanded_width(VERTICAL_TABS_DEFAULT_EXPANDED_WIDTH);
                persist_vertical_tabs_expanded_width();
                return true;
            }
        } else if (event->type() == QEvent::MouseButtonPress) {
            auto* mouse_event = static_cast<QMouseEvent*>(event);
            if (mouse_event->button() != Qt::LeftButton)
                return QWidget::eventFilter(watched, event);

            m_is_resizing_vertical_tabs = true;
            m_vertical_tabs_resize_start_global_x = mouse_event->globalPosition().toPoint().x();
            m_vertical_tabs_resize_start_width = vertical_tabs_expanded_width();
            m_vertical_tabs_resize_handle->grabMouse();
            QApplication::setOverrideCursor(Qt::SizeHorCursor);
            set_resize_handle_property(VERTICAL_TABS_RESIZE_HANDLE_ACTIVE_PROPERTY, true);
            return true;
        } else if (event->type() == QEvent::MouseMove) {
            if (!m_is_resizing_vertical_tabs)
                return QWidget::eventFilter(watched, event);

            auto* mouse_event = static_cast<QMouseEvent*>(event);
            auto delta = mouse_event->globalPosition().toPoint().x() - m_vertical_tabs_resize_start_global_x;
            if (vertical_tabs_are_on_right())
                delta = -delta;
            apply_vertical_tabs_expanded_width(m_vertical_tabs_resize_start_width + delta);
            return true;
        } else if (event->type() == QEvent::MouseButtonRelease) {
            if (!m_is_resizing_vertical_tabs)
                return QWidget::eventFilter(watched, event);

            auto* mouse_event = static_cast<QMouseEvent*>(event);
            if (mouse_event->button() != Qt::LeftButton)
                return QWidget::eventFilter(watched, event);

            persist_vertical_tabs_expanded_width();
            reset_resize_handle();
            set_resize_handle_property(VERTICAL_TABS_RESIZE_HANDLE_HOVERED_PROPERTY, m_vertical_tabs_resize_handle->underMouse());
            return true;
        }
    }

    if (watched == m_vertical_tabs_content && event->type() == QEvent::Leave)
        defer_update_vertical_tabs_hover_expanded();

    if ((watched == m_page_column || watched == m_vertical_tabs_content) && (event->type() == QEvent::Move || event->type() == QEvent::Resize))
        place_toolbar_over_page_column();

    // NB: Each step of a sidebar toggle lays out the sidebar itself, with the pictures of its buttons on top.
    if (watched == m_toolbar && event->type() == QEvent::Resize && !slides_page_with_toggling_sidebar()) {
        update_vertical_tabs_column_margins();
        update_tab_layout();
    }

    auto is_vertical_tabs_hover_target = watched == m_vertical_tab_bar_column
        || watched == m_tab_bar
        || watched == m_new_tab_button;

    if (is_vertical_tabs_hover_target) {
        if (event->type() == QEvent::Enter) {
            if (can_expand_vertical_tabs_on_hover() && !m_vertical_tabs_hover_expanded && !m_vertical_tabs_hover_expand_timer->isActive()) {
                auto delay = Application::settings().config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay);
                m_vertical_tabs_hover_expand_timer->start(delay);
            }
        } else if (event->type() == QEvent::Leave) {
            defer_update_vertical_tabs_hover_expanded();
        }
    }

    if ((watched == m_tab_bar_row || watched == m_vertical_tab_bar_column) && window_has_chrome_in_titlebar(*this)) {
        auto is_empty_chrome_area = [this, watched](QPoint position) {
            if (watched == m_vertical_tab_bar_column) {
                auto* child = m_vertical_tab_bar_column->childAt(position);
                return child == nullptr;
            }

            return m_tab_bar_row->childAt(position) == nullptr;
        };

        if (event->type() == QEvent::MouseButtonDblClick) {
            auto* mouse_event = static_cast<QMouseEvent*>(event);
            if (mouse_event->button() == Qt::LeftButton && is_empty_chrome_area(mouse_event->pos())) {
                toggle_window_maximized();
                return true;
            }
        }

        if (event->type() == QEvent::MouseButtonPress) {
            auto* mouse_event = static_cast<QMouseEvent*>(event);
            if (mouse_event->button() == Qt::LeftButton && is_empty_chrome_area(mouse_event->pos()) && start_window_move())
                return true;
        }

        if (event->type() == QEvent::ContextMenu) {
            auto* context_menu_event = static_cast<QContextMenuEvent*>(event);
            if (is_empty_chrome_area(context_menu_event->pos())) {
                show_window_context_menu(*this, context_menu_event->globalPos());
                return true;
            }
        }
    }

    return QWidget::eventFilter(watched, event);
}

void TabWidget::resizeEvent(QResizeEvent* event)
{
    QWidget::resizeEvent(event);
    update_tab_layout();
    slide_page_with_toggling_sidebar();
}

// The stacked layout sizes only the current page, so the tabs behind it keep stale geometry: Qt's default 100x30 for
// a tab that was created before the window was first shown — which is every tab but the first on a command line, and
// every restored one. Their pages may already be loading. So, whenever the current page's view gets its size, then size
// every hidden page's view the same, until it has had a real size. A tab that hasn't loaded is skipped: It has no view
// yet, and it loads only once it's the current page, which the stacked layout sizes.
// NB: This hangs off the view's own resize event, not this widget's: At the window's first show, this widget is laid
// out before the current page's child layout has run. So at that point the current view still has its placeholder size.
void TabWidget::size_hidden_pages_like_the_current_one()
{
    auto* current = as_if<Tab>(m_stacked_widget->currentWidget());
    if (!current || !current->is_loaded())
        return;
    for (int i = 0; i < m_stacked_widget->count(); ++i) {
        if (auto* page = as_if<Tab>(m_stacked_widget->widget(i)); page && page != current && page->is_loaded())
            size_page_like(*page, *current);
    }
}

void TabWidget::accept_tab_drag(QDragMoveEvent* event, QWidget* target)
{
    if (!target_can_accept_tab_drop(*this, *event)) {
        m_tab_bar->hide_drop_preview();
        event->ignore();
        return;
    }

    if (!tab_drop_area_contains(*target, event->position().toPoint())) {
        m_tab_bar->hide_drop_preview();
        event->ignore();
        return;
    }

    m_tab_bar->update_drop_preview(m_tab_bar->mapFrom(target, event->position().toPoint()));
    event->setDropAction(Qt::MoveAction);
    event->accept();
}

void TabWidget::accept_tab_drop(QDropEvent* event, int index)
{
    if (!target_can_accept_tab_drop(*this, *event)) {
        event->ignore();
        return;
    }

    s_pending_tab_drop_target = this;
    s_pending_tab_drop_index = index;
    event->setDropAction(Qt::MoveAction);
    event->accept();
}

TabLayout TabWidget::current_tab_layout() const
{
    if (!m_vertical_tabs_enabled)
        return TabLayout::Horizontal;
    return vertical_tabs_effectively_expanded() ? TabLayout::VerticalExpanded : TabLayout::VerticalCollapsed;
}

// A tab dragged a little way off the strip, onto the toolbar for example, still lands in it. Only one dragged further
// away is detached into a window of its own.
bool TabWidget::tab_drop_area_contains(QWidget const& widget, QPoint position) const
{
    auto* drag_area = tab_drag_area_widget();
    auto position_in_drag_area = drag_area->mapFrom(window(), widget.mapTo(window(), position));
    auto drop_area = m_tab_bar->tab_layout() == TabLayout::Horizontal
        ? drag_area->rect().adjusted(0, -TAB_DETACH_DISTANCE, 0, TAB_DETACH_DISTANCE)
        : drag_area->rect().adjusted(-TAB_DETACH_DISTANCE, 0, TAB_DETACH_DISTANCE, 0);
    return drop_area.contains(position_in_drag_area);
}

QWidget* TabWidget::tab_drag_area_widget() const
{
    return m_tab_bar->tab_layout() == TabLayout::Horizontal ? m_tab_bar_row : m_vertical_tab_bar_column;
}

bool TabWidget::vertical_tabs_effectively_expanded() const
{
    return m_vertical_tabs_expanded || m_vertical_tabs_hover_expanded;
}

bool TabWidget::can_expand_vertical_tabs_on_hover() const
{
    return m_tab_bar_visible && m_vertical_tabs_enabled && m_vertical_tabs_expand_on_hover && !m_vertical_tabs_expanded;
}

bool TabWidget::cursor_is_over_vertical_tabs() const
{
    if (!m_vertical_tabs_content->isVisible())
        return false;

    // The sidebar stays open while its bookmarks menu or one of its submenus is in use.
    if (m_bookmarks_menu_button->isVisible() && m_bookmarks_menu->isVisible())
        return true;

    if (m_vertical_tab_bar_column->underMouse() || m_tab_bar->underMouse() || m_new_tab_button->underMouse())
        return true;

    auto vertical_tabs_x = vertical_tabs_are_on_right() ? max(0, m_vertical_tabs_content->width() - current_vertical_tabs_width()) : 0;
    auto vertical_tabs_rect = QRect {
        m_vertical_tabs_content->mapToGlobal(QPoint { vertical_tabs_x, 0 }),
        QSize { current_vertical_tabs_width(), m_vertical_tabs_content->height() },
    };
    return window()->underMouse() && vertical_tabs_rect.contains(QCursor::pos());
}

bool TabWidget::vertical_tabs_are_on_right() const
{
    return m_vertical_tabs_position == WebView::VerticalTabsPosition::Right;
}

bool TabWidget::window_controls_are_on_left() const
{
    return (m_vertical_tabs_enabled && m_everything_in_sidebar) || window_controls_on_left();
}

int TabWidget::vertical_tabs_layout_width() const
{
    if (!m_tab_bar_visible)
        return 0;
    // NB: While the sidebar opens or closes, the page keeps its room, and resizes once at the end.
    if (m_vertical_tabs_toggling)
        return m_vertical_tabs_toggle_layout_width;
    return m_vertical_tabs_expanded ? vertical_tabs_expanded_width() : VERTICAL_TABS_COLLAPSED_WIDTH;
}

bool TabWidget::should_show_window_controls_in_tab_toolbar() const
{
    return m_window_controls_visible && m_tab_bar->tab_layout() != TabLayout::Horizontal && !vertical_tabs_hold_window_controls() && !toolbar_is_in_sidebar();
}

// The expanded sidebar holds the window controls when they are on its side. With everything in the sidebar, they stay
// on the left so they remain visible without a toolbar row and keep their place as the sidebar toggles.
bool TabWidget::vertical_tabs_hold_window_controls() const
{
    return m_window_controls_visible && m_vertical_tabs_expanded && (window_controls_are_on_left() != vertical_tabs_are_on_right());
}

// The Ladybird button keeps clear of the controls held by the expanded sidebar.
int TabWidget::sidebar_ladybird_button_inset(bool after_window_controls) const
{
    if (!after_window_controls)
        return TOOLBAR_HORIZONTAL_MARGIN;
    if constexpr (use_native_macos_window_controls())
        return NATIVE_MACOS_WINDOW_CONTROLS_INSET + NATIVE_MACOS_WINDOW_CONTROLS_WIDTH + LADYBIRD_BUTTON_TRAFFIC_LIGHTS_GAP;
    return vertical_tabs_side_margin(true) + m_window_controls->sizeHint().width() + TOOLBAR_HORIZONTAL_MARGIN;
}

// The open sidebar's top row is level with the toolbar, and the collapsed sidebar starts below the toolbar and the line
// under it. The open sidebar's tabs start as far down as the collapsed sidebar's, so they stay in place as it toggles.
int TabWidget::vertical_tabs_header_spacing() const
{
    // NB: While the toolbar moves with the toggling sidebar, the tabs go from below the toolbar's row to below the
    //     toolbar in the sidebar. They make room for it before it fades in, and take it after it has faded out.
    if (toggle_moves_toolbar()) {
        auto below_row = m_toolbar->height_in_row() - WindowToolbar::toolbar_height(should_show_window_controls_in_tab_toolbar()) + VERTICAL_TABS_TOP_MARGIN - VERTICAL_TAB_BAR_END_ROOM;
        auto below_toolbar = m_toolbar->height_in_sidebar() + SIDEBAR_TOOLBAR_TABS_GAP - VERTICAL_TAB_BAR_END_ROOM;
        auto room_time = Motion::SLOW - SIDEBAR_CONTENTS_FADE_DURATION;
        auto room = Motion::move_easing().valueForProgress(clamp(static_cast<qreal>(sidebar_opening_time()) / room_time, 0.0, 1.0));
        return below_row + qRound((below_toolbar - below_row) * room);
    }
    auto toolbar_line_height = max(0, m_toolbar->height() - WindowToolbar::toolbar_height(should_show_window_controls_in_tab_toolbar()));
    return VERTICAL_TABS_TOP_MARGIN - VERTICAL_TAB_BAR_END_ROOM + toolbar_line_height;
}

// The open sidebar needs room for its window controls and header buttons even at its narrowest.
int TabWidget::minimum_vertical_tabs_expanded_width() const
{
    if (m_ladybird_buttons && vertical_tabs_are_on_right()) {
        auto top_row_width = vertical_tabs_side_margin(true) + SIDEBAR_TOGGLE_PAGE_SIDE_MARGIN + m_toolbar->trailing_sidebar_slot_right_inset(m_window_controls_visible);
        if (m_show_all_tabs_button)
            top_row_width += m_all_tabs_button->sizeHint().width();
        if (m_show_sidebar_button)
            top_row_width += COLLAPSED_VERTICAL_TABS_TOGGLE_BUTTON_SIZE.width();
        if (m_show_all_tabs_button && m_show_sidebar_button)
            top_row_width += m_toolbar->trailing_sidebar_slot().layout()->spacing();
        return max(VERTICAL_TABS_MIN_EXPANDED_WIDTH, top_row_width);
    }

    auto has_window_controls = use_native_macos_window_controls() || (m_window_controls_visible && window_controls_are_on_left() != vertical_tabs_are_on_right());
    if (!m_ladybird_buttons || (!has_window_controls && !m_everything_in_sidebar))
        return VERTICAL_TABS_MIN_EXPANDED_WIDTH;
    auto top_row_width = sidebar_ladybird_button_inset(has_window_controls) - LADYBIRD_BUTTON_FOCUS_RING_ROOM
        + m_ladybird_button->sizeHint().width() + SIDEBAR_TOGGLE_PAGE_SIDE_MARGIN + vertical_tabs_side_margin(true);
    if (m_everything_in_sidebar) {
        top_row_width += SIDEBAR_TOGGLE_MINIMUM_GAP + WindowToolbar::navigation_buttons_width_in_sidebar();
    } else {
        if (m_show_all_tabs_button)
            top_row_width += m_ladybird_buttons->layout()->spacing() + m_all_tabs_button->sizeHint().width();
        if (m_show_sidebar_button)
            top_row_width += SIDEBAR_TOGGLE_MINIMUM_GAP + VERTICAL_TABS_TOGGLE_BUTTON_SIZE;
    }
    if (use_native_macos_window_controls())
        return top_row_width;
    return max(VERTICAL_TABS_MIN_EXPANDED_WIDTH, top_row_width);
}

// How far the opening or closing sidebar is from open, from 0 when open to 1 when collapsed.
qreal TabWidget::vertical_tabs_toggle_collapsedness() const
{
    return m_vertical_tabs_collapse_pending ? m_vertical_tabs_toggle_progress : 1 - m_vertical_tabs_toggle_progress;
}

void TabWidget::update_toolbar_window_controls_visibility()
{
    m_toolbar->set_window_controls_visible(should_show_window_controls_in_tab_toolbar());
}

void TabWidget::rebuild_layout()
{
    // NB: Moving the page stack between layouts drops keyboard focus from the page, which leaves the window's keyboard
    //     shortcuts dead until something is clicked. Give focus back to whatever had it.
    QPointer<QWidget> focus_widget = QApplication::focusWidget();
    // NB: In the sidebar, the address field floats in a panel of the window's own.
    if (focus_widget && focus_widget->window() != window())
        focus_widget = nullptr;
    ScopeGuard restore_focus = [&] {
        if (!focus_widget)
            return;
        auto restore = [focus_widget = focus_widget] {
            if (!focus_widget || !focus_widget->isVisible())
                return;
#if defined(AK_OS_MACOS)
            make_appkit_window_first_responder(*focus_widget);
#endif
            focus_widget->setFocus();
        };
        // NB: A widget that moved under an already visible parent, like the toolbar does when the tabs move to the
        //     side, is only shown again on the next turn of the event loop.
        if (focus_widget->isVisible())
            restore();
        else
            QTimer::singleShot(0, focus_widget.data(), restore);
    };

    clear_layout(*m_main_layout);
    clear_layout(*m_tab_bar_row_layout);
    clear_layout(*m_page_column_layout);
    clear_layout(*m_vertical_tab_bar_column_layout);
    m_vertical_tabs_header_spacer = nullptr;
    m_vertical_tabs_footer_spacer = nullptr;
    clear_layout(*m_vertical_tabs_content_layout);

    m_tab_bar->set_vertical_tabs_position(m_vertical_tabs_position);
    m_tab_bar->set_pinned_tabs_in_rows(m_vertical_tabs_hover_expanded && !m_vertical_tabs_expanded);
    m_tab_bar->set_tab_layout(current_tab_layout());
    if constexpr (!use_native_macos_window_controls())
        set_window_control_button_order(*m_window_controls, window_controls_are_on_left());
    m_vertical_tabs_expanded_width = clamp(m_vertical_tabs_expanded_width, minimum_vertical_tabs_expanded_width(), VERTICAL_TABS_MAX_EXPANDED_WIDTH);
    update_toolbar_window_controls_visibility();
    m_toolbar->set_arrangement(toolbar_is_in_sidebar() ? ToolbarArrangement::Sidebar : ToolbarArrangement::Row, window_controls_are_on_left(), SIDEBAR_CONTENT_INSET - vertical_tabs_side_margin(true));

    // Keep room for the All Tabs button while a picture stands in for it during a sidebar animation.
    auto all_tabs_button_size_policy = m_all_tabs_button->sizePolicy();
    all_tabs_button_size_policy.setRetainSizeWhenHidden(m_show_all_tabs_button);
    m_all_tabs_button->setSizePolicy(all_tabs_button_size_policy);
    place_all_tabs_and_sidebar_toggle();
    m_all_tabs_button->setVisible(m_show_all_tabs_button);
    if (m_tab_bar->tab_layout() == TabLayout::Horizontal)
        m_vertical_tabs_toggle_button->hide();

    if (m_tab_bar->tab_layout() != TabLayout::Horizontal) {
        rebuild_layout_for_vertical_tabs();

        // The open sidebar runs the full height of the window, with the toolbar beside it above the page. The collapsed
        // sidebar sits below a toolbar across the whole window.
        // NB: The page stays in the page column either way, as a page that moves to another parent is shown at a stale
        //     place for a few frames on macOS.
        QWidget* page = m_page_column;
        if (m_vertical_tabs_expanded) {
            rebuild_page_column();
        } else {
            m_toolbar_follows_page_column = false;
            m_toolbar_placeholder->hide();
            m_main_layout->addWidget(m_toolbar);
            add_page_to_page_column();
        }
        m_page_column->show();

        if (slides_page_with_toggling_sidebar()) {
            // NB: While the sidebar opens or closes, the page is placed by slide_page_with_toggling_sidebar() rather
            //     than laid out.
            if (page->parentWidget() != m_vertical_tabs_content)
                page->setParent(m_vertical_tabs_content);
            m_vertical_tabs_reserved_space->hide();
            page->show();
        } else if (vertical_tabs_are_on_right()) {
            m_vertical_tabs_content_layout->addWidget(page, 1);
            m_vertical_tabs_content_layout->addWidget(m_vertical_tabs_reserved_space);
            m_vertical_tabs_reserved_space->show();
        } else {
            m_vertical_tabs_content_layout->addWidget(m_vertical_tabs_reserved_space);
            m_vertical_tabs_content_layout->addWidget(page, 1);
            m_vertical_tabs_reserved_space->show();
        }
        m_main_layout->addWidget(m_vertical_tabs_content, 1);
        m_vertical_tabs_content->show();
        if (slides_page_with_toggling_sidebar()) {
            m_main_layout->activate();
            slide_page_with_toggling_sidebar();
        }
    } else {
        rebuild_layout_for_horizontal_tabs();
        rebuild_page_column();

        m_main_layout->addWidget(m_tab_bar_row);
        m_main_layout->addWidget(m_page_column, 1);
        m_page_column->show();
        m_vertical_tabs_content->hide();
    }

    update_bookmarks_bar_visibility();
    update_tab_button_visibility();
    update_tab_chrome_visibility();
    update_tab_layout();
    place_toolbar_sidebar_buttons();
    m_main_layout->activate();
    place_toolbar_over_page_column();
}

void TabWidget::rebuild_layout_for_horizontal_tabs()
{
    m_tab_bar_row->setMinimumHeight(HORIZONTAL_TAB_STRIP_HEIGHT);
    m_tab_bar_row_layout->setSpacing(0);
    // NB: Without the traffic lights, the Ladybird button starts the strip, and its room for its focus ring takes part of
    //     the strip's margin.
    auto leading_margin = HORIZONTAL_TAB_STRIP_LEADING_MARGIN - (use_native_macos_window_controls() ? 0 : LADYBIRD_BUTTON_FOCUS_RING_ROOM);
    auto trailing_margin = HORIZONTAL_TAB_STRIP_TRAILING_MARGIN;
    if (!use_native_macos_window_controls() && window_controls_on_left() && m_window_controls_visible)
        swap(leading_margin, trailing_margin);
    m_tab_bar_row_layout->setContentsMargins(leading_margin, 0, trailing_margin, 0);

    set_dynamic_property_if_needed(*m_new_tab_button, VERTICAL_TABS_EXPANDED_PROPERTY, false);
    set_dynamic_property_if_needed(*m_new_tab_button, VERTICAL_TABS_BUTTON_PROPERTY, true);
    m_new_tab_button->setFixedSize(HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE, HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE);
    m_new_tab_button->setIconSize(QSize(HORIZONTAL_NEW_TAB_BUTTON_ICON_SIZE, HORIZONTAL_NEW_TAB_BUTTON_ICON_SIZE));
    m_new_tab_button->setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Fixed);

    // NB: The tabs sit on the bottom of the strip, so the selected tab meets the toolbar however tall the strip is.
    // NB: The new tab button is placed by place_horizontal_new_tab_button(), as its gap is measured from the last tab
    //     rather than from that tab's room for its foot. The row leaves room for it after the tab bar.
    m_new_tab_button->setParent(m_tab_bar_row);
    m_new_tab_button->show();
    auto new_tab_button_room = HORIZONTAL_NEW_TAB_BUTTON_GAP - HORIZONTAL_TAB_END_ROOM + HORIZONTAL_NEW_TAB_BUTTON_SIZE + horizontal_tab_strip_drag_space();
    // The Ladybird button comes first after the traffic lights, and first on the strip where the window controls are
    // on the other side. The all-tabs button follows it.
    // NB: The first tab's room for its foot takes part of the gap after the all-tabs button.
    m_ladybird_buttons->setParent(m_tab_bar_row);
    // NB: The buttons sit at the bottom of the tab row, and the Ladybird button's tile is centered in the strip.
    m_ladybird_button->set_tile_vertical_offset(HORIZONTAL_WINDOW_ITEM_CENTER - HORIZONTAL_TAB_TOP_INSET - (m_ladybird_button->sizeHint().height() / 2));
    m_ladybird_buttons->show();
    auto add_ladybird_buttons = [&] {
        m_tab_bar_row_layout->addWidget(m_ladybird_buttons, 0, Qt::AlignBottom);
        m_tab_bar_row_layout->addSpacing(LADYBIRD_BUTTONS_TRAILING_GAP - HORIZONTAL_TAB_END_ROOM);
    };
    if (window_controls_on_left())
        m_tab_bar_row_layout->addWidget(m_window_controls, 0, use_native_macos_window_controls() ? Qt::AlignVCenter : Qt::AlignBottom);
    add_ladybird_buttons();
    m_tab_bar_row_layout->addWidget(m_tab_bar, 0, Qt::AlignBottom);
    m_tab_bar_row_layout->addSpacing(new_tab_button_room);
    m_tab_bar_row_layout->addStretch(1);
    if (!window_controls_on_left())
        m_tab_bar_row_layout->addWidget(m_window_controls, 0, Qt::AlignBottom);
    place_horizontal_new_tab_button();
}

void TabWidget::place_horizontal_new_tab_button()
{
    if (m_tab_bar->tab_layout() != TabLayout::Horizontal)
        return;

    // The button is centered on the middle of the tabs, like everything else on the strip.
    auto tab_bar_geometry = m_tab_bar->geometry();
    // NB: While tabs open and close, the button follows the end of the tabs, rather than the end of the tab bar. The bar
    //     already grows to hold tabs that end beyond where they settle (see update_tab_layout()).
    auto x = tab_bar_geometry.right() + 1 - HORIZONTAL_TAB_END_ROOM + HORIZONTAL_NEW_TAB_BUTTON_GAP + min(0, m_tab_bar->horizontal_tabs_end_offset());
    // NB: The buttons are centered on the tabs' cards, which the strip's line runs through.
    auto card_height = HORIZONTAL_TAB_HEIGHT - HORIZONTAL_TAB_TOP_INSET - HORIZONTAL_TAB_CARD_SHAPE_TOP_INSET - HORIZONTAL_TAB_CARD_SHAPE_BOTTOM_INSET;
    auto nominal_top = tab_bar_geometry.top() + HORIZONTAL_TAB_TOP_INSET + HORIZONTAL_TAB_CARD_SHAPE_TOP_INSET
        + ((card_height - HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE) / 2);
    // Let the button reach the top of the strip when the window has no resize frame.
    auto hit_top = window()->contentsMargins().top() == 0 ? 0 : nominal_top;
    m_new_tab_button->setFixedHeight(HORIZONTAL_NEW_TAB_BUTTON_HIT_SIZE + nominal_top - hit_top);
    m_new_tab_button->move(x + ((HORIZONTAL_NEW_TAB_BUTTON_SIZE - m_new_tab_button->width()) / 2), hit_top);
    m_new_tab_button->raise();
}

// NB: Where the strip ends at the window's edge, its margin there is part of the free space.
int TabWidget::horizontal_tab_strip_drag_space() const
{
    if (window_controls_on_left())
        return HORIZONTAL_TAB_STRIP_DRAG_SPACE - m_tab_bar_row_layout->contentsMargins().right();
    return HORIZONTAL_TAB_STRIP_DRAG_SPACE;
}

static constexpr size_t RECENTLY_CLOSED_LIMIT = 5;

static QString time_since_closed(AK::Duration duration)
{
    auto minutes = duration.to_seconds() / 60;
    if (minutes < 1)
        return QStringLiteral("Just now");
    if (minutes < 60)
        return qformatted("{} min ago", minutes);
    auto hours = minutes / 60;
    if (hours < 24)
        return hours == 1 ? QStringLiteral("1 hour ago") : qformatted("{} hours ago", hours);
    auto days = hours / 24;
    return days == 1 ? QStringLiteral("Yesterday") : qformatted("{} days ago", days);
}

void TabWidget::update_toolbar_button_visibility()
{
    auto const& appearance = Application::settings().appearance();

    if (m_show_all_tabs_button == appearance.show_all_tabs_button
        && m_show_sidebar_button == appearance.show_sidebar_button
        && m_show_home_button == appearance.show_home_button) {
        return;
    }

    if (m_show_all_tabs_button && !appearance.show_all_tabs_button && m_all_tabs_popover && m_all_tabs_popover->isVisible())
        m_all_tabs_popover->close();

    m_show_all_tabs_button = appearance.show_all_tabs_button;
    m_show_sidebar_button = appearance.show_sidebar_button;
    m_show_home_button = appearance.show_home_button;
    m_toolbar->update_home_button();
    rebuild_layout();

    if (m_vertical_tabs_toggling)
        float_sidebar_buttons_while_toggling();
}

void TabWidget::show_all_tabs()
{
    if (!m_all_tabs_popover) {
        m_all_tabs_popover = new AllTabsPopover(this);
        m_all_tabs_popover->update_chrome_style(palette());
        m_all_tabs_popover->on_visibility_change = [this](bool visible) {
            m_all_tabs_button->setChecked(visible);
        };
        m_all_tabs_popover->on_tab_activated = [this](size_t index) {
            if (static_cast<int>(index) < count())
                set_current_index(static_cast<int>(index));
        };
        m_all_tabs_popover->on_recently_closed_activated = [this](size_t index) {
            if (index < m_recently_closed_unit_ids.size())
                Application::the().reopen_recently_closed_tab(as_if<BrowserWindow>(window()), m_recently_closed_unit_ids[index]);
        };
    }

    update_all_tabs_entries();

    if (m_all_tabs_button->isVisible()) {
        auto button_center = m_all_tabs_button->mapTo(window(), m_all_tabs_button->rect().center());
        auto alignment = button_center.x() > window()->width() / 2 ? PopoverAlignment::Trailing : PopoverAlignment::Leading;
        if (toolbar_is_in_sidebar())
            move_popover_above(*m_all_tabs_popover, *m_all_tabs_button, alignment);
        else
            move_popover_below(*m_all_tabs_popover, *m_all_tabs_button, alignment);
    } else if (m_ladybird_button->isVisible()) {
        move_popover_below(*m_all_tabs_popover, *m_ladybird_button, PopoverAlignment::Leading);
    } else {
        move_popover_below(*m_all_tabs_popover, *this, PopoverAlignment::Leading, QRect(TOOLBAR_HORIZONTAL_MARGIN, 0, 1, 1));
    }

    m_all_tabs_popover->show();
}

void TabWidget::set_tab_text(int index, QString const& text)
{
    m_tab_bar->setTabText(index, text);
    update_all_tabs_entries_soon();
}

void TabWidget::set_tab_icon(int index, QIcon const& icon)
{
    if (m_tab_bar->tabIcon(index).cacheKey() != icon.cacheKey())
        m_tab_bar->setTabIcon(index, icon);
    update_all_tabs_entries_soon();
}

// The open all-tabs list shows the tabs as they are, so it is filled again as tabs open, close or change behind it.
// NB: It waits for the turn to end, so that a tab being inserted or taken out is in its new place, and several changes
//     fill it once.
void TabWidget::update_all_tabs_entries_soon()
{
    if (!m_all_tabs_popover || !m_all_tabs_popover->isVisible() || m_all_tabs_entries_update_is_pending)
        return;
    m_all_tabs_entries_update_is_pending = true;
    Core::deferred_invoke([self = QPointer(this)] {
        if (!self)
            return;
        self->m_all_tabs_entries_update_is_pending = false;
        if (self->m_all_tabs_popover->isVisible())
            self->update_all_tabs_entries();
    });
}

void TabWidget::update_all_tabs_entries()
{
    Vector<AllTabsPopover::Entry> entries;
    entries.ensure_capacity(count());
    for (int index = 0; index < count(); ++index) {
        auto* tab = this->tab(index);
        auto url = tab->url();
        entries.unchecked_append({
            .icon = tab->favicon_on_panel(),
            .title = tab->title(),
            .detail = url.host().has_value() ? qstring_from_ak_string(url.serialized_host()) : QString {},
            .is_current = index == current_index(),
            .tab = tab,
        });
    }
    m_all_tabs_popover->set_tabs(AK::move(entries));

    Vector<AllTabsPopover::Entry> closed_entries;
    m_recently_closed_unit_ids.clear();
    if (auto* browser_window = as_if<BrowserWindow>(window())) {
        auto& session = browser_window->session();
        auto now = UnixDateTime::now();
        for (auto const& unit : session.recently_closed_units(RECENTLY_CLOSED_LIMIT)) {
            auto entry = browser_window->history_entry_for_url(unit.active_url);
            auto title = entry.has_value() && entry->title.has_value() && !entry->title->is_empty() ? qstring_from_ak_string(*entry->title) : qstring_from_ak_string(unit.active_url.serialize());
            if (unit.was_window)
                title = unit.tab_count == 1 ? QStringLiteral("Window with 1 tab") : qformatted("Window with {} tabs", unit.tab_count);
            closed_entries.append({
                .icon = entry.has_value() && entry->favicon_png.has_value() ? favicon_from_png(entry->favicon_png->bytes(), TAB_ICON_SIZE) : QIcon {},
                .title = AK::move(title),
                .detail = time_since_closed(now - unit.closed_at),
                .is_current = false,
                .tab = {},
            });
            m_recently_closed_unit_ids.append(unit.id);
        }
    }
    m_all_tabs_popover->set_recently_closed(AK::move(closed_entries));
}

// With everything in the sidebar, its toggle keeps to the bottom left corner, open or collapsed and all the way between.
bool TabWidget::sidebar_toggle_stays_in_corner() const
{
    return m_everything_in_sidebar && m_vertical_tabs_enabled;
}

bool TabWidget::bookmarks_are_in_sidebar() const
{
    return sidebar_toggle_stays_in_corner();
}

int TabWidget::sidebar_footer_reserved_height() const
{
    return WindowToolbar::sidebar_footer_height() * (m_show_sidebar_button && !vertical_tabs_effectively_expanded() ? 2 : 1);
}

void TabWidget::place_sidebar_toggle_in_corner()
{
    m_bookmarks_menu_button->setVisible(m_tab_bar_visible && bookmarks_are_in_sidebar());
    if (!sidebar_toggle_stays_in_corner())
        return;

    auto footer_height = WindowToolbar::sidebar_footer_height();
    auto reserved_height = sidebar_footer_reserved_height();

    if (m_vertical_tabs_footer_spacer && m_vertical_tabs_footer_spacer->sizeHint().height() != reserved_height) {
        m_vertical_tabs_footer_spacer->changeSize(0, reserved_height, QSizePolicy::Fixed, QSizePolicy::Fixed);
        m_vertical_tab_bar_column_layout->invalidate();
    }

    auto footer_top = m_vertical_tab_bar_column->height() - m_vertical_tab_bar_column_layout->contentsMargins().bottom() - footer_height;
    auto center_y = footer_top + footer_height / 2;
    if (m_show_sidebar_button) {
        auto size = COLLAPSED_VERTICAL_TABS_TOGGLE_BUTTON_SIZE;
        m_vertical_tabs_toggle_button->move((VERTICAL_TABS_COLLAPSED_WIDTH - size.width()) / 2, center_y - size.height() / 2);
        m_vertical_tabs_toggle_button->raise();
    }

    // Hover expansion keeps the toolbar in its row, so the sidebar places its bookmarks button itself.
    if (m_bookmarks_menu_button->parentWidget() != m_vertical_tab_bar_column)
        return;
    auto collapsed_x = (VERTICAL_TABS_COLLAPSED_WIDTH - m_bookmarks_menu_button->width()) / 2;
    auto collapsed_center_y = m_show_sidebar_button ? center_y - footer_height : center_y;
    auto bookmarks_x = collapsed_x;
    auto bookmarks_center_y = collapsed_center_y;
    if (toggle_moves_toolbar()) {
        // While the sidebar opens or closes, the button travels between its place above the toggle and its place in
        // the footer, after the all-tabs button.
        auto open_x = sidebar_first_footer_button_x();
        if (m_show_all_tabs_button)
            open_x += m_all_tabs_button->width() + m_toolbar->sidebar_footer().layout()->spacing();
        auto openness = 1 - vertical_tabs_toggle_collapsedness();
        bookmarks_x += qRound((open_x - collapsed_x) * openness);
        bookmarks_center_y += qRound((center_y - collapsed_center_y) * openness);
    } else if (m_show_sidebar_button && vertical_tabs_effectively_expanded()) {
        bookmarks_x = m_vertical_tabs_toggle_button->geometry().right() + 1;
        bookmarks_center_y = center_y;
    }
    m_bookmarks_menu_button->move(bookmarks_x, bookmarks_center_y - m_bookmarks_menu_button->height() / 2);
    m_bookmarks_menu_button->raise();
}

// The first footer button follows the toggle in the corner. With the toggle hidden, it is centered where the toggle
// would be.
int TabWidget::sidebar_first_footer_button_x() const
{
    if (m_show_sidebar_button)
        return m_vertical_tabs_toggle_button->geometry().right() + 1;
    return (VERTICAL_TABS_COLLAPSED_WIDTH - ALL_TABS_BUTTON_SIZE.width()) / 2;
}

// With everything in the open sidebar, the all-tabs and bookmarks buttons start its footer. On the right the all-tabs
// button stays beside the sidebar toggle, and everywhere else it sits beside the Ladybird button.
void TabWidget::place_all_tabs_and_sidebar_toggle()
{
    // While the sidebar opens or closes, the bookmarks button stays out of the footer, which fades. As it passes over
    // the sidebar toggle, clicks go through it to the toggle.
    auto bookmarks_travel = toggle_moves_toolbar();
    m_bookmarks_menu_button->setAttribute(Qt::WA_TransparentForMouseEvents, bookmarks_travel);
    if ((!toolbar_is_in_sidebar() || bookmarks_travel) && m_bookmarks_menu_button->parentWidget() != m_vertical_tab_bar_column)
        m_bookmarks_menu_button->setParent(m_vertical_tab_bar_column);

    if (m_tab_bar->tab_layout() != TabLayout::Horizontal && vertical_tabs_are_on_right()) {
        auto& slot = m_toolbar->trailing_sidebar_slot();
        auto* slot_layout = static_cast<QBoxLayout*>(slot.layout());

        if (m_all_tabs_button->parentWidget() != &slot) {
            m_all_tabs_button->setParent(&slot);
            slot_layout->insertWidget(0, m_all_tabs_button, 0, Qt::AlignVCenter);
        }

        if (m_vertical_tabs_toggle_button->parentWidget() != &slot) {
            m_vertical_tabs_toggle_button->setParent(&slot);
            slot_layout->insertWidget(1, m_vertical_tabs_toggle_button, 0, Qt::AlignVCenter);
        }

        m_vertical_tabs_toggle_button->set_size(COLLAPSED_VERTICAL_TABS_TOGGLE_BUTTON_SIZE);
        m_vertical_tabs_toggle_button->setVisible(m_show_sidebar_button);
        return;
    }

    if (sidebar_toggle_stays_in_corner()) {
        if (m_vertical_tabs_toggle_button->parentWidget() != m_vertical_tab_bar_column)
            m_vertical_tabs_toggle_button->setParent(m_vertical_tab_bar_column);
        m_vertical_tabs_toggle_button->set_size(COLLAPSED_VERTICAL_TABS_TOGGLE_BUTTON_SIZE);
        m_vertical_tabs_toggle_button->setVisible(m_show_sidebar_button);
        place_sidebar_toggle_in_corner();
        m_toolbar->set_sidebar_footer_leading_room(sidebar_first_footer_button_x() - vertical_tabs_side_margin(true));
    }

    if (!toolbar_is_in_sidebar()) {
        if (m_all_tabs_button->parentWidget() != m_ladybird_buttons) {
            m_all_tabs_button->setParent(m_ladybird_buttons);
            m_ladybird_buttons->layout()->addWidget(m_all_tabs_button);
            static_cast<QBoxLayout*>(m_ladybird_buttons->layout())->setAlignment(m_all_tabs_button, Qt::AlignVCenter);
        }
        return;
    }

    auto& footer = m_toolbar->sidebar_footer();
    auto* footer_layout = static_cast<QBoxLayout*>(footer.layout());

    if (m_all_tabs_button->parentWidget() != &footer) {
        m_all_tabs_button->setParent(&footer);
        footer_layout->insertWidget(0, m_all_tabs_button, 0, Qt::AlignVCenter);
    }

    if (!bookmarks_travel && m_bookmarks_menu_button->parentWidget() != &footer) {
        m_bookmarks_menu_button->setParent(&footer);
        footer_layout->insertWidget(1, m_bookmarks_menu_button, 0, Qt::AlignVCenter);
    }

    m_bookmarks_menu_button->setVisible(m_tab_bar_visible && bookmarks_are_in_sidebar());
}

void TabWidget::place_toolbar_sidebar_buttons()
{
    auto is_vertical = m_tab_bar->tab_layout() != TabLayout::Horizontal;
    auto on_right = is_vertical && vertical_tabs_are_on_right();

    // The toolbar's contents make room for the slot at once, or they keep its old room for a frame.
    ScopeGuard activate_toolbar_layout = [&] { m_toolbar->activate_layout(); };

    auto& slot = m_toolbar->sidebar_slot();
    auto& trailing_slot = m_toolbar->trailing_sidebar_slot();
    if (!on_right || !m_vertical_tabs_expanded)
        m_toolbar->restore_trailing_sidebar_slot();

    trailing_slot.setVisible(m_tab_bar_visible && on_right && (m_show_all_tabs_button || m_show_sidebar_button));

    if (!m_tab_bar_visible || !is_vertical || (m_vertical_tabs_expanded && !on_right)) {
        slot.hide();
        return;
    }

    auto* slot_layout = static_cast<QBoxLayout*>(slot.layout());
    if (m_ladybird_buttons->parentWidget() != &slot) {
        m_ladybird_buttons->setParent(&slot);
        m_ladybird_button->set_tile_vertical_offset(0);
        slot_layout->insertWidget(0, m_ladybird_buttons, 0, Qt::AlignVCenter);
    }

    if (!sidebar_toggle_stays_in_corner() && !on_right) {
        if (m_vertical_tabs_toggle_button->parentWidget() != &slot) {
            m_vertical_tabs_toggle_button->setParent(&slot);
            m_vertical_tabs_toggle_button->set_size(COLLAPSED_VERTICAL_TABS_TOGGLE_BUTTON_SIZE);
            slot_layout->insertWidget(1, m_vertical_tabs_toggle_button, 0, Qt::AlignVCenter);
        }

        m_vertical_tabs_toggle_button->setVisible(m_show_sidebar_button);
    }

    m_ladybird_buttons->show();
    slot.show();
}

void TabWidget::rebuild_layout_for_vertical_tabs()
{
    update_vertical_tabs_toggle_icon();
    auto reserved_width = vertical_tabs_layout_width();
    auto side_bar_width = current_vertical_tabs_width();
    m_vertical_tabs_reserved_space->setFixedWidth(reserved_width);
    m_vertical_tab_bar_column->setFixedWidth(side_bar_width);
    set_dynamic_property_if_needed(*m_vertical_tab_bar_column, VERTICAL_TABS_POSITION_PROPERTY, vertical_tabs_position_property_value(m_vertical_tabs_position));

    m_vertical_tab_bar_column_layout->setSpacing(0);
    update_vertical_tabs_column_margins();

    update_vertical_tabs_button_layout();

    auto* top_row_layout = new QHBoxLayout;
    top_row_layout->setSpacing(0);
    if (m_vertical_tabs_expanded) {
        // The open sidebar runs the full height of the window. Its top row sits beside the toolbar, and holds the
        // window controls when they are on its side, then the Ladybird and all-tabs buttons where they are beside the
        // collapsed sidebar, and the sidebar's toggle at the edge toward the page. With everything in the sidebar, the
        // navigation buttons are at that edge, the all-tabs button is in the footer, and the toggle is in its corner.
        //
        // On the right, the app button stays in the toolbar. The tab buttons keep the toolbar's inset from the window's
        // right edge, so neither moves when the sidebar toggles.
        auto trailing_room = m_toolbar->trailing_sidebar_slot_right_inset(m_window_controls_visible) - vertical_tabs_side_margin(true);
        if (vertical_tabs_hold_window_controls())
            trailing_room -= m_window_controls->sizeHint().width();
        auto trailing_margin = vertical_tabs_are_on_right() ? (vertical_tabs_hold_window_controls() ? 0 : trailing_room) : SIDEBAR_TOGGLE_PAGE_SIDE_MARGIN;
        top_row_layout->setContentsMargins(vertical_tabs_are_on_right() ? SIDEBAR_TOGGLE_PAGE_SIDE_MARGIN : 0, 0, trailing_margin, 0);
        top_row_layout->addStrut(WindowToolbar::toolbar_height(should_show_window_controls_in_tab_toolbar()));
        if (!sidebar_toggle_stays_in_corner() && !vertical_tabs_are_on_right()) {
            m_vertical_tabs_toggle_button->setParent(m_vertical_tab_bar_column);
            // NB: The button was smaller while it sat in the collapsed sidebar's slot.
            m_vertical_tabs_toggle_button->set_size({ VERTICAL_TABS_TOGGLE_BUTTON_SIZE, VERTICAL_TABS_TOGGLE_BUTTON_SIZE });
            m_vertical_tabs_toggle_button->setVisible(m_show_sidebar_button);
        }
        if (vertical_tabs_are_on_right()) {
            top_row_layout->addStretch(1);
            auto& buttons = m_toolbar->trailing_sidebar_slot();
            top_row_layout->addWidget(&buttons, 0, Qt::AlignVCenter);
            if (vertical_tabs_hold_window_controls()) {
                top_row_layout->addSpacing(trailing_room);
                if (m_vertical_tabs_toggling)
                    top_row_layout->addSpacing(m_window_controls->sizeHint().width());
                else
                    top_row_layout->addWidget(m_window_controls, 0, Qt::AlignVCenter);
            }
        } else {
            auto ladybird_leading_room = sidebar_ladybird_button_inset(vertical_tabs_hold_window_controls()) - vertical_tabs_side_margin(true) - LADYBIRD_BUTTON_FOCUS_RING_ROOM;

            if (!use_native_macos_window_controls() && vertical_tabs_hold_window_controls()) {
                // The floating strip shows the controls while the sidebar's layout narrows.
                if (!m_vertical_tabs_toggling) {
                    top_row_layout->addWidget(m_window_controls, 0, Qt::AlignVCenter);
                    ladybird_leading_room -= m_window_controls->sizeHint().width();
                }
            }

            top_row_layout->addSpacing(ladybird_leading_room);
            top_row_layout->addWidget(m_ladybird_buttons, 0, Qt::AlignVCenter);
            top_row_layout->addStretch(1);
            if (toolbar_is_in_sidebar()) {
                top_row_layout->addSpacing(SIDEBAR_TOGGLE_MINIMUM_GAP);
                // NB: While the sidebar toggles, the buttons are placed by move_toolbar_with_toggling_sidebar().
                auto& navigation_buttons = m_toolbar->navigation_buttons();
                if (toggle_moves_toolbar())
                    navigation_buttons.setParent(m_vertical_tab_bar_column);
                else
                    top_row_layout->addWidget(&navigation_buttons, 0, Qt::AlignVCenter);
                navigation_buttons.show();
            } else if (m_show_sidebar_button && !sidebar_toggle_stays_in_corner()) {
                top_row_layout->addSpacing(SIDEBAR_TOGGLE_MINIMUM_GAP);
                top_row_layout->addWidget(m_vertical_tabs_toggle_button, 0, Qt::AlignVCenter);
            }
        }
    } else {
        // Beside the collapsed rail, the Ladybird and all-tabs buttons sit in the toolbar, after the window controls
        // (see place_toolbar_sidebar_buttons()). Its tabs start as far below the toolbar as the open sidebar's start
        // below its top row.
        m_vertical_tab_bar_column_layout->addSpacing(VERTICAL_TABS_TOP_MARGIN - VERTICAL_TAB_BAR_END_ROOM);
    }

    if (m_vertical_tabs_expanded) {
        if (!vertical_tabs_are_on_right()) {
            m_ladybird_buttons->setParent(m_vertical_tab_bar_column);
            m_ladybird_button->set_tile_vertical_offset(0);
            m_ladybird_buttons->show();
        }

        m_vertical_tab_bar_column_layout->addLayout(top_row_layout);

        if (toolbar_is_in_sidebar() && !toggle_moves_toolbar()) {
            // Below its top row, the sidebar holds the toolbar's navigation buttons and address field.
            m_vertical_tab_bar_column_layout->addWidget(m_toolbar);
            m_toolbar->setVisible(m_tab_bar_visible);
            m_vertical_tab_bar_column_layout->addSpacing(SIDEBAR_TOOLBAR_TABS_GAP - VERTICAL_TAB_BAR_END_ROOM);
        } else {
            // NB: While the sidebar toggles, the toolbar and the footer are placed by move_toolbar_with_toggling_sidebar().
            if (toolbar_is_in_sidebar()) {
                for (auto* widget : { static_cast<QWidget*>(m_toolbar), &m_toolbar->sidebar_footer() }) {
                    if (widget->parentWidget() != m_vertical_tab_bar_column)
                        widget->setParent(m_vertical_tab_bar_column);
                    widget->setVisible(m_tab_bar_visible);
                }
            }
            m_vertical_tabs_header_spacer = new QSpacerItem(0, vertical_tabs_header_spacing(), QSizePolicy::Fixed, QSizePolicy::Fixed);
            m_vertical_tab_bar_column_layout->addItem(m_vertical_tabs_header_spacer);
        }
    } else {
        delete top_row_layout;
    }

    m_vertical_tab_bar_column_layout->addWidget(m_tab_bar);
    m_vertical_tab_bar_column_layout->addWidget(m_new_tab_button, 0, vertical_tabs_are_on_right() ? Qt::AlignRight : Qt::AlignLeft);
    m_vertical_tab_bar_column_layout->addStretch(1);

    // The toolbar's other buttons sit at the bottom of the sidebar that holds it.
    if (m_vertical_tabs_expanded && toolbar_is_in_sidebar() && !toggle_moves_toolbar()) {
        m_vertical_tab_bar_column_layout->addWidget(&m_toolbar->sidebar_footer());
    } else if (sidebar_toggle_stays_in_corner()) {
        m_vertical_tabs_footer_spacer = new QSpacerItem(0, sidebar_footer_reserved_height(), QSizePolicy::Fixed, QSizePolicy::Fixed);
        m_vertical_tab_bar_column_layout->addItem(m_vertical_tabs_footer_spacer);
    }
}

// A divider runs along the sidebar's edge toward the page.
void TabWidget::paint_vertical_tabs_column()
{
    QPainter painter(m_vertical_tab_bar_column);
    QStyleOption option;
    option.initFrom(m_vertical_tab_bar_column);
    m_vertical_tab_bar_column->style()->drawPrimitive(QStyle::PE_Widget, &option, &painter, m_vertical_tab_bar_column);

    auto const& chrome = Theme::chrome(*this);
    auto column_rect = m_vertical_tab_bar_column->rect();
    auto page_edge_x = vertical_tabs_are_on_right() ? column_rect.left() : column_rect.right();

    // NB: While the sidebar opens or closes, its top row turns between its own color and the toolbar's, which the
    //     collapsed sidebar sits below, so that the corner doesn't change color at once as the layout switches.
    auto top_row_height = 0;
    if (m_vertical_tabs_toggling) {
        auto collapsedness = vertical_tabs_toggle_collapsedness();
        top_row_height = WindowToolbar::toolbar_height(should_show_window_controls_in_tab_toolbar());
        painter.fillRect(QRect(0, 0, column_rect.width(), top_row_height), ChromeStyle::mix(chrome.sidebar, chrome.toolbar, collapsedness));
        auto faded_divider = chrome.divider;
        faded_divider.setAlphaF(faded_divider.alphaF() * (1 - collapsedness));
        painter.fillRect(QRect(page_edge_x, 0, 1, top_row_height), faded_divider);
    }
    painter.fillRect(QRect(page_edge_x, top_row_height, 1, column_rect.height() - top_row_height), chrome.divider);
}

void TabWidget::update_vertical_tabs_column_margins()
{
    // NB: In the open sidebar, the tabs are inset alike from both of its sides. The collapsed sidebar's tab bar reaches
    //     the page's side of it.
    auto expanded = m_tab_bar->tab_layout() != TabLayout::VerticalCollapsed;
    auto side_margin = vertical_tabs_side_margin(expanded);
    auto page_side_margin = expanded ? side_margin : 0;
    auto left = vertical_tabs_are_on_right() ? page_side_margin : side_margin;
    auto right = vertical_tabs_are_on_right() ? side_margin : page_side_margin;
    m_vertical_tab_bar_column_layout->setContentsMargins(left, 0, right, 8);
    if (m_vertical_tabs_header_spacer && m_vertical_tabs_header_spacer->sizeHint().height() != vertical_tabs_header_spacing()) {
        m_vertical_tabs_header_spacer->changeSize(0, vertical_tabs_header_spacing(), QSizePolicy::Fixed, QSizePolicy::Fixed);
        m_vertical_tab_bar_column_layout->invalidate();
    }
}

// The toolbar heads the page column, except beside the collapsed sidebar, where it runs across the whole window.
// NB: The toolbar is never moved to another parent, as that would hide it for a frame and take focus from the address
//     field. Instead, it is placed over a stand-in at the top of the page column.
void TabWidget::rebuild_page_column()
{
    // NB: The open sidebar that holds the toolbar is a native view on macOS, which a widget lying over it cannot draw on,
    //     so the toolbar moves into the sidebar after all. It comes back here when the sidebar no longer holds it.
    if (toolbar_is_in_sidebar()) {
        m_toolbar_follows_page_column = false;
        m_toolbar_placeholder->hide();
        add_page_to_page_column();
        return;
    }
    if (m_toolbar->parentWidget() != this) {
        m_toolbar->setParent(this);
        m_toolbar->setVisible(m_tab_bar_visible);
    }
    // NB: While the sidebar toggles with everything in it, the toolbar keeps its row across the window instead.
    if (toggle_moves_toolbar()) {
        m_toolbar_follows_page_column = false;
        m_toolbar_placeholder->hide();
        add_page_to_page_column();
        return;
    }

    m_toolbar_follows_page_column = true;
    m_toolbar_placeholder->setVisible(m_tab_bar_visible);
    m_page_column_layout->addWidget(m_toolbar_placeholder);
    add_page_to_page_column();
}

// The notification bars and then the bookmarks bar head the page, unless the bookmarks bar only shows over the page
// while the pointer is near the toolbar. The tab performance monitor's row ends the column.
void TabWidget::add_page_to_page_column()
{
    m_page_column_layout->addWidget(m_notification_bar_column);
    if (!m_bookmarks_bar->shows_over_page())
        m_page_column_layout->addWidget(m_bookmarks_bar);
    m_page_row = new QHBoxLayout;
    m_page_row->setSpacing(0);
    m_page_column_layout->addLayout(m_page_row, 1);
    m_page_row->addWidget(m_stacked_widget, 1);
    if (m_extension_side_panel)
        m_page_row->addWidget(m_extension_side_panel);
    m_page_column_layout->addWidget(&m_toolbar->performance_monitor_row());
}

void TabWidget::set_extension_side_panel(ExtensionSidePanel* panel)
{
    if (m_extension_side_panel == panel)
        return;
    if (m_extension_side_panel) {
        m_page_row->removeWidget(m_extension_side_panel);
        m_extension_side_panel->hide();
    }
    m_extension_side_panel = panel;
#ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    m_page_host->set_clip_page_window_to_widget(panel != nullptr);
#endif
    if (panel) {
        m_page_row->addWidget(panel);
        panel->show();
    }
    m_page_column_layout->activate();
}

void TabWidget::update_bookmarks_bar_visibility()
{
    m_bookmarks_bar->set_suppressed(bookmarks_are_in_sidebar());

    auto index = m_page_column_layout->indexOf(m_bookmarks_bar);
    if (m_bookmarks_bar->shows_over_page() && index != -1)
        m_page_column_layout->removeWidget(m_bookmarks_bar);
    else if (!m_bookmarks_bar->shows_over_page() && index == -1)
        m_page_column_layout->insertWidget(m_page_column_layout->indexOf(m_page_row), m_bookmarks_bar);

    m_bookmarks_bar->update_geometry();
}

void TabWidget::place_toolbar_over_page_column()
{
    if (!m_toolbar_follows_page_column)
        return;

    // NB: The stand-in is as tall as the toolbar, which is only known once a tab's toolbar is in it.
    if (auto toolbar_height = m_toolbar->sizeHint().height(); m_toolbar_placeholder->height() != toolbar_height) {
        m_toolbar_placeholder->setFixedHeight(toolbar_height);
        m_page_column_layout->activate();
    }

    // NB: The toolbar lies over the page rather than in a layout, so its stand-in keeps the window wide enough for it.
    m_toolbar_placeholder->setMinimumWidth(m_toolbar->minimumSizeHint().width());

    auto position = m_page_column->mapTo(this, QPoint());
    // NB: While the sidebar toggles, the page reaches past the window's edge, but the toolbar stays within the window.
    auto toolbar_width = min(m_page_column->width(), width() - position.x());
    m_toolbar->setGeometry(position.x(), position.y(), toolbar_width, m_toolbar_placeholder->height());
    m_toolbar->stackUnder(m_vertical_tab_bar_column);

    // Reparenting the page column when switching tab layouts can put its placeholder above the toolbar.
    if (m_page_column->parentWidget() == this)
        m_page_column->stackUnder(m_toolbar);

    if (m_collapsed_sidebar_top_edge->isVisible())
        m_collapsed_sidebar_top_edge->raise();
    if (m_vertical_tabs_content_separator->isVisible())
        m_vertical_tabs_content_separator->raise();
}

// The width of the vertical tabs where the opening or closing sidebar is open, and where it is collapsed.
int TabWidget::vertical_tabs_toggle_open_tab_width() const
{
    auto sidebar_width = m_vertical_tabs_collapse_pending ? m_vertical_tabs_toggle_from_width : m_vertical_tabs_toggle_to_width;
    return max(0, sidebar_width - vertical_tabs_horizontal_margin_width(m_tab_bar->tab_layout()));
}

int TabWidget::vertical_tabs_toggle_collapsed_tab_width() const
{
    auto sidebar_width = m_vertical_tabs_collapse_pending ? m_vertical_tabs_toggle_to_width : m_vertical_tabs_toggle_from_width;
    return max(0, sidebar_width - vertical_tabs_horizontal_margin_width(m_tab_bar->tab_layout()));
}

// With everything in the sidebar, the open sidebar is at least as wide as the toolbar's buttons in its footer need, which
// the update button joins and leaves. The width that was set stays as it was, so the sidebar narrows to it again once
// they need less.
int TabWidget::vertical_tabs_expanded_width() const
{
    if (!m_everything_in_sidebar)
        return m_vertical_tabs_expanded_width;
    return max(m_vertical_tabs_expanded_width, m_sidebar_footer_width);
}

int TabWidget::current_vertical_tabs_width() const
{
    if (m_vertical_tabs_toggling)
        return m_vertical_tabs_toggle_from_width + qRound((m_vertical_tabs_toggle_to_width - m_vertical_tabs_toggle_from_width) * m_vertical_tabs_toggle_progress);
    if (m_vertical_tabs_hover_expanded)
        return VERTICAL_TABS_COLLAPSED_WIDTH + qRound((vertical_tabs_expanded_width() - VERTICAL_TABS_COLLAPSED_WIDTH) * m_vertical_tabs_hover_expand_progress);

    return vertical_tabs_effectively_expanded() ? vertical_tabs_expanded_width() : VERTICAL_TABS_COLLAPSED_WIDTH;
}

void TabWidget::apply_vertical_tabs_expanded_width(int width)
{
    auto clamped_width = clamp(width, minimum_vertical_tabs_expanded_width(), VERTICAL_TABS_MAX_EXPANDED_WIDTH);
    if (m_vertical_tabs_expanded_width == clamped_width)
        return;

    m_vertical_tabs_expanded_width = clamped_width;
    update_tab_layout();
}

void TabWidget::persist_vertical_tabs_expanded_width()
{
    auto tab_settings = Application::settings().tab_settings();

    using ValueType = decltype(tab_settings.vertical_tabs_expanded_width)::ValueType;
    tab_settings.vertical_tabs_expanded_width = clamp(m_vertical_tabs_expanded_width, 0, NumericLimits<ValueType>::max());

    Application::settings().set_tab_settings(tab_settings);
}

void TabWidget::set_resize_handle_property(char const* property, bool enabled)
{
    set_dynamic_property_if_needed(*m_vertical_tab_bar_column, property, enabled);
}

void TabWidget::update_vertical_tabs_resize_handle()
{
    auto is_vertical = m_tab_bar->tab_layout() != TabLayout::Horizontal;
    // NB: The handle is a native view over the page, and shows what Qt drew behind it rather than the page. While the
    //     sidebar opens or closes, its edge moves away from the handle, so the handle stays hidden until it settles.
    auto show_resize_handle = m_tab_bar_visible && is_vertical && m_vertical_tabs_expanded && !m_vertical_tabs_toggling;
    m_vertical_tabs_resize_handle->setVisible(show_resize_handle);
    if (!show_resize_handle) {
        m_vertical_tabs_resize_handle->releaseMouse();
        if (m_is_resizing_vertical_tabs)
            QApplication::restoreOverrideCursor();
        m_is_resizing_vertical_tabs = false;
        set_resize_handle_property(VERTICAL_TABS_RESIZE_HANDLE_HOVERED_PROPERTY, false);
        set_resize_handle_property(VERTICAL_TABS_RESIZE_HANDLE_ACTIVE_PROPERTY, false);
        return;
    }

    auto handle_width = VERTICAL_TABS_RESIZE_HIT_AREA_WIDTH;
    auto divider_x = vertical_tabs_are_on_right() ? width() - vertical_tabs_layout_width() : vertical_tabs_layout_width();
    auto chrome_rect = vertical_tabs_chrome_rect();
    // NB: Keep the handle inside the sidebar. Native handles copy Qt's backing store, which does not contain the
    //     separately composited page on macOS.
    m_vertical_tabs_resize_handle->setGeometry(
        vertical_tabs_are_on_right() ? divider_x : divider_x - handle_width,
        chrome_rect.y(),
        handle_width,
        chrome_rect.height());
    m_vertical_tabs_resize_handle->raise();
}

void TabWidget::update_vertical_tabs_content_separator()
{
    // NB: The toolbar's bottom line is only there over the page. Over the collapsed sidebar, the sidebar's color takes its
    //     place, so that the toolbar's color doesn't show in a line along the sidebar's top.
    auto show_top_edge = m_tab_bar_visible && m_tab_bar->tab_layout() != TabLayout::Horizontal && !m_vertical_tabs_expanded;
    m_collapsed_sidebar_top_edge->setVisible(show_top_edge);
    if (show_top_edge) {
        auto palette = m_collapsed_sidebar_top_edge->palette();
        palette.setColor(QPalette::Window, Theme::chrome(*this).sidebar);
        m_collapsed_sidebar_top_edge->setPalette(palette);
        auto sidebar_width = current_vertical_tabs_width();
        m_collapsed_sidebar_top_edge->setGeometry(vertical_tabs_are_on_right() ? width() - sidebar_width : 0, max(0, m_toolbar->height() - 1), sidebar_width, 1);
        m_collapsed_sidebar_top_edge->raise();
    }

    // NB: With the toolbar in the sidebar, the page runs up to the window's top, so there is no toolbar above it to
    //     separate it from.
    auto has_page_bookmarks_bar = !m_bookmarks_bar->isHidden();
    auto show_content_separator = m_tab_bar_visible && m_tab_bar->tab_layout() != TabLayout::Horizontal && !has_page_bookmarks_bar && !toolbar_is_in_sidebar();
    m_vertical_tabs_content_separator->setVisible(show_content_separator);
    if (!show_content_separator)
        return;

    auto separator_x = vertical_tabs_are_on_right() ? 0 : max(0, current_vertical_tabs_width() - 1);
    auto separator_y = max(0, (toggle_moves_toolbar() ? toolbar_row_height_while_toggling() : m_toolbar->height()) - 1);
    auto separator_width = vertical_tabs_are_on_right() ? max(0, width() - current_vertical_tabs_width()) : max(0, width() - separator_x);
    m_vertical_tabs_content_separator->setGeometry(separator_x, separator_y, separator_width, 1);
    m_vertical_tabs_content_separator->raise();
}

void TabWidget::update_vertical_tabs_hover_layout()
{
    m_tab_bar->set_pinned_tabs_in_rows(m_vertical_tabs_hover_expanded && !m_vertical_tabs_expanded);
    m_tab_bar->set_tab_layout(current_tab_layout());

    m_tab_bar->set_vertical_tabs_position(m_vertical_tabs_position);
    set_dynamic_property_if_needed(*m_vertical_tab_bar_column, VERTICAL_TABS_POSITION_PROPERTY, vertical_tabs_position_property_value(m_vertical_tabs_position));
    update_vertical_tabs_column_margins();
    update_vertical_tabs_button_layout();

    place_sidebar_toggle_in_corner();
    update_tab_button_visibility();
    update_tab_layout();
}

QRect TabWidget::vertical_tabs_chrome_rect() const
{
    // NB: The open sidebar runs the full height of the window, and the collapsed one starts below the toolbar.
    auto chrome_height = m_vertical_tabs_expanded ? 0 : m_toolbar->height();
    auto chrome_width = current_vertical_tabs_width();
    return {
        vertical_tabs_are_on_right() ? max(0, width() - chrome_width) : 0,
        chrome_height,
        chrome_width,
        max(0, height() - chrome_height)
    };
}

int TabWidget::vertical_tabs_tab_width() const
{
    return max(0, current_vertical_tabs_width() - vertical_tabs_horizontal_margin_width(m_tab_bar->tab_layout()));
}

void TabWidget::update_vertical_tabs_button_layout()
{
    auto expanded = vertical_tabs_effectively_expanded();
    set_dynamic_property_if_needed(*m_new_tab_button, VERTICAL_TABS_BUTTON_PROPERTY, true);
    set_dynamic_property_if_needed(*m_new_tab_button, VERTICAL_TABS_EXPANDED_PROPERTY, expanded);
    auto tab_width = vertical_tabs_tab_width();
    auto button_size = QSize { tab_width, VERTICAL_TAB_HEIGHT };
    if (m_new_tab_button->minimumSize() != button_size || m_new_tab_button->maximumSize() != button_size)
        m_new_tab_button->setFixedSize(button_size);
    m_new_tab_button->setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Fixed);
}

void TabWidget::update_tab_layout()
{
    if (m_tab_updates_deferred)
        return;

    if (m_tab_bar->tab_layout() != TabLayout::Horizontal) {
        auto reserved_width = vertical_tabs_layout_width();
        auto side_bar_width = current_vertical_tabs_width();
        m_vertical_tabs_reserved_space->setFixedWidth(reserved_width);
        m_vertical_tab_bar_column->setFixedWidth(side_bar_width);
        set_dynamic_property_if_needed(*m_vertical_tab_bar_column, VERTICAL_TABS_POSITION_PROPERTY, vertical_tabs_position_property_value(m_vertical_tabs_position));
        update_vertical_tabs_button_layout();
        update_vertical_tabs_overlay_geometry();
        m_vertical_tabs_content_layout->activate();
        m_tab_bar->set_available_width(vertical_tabs_tab_width());
        update_vertical_tabs_resize_handle();
        update_vertical_tabs_content_separator();
        return;
    }

    update_vertical_tabs_resize_handle();
    update_vertical_tabs_content_separator();

    // Everything on the strip but the tab bar: its margins, the window controls, and the new tab button with its gap.
    auto margins = m_tab_bar_row_layout->contentsMargins();
    auto controls_width = margins.left() + margins.right() + HORIZONTAL_NEW_TAB_BUTTON_GAP - HORIZONTAL_TAB_END_ROOM + HORIZONTAL_NEW_TAB_BUTTON_SIZE + horizontal_tab_strip_drag_space();
    controls_width += m_ladybird_buttons->sizeHint().width() + LADYBIRD_BUTTONS_TRAILING_GAP - HORIZONTAL_TAB_END_ROOM;
    // NB: This is the room the window controls need, and not their width, which shrinks along with a strip that is too
    //     narrow for them. The minimum width below would then follow it down.
    if (!m_window_controls->isHidden())
        controls_width += m_window_controls->sizeHint().expandedTo(m_window_controls->minimumSize()).width();

    auto available_for_tabs = width() - controls_width;
    auto pinned_count = m_tab_bar->pinned_tab_count();

    // NB: The tab strip has no minimum width from its contents (see the constructor), so it keeps the window wide enough
    //     for its controls and one narrow tab with a minimum of its own.
    m_tab_bar_row->setMinimumWidth(controls_width + HORIZONTAL_TAB_FAVICON_ONLY_WIDTH + (2 * HORIZONTAL_TAB_END_ROOM));

    m_tab_bar->set_available_width(available_for_tabs);

    auto tabs_width = m_tab_bar->horizontal_pinned_tabs_width() + ((m_tab_bar->count() - pinned_count) * HORIZONTAL_TAB_MAX_WIDTH) + (2 * HORIZONTAL_TAB_END_ROOM);
    auto tab_bar_width = min(available_for_tabs, tabs_width + max(0, m_tab_bar->horizontal_tabs_end_offset()));
    m_tab_bar->setFixedWidth(max(0, tab_bar_width));
    place_horizontal_new_tab_button();
}

void TabWidget::update_tab_button_visibility()
{
    if (m_tab_updates_deferred)
        return;

    if (m_tab_bar->tab_layout() == TabLayout::VerticalCollapsed) {
        for (int index = 0; index < m_tab_bar->count(); ++index) {
            if (auto* button = m_tab_bar->tab_close_button(index))
                button->hide();
        }

        m_tab_bar->refresh_tab_layout();
        return;
    }

    for (int index = 0; index < m_tab_bar->count(); ++index) {
        if (auto* button = m_tab_bar->tab_audio_button(index))
            button->setVisible(true);
        if (auto* button = m_tab_bar->tab_close_button(index))
            button->setVisible(true);
    }

    // NB: A pinned tab using the microphone and the camera widens for its speaker, and the strip with it.
    if (m_tab_bar->tab_layout() == TabLayout::Horizontal)
        update_tab_layout();
    m_tab_bar->refresh_tab_layout();
}

void TabWidget::update_tab_chrome_visibility()
{
    auto tab_layout = m_tab_bar->tab_layout();
    auto is_horizontal = tab_layout == TabLayout::Horizontal;
    auto show_top_row = m_tab_bar_visible && is_horizontal;
    m_tab_bar_row->setVisible(show_top_row);
    m_toolbar->setVisible(m_tab_bar_visible);
    m_toolbar_placeholder->setVisible(m_tab_bar_visible && m_toolbar_follows_page_column);
    m_vertical_tab_bar_column->setVisible(m_tab_bar_visible && !is_horizontal);
    place_sidebar_toggle_in_corner();
    update_vertical_tabs_content_separator();

    auto show_window_controls = m_window_controls_visible
        && m_tab_bar_visible
        && (is_horizontal || (!use_native_macos_window_controls() && (vertical_tabs_hold_window_controls() || toolbar_is_in_sidebar())));
    if (m_window_controls_reveal) {
        // NB: Without a toolbar row or a tab strip, nothing holds the window controls, so they stay out of sight.
        if (show_window_controls && !is_horizontal && !vertical_tabs_hold_window_controls()) {
            m_window_controls_reveal->hold(*m_window_controls);
            return;
        }
        m_window_controls_reveal->release();
    }
    m_window_controls->setVisible(show_window_controls);
}

void TabWidget::recreate_icons()
{
    m_tab_bar->recreate_icons();
    update_vertical_tabs_toggle_icon();
    auto activity = ChromeStyle::window_activity(*this);
    m_new_tab_button->setIcon(create_chrome_icon(ChromeIcon::NewTab, Theme::chrome_palette(*this), activity));
    m_all_tabs_button->setIcon(create_chrome_icon(ChromeIcon::AllTabs, Theme::chrome_palette(*this), activity));
    m_bookmarks_menu_button->setIcon(create_chrome_icon(ChromeIcon::Bookmarks, Theme::chrome_palette(*this), activity));
    update_window_button_icons();
}

void TabWidget::update_vertical_tabs_toggle_icon()
{
    // NB: The icons are first made before the sidebar and its toggle are.
    if (!m_vertical_tabs_toggle_button)
        return;
    auto icon = vertical_tabs_are_on_right() ? ChromeIcon::SidebarRight : ChromeIcon::Sidebar;
    m_vertical_tabs_toggle_button->setIcon(create_chrome_icon(icon, Theme::chrome_palette(*this), ChromeStyle::window_activity(*this)));
}

void TabWidget::update_vertical_tabs_toggle_text()
{
    if (!m_vertical_tabs_toggle_button)
        return;
    auto text = m_vertical_tabs_toggle_shows_expanded ? QStringLiteral("Hide Sidebar") : QStringLiteral("Show Sidebar");
    m_vertical_tabs_toggle_button->setText(text);
    m_vertical_tabs_toggle_button->setToolTip(text);
}

void TabWidget::update_chrome_style()
{
    if (m_is_updating_chrome_style)
        return;

    m_is_updating_chrome_style = true;
    auto style_sheet = ChromeStyle::tab_widget_style_sheet(Theme::chrome_palette(*this));
    m_tab_bar_row->setStyleSheet(style_sheet);
    m_vertical_tab_bar_column->setStyleSheet(style_sheet);
    m_vertical_tabs_content_separator->setStyleSheet(style_sheet);
    m_vertical_tabs_resize_handle->setStyleSheet(style_sheet);
    if (m_window_controls_reveal)
        m_window_controls_reveal->setStyleSheet(style_sheet);
    auto reserved_space_palette = m_vertical_tabs_reserved_space->palette();
    reserved_space_palette.setColor(QPalette::Window, ChromeStyle::chrome_sidebar_background(Theme::chrome_palette(*this)));
    m_vertical_tabs_reserved_space->setPalette(reserved_space_palette);
    if (m_all_tabs_popover)
        m_all_tabs_popover->update_chrome_style(palette());
    m_is_updating_chrome_style = false;
}

void TabWidget::update_vertical_tabs_overlay_geometry()
{
    if (!m_tab_bar_visible || m_tab_bar->tab_layout() == TabLayout::Horizontal) {
        m_vertical_tab_bar_column->hide();
        return;
    }

    m_vertical_tab_bar_column->setGeometry(vertical_tabs_chrome_rect());
    m_vertical_tab_bar_column->show();
    m_vertical_tab_bar_column->raise();

#if defined(AK_OS_MACOS)
    ensure_appkit_window_is_exposed(*m_vertical_tab_bar_column);
#endif
}

void TabWidget::set_vertical_tabs_hover_expanded(bool expanded)
{
    m_vertical_tabs_hover_expand_timer->stop();
    expanded &= can_expand_vertical_tabs_on_hover();
    if (m_vertical_tabs_hover_expanded == expanded)
        return;

    m_vertical_tabs_hover_expanded = expanded;
    m_vertical_tabs_hover_expand_animation->stop();

    auto duration = m_vertical_tabs_hover_expanded && !SystemAppearance::prefers_reduced_motion()
        ? Application::settings().config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration)
        : 0;
    m_vertical_tabs_hover_expand_progress = m_vertical_tabs_hover_expanded && duration == 0 ? 1.0 : 0.0;

    if (m_vertical_tabs_hover_expanded)
        m_vertical_tabs_hover_collapse_timer->start();
    else
        m_vertical_tabs_hover_collapse_timer->stop();

    update_vertical_tabs_hover_layout();
    update_vertical_tabs_content_overlay();

    if (m_vertical_tabs_hover_expanded && duration > 0) {
        m_vertical_tabs_hover_expand_animation->setDuration(duration);
        m_vertical_tabs_hover_expand_animation->start();
    }
}

void TabWidget::update_vertical_tabs_content_overlay()
{
    auto index = current_index();
    if (index < 0)
        return;

    int overlap = 0;
    if (m_tab_bar_visible && m_vertical_tabs_hover_expanded && m_tab_bar->tab_layout() != TabLayout::Horizontal)
        overlap = max(0, current_vertical_tabs_width() - vertical_tabs_layout_width());

    auto left = vertical_tabs_are_on_right() ? 0 : overlap;
    auto right = vertical_tabs_are_on_right() ? overlap : 0;

    if (auto* current = tab(index))
        current->view().set_vertical_tab_overlay_insets(left, right);
}

void TabWidget::defer_update_vertical_tabs_hover_expanded()
{
    QTimer::singleShot(0, this, [this]() {
        update_vertical_tabs_hover_expanded();
    });
}

void TabWidget::update_vertical_tabs_hover_expanded()
{
    if (!m_vertical_tabs_hover_expanded && !m_vertical_tabs_hover_expand_timer->isActive())
        return;

    if (!cursor_is_over_vertical_tabs())
        set_vertical_tabs_hover_expanded(false);
}

void TabWidget::update_window_button_icons()
{
    if (m_minimize_window_button && m_maximize_window_button && m_close_window_button) {
        auto is_maximized = window()->isMaximized();
        m_minimize_window_button->setIcon(create_chrome_icon(ChromeIcon::WindowMinimize, Theme::chrome_palette(*this)));
        m_maximize_window_button->setIcon(create_chrome_icon(is_maximized ? ChromeIcon::WindowRestore : ChromeIcon::WindowMaximize, Theme::chrome_palette(*this)));
        m_maximize_window_button->setToolTip(is_maximized ? "Restore" : "Maximize");
        m_close_window_button->setIcon(create_chrome_icon(ChromeIcon::WindowClose, Theme::chrome_palette(*this)));
    }

    m_toolbar->update_window_control_icons();
}

void TabWidget::toggle_window_maximized()
{
    auto* top_level_window = window();
    if (top_level_window->isMaximized())
        top_level_window->showNormal();
    else
        top_level_window->showMaximized();
    update_window_button_icons();
}

bool TabWidget::start_window_move()
{
    auto* handle = window()->windowHandle();
    if (!handle)
        return false;
#if defined(AK_OS_MACOS)
    if (start_appkit_window_drag(*this))
        return true;
#endif
    return handle->startSystemMove();
}

void TabBarButton::set_placement(Placement placement)
{
    if (m_placement == placement)
        return;

    m_placement = placement;
    update_size();
    update();
}

TabBarButton::TabBarButton(QIcon const& icon, Role role, QWidget* parent)
    : QPushButton(icon, {}, parent)
    , m_role(role)
{
    setObjectName("LadybirdTabButton");
    update_size();
    setFocusPolicy(Qt::NoFocus);
    setFlat(true);
    hide();
}

void TabBarButton::update_size()
{
    auto icon_size = TAB_BUTTON_ICON_SIZE;
    switch (m_placement) {
    case Placement::Tab:
    case Placement::SidebarRow:
        if (m_role == Role::Close) {
            setFixedSize(TAB_CLOSE_BUTTON_HIT_SIZE);
        } else if (m_placement == Placement::SidebarRow) {
            setFixedSize(SIDEBAR_ROW_AUDIO_BUTTON_SIZE, SIDEBAR_ROW_AUDIO_BUTTON_SIZE);
            icon_size = SIDEBAR_ROW_AUDIO_ICON_SIZE;
        } else {
            setFixedSize(TAB_AUDIO_BUTTON_SIZE, TAB_AUDIO_BUTTON_SIZE);
        }
        break;
    case Placement::RailBadge:
        setFixedSize(RAIL_BADGE_SIZE, RAIL_BADGE_SIZE);
        icon_size = m_role == Role::Close ? RAIL_BADGE_CLOSE_ICON_SIZE : RAIL_BADGE_AUDIO_ICON_SIZE;
        break;
    }
    setIconSize({ icon_size, icon_size });
}

// The close button fades into the slot its tab keeps for it, and out of it, so that nothing else on the tab moves.
// NB: Other layouts show and hide the button outright, so it is left opaque whenever it is not fading.
void TabBarButton::set_revealed(bool revealed, Reveal reveal)
{
    if (revealed && reveal == Reveal::AtOnce) {
        if (m_reveal_animation)
            m_reveal_animation->stop();
        m_revealed = true;
        if (m_opacity != 1) {
            m_opacity = 1;
            update();
        }
        if (!isVisible())
            show();
        return;
    }
    auto is_fading = m_reveal_animation && m_reveal_animation->state() == QAbstractAnimation::Running;
    if (revealed == m_revealed && (is_fading || isVisible() == revealed))
        return;
    auto was_revealed = m_revealed;
    m_revealed = revealed;

    // NB: A button that was never revealed can still show, as when its tab bar shows all of its buttons to lay them
    //     out again. It hides at once rather than fading out, so that it never appears.
    if (!revealed && (!isVisible() || (!was_revealed && !is_fading))) {
        if (isVisible())
            hide();
        if (m_reveal_animation)
            m_reveal_animation->stop();
        m_opacity = 1;
        return;
    }

    if (SystemAppearance::prefers_reduced_motion()) {
        m_opacity = 1;
        setVisible(revealed);
        return;
    }

    if (!m_reveal_animation) {
        m_reveal_animation = new QVariantAnimation(this);
        m_reveal_animation->setDuration(Motion::FAST);
        m_reveal_animation->setEasingCurve(Motion::move_easing());
        QObject::connect(m_reveal_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_opacity = value.toReal();
            update();
        });
        QObject::connect(m_reveal_animation, &QVariantAnimation::finished, this, [this] {
            if (!m_revealed)
                hide();
            m_opacity = 1;
        });
    }

    auto from = isVisible() ? m_opacity : 0.0;
    m_reveal_animation->stop();
    m_reveal_animation->setStartValue(from);
    m_reveal_animation->setEndValue(revealed ? 1.0 : 0.0);
    m_opacity = from;
    if (revealed)
        show();
    m_reveal_animation->start();
}

void TabBarButton::set_tab_emphasized(bool emphasized)
{
    if (m_tab_emphasized == emphasized)
        return;
    m_tab_emphasized = emphasized;
    update();
}

bool TabBarButton::event(QEvent* event)
{
    if (event->type() == QEvent::Enter)
        setFlat(false);
    if (event->type() == QEvent::Leave)
        setFlat(true);

    return QPushButton::event(event);
}

void TabBarButton::paintEvent(QPaintEvent*)
{
    QStyleOptionButton option;
    initStyleOption(&option);

    // The speaker in the sidebar and both badges in the collapsed sidebar take the icon color, rather than the tabs'
    // quieter one.
    auto takes_icon_color = m_placement == Placement::RailBadge || (m_placement == Placement::SidebarRow && m_role == Role::Audio);
    auto icon_mode = isEnabled() ? QIcon::Normal : QIcon::Disabled;
    if (takes_icon_color && isEnabled() && ChromeStyle::window_activity(*this) == ChromeStyle::WindowActivity::Active)
        icon_mode = QIcon::Active;

    // NB: The style would draw the icon into a whole number of logical pixels. Where that isn't a whole number of device
    //     pixels, 14 px at 1.25x for one, the picture is resampled to fit and comes out blurry, so it is drawn here.
    auto icon_pixmap = icon().pixmap(iconSize(), devicePixelRatioF(), icon_mode);
    option.icon = {};

    // Every tab shows its close button, so the ones on the other tabs are dimmed, but on the hovered and the selected
    // tabs, and on the button under the pointer. With increased contrast, none are.
    // NB: The icon is dimmed as a whole, rather than drawn in a lighter color, so that it steps back as far on every
    //     surface it sits on.
    auto is_hovered = isDown() || (underMouse() && rect().contains(mapFromGlobal(QCursor::pos())));
    auto is_quiet = m_placement != Placement::RailBadge && m_role == Role::Close && !m_tab_emphasized && !is_hovered && isEnabled() && !Theme::has_increased_contrast();
    auto quiet_opacity = Theme::is_dark(*this) ? QUIET_TAB_CLOSE_BUTTON_OPACITY_DARK : QUIET_TAB_CLOSE_BUTTON_OPACITY_LIGHT;

    QStylePainter painter(this);
    painter.setOpacity(is_quiet ? m_opacity * quiet_opacity : m_opacity);

    if (m_placement == Placement::RailBadge) {
        ChromeStyle::paint_control_frame(painter, *this, ChromeStyle::ControlFrameStyle::ActiveTabOverlay);
    } else if (m_role == Role::Close) {
        if (is_hovered) {
            // A tab's close button is a small rounded square that lights up over the tab's own fill.
            painter.setRenderHint(QPainter::Antialiasing, true);
            painter.setPen(Qt::NoPen);
            painter.setBrush(isDown() ? Theme::panel().pressed : Theme::chrome(*this).hover);
            QRectF square { (width() - TAB_CLOSE_BUTTON_SIZE) / 2.0, (height() - TAB_CLOSE_BUTTON_SIZE) / 2.0, TAB_CLOSE_BUTTON_SIZE, TAB_CLOSE_BUTTON_SIZE };
            painter.drawRoundedRect(square, TAB_BUTTON_RADIUS, TAB_BUTTON_RADIUS);
        }
    } else {
        ChromeStyle::paint_control_frame(painter, *this);
    }

    painter.drawControl(QStyle::CE_PushButton, option);
    painter.drawPixmap(QStyle::alignedRect(layoutDirection(), Qt::AlignCenter, iconSize(), rect()).topLeft(), icon_pixmap);
}

TabCaptureIndicator::TabCaptureIndicator(WebView::CaptureDevice device, QWidget* parent)
    : QLabel(parent)
{
    switch (device) {
    case WebView::CaptureDevice::Microphone:
        setObjectName("LadybirdTabMicrophone");
        setToolTip("Using your microphone");
        setAccessibleName("Using your microphone");
        m_icon = ChromeIcon::Microphone;
        break;
    case WebView::CaptureDevice::Camera:
        setObjectName("LadybirdTabCamera");
        setToolTip("Using your camera");
        setAccessibleName("Using your camera");
        m_icon = ChromeIcon::Camera;
        break;
    }
    setFocusPolicy(Qt::NoFocus);
    set_placement(m_placement);
    hide();
}

// The indicator has no button around it, so it is only as wide as its glyph beside the speaker, except as a badge.
void TabCaptureIndicator::set_placement(TabBarButton::Placement placement)
{
    m_placement = placement;
    switch (placement) {
    case TabBarButton::Placement::Tab:
        setFixedSize(TAB_BUTTON_ICON_SIZE, TAB_AUDIO_BUTTON_SIZE);
        break;
    case TabBarButton::Placement::SidebarRow:
        setFixedSize(SIDEBAR_ROW_AUDIO_ICON_SIZE, SIDEBAR_ROW_AUDIO_BUTTON_SIZE);
        break;
    case TabBarButton::Placement::RailBadge:
        setFixedSize(RAIL_BADGE_SIZE, RAIL_BADGE_SIZE);
        break;
    }
    update();
}

// The indicator is drawn like the speaker in each place, in the same color and at the same size.
void TabCaptureIndicator::paintEvent(QPaintEvent*)
{
    QPainter painter(this);

    auto glyph_size = TAB_BUTTON_ICON_SIZE;
    switch (m_placement) {
    case TabBarButton::Placement::Tab:
        break;
    case TabBarButton::Placement::SidebarRow:
        glyph_size = SIDEBAR_ROW_AUDIO_ICON_SIZE;
        break;
    case TabBarButton::Placement::RailBadge:
        ChromeStyle::paint_tab_badge_frame(painter, *this);
        glyph_size = RAIL_BADGE_AUDIO_ICON_SIZE;
        break;
    }

    auto const& chrome = Theme::chrome(*this);
    auto takes_icon_color = m_placement != TabBarButton::Placement::Tab && ChromeStyle::window_activity(*this) == ChromeStyle::WindowActivity::Active;
    QRect glyph_rect { (width() - glyph_size) / 2, (height() - glyph_size) / 2, glyph_size, glyph_size };
    create_chrome_icon(m_icon, takes_icon_color ? chrome.icon : chrome.muted).paint(&painter, glyph_rect);
}

}
