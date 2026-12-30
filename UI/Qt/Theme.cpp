/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/Math.h>
#include <LibGfx/Color.h>
#include <LibWebView/Settings.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/Theme.h>

#include <QAccessibilityHints>
#include <QGuiApplication>
#include <QHash>
#include <QImage>
#include <QPainter>
#include <QPalette>
#include <QStyleHints>
#include <QWidget>

namespace Ladybird::Theme {

static WebView::ThemePreference s_interface_theme { WebView::ThemePreference::System };
static Optional<bool> s_desktop_prefers_dark;

void set_interface_theme(WebView::ThemePreference theme)
{
    s_interface_theme = theme;
}

void set_desktop_prefers_dark(Optional<bool> prefers_dark)
{
    s_desktop_prefers_dark = prefers_dark;
}

Optional<bool> desktop_prefers_dark()
{
    return s_desktop_prefers_dark;
}

bool is_dark()
{
    switch (s_interface_theme) {
    case WebView::ThemePreference::Light:
        return false;
    case WebView::ThemePreference::Dark:
        return true;
    case WebView::ThemePreference::System:
        return system_is_dark(QGuiApplication::styleHints()->colorScheme());
    }
    VERIFY_NOT_REACHED();
}

bool system_is_dark(Qt::ColorScheme color_scheme)
{
    if (s_desktop_prefers_dark.has_value())
        return *s_desktop_prefers_dark;
    if (color_scheme != Qt::ColorScheme::Unknown)
        return color_scheme == Qt::ColorScheme::Dark;
    return QGuiApplication::palette().color(QPalette::Window).lightness() < 128;
}

bool has_increased_contrast()
{
    return QGuiApplication::styleHints()->accessibility()->contrastPreference() == Qt::ContrastPreference::HighContrast;
}

static QColor rgb(QRgb value)
{
    return QColor::fromRgb(value);
}

static QColor rgba(int red, int green, int blue, qreal alpha)
{
    return QColor(red, green, blue, qRound(alpha * 255));
}

static ChromeColors const light_chrome {
    .strip = rgb(0xdcdce0),
    .toolbar = rgb(0xffffff),
    .sidebar_active_tab = rgb(0xe2e2e6),
    .field = rgba(0, 0, 0, 0.08),
    .field_focused = rgb(0xffffff),
    .text = rgb(0x1d1d1f),
    .muted = rgb(0x5d5d64),
    .icon = rgb(0x3a3a40),
    .disabled = rgb(0xb3b3b9),
    .hover = rgba(0, 0, 0, 0.06),
    .strip_hover = rgba(0, 0, 0, 0.06),
    .separator = rgb(0xbcbcc2),
    .divider = rgb(0xd2d2d6),
    .warning = rgb(0xb25d00),
    .warning_fill = rgb(0xfde0b8),
    .warning_ink = rgb(0x6e3300),
    .frame = rgba(0, 0, 0, 0.18),
    .field_edge = Qt::transparent,
    .active_tab_edge = Qt::transparent,
};

static ChromeColors const dark_chrome {
    .strip = rgb(0x141416),
    .toolbar = rgb(0x2e2e31),
    .sidebar_active_tab = rgb(0x46464a),
    .field = rgba(255, 255, 255, 0.08),
    .field_focused = rgb(0x3a3a3e),
    .text = rgb(0xf2f2f5),
    .muted = rgb(0xacacb4),
    .icon = rgb(0xdcdce1),
    .disabled = rgb(0x5b5b61),
    .hover = rgba(255, 255, 255, 0.06),
    .strip_hover = rgba(255, 255, 255, 0.06),
    .separator = rgb(0x3d3d42),
    .divider = rgb(0x0a0a0c),
    .warning = rgb(0xf2a33a),
    .warning_fill = rgb(0x4f3416),
    .warning_ink = rgb(0xffc46e),
    .frame = rgba(255, 255, 255, 0.10),
    .field_edge = Qt::transparent,
    .active_tab_edge = Qt::transparent,
};

static ChromeColors const private_chrome {
    .strip = rgb(0x110a20),
    .toolbar = rgb(0x2f2347),
    .sidebar_active_tab = rgb(0x483e5a),
    .field = rgba(255, 255, 255, 0.09),
    .field_focused = rgb(0x3b2e55),
    .text = rgb(0xf3f0fa),
    .muted = rgb(0xb3aac4),
    .icon = rgb(0xe2dcef),
    .disabled = rgb(0x5e566e),
    .hover = rgba(255, 255, 255, 0.07),
    // NB: The strip and the active tab are close in lightness here, so the normal hover would look like the active tab.
    .strip_hover = rgba(255, 255, 255, 0.06),
    .separator = rgb(0x4a3d63),
    .divider = rgb(0x0f0a19),
    .warning = rgb(0xf2a33a),
    .warning_fill = rgb(0x4f3416),
    .warning_ink = rgb(0xffc46e),
    .frame = rgba(255, 255, 255, 0.12),
    .field_edge = Qt::transparent,
    .active_tab_edge = Qt::transparent,
};

static ChromeColors const light_increased_contrast_chrome {
    .strip = rgb(0xcfcfd4),
    .toolbar = rgb(0xffffff),
    .sidebar_active_tab = rgb(0xffffff),
    .field = rgb(0xffffff),
    .field_focused = rgb(0xffffff),
    .text = rgb(0x000000),
    .muted = rgb(0x3a3a40),
    .icon = rgb(0x1d1d1f),
    .disabled = rgb(0x8e8e93),
    .hover = rgba(0, 0, 0, 0.10),
    .strip_hover = rgba(0, 0, 0, 0.10),
    .separator = rgb(0x8e8e93),
    .divider = rgb(0x6e6e73),
    .warning = rgb(0x8a4700),
    .warning_fill = rgb(0xfbd29c),
    .warning_ink = rgb(0x5a2900),
    .frame = rgba(0, 0, 0, 0.55),
    .field_edge = rgb(0x6e6e73),
    .active_tab_edge = rgb(0x6e6e73),
};

static ChromeColors const dark_increased_contrast_chrome {
    .strip = rgb(0x000000),
    .toolbar = rgb(0x1c1c1e),
    .sidebar_active_tab = rgb(0x1c1c1e),
    .field = rgb(0x000000),
    .field_focused = rgb(0x000000),
    .text = rgb(0xffffff),
    .muted = rgb(0xd0d0d6),
    .icon = rgb(0xf2f2f5),
    .disabled = rgb(0x8a8a90),
    .hover = rgba(255, 255, 255, 0.14),
    .strip_hover = rgba(255, 255, 255, 0.14),
    .separator = rgb(0x8a8a90),
    .divider = rgb(0x8a8a90),
    .warning = rgb(0xf2a33a),
    .warning_fill = rgb(0x4f3416),
    .warning_ink = rgb(0xffc46e),
    .frame = rgba(255, 255, 255, 0.55),
    .field_edge = rgb(0x8e8e93),
    .active_tab_edge = rgb(0x8a8a90),
};

static PanelColors const light_panel {
    .surface = rgb(0xfbfbfc),
    .text = rgb(0x1d1d1f),
    .body = rgb(0x3a3a40),
    .muted = rgb(0x5d5d64),
    .shortcut = rgb(0x6e6e75),
    .separator = rgb(0xdcdce0),
    .separator_soft = rgb(0xececef),
    .control = rgba(0, 0, 0, 0.06),
    .pressed = rgba(0, 0, 0, 0.09),
    .page = rgb(0xffffff),
    .edge = rgba(0, 0, 0, 0.10),
    .link = rgb(0x0a66d0),
    .warning = rgb(0x8a4700),
    .badge_background = rgba(106, 57, 219, 0.12),
    .badge_text = rgb(0x4d2bb0),
    .information = rgb(0xdce9fb),
};

static PanelColors const dark_panel {
    .surface = rgb(0x333336),
    .text = rgb(0xf2f2f5),
    .body = rgb(0xdcdce1),
    .muted = rgb(0xacacb4),
    .shortcut = rgb(0x9a9aa2),
    .separator = rgb(0x3d3d42),
    .separator_soft = rgb(0x333337),
    .control = rgba(255, 255, 255, 0.10),
    .pressed = rgba(255, 255, 255, 0.14),
    .page = rgb(0x1c1c1e),
    .edge = rgba(255, 255, 255, 0.12),
    .link = rgb(0x6aa8ff),
    .warning = rgb(0xf2a33a),
    .badge_background = rgba(150, 110, 255, 0.22),
    .badge_text = rgb(0xc9b5ff),
    .information = rgba(10, 122, 255, 0.22),
};

static PanelColors const private_panel {
    .surface = private_chrome.field_focused,
    .text = private_chrome.text,
    .body = private_chrome.icon,
    .muted = private_chrome.muted,
    .shortcut = private_chrome.muted,
    .separator = rgb(0x54476d),
    .separator_soft = rgb(0x4a3d63),
    .control = rgba(255, 255, 255, 0.10),
    .pressed = rgba(255, 255, 255, 0.14),
    .page = private_chrome.toolbar,
    .edge = rgba(255, 255, 255, 0.12),
    .link = rgb(0x6aa8ff),
    .warning = private_chrome.warning,
    .badge_background = rgba(150, 110, 255, 0.22),
    .badge_text = rgb(0xc9b5ff),
    .information = rgba(10, 122, 255, 0.22),
};

// How saturated the surfaces are in the tint's hue, and the text and icons on them, which take on only a trace of it.
static constexpr float SURFACE_TINT_SATURATION = 0.22f;
static constexpr float INK_TINT_SATURATION = 0.12f;

// A color theme is made from one or two base colors. Its chrome and panel colors are derived from those of the neutral
// theme, by giving each surface the tint's hue while keeping its lightness, so contrast stays as it is.
// NB: Dark violet surfaces mark private windows, so no theme should tint with a deep violet hue. Lavender is bluer and
//     lighter than the private windows' violet, and its dark surfaces are less saturated to stay clear of them.
struct ColorThemeDefinition {
    // The hue the surfaces take on, or none to keep them neutral.
    Optional<QColor> tint;
    // The color of focus rings, selection and selected rows, or none to follow the system's accent color.
    Optional<QColor> accent;
    // How saturated the surfaces of the dark appearance are in the tint's hue.
    float dark_surface_saturation { SURFACE_TINT_SATURATION };
};

// Each tinted theme is made from a single base color, which is both its tint and its accent.
static ColorThemeDefinition color_theme_definition(WebView::ColorTheme theme)
{
    auto from_base_color = [](QRgb base_color) {
        return ColorThemeDefinition { .tint = rgb(base_color), .accent = rgb(base_color) };
    };

    switch (theme) {
    case WebView::ColorTheme::Neutral:
        return {};
    case WebView::ColorTheme::Harbor:
        return from_base_color(0x2f6fd6);
    case WebView::ColorTheme::Glacier:
        return from_base_color(0x1798b8);
    case WebView::ColorTheme::Lagoon:
        return from_base_color(0x12957f);
    case WebView::ColorTheme::Moss:
        return from_base_color(0x3b8f3e);
    case WebView::ColorTheme::Saffron:
        return from_base_color(0xc99500);
    case WebView::ColorTheme::Copper:
        return from_base_color(0xd0631c);
    case WebView::ColorTheme::Cherry:
        return from_base_color(0xd1344b);
    case WebView::ColorTheme::Blossom:
        return from_base_color(0xd2459a);
    case WebView::ColorTheme::Lavender: {
        auto definition = from_base_color(0x7563d4);
        definition.dark_surface_saturation = 0.14f;
        return definition;
    }
    }
    VERIFY_NOT_REACHED();
}

// NB: Translucent fills, such as hovers and the address field, stay neutral, and take on the tint of the surface below.
static void tint(QColor& color, QColor const& tint, float saturation)
{
    if (color.alpha() != 255)
        return;
    color = QColor::fromHslF(tint.hslHueF(), saturation, color.lightnessF());
}

static ChromeColors derive_chrome(ChromeColors const& neutral, Optional<QColor> const& tint_color, float surface_saturation)
{
    auto colors = neutral;
    if (!tint_color.has_value())
        return colors;
    for (auto* surface : { &colors.strip, &colors.toolbar, &colors.sidebar_active_tab, &colors.field_focused, &colors.separator, &colors.divider })
        tint(*surface, *tint_color, surface_saturation);
    for (auto* ink : { &colors.text, &colors.muted, &colors.icon, &colors.disabled })
        tint(*ink, *tint_color, INK_TINT_SATURATION);
    return colors;
}

// Check the 8-bit colors we paint. The extra precision of an HSL adjustment
// can otherwise make a color pass that loses contrast when rounded to RGB.
static Gfx::Color to_gfx_color(QColor const& color)
{
    return Gfx::Color::from_bgra(color.rgba());
}

static double contrast_ratio(QColor const& a, QColor const& b)
{
    return to_gfx_color(a).contrast_ratio(to_gfx_color(b));
}

enum class Adjustment {
    Darken,
    Lighten,
};

// Steps the color's lightness until it has at least the given contrast with the background.
static QColor with_contrast(QColor color, QColor const& background, float minimum_ratio, Adjustment adjustment)
{
    auto step = adjustment == Adjustment::Darken ? -0.02f : 0.02f;
    while (contrast_ratio(color, background) < minimum_ratio) {
        auto lightness = color.lightnessF() + step;
        if (lightness <= 0 || lightness >= 1)
            break;
        color = QColor::fromHslF(color.hslHueF(), color.hslSaturationF(), lightness);
    }
    return color;
}

static PanelColors derive_panel(PanelColors const& neutral, Optional<QColor> const& tint_color, float surface_saturation)
{
    auto colors = neutral;
    if (!tint_color.has_value())
        return colors;
    for (auto* surface : { &colors.surface, &colors.separator, &colors.separator_soft, &colors.page })
        tint(*surface, *tint_color, surface_saturation);
    for (auto* ink : { &colors.text, &colors.body, &colors.muted, &colors.shortcut })
        tint(*ink, *tint_color, INK_TINT_SATURATION);
    // NB: The tint can take the shortcuts, which are as small as other text, below what text needs on the panel.
    colors.shortcut = with_contrast(colors.shortcut, colors.surface, 4.5f, colors.surface.lightnessF() < 0.5f ? Adjustment::Lighten : Adjustment::Darken);
    return colors;
}

static ColorThemeDefinition s_color_theme;
static ChromeColors s_light_chrome = light_chrome;
static ChromeColors s_dark_chrome = dark_chrome;
static PanelColors s_light_panel = light_panel;
static PanelColors s_dark_panel = dark_panel;

void set_color_theme(WebView::ColorTheme theme)
{
    s_color_theme = color_theme_definition(theme);
    s_light_chrome = derive_chrome(light_chrome, s_color_theme.tint, SURFACE_TINT_SATURATION);
    s_dark_chrome = derive_chrome(dark_chrome, s_color_theme.tint, s_color_theme.dark_surface_saturation);
    s_light_panel = derive_panel(light_panel, s_color_theme.tint, SURFACE_TINT_SATURATION);
    s_dark_panel = derive_panel(dark_panel, s_color_theme.tint, s_color_theme.dark_surface_saturation);
}

// NB: With increased contrast, the chrome stays neutral whatever the color theme.
ChromeColors const& chrome()
{
    if (has_increased_contrast()) {
#if defined(AK_OS_MACOS)
        return is_dark() ? dark_increased_contrast_chrome : light_increased_contrast_chrome;
#else
        // A system contrast theme supplies its own surface and foreground colors.
        auto palette = QGuiApplication::palette();
        static QPalette previous_palette;
        static ChromeColors colors;
        if (colors.toolbar.isValid() && previous_palette == palette)
            return colors;
        previous_palette = palette;
        colors = palette.color(QPalette::Window).lightness() < 128 ? dark_increased_contrast_chrome : light_increased_contrast_chrome;
        colors.strip = palette.color(QPalette::Window);
        colors.toolbar = colors.sidebar_active_tab = palette.color(QPalette::Button);
        colors.field = colors.field_focused = palette.color(QPalette::Base);
        colors.text = palette.color(QPalette::Text);
        colors.muted = palette.color(QPalette::WindowText);
        colors.icon = palette.color(QPalette::ButtonText);
        colors.disabled = palette.color(QPalette::Disabled, QPalette::ButtonText);
        colors.divider = colors.active_tab_edge = colors.field_edge = colors.separator = colors.muted;
        return colors;
#endif
    }
    return is_dark() ? s_dark_chrome : s_light_chrome;
}

static constexpr auto PRIVATE_WINDOW_PROPERTY = "ladybirdPrivateWindow";

// NB: Style sheets give each widget a whole palette of its own, so a window's palette does not reach the widgets in it.
//     The window is marked instead, and a palette marked as private is made for the chrome in it.
void mark_private_window(QWidget& window)
{
    window.setProperty(PRIVATE_WINDOW_PROPERTY, true);
}

struct BackgroundLayer {
    QImage image;
    String alignment;
    String size;
    bool repeat_x { false };
    bool repeat_y { false };
};

// Keep the colors with the window. A copy of the palette lets paint functions that take just a palette
// recover those colors even for a child widget with its own style sheet.
struct ExtensionTheme {
    QPalette palette;
    ChromeColors colors;
    String json;
    String properties;
    Vector<BackgroundLayer> layers;
    bool dark { false };
};

static QHash<QWidget const*, ExtensionTheme> s_extension_themes;

void clear_extension_theme(QWidget& window)
{
    s_extension_themes.remove(&window);
}

static QColor readable(QColor ink, QColor const& background, float ratio = 4.5f)
{
    ink = ChromeStyle::over(ink, background);
    if (contrast_ratio(ink, background) >= ratio)
        return ink;
    auto dark = contrast_ratio(Qt::white, background) > contrast_ratio(Qt::black, background);
    auto adjusted = with_contrast(ink, background, ratio, dark ? Adjustment::Lighten : Adjustment::Darken);
    if (contrast_ratio(adjusted, background) < ratio)
        return dark ? Qt::white : Qt::black;
    return adjusted;
}

// On an image even a title that contrasts well with the strip can disappear.
// Let as much of the image through as we can while keeping the title readable,
// even on a white pixel behind light text or a black pixel behind dark text.
static void set_tab_colors_over_image(ChromeColors& colors)
{
    // QPainter rounds the two contributions separately. A difference of one in a channel can
    // put the title below the contrast threshold, especially after a second fill for hover.
    auto painted_over = [](QColor const& fill, QColor background) {
        background.setAlpha(255 - fill.alpha());
        return QColor::fromRgb(qPremultiply(fill.rgba()) + qPremultiply(background.rgba()));
    };
    // The hover fill can make even an opaque tab unreadable. Start with a
    // foreground that works on hover before letting the image show through.
    auto strip = colors.strip;
    auto& text = colors.tab_background_text;
    auto const& hover = colors.strip_hover;
    auto hovered = painted_over(hover, strip);
    if (contrast_ratio(text, hovered) < 4.5f) {
        text = readable(text, hovered);
        // On a midtone, hover can switch which of light and dark text is legible.
        // In that case start the fill at the hovered shade, on the same side of the threshold.
        if (contrast_ratio(text, strip) < 4.5f)
            strip = hovered;
    }

    auto worst_case = to_gfx_color(text).relative_luminance() > to_gfx_color(strip).relative_luminance() ? Qt::white : Qt::black;
    for (int alpha = 240; alpha > 0; alpha -= 15) {
        auto candidate = strip;
        candidate.setAlpha(alpha);
        auto background = painted_over(candidate, worst_case);
        if (contrast_ratio(text, background) < 4.5f || contrast_ratio(text, painted_over(hover, background)) < 4.5f)
            break;
        strip = candidate;
    }
    colors.tab_background = strip;
}

// An additional background can specify a width and an optional height. An auto dimension
// keeps the aspect ratio. Leave unrecognized CSS sizes at the intrinsic size.
static QSizeF background_size(StringView size, QSizeF image, QSizeF area)
{
    if (size.is_empty() || size.length() > 128 || size == "auto"sv)
        return image;
    if (size == "contain"sv || size == "cover"sv)
        return image.scaled(area, size == "contain"sv ? Qt::KeepAspectRatio : Qt::KeepAspectRatioByExpanding);
    auto dimension = [](StringView value, double available) -> Optional<double> {
        if (value == "auto"sv)
            return {};
        if (value.ends_with("px"sv))
            return value.substring_view(0, value.length() - 2).to_number<double>();
        if (value.ends_with('%')) {
            if (auto percent = value.substring_view(0, value.length() - 1).to_number<double>(); percent.has_value())
                return available * *percent / 100;
        }
        return {};
    };
    auto parts = size.split_view(' ');
    if (parts.is_empty() || parts.size() > 2)
        return image;
    auto width = dimension(parts[0], area.width());
    auto height = parts.size() == 2 ? dimension(parts[1], area.height()) : Optional<double> {};
    if ((!width.has_value() && parts[0] != "auto"sv) || (!height.has_value() && parts.size() == 2 && parts[1] != "auto"sv))
        return image;
    if (!width.has_value() && !height.has_value())
        return image;
    if (!width.has_value())
        width = *height * image.width() / image.height();
    if (!height.has_value())
        height = *width * image.height() / image.width();
    if (!(*width >= 0 && *height >= 0 && *width <= 65536 && *height <= 65536))
        return image;
    return { *width, *height };
}

void paint_extension_background(QPainter& painter, QWidget const& strip)
{
    auto theme = s_extension_themes.constFind(strip.window());
    if (theme == s_extension_themes.cend() || theme->layers.is_empty() || has_increased_contrast())
        return;

    // Firefox paints the frame on top, then the additional backgrounds in list order.
    auto area = QRectF(strip.rect());
    for (auto const& layer : theme->layers.in_reverse()) {
        auto const& image = layer.image;
        auto size = background_size(layer.size, image.size(), area.size());
        if (size.isEmpty())
            continue;
        auto alignment = layer.alignment.bytes_as_string_view();
        auto dx = area.width() - size.width();
        auto dy = area.height() - size.height();
        auto x = alignment.starts_with("left"sv) ? 0 : alignment.starts_with("right"sv) ? dx
                                                                                        : dx / 2;
        auto y = alignment.ends_with("top"sv) ? 0 : alignment.ends_with("bottom"sv) ? dy
                                                                                    : dy / 2;
        if (!layer.repeat_x && !layer.repeat_y) {
            painter.drawImage(QRectF(QPointF(x, y), size), image);
            continue;
        }

        // Let the rasterizer tile the image even for very small tiles.
        QBrush brush(image);
        auto transform = QTransform::fromTranslate(x, y);
        transform.scale(size.width() / image.width(), size.height() / image.height());
        brush.setTransform(transform);
        QRectF target(layer.repeat_x ? 0 : x, layer.repeat_y ? 0 : y,
            layer.repeat_x ? area.width() : size.width(), layer.repeat_y ? area.height() : size.height());
        painter.fillRect(target, brush);
    }
}

static void update_palette(QWidget const& window, ExtensionTheme& theme, JsonObject const& values)
{
    auto color = [&](StringView name, QColor fallback) {
        auto parts = values.get_array(name);
        if (!parts.has_value() || parts->size() != 4)
            return fallback;
        for (auto const& part : parts->values()) {
            if (!part.get_integer<u8>().has_value())
                return fallback;
        }
        return QColor(parts->at(0).as_integer<u8>(), parts->at(1).as_integer<u8>(), parts->at(2).as_integer<u8>(), parts->at(3).as_integer<u8>());
    };
    // The address and the browser controls must remain legible on arbitrary extension colors.
    auto scheme = values.get_string("color_scheme"sv).value_or({});
    auto dark = scheme == "dark"sv || (scheme != "light"sv && is_dark());
    auto colors = dark ? s_dark_chrome : s_light_chrome;
    colors.strip = ChromeStyle::over(color("frame"sv, colors.strip), colors.strip);
    colors.toolbar = ChromeStyle::over(color("toolbar"sv, colors.toolbar), colors.toolbar);
    colors.tab_selected = ChromeStyle::over(color("tab_selected"sv, colors.toolbar), colors.toolbar);
    colors.sidebar = ChromeStyle::over(color("sidebar"sv, colors.toolbar), colors.toolbar);
    colors.sidebar_active_tab = colors.tab_selected;
    colors.field = ChromeStyle::over(color("toolbar_field"sv, colors.field), colors.toolbar);
    colors.field_edge = color("toolbar_field_border"sv, colors.field_edge);
    colors.separator = color("tab_background_separator"sv, colors.separator);
    colors.divider = color("toolbar_bottom_separator"sv, colors.divider);

    colors.toolbar_text = readable(color("toolbar_text"sv, color("bookmark_text"sv, colors.text)), colors.toolbar);
    colors.tab_text = readable(color("tab_text"sv, colors.toolbar_text), colors.tab_selected);
    // A theme that sets only the toolbar color gives the sidebar and selected tab the same fill.
    if (contrast_ratio(colors.sidebar_active_tab, colors.sidebar) < 1.25f)
        colors.active_tab_edge = ChromeStyle::mix(colors.sidebar_active_tab, colors.tab_text, 0.5);
    colors.tab_background_text = readable(color("tab_background_text"sv, colors.toolbar_text), colors.strip);
    if (!theme.layers.is_empty())
        set_tab_colors_over_image(colors);
    else if (contrast_ratio(colors.tab_background_text, colors.sidebar) < 4.5f)
        colors.tab_background = colors.strip;

    // The tab strip's buttons can also appear on the toolbar, including in the sidebar's footer.
    colors.header_button_background = colors.tab_background;
    if (!colors.header_button_background.isValid() && contrast_ratio(colors.tab_background_text, colors.toolbar) < 3.0f)
        colors.header_button_background = colors.strip;

    colors.icon = readable(color("icons"sv, colors.toolbar_text), colors.toolbar, 3.0f);
    // The general hover fill is also drawn behind the URL and vertical tab titles.
    // Only toolbar buttons should take the theme's button background.
    auto button_hover = color("button_background_hover"sv, colors.hover);
    if (contrast_ratio(colors.icon, ChromeStyle::over(button_hover, colors.toolbar)) >= 3.0f)
        colors.toolbar_button_hover = button_hover;
    colors.disabled = readable(colors.disabled, colors.toolbar, 2.0f);
    colors.text = readable(color("toolbar_field_text"sv, colors.text), colors.field);
    colors.muted = readable(colors.muted, colors.field);
    colors.field_focused = ChromeStyle::over(color("toolbar_field_focus"sv, colors.field), colors.field);
    if (contrast_ratio(colors.text, colors.field_focused) < 4.5f)
        colors.field_focused = colors.field;

    // The address field can have the opposite lightness from the toolbar. Its buttons keep
    // their icons as the field is hovered or focused, so choose an ink that works on all three.
    colors.field_hover = ChromeStyle::over(colors.hover, colors.field);
    if (contrast_ratio(colors.text, colors.field_hover) < 4.5f)
        colors.field_hover = colors.field;
    auto readable_in_field = [&](QColor const& ink, float minimum) {
        return contrast_ratio(ink, colors.field) >= minimum
            && contrast_ratio(ink, colors.field_hover) >= minimum
            && contrast_ratio(ink, colors.field_focused) >= minimum;
    };
    if (!readable_in_field(colors.muted, 4.5f))
        colors.muted = colors.text;
    colors.field_icon = readable_in_field(colors.icon, 3.0f) ? colors.icon : colors.text;

    auto palette = window.palette();
    palette.setColor(QPalette::Window, colors.strip);
    palette.setColor(QPalette::Button, colors.toolbar);
    palette.setColor(QPalette::ButtonText, colors.toolbar_text);
    palette.setColor(QPalette::Base, colors.field);
    palette.setColor(QPalette::Text, colors.text);
    theme.palette = move(palette);
    theme.colors = move(colors);
    theme.dark = dark;
}

bool set_extension_theme(QWidget& window, StringView colors_json, StringView properties_json, Vector<Gfx::ShareableBitmap> images)
{
    if (window.property(PRIVATE_WINDOW_PROPERTY).toBool())
        return false;
    auto old = s_extension_themes.constFind(&window);
    if (old != s_extension_themes.cend() && old->json == colors_json && old->properties == properties_json && old->layers.is_empty() && images.is_empty())
        return false;

    auto parsed = JsonValue::from_string(colors_json);
    if (parsed.is_error() || !parsed.value().is_object())
        return s_extension_themes.remove(&window);

    JsonObject properties;
    if (auto value = JsonValue::from_string(properties_json); !value.is_error() && value.value().is_object())
        properties = value.value().as_object();
    Vector<BackgroundLayer> layers;
    for (size_t i = 0; i < images.size(); ++i) {
        if (!images[i].is_valid())
            continue;
        auto image = image_from_bitmap(*images[i].bitmap());
        if (image.isNull())
            continue;
        auto property = [&](StringView name, String fallback) {
            auto values = properties.get_array(name);
            if (i == 0 || !values.has_value() || i > values->size() || !values->at(i - 1).is_string())
                return fallback;
            return values->at(i - 1).as_string();
        };
        auto tiling = property("additional_backgrounds_tiling"sv, {});
        layers.append(BackgroundLayer {
            .image = move(image),
            .alignment = property("additional_backgrounds_alignment"sv, "right top"_string),
            .size = property("additional_backgrounds_size"sv, {}),
            .repeat_x = tiling.is_one_of("repeat"sv, "repeat-x"sv),
            .repeat_y = tiling.is_one_of("repeat"sv, "repeat-y"sv),
        });
    }
    if (parsed.value().as_object().is_empty() && layers.is_empty())
        return s_extension_themes.remove(&window);

    auto& theme = s_extension_themes[&window];
    theme.json = MUST(String::from_utf8(colors_json));
    theme.layers = move(layers);
    theme.properties = MUST(String::from_utf8(properties_json));
    update_palette(window, theme, parsed.value().as_object());
    return true;
}

void refresh_extension_colors()
{
    // An extension can leave any of the colors up to the browser. Reapply its choices on top of the new palette.
    for (auto it = s_extension_themes.begin(); it != s_extension_themes.end(); ++it) {
        auto parsed = MUST(JsonValue::from_string(it->json));
        update_palette(*it.key(), it.value(), parsed.as_object());
    }
}

// NB: A palette is marked as private by its color for visited links, which nothing in the chrome uses.
QPalette base_chrome_palette(QWidget const& widget)
{
    auto palette = widget.palette();
    if (auto const* window = widget.window(); window && window->property(PRIVATE_WINDOW_PROPERTY).toBool())
        palette.setColor(QPalette::LinkVisited, private_chrome.strip);
    return palette;
}

QPalette chrome_palette(QWidget const& widget)
{
    auto palette = base_chrome_palette(widget);
    if (!s_extension_themes.isEmpty() && !is_private(palette) && !has_increased_contrast()) {
        auto theme = s_extension_themes.constFind(widget.window());
        if (theme != s_extension_themes.cend())
            return theme->palette;
    }
    return palette;
}

bool is_private(QPalette const& palette)
{
    return palette.color(QPalette::LinkVisited) == private_chrome.strip;
}

ChromeColors const& chrome(QPalette const& palette)
{
    if (is_private(palette)) {
#if defined(AK_OS_MACOS)
        return has_increased_contrast() ? dark_increased_contrast_chrome : private_chrome;
#else
        return has_increased_contrast() ? chrome() : private_chrome;
#endif
    }
    for (auto const& theme : std::as_const(s_extension_themes)) {
        if (palette.isCopyOf(theme.palette) && !has_increased_contrast())
            return theme.colors;
    }
    return chrome();
}

ChromeColors const& chrome(QWidget const& widget)
{
    return chrome(chrome_palette(widget));
}

bool is_dark(QPalette const& palette)
{
    if (is_private(palette))
        return true;
    if (!has_increased_contrast()) {
        for (auto const& theme : std::as_const(s_extension_themes)) {
            if (palette.isCopyOf(theme.palette))
                return theme.dark;
        }
    }
    return is_dark();
}

bool is_dark(QWidget const& widget)
{
    return is_dark(chrome_palette(widget));
}

QPalette interface_palette(QPalette palette)
{
    auto palette_is_dark = palette.color(QPalette::Window).lightness() < 128;
    if (palette_is_dark == is_dark())
        return palette;

    auto const& colors = panel();
    palette.setColor(QPalette::Window, colors.surface);
    palette.setColor(QPalette::WindowText, colors.text);
    palette.setColor(QPalette::Base, colors.page);
    palette.setColor(QPalette::Text, colors.text);
    palette.setColor(QPalette::Button, colors.surface);
    palette.setColor(QPalette::ButtonText, colors.body);
    palette.setColor(QPalette::PlaceholderText, colors.muted);
    palette.setColor(QPalette::Link, colors.link);
    for (auto role : { QPalette::WindowText, QPalette::Text, QPalette::ButtonText })
        palette.setColor(QPalette::Disabled, role, colors.muted);
    return palette;
}

PanelColors const& panel()
{
    return is_dark() ? s_dark_panel : s_light_panel;
}

PanelColors const& panel(QPalette const& palette)
{
    return is_private(palette) ? private_panel : panel();
}

PanelColors const& panel(QWidget const& widget)
{
    return panel(chrome_palette(widget));
}

SuggestionColors suggestion_colors(QPalette const& palette, bool hovered)
{
    auto const& colors = chrome(palette);
    auto const& panel_colors = panel(palette);
    if (!colors.field_hover.isValid())
        return { panel_colors.text, panel_colors.muted };

    // The list shares the focused address field's background, even when the theme
    // gives it the opposite lightness from the rest of the interface.
    if (!hovered)
        return { colors.text, colors.muted };
    auto background = ChromeStyle::over(panel_colors.control, colors.field_focused);
    return { readable(colors.text, background), readable(colors.muted, background) };
}

struct AccentColor {
    int hue;
    QColor light;
    QColor dark;
};

// The accent colors the system offers, each with a variant that clears 3:1 on the light toolbar and one that clears it
// on the dark toolbar. The hues are those of the system's own swatches.
static Array<AccentColor, 7> const accent_colors { {
    { 211, rgb(0x0a7aff), rgb(0x0a7aff) }, // Blue
    { 298, rgb(0xa550a7), rgb(0xc47fc6) }, // Purple
    { 332, rgb(0xe0438f), rgb(0xf2509e) }, // Pink
    { 357, rgb(0xee3b31), rgb(0xee3b31) }, // Red
    { 28, rgb(0xc96400), rgb(0xf7821b) },  // Orange
    { 46, rgb(0x9a7b00), rgb(0xf5c400) },  // Yellow
    { 104, rgb(0x208a3a), rgb(0x30b14f) }, // Green
} };
static AccentColor const graphite_accent { 0, rgb(0x7c7c82), rgb(0x8c8c92) };

static AccentColor const& system_accent_color()
{
    auto system_accent = QGuiApplication::palette().color(QPalette::Accent);
    if (system_accent.hsvSaturation() < 40)
        return graphite_accent;

    auto hue_distance = [&](int hue) {
        auto distance = abs(system_accent.hsvHue() - hue);
        return min(distance, 360 - distance);
    };

    auto const* closest = accent_colors.data();
    for (auto const& accent : accent_colors) {
        if (hue_distance(accent.hue) < hue_distance(closest->hue))
            closest = &accent;
    }
    return *closest;
}

static Optional<QColor> s_desktop_accent;

void set_desktop_accent(Optional<QColor> color)
{
    s_desktop_accent = move(color);
}

Optional<QColor> const& desktop_accent()
{
    return s_desktop_accent;
}

// The theme's accent clears 3:1 on the toolbar, darker on the light appearance and lighter on the dark one.
static QColor accent(bool dark, QColor const& toolbar)
{
    if (auto const& base_color = s_color_theme.accent.has_value() ? s_color_theme.accent : s_desktop_accent; base_color.has_value())
        return with_contrast(*base_color, toolbar, 3, dark ? Adjustment::Lighten : Adjustment::Darken);
    auto const& accent = system_accent_color();
    return dark ? accent.dark : accent.light;
}

QColor accent()
{
    return accent(is_dark(), chrome().toolbar);
}

// On the dark appearance, the focus ring is a lighter tint of the accent, as the accent itself is too deep there.
static QColor focus_color()
{
    auto color = accent();
    if (!is_dark())
        return color;
    auto lighten = [](int channel) { return channel + qRound((255 - channel) * 0.2); };
    return QColor(lighten(color.red()), lighten(color.green()), lighten(color.blue()));
}

QColor focus_edge()
{
    auto color = focus_color();
    if (is_dark())
        color.setAlphaF(0.75f);
    return color;
}

QColor focus_ring()
{
    auto color = focus_color();
    color.setAlphaF(0.16f);
    return color;
}

static TextSelectionColors text_selection(QPalette::ColorGroup group, bool dark, QColor const& toolbar, QColor const& text)
{
    // NB: The system's colors suit only chrome of the system's own appearance, which a private window may not have. A
    //     desktop accent is tinted like a theme's, as the desktop's own text fields show it.
    if (!s_color_theme.accent.has_value() && !s_desktop_accent.has_value()) {
        auto system_palette = QGuiApplication::palette();
        auto system_is_dark = system_palette.color(QPalette::Window).lightness() < 128;
        if (system_is_dark == dark)
            return { system_palette.color(group, QPalette::Highlight), system_palette.color(group, QPalette::HighlightedText) };
    }

    if (group != QPalette::Active)
        return { dark ? rgba(255, 255, 255, 0.14) : rgba(0, 0, 0, 0.10), text };

    auto background = accent(dark, toolbar);
    background.setAlphaF(dark ? 0.40f : 0.28f);
    return { background, text };
}

TextSelectionColors address_field_text_selection(QPalette const& palette, QPalette::ColorGroup group)
{
    auto const& colors = chrome(palette);
    return text_selection(group, is_dark(palette), colors.toolbar, colors.text);
}

TextSelectionColors panel_text_selection(QPalette::ColorGroup group, QColor const& text)
{
    return text_selection(group, is_dark(), chrome().toolbar, text);
}

// The accent fills primary buttons, selected rows and checked buttons deep enough that white text on them clears 4.5:1.
QColor accent_fill()
{
    if (auto const& base_color = s_color_theme.accent.has_value() ? s_color_theme.accent : s_desktop_accent; base_color.has_value())
        return with_contrast(*base_color, Qt::white, 4.5f, Adjustment::Darken);
    auto const& accent = system_accent_color();
    return with_contrast(is_dark() ? accent.dark : accent.light, Qt::white, 4.5f, Adjustment::Darken);
}

QColor primary()
{
    if (s_color_theme.accent.has_value())
        return accent_fill();
    return rgb(0x0a66d0);
}

// A selected row is filled with the primary blue, a little softer on the dark appearance.
QColor selected_row()
{
    if (s_color_theme.accent.has_value())
        return accent_fill();
    return is_dark() ? rgb(0x2463b8) : primary();
}

// The logomark clears 3:1 on both the strip and the toolbar, and 4.5:1 in a tinted theme, as the Ladybird button sits
// on either, depending on where the tabs are.
LogomarkColors logomark()
{
    auto adjustment = is_dark() ? Adjustment::Lighten : Adjustment::Darken;
    auto with_contrast_on_chrome = [&](QColor color, float minimum_ratio) {
        color = with_contrast(color, chrome().strip, minimum_ratio, adjustment);
        return with_contrast(color, chrome().toolbar, minimum_ratio, adjustment);
    };
    if (!s_color_theme.accent.has_value()) {
        if (is_dark())
            return { with_contrast_on_chrome(rgb(0x8fa8ff), 3), with_contrast_on_chrome(rgb(0xb68cff), 3) };
        return { with_contrast_on_chrome(rgb(0x301c7b), 3), with_contrast_on_chrome(rgb(0x8966e4), 3) };
    }
    auto color = with_contrast_on_chrome(*s_color_theme.accent, 4.5f);
    return { color, color };
}

// A favicon in a single color takes the color of the chrome's icons, and clears 3:1 on both the strip and the toolbar,
// as a tab sits on either.
QColor single_color_favicon(QWidget const& widget)
{
    auto const& colors = chrome(widget);
    auto adjustment = colors.toolbar.lightnessF() < 0.5f ? Adjustment::Lighten : Adjustment::Darken;
    auto color = with_contrast(colors.icon, colors.strip, 3, adjustment);
    return with_contrast(color, colors.toolbar, 3, adjustment);
}

}
