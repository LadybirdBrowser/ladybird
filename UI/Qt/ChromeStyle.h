/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Types.h>
#include <QColor>
#include <QString>
#include <QStringList>

class QAbstractButton;
class QFont;
class QLinearGradient;
class QMargins;
class QMenu;
class QPainter;
class QPointF;
class QPalette;
class QRect;
class QRectF;
class QStyleOptionMenuItem;
class QWidget;

namespace Ladybird::ChromeStyle {

constexpr inline int LOCATION_EDIT_CORNER_RADIUS = 7;
constexpr inline int UPDATE_BUTTON_HEIGHT = 28;
constexpr inline int SEPARATOR_LENGTH = 16;
// One turn of the loading ring.
constexpr inline int LOADING_RING_PERIOD_MS = 900;
// Before the site responds, the ring turns more slowly, at half opacity.
constexpr inline int LOADING_RING_WAITING_PERIOD_MS = 1600;

enum class LoadingRingSize : u8 {
    // 20 px, reaching 2 px past a tab's favicon slot.
    Favicon,
    // 23 px, filling a toolbar button.
    ToolbarButton,
};

enum class LoadingPhase : u8 {
    WaitingForResponse,
    Receiving,
};

bool is_dark(QPalette const&);

// A QGraphicsDropShadowEffect spreads its blur far less than a CSS shadow with the same blur radius does. Measured against
// the design, a blur radius 2.5 times the CSS one matches its shadows.
constexpr qreal drop_shadow_blur_radius(qreal css_blur_radius)
{
    return css_blur_radius * 2.5;
}

QColor mix(QColor const& from, QColor const& to, double amount);
QColor chrome_text(QPalette const&);
QColor chrome_button_text(QPalette const&);
QColor chrome_destructive_hover();
QColor chrome_destructive_text();

enum class WindowActivity : u8 {
    Active,
    Inactive,
};
WindowActivity window_activity(QWidget const&);

QColor chrome_tab_strip_background(QPalette const&);
QColor chrome_sidebar_background(QPalette const&);
QColor chrome_background(QPalette const&);
QColor chrome_surface(QPalette const&);
QColor chrome_surface_recessed(QPalette const&);
QColor chrome_surface_hover(QPalette const&);
QColor chrome_surface_pressed(QPalette const&);
QColor chrome_control_border(QPalette const&);
QColor horizontal_toolbar_top(QPalette const&);
QLinearGradient sidebar_header_gradient(QPalette const&, int top, int height);
QColor chrome_active_tab_surface(QPalette const&);
QColor chrome_border(QPalette const&);
QColor chrome_separator(QPalette const&);
QColor chrome_window_outline(QPalette const&);
QColor chrome_accent();
QColor chrome_muted_text(QPalette const&);
// The amber dot that tells of waiting crash reports.
QColor crash_reports_dot_color(QPalette const&);
QFont chrome_title_font();
QFont address_field_font();

QString style_sheet_color(QColor const&);
QString panel_button_style_sheet(QString const& selector, QString const& primary = {}, int horizontal_padding = 15);
QString panel_field_style_sheet(QString const& selector);

// The colors of selected text in the fields the selectors match, for a field on a panel.
QString panel_text_selection_style_sheet(QStringList const& selectors, QColor const& text);

// The panel outline painted over the panel, for a panel that cannot be partly clear.
QColor opaque_panel_edge();

// Whether the widget's window shows only the pixels it paints opaque, so that its edges are painted opaque and without
// antialiasing.
bool shows_opaque_pixels_only(QWidget const&);

QString menu_zoom_row_style_sheet();
QString menu_list_style_sheet();
QMenu* create_width_limited_menu(QString const& title, QWidget& parent);
// Where the application style draws a menu item's text: its label from the left, and its shortcut at the right.
QRect menu_item_text_rect(QStyleOptionMenuItem const&);
QString toolbar_container_style_sheet(QPalette const&);
QString menu_bar_style_sheet(QPalette const&);
QString location_edit_style_sheet(QPalette const&);
QString bookmarks_bar_style_sheet(QPalette const&, int corner_radius);
QString find_in_page_style_sheet(QPalette const&);
// The color of the find bar's previous and next buttons, while there is no match to go to.
QColor find_in_page_unavailable_control_color();
QString javascript_dialog_style_sheet(QPalette const&);
QString card_dialog_style_sheet(QPalette const&);
QString extension_dialog_style_sheet(QPalette const&);
QString report_review_style_sheet(QPalette const&);
QColor report_review_placeholder_text(QPalette const&);
QString devtools_banner_style_sheet(QPalette const&);
QString notification_bar_style_sheet(QPalette const&);
QString tab_widget_style_sheet(QPalette const&);
QString autocomplete_popup_style_sheet(QPalette const&);
QString downloads_popover_style_sheet(QPalette const&);
QString message_popover_style_sheet(QPalette const&);
QString site_settings_popover_style_sheet(QPalette const&);
QString feedback_popover_style_sheet(QPalette const&);
QString permission_prompt_style_sheet(QPalette const&);
QString passkey_prompt_style_sheet(QPalette const&);
QString display_source_picker_style_sheet(QPalette const&);
QString all_tabs_popover_style_sheet(QPalette const&);
QString bookmark_fields_style_sheet(QPalette const&);
QString bookmark_popover_style_sheet(QPalette const&);
QString zoom_popover_style_sheet(QPalette const&);
// A button filled with the primary blue, for the main action of a page the browser shows.
QString primary_button_style_sheet();

// Installs the application style, which keeps the platform's look but follows the design's timing.
void install_application_style();
QString page_card_style_sheet();
QString update_button_style_sheet(QMargins const&, int top_trailing_radius);
QString screenshot_selection_style_sheet(QPalette const&);
QString screenshot_viewer_style_sheet();

enum class ControlFrameStyle {
    InteractionOnly,
    ActiveTabOverlay,
};
struct ControlFrameColors {
    QColor background;
    QColor border;
};
// The corner radius of a button's frame on the chrome.
constexpr inline qreal CONTROL_FRAME_RADIUS = 6;
// The colors of a button's frame in the button's current state, or nothing while it shows no frame.
// The Ladybird and all-tabs buttons sit in a group that moves between the tab strip and the sidebar or the toolbar.
bool is_in_tab_strip_button_group(QWidget const&);

Optional<ControlFrameColors> control_frame_colors(QAbstractButton const&, ControlFrameStyle = ControlFrameStyle::InteractionOnly);
void paint_control_frame(QPainter&, QAbstractButton const&, ControlFrameStyle = ControlFrameStyle::InteractionOnly);
// The frame of a badge over a collapsed sidebar's tab that is not a button, as a button's frame looks at rest.
void paint_tab_badge_frame(QPainter&, QWidget const&);
void paint_focus_ring(QPainter&, QRectF const&, qreal radius);

void paint_loading_ring(QPainter&, QPalette const&, QPointF center, LoadingRingSize, LoadingPhase = LoadingPhase::Receiving);
// A dashed ring where a favicon's loading ring would be, for a tab that isn't loaded, such as one that was unloaded.
void paint_unloaded_ring(QPainter&, QPalette const&, QPointF center);
// The loading ring's track, with an arc for the progress made, from 0 to 1, clockwise from twelve o'clock.
void paint_progress_ring(QPainter&, QPalette const&, QPointF center, double progress);

}
