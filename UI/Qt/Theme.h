/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/StringView.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibGfx/ShareableBitmap.h>

#include <QColor>
#include <QPalette>

class QPainter;
class QWidget;

namespace WebView {

enum class ColorTheme : u8;
enum class ThemePreference : u8;

}

namespace Ladybird::Theme {

// The colors of the window chrome: the tab strip, the toolbar and what sits on them.
struct ChromeColors {
    QColor strip;   // Tab strip
    QColor toolbar; // Toolbar, active horizontal tab, sidebar and rail
    QColor sidebar_active_tab;
    QColor field;         // Address field fill
    QColor field_focused; // Address field fill while editing
    QColor text;          // Titles, URL domain
    QColor muted;         // URL path, secondary text
    QColor icon;          // Toolbar icons
    QColor disabled;      // Disabled controls
    QColor hover;         // Hover fills
    QColor strip_hover;   // Hover fill of controls on the tab strip
    QColor separator;     // Between inactive tabs
    QColor divider;       // Chrome / page edge
    QColor warning;       // Crashed tab, lookalike URL
    QColor warning_fill;  // Not secure pill
    QColor warning_ink;   // Text and icon on the warning fill
    QColor frame;         // Window outline

    // With increased contrast, the address field and the active tab are outlined. Otherwise these are transparent.
    QColor field_edge;
    QColor active_tab_edge;

    // WebExtension themes can style the active tab separately from the toolbar, and the text
    // on each surface separately from the text in the address field.
    QColor selected_tab_background() const { return tab_selected.isValid() ? tab_selected : toolbar; }
    QColor sidebar_background() const { return sidebar.isValid() ? sidebar : toolbar; }

    QColor tab_selected {};
    QColor sidebar {};
    QColor toolbar_text {};
    QColor tab_text {};
    QColor tab_background {};
    QColor tab_background_text {};
    QColor header_button_background {};
    QColor toolbar_button_hover { hover };
    QColor field_hover {};
    QColor field_icon {};
};

// The colors of menus, popovers, dialogs and the other surfaces that float over the chrome or the page.
struct PanelColors {
    QColor surface;          // Panel background
    QColor text;             // Primary text
    QColor body;             // Body text, icons on controls
    QColor muted;            // Secondary text
    QColor shortcut;         // Keyboard shortcuts in menus
    QColor separator;        // Separator lines
    QColor separator_soft;   // Lines between rows
    QColor control;          // Fill of secondary buttons and fields
    QColor pressed;          // Fill of a pressed row or button
    QColor page;             // The page behind panels, and fields inside them
    QColor edge;             // Panel outline
    QColor link;             // Text buttons and links
    QColor warning;          // Failures and warnings
    QColor badge_background; // Brand badges
    QColor badge_text;       // Brand badges
    QColor information;      // Informational highlights
};

bool is_dark();
bool system_is_dark(Qt::ColorScheme);
bool has_increased_contrast();

// The desktop's settings portal can report an explicit preference even when Qt's platform theme disagrees.
void set_desktop_prefers_dark(Optional<bool>);
Optional<bool> desktop_prefers_dark();

// The interface theme decides the appearance, as Qt's color scheme only follows it where the platform theme honors the
// request.
void set_interface_theme(WebView::ThemePreference);

// The chrome and panel colors, and the accent, are derived from the color theme's base colors.
void set_color_theme(WebView::ColorTheme);

ChromeColors const& chrome();

// A private window's chrome is violet-dark in either appearance, so it never looks like a normal window. The chrome
// inside a window marked as private takes its colors from a palette marked as private.
void mark_private_window(QWidget& window);
bool set_extension_theme(QWidget& window, StringView colors_json, StringView properties_json, Vector<Gfx::ShareableBitmap>);
void clear_extension_theme(QWidget& window);
void paint_extension_background(QPainter&, QWidget const&);
void refresh_extension_colors();
QPalette base_chrome_palette(QWidget const&);
QPalette chrome_palette(QWidget const&);
bool is_private(QPalette const&);
ChromeColors const& chrome(QPalette const&);
ChromeColors const& chrome(QWidget const&);
bool is_dark(QPalette const&);
bool is_dark(QWidget const&);
PanelColors const& panel();

// The panel colors for what sits on a window's chrome rather than on a panel's own surface, such as the address field's
// suggestions. In a private window, these suit its violet-dark chrome.
PanelColors const& panel(QPalette const&);
PanelColors const& panel(QWidget const&);

struct SuggestionColors {
    QColor text;
    QColor detail;
};
SuggestionColors suggestion_colors(QPalette const&, bool hovered);

// The palette for widgets that take the interface theme's appearance, such as the reviews of reports. Some platform
// themes keep the system's palette whatever color scheme is asked for, and the panel colors then stand in for it.
QPalette interface_palette(QPalette);

// The accent color the desktop's settings portal reports, as Qt's palette does not follow it.
void set_desktop_accent(Optional<QColor>);
Optional<QColor> const& desktop_accent();

// The color theme's accent, or the system's accent color if the theme has none, adjusted so it stays clear on the chrome
// in light and dark appearances. It is used only for focus rings, selection and load progress.
QColor accent();
// A focus ring is a fine line of the focus edge color right outside the focused control, in a wider, fainter halo.
QColor focus_edge();
QColor focus_ring();

// Selected text in a field. A color theme tints it with its accent and keeps the text in its normal color, so it stays
// readable on every theme and looks unlike a selected row. A window in the background shows a gray tint instead.
// Without a color theme or a desktop accent, it is the system's own text selection color.
struct TextSelectionColors {
    QColor background;
    QColor text;
};
TextSelectionColors address_field_text_selection(QPalette const&, QPalette::ColorGroup);
TextSelectionColors panel_text_selection(QPalette::ColorGroup, QColor const& text);

// The accent, deep enough that white text on it stays clear.
QColor accent_fill();

// The fill of a primary button, a blue that white text stays clear on.
QColor primary();
// The fill of the selected row of a menu or a list navigated with the keyboard.
QColor selected_row();

// The colors of Ladybird's logomark on the chrome, from its top left to its bottom right: the logomark's own blue to
// purple in the neutral theme, and a tinted theme's base color throughout, so the window shows a single hue.
struct LogomarkColors {
    QColor start;
    QColor end;
};
LogomarkColors logomark();

QColor single_color_favicon(QWidget const&);

}
