/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/HashTable.h>
#include <AK/Platform.h>
#include <AK/kmalloc.h>
#include <LibCore/Environment.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>

#include <QAccessibilityHints>
#include <QApplication>
#include <QFont>
#include <QStyleHints>
#include <QWidget>

#if defined(AK_OS_LINUX)
// NB: Qt's signals macro clashes with a member of the same name in GLib's D-Bus headers.
#    pragma push_macro("signals")
#    undef signals
#    include <gio/gio.h>
#    pragma pop_macro("signals")
#endif

namespace Ladybird {

SystemAppearance& SystemAppearance::the()
{
    static auto* appearance = new SystemAppearance;
    return *appearance;
}

// Widgets restyle themselves on palette changes, so a change to the chrome's colors that leaves the application palette
// as it is tells them about one.
static void notify_widgets_of_palette_change()
{
    QEvent application_event(QEvent::ApplicationPaletteChange);
    QCoreApplication::sendEvent(qApp, &application_event);
    for (auto* widget : QApplication::allWidgets()) {
        QEvent event(QEvent::PaletteChange);
        QCoreApplication::sendEvent(widget, &event);
    }
}

SystemAppearance::SystemAppearance()
{
    m_prefers_dark = query_system_prefers_dark();

    QObject::connect(QGuiApplication::styleHints(), &QStyleHints::colorSchemeChanged, this, [this] {
        update();
        // While the interface theme is Light or Dark, our windows keep their appearance whatever Qt reports.
        if (m_interface_theme == WebView::ThemePreference::System) {
            // NB: The chrome takes its appearance from Qt's color scheme, but Qt can deliver the new palette before it
            //     reports the new color scheme, so the chrome restyles again now.
            notify_widgets_of_palette_change();
            emit interface_appearance_changed();
        }
    });
    // The chrome's colors depend on the contrast preference, but changing it does not change the application palette.
    QObject::connect(QGuiApplication::styleHints()->accessibility(), &QAccessibilityHints::contrastPreferenceChanged, this, notify_widgets_of_palette_change);
    // Pages that follow the system's contrast preference learn of the change too.
    QObject::connect(QGuiApplication::styleHints()->accessibility(), &QAccessibilityHints::contrastPreferenceChanged, this, &SystemAppearance::contrast_changed);
    observe_platform_changes();
}

void SystemAppearance::update()
{
    auto prefers_dark = query_system_prefers_dark();
    if (prefers_dark == m_prefers_dark)
        return;

    m_prefers_dark = prefers_dark;
    emit changed();
}

void SystemAppearance::apply_interface_theme(WebView::ThemePreference theme)
{
    if (theme == m_interface_theme)
        return;
    auto was_dark = Theme::is_dark();
    m_interface_theme = theme;
    Theme::set_interface_theme(theme);

    switch (theme) {
    case WebView::ThemePreference::System:
        QGuiApplication::styleHints()->unsetColorScheme();
        break;
    case WebView::ThemePreference::Light:
        QGuiApplication::styleHints()->setColorScheme(Qt::ColorScheme::Light);
        break;
    case WebView::ThemePreference::Dark:
        QGuiApplication::styleHints()->setColorScheme(Qt::ColorScheme::Dark);
        break;
    }

    // NB: Some platform themes, such as KDE's, ignore requests for a color scheme. Qt then neither changes its color
    //     scheme nor tells anyone, so the chrome learns of the switch from us instead.
    update_interface_appearance(was_dark);
}

void SystemAppearance::update_interface_appearance(bool was_dark)
{
    if (Theme::is_dark() == was_dark)
        return;

    // NB: Qt's color scheme can't tell whether Qt restyles the widgets: it is unchanged where the request was ignored
    //     but the system already had the requested scheme, and elsewhere it only changes once the theme change has
    //     been delivered.
    notify_widgets_of_palette_change();
    emit interface_appearance_changed();
}

void SystemAppearance::apply_color_theme(WebView::ColorTheme theme)
{
    if (theme == m_color_theme)
        return;
    m_color_theme = theme;
    Theme::set_color_theme(theme);
    notify_widgets_of_palette_change();
}

#if !defined(AK_OS_MACOS)
bool SystemAppearance::query_system_prefers_dark() const
{
    // NB: Unlike Qt's color scheme, the portal's stays the system's while the interface theme overrides Qt's.
    if (auto prefers_dark = Theme::desktop_prefers_dark(); prefers_dark.has_value())
        return *prefers_dark;
    // FIXME: Ask the platform directly where there is no settings portal. While the interface theme overrides Qt's
    //        color scheme, Qt reports the override, so we keep the appearance we last saw from the system.
    if (m_interface_theme != WebView::ThemePreference::System)
        return m_prefers_dark;
    return QGuiApplication::styleHints()->colorScheme() == Qt::ColorScheme::Dark;
}

#    if defined(AK_OS_LINUX)
// https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Settings.html
static constexpr auto PORTAL_BUS_NAME = "org.freedesktop.portal.Desktop";
static constexpr auto PORTAL_OBJECT_PATH = "/org/freedesktop/portal/desktop";
static constexpr auto SETTINGS_INTERFACE = "org.freedesktop.portal.Settings";
static constexpr auto APPEARANCE_NAMESPACE = "org.freedesktop.appearance"sv;
static constexpr auto COLOR_SCHEME_KEY = "color-scheme"sv;
static constexpr auto ACCENT_COLOR_KEY = "accent-color"sv;
static constexpr auto REDUCED_MOTION_KEY = "reduced-motion"sv;
// Portals older than the reduced-motion setting serve their desktop's own settings: GNOME's serve its interface
// settings, and KDE's those of kdeglobals.
static constexpr auto GNOME_INTERFACE_NAMESPACE = "org.gnome.desktop.interface"sv;
static constexpr auto ENABLE_ANIMATIONS_KEY = "enable-animations"sv;
static constexpr auto KDE_GLOBALS_NAMESPACE = "org.kde.kdeglobals.KDE"sv;
static constexpr auto ANIMATION_DURATION_FACTOR_KEY = "AnimationDurationFactor"sv;
static constexpr auto FONT_NAME_KEY = "font-name"sv;

// NB: Only Qt's GTK platform theme reads GNOME's interface font, and where Qt cannot load it, such as with the Qt
//     we bundle, Qt falls back to a font of its own. The font then comes from the portal, which serves GNOME's settings
//     on GNOME and on the desktops that use its portal, such as Hyprland and niri.
static constexpr char QT_FALLBACK_FONT_FAMILY[] = "Sans Serif";
static constexpr auto QT_FALLBACK_FONT_POINT_SIZE = 9;
static bool s_qt_has_desktop_font { true };

struct PangoFontWord {
    char const* name;
    int value;
};

// https://docs.gtk.org/Pango/type_func.FontDescription.from_string.html
// The words are lowercase and without dashes, as Pango ignores case and dashes in them.
static constexpr Array<PangoFontWord, 20> PANGO_WEIGHTS { {
    { "thin", 100 },
    { "ultralight", 200 },
    { "extralight", 200 },
    { "light", 300 },
    { "semilight", 350 },
    { "demilight", 350 },
    { "book", 380 },
    { "regular", 400 },
    { "normal", 400 },
    { "medium", 500 },
    { "semibold", 600 },
    { "demibold", 600 },
    { "bold", 700 },
    { "ultrabold", 800 },
    { "extrabold", 800 },
    { "heavy", 900 },
    { "black", 900 },
    { "ultraheavy", 1000 },
    { "ultrablack", 1000 },
    { "extrablack", 1000 },
} };

static constexpr Array<PangoFontWord, 8> PANGO_STRETCHES { {
    { "ultracondensed", QFont::UltraCondensed },
    { "extracondensed", QFont::ExtraCondensed },
    { "condensed", QFont::Condensed },
    { "semicondensed", QFont::SemiCondensed },
    { "semiexpanded", QFont::SemiExpanded },
    { "expanded", QFont::Expanded },
    { "extraexpanded", QFont::ExtraExpanded },
    { "ultraexpanded", QFont::UltraExpanded },
} };

static bool apply_pango_font_word(QFont& font, QString word)
{
    word = word.remove('-').toLower();
    for (auto const& weight : PANGO_WEIGHTS) {
        if (word == QLatin1StringView(weight.name)) {
            font.setWeight(static_cast<QFont::Weight>(weight.value));
            return true;
        }
    }
    for (auto const& stretch : PANGO_STRETCHES) {
        if (word == QLatin1StringView(stretch.name)) {
            font.setStretch(stretch.value);
            return true;
        }
    }
    if (word == QLatin1StringView("italic")) {
        font.setStyle(QFont::StyleItalic);
        return true;
    }
    if (word == QLatin1StringView("oblique")) {
        font.setStyle(QFont::StyleOblique);
        return true;
    }
    return word == QLatin1StringView("roman");
}

// The font name is a Pango font description: a comma-separated list of families, then words for the style, such as
// "Bold Italic", then the size in points, and maybe variations and features, which start with "@" and "#".
static bool apply_desktop_font(GVariant* value)
{
    if (s_qt_has_desktop_font || !g_variant_is_of_type(value, G_VARIANT_TYPE_STRING))
        return false;
    auto words = QString::fromUtf8(g_variant_get_string(value, nullptr)).split(' ', Qt::SkipEmptyParts);
    while (!words.isEmpty() && (words.last().startsWith('@') || words.last().startsWith('#')))
        words.removeLast();
    if (words.size() < 2)
        return false;
    auto point_size = words.takeLast().toDouble();
    if (point_size <= 0)
        return false;

    // NB: A QFont starts out as the application font, which can have the styles of an earlier desktop font, so the
    //     styles start out as Pango's defaults.
    QFont font;
    font.setWeight(QFont::Normal);
    font.setStyle(QFont::StyleNormal);
    font.setStretch(QFont::Unstretched);

    // The style words are those at the end that Pango knows, up to a comma, which ends the list of families.
    while (words.size() > 1 && !words.last().endsWith(',') && apply_pango_font_word(font, words.last()))
        words.removeLast();

    QStringList families;
    for (auto const& family : words.join(' ').split(',')) {
        if (auto trimmed = family.trimmed(); !trimmed.isEmpty())
            families.append(trimmed);
    }
    if (families.isEmpty())
        return false;
    font.setFamilies(families);
    font.setPointSizeF(point_size);
    QApplication::setFont(font);
    return true;
}

// The motion settings the portal reports: its own reduced-motion setting, and where a portal has none, GNOME's switch
// for animations and KDE's animation speed, where 0 is "Instant". Either of those turned all the way down asks for less
// motion.
static Optional<bool> s_portal_prefers_reduced_motion;
static Optional<bool> s_portal_enables_animations;
static Optional<double> s_portal_animation_duration_factor;

// The accent color is three sRGB components from 0 to 1. Any component out of that range means that there is none.
static Optional<QColor> accent_color_from_variant(GVariant* value)
{
    if (!g_variant_is_of_type(value, G_VARIANT_TYPE("(ddd)")))
        return {};
    double red = 0;
    double green = 0;
    double blue = 0;
    g_variant_get(value, "(ddd)", &red, &green, &blue);
    for (auto component : { red, green, blue }) {
        if (component < 0 || component > 1)
            return {};
    }
    return QColor::fromRgbF(red, green, blue);
}

// The color scheme is 1 for dark and 2 for light. 0 means no preference, which portals also report on desktops that
// have no such setting, so Qt's color scheme decides then.
static Optional<bool> prefers_dark_from_variant(GVariant* value)
{
    if (!g_variant_is_of_type(value, G_VARIANT_TYPE_UINT32))
        return {};
    switch (g_variant_get_uint32(value)) {
    case 1:
        return true;
    case 2:
        return false;
    default:
        return {};
    }
}

// KDE's portal reports the settings of kdeglobals as it reads them from the file, so the factor can come as a string.
static Optional<double> animation_duration_factor_from_variant(GVariant* value)
{
    if (g_variant_is_of_type(value, G_VARIANT_TYPE_DOUBLE))
        return g_variant_get_double(value);
    if (g_variant_is_of_type(value, G_VARIANT_TYPE_STRING)) {
        gsize length = 0;
        auto const* characters = g_variant_get_string(value, &length);
        return StringView { characters, length }.to_number<double>();
    }
    return {};
}

void SystemAppearance::apply_portal_setting(StringView namespace_, StringView key, GVariant* value)
{
    if (namespace_ == APPEARANCE_NAMESPACE && key == COLOR_SCHEME_KEY) {
        auto was_dark = Theme::is_dark();
        Theme::set_desktop_prefers_dark(prefers_dark_from_variant(value));
        update();
        update_interface_appearance(was_dark);
    } else if (namespace_ == APPEARANCE_NAMESPACE && key == ACCENT_COLOR_KEY) {
        auto accent = accent_color_from_variant(value);
        if (accent == Theme::desktop_accent())
            return;
        Theme::set_desktop_accent(move(accent));
        notify_widgets_of_palette_change();
    } else if (namespace_ == GNOME_INTERFACE_NAMESPACE && key == FONT_NAME_KEY) {
        if (apply_desktop_font(value))
            emit interface_font_changed();
    } else if ((namespace_ == APPEARANCE_NAMESPACE && key == REDUCED_MOTION_KEY) || (namespace_ == GNOME_INTERFACE_NAMESPACE && key == ENABLE_ANIMATIONS_KEY) || (namespace_ == KDE_GLOBALS_NAMESPACE && key == ANIMATION_DURATION_FACTOR_KEY)) {
        auto prefers_reduced_motion = SystemAppearance::prefers_reduced_motion();
        if (key == REDUCED_MOTION_KEY) {
            // The setting is 1 for reduced motion. Any other value means no preference.
            if (g_variant_is_of_type(value, G_VARIANT_TYPE_UINT32))
                s_portal_prefers_reduced_motion = g_variant_get_uint32(value) == 1;
            else
                s_portal_prefers_reduced_motion = {};
        } else if (key == ENABLE_ANIMATIONS_KEY) {
            if (g_variant_is_of_type(value, G_VARIANT_TYPE_BOOLEAN))
                s_portal_enables_animations = g_variant_get_boolean(value);
            else
                s_portal_enables_animations = {};
        } else {
            s_portal_animation_duration_factor = animation_duration_factor_from_variant(value);
        }
        if (SystemAppearance::prefers_reduced_motion() != prefers_reduced_motion)
            emit reduced_motion_changed();
    }
}

// NB: Settings.ReadOne is only in version 2 of the portal. Older portals have only Settings.Read, which wraps the
//     value in one more variant.
struct PortalSettingRead {
    AK_ALLOC_WITH_KMALLOC;

    char* namespace_ { nullptr };
    char* key { nullptr };
    bool is_deprecated_read { false };
};

static void read_portal_setting(GDBusConnection*, PortalSettingRead*);

// The settings that changed since we asked for them, whose first read could otherwise undo the change.
static HashTable<ByteString> s_portal_settings_changed;

static ByteString portal_setting_name(StringView namespace_, StringView key)
{
    return ByteString::formatted("{}.{}", namespace_, key);
}

static void did_read_portal_setting(GObject* source, GAsyncResult* result, gpointer user_data)
{
    auto* read = static_cast<PortalSettingRead*>(user_data);
    auto* connection = G_DBUS_CONNECTION(source);
    auto* reply = g_dbus_connection_call_finish(connection, result, nullptr);
    if (!reply && !read->is_deprecated_read) {
        read->is_deprecated_read = true;
        read_portal_setting(connection, read);
        return;
    }
    if (reply) {
        GVariant* value = nullptr;
        g_variant_get(reply, "(v)", &value);
        if (read->is_deprecated_read && g_variant_is_of_type(value, G_VARIANT_TYPE_VARIANT)) {
            auto* inner_value = g_variant_get_variant(value);
            g_variant_unref(value);
            value = inner_value;
        }
        StringView namespace_ { read->namespace_, strlen(read->namespace_) };
        StringView key { read->key, strlen(read->key) };
        if (!s_portal_settings_changed.contains(portal_setting_name(namespace_, key)))
            SystemAppearance::the().apply_portal_setting(namespace_, key, value);
        g_variant_unref(value);
        g_variant_unref(reply);
    }
    g_free(read->namespace_);
    g_free(read->key);
    delete read;
}

static void read_portal_setting(GDBusConnection* connection, PortalSettingRead* read)
{
    g_dbus_connection_call(connection, PORTAL_BUS_NAME, PORTAL_OBJECT_PATH, SETTINGS_INTERFACE,
        read->is_deprecated_read ? "Read" : "ReadOne", g_variant_new("(ss)", read->namespace_, read->key),
        G_VARIANT_TYPE("(v)"), G_DBUS_CALL_FLAGS_NONE, -1, nullptr, did_read_portal_setting, read);
}

static void read_portal_setting(GDBusConnection* connection, StringView namespace_, StringView key)
{
    read_portal_setting(connection, new PortalSettingRead {
                                        .namespace_ = g_strndup(namespace_.characters_without_null_termination(), namespace_.length()),
                                        .key = g_strndup(key.characters_without_null_termination(), key.length()),
                                    });
}

static void portal_setting_changed(GDBusConnection*, char const*, char const*, char const*, char const*, GVariant* parameters, gpointer)
{
    char const* namespace_ = nullptr;
    char const* key = nullptr;
    GVariant* value = nullptr;
    g_variant_get(parameters, "(&s&sv)", &namespace_, &key, &value);
    StringView namespace_view { namespace_, strlen(namespace_) };
    StringView key_view { key, strlen(key) };
    s_portal_settings_changed.set(portal_setting_name(namespace_view, key_view));
    SystemAppearance::the().apply_portal_setting(namespace_view, key_view, value);
    g_variant_unref(value);
}

// NB: The connection is kept for the lifetime of the process, as the subscription below needs it.
static GDBusConnection* s_session_bus;

static void did_get_session_bus(GObject*, GAsyncResult* result, gpointer)
{
    auto* connection = g_bus_get_finish(result, nullptr);
    if (!connection)
        return;
    s_session_bus = connection;
    // The signal's first argument is the namespace, and the settings we read are in several, so every change arrives,
    // and apply_portal_setting() picks out the ones we read.
    g_dbus_connection_signal_subscribe(connection, PORTAL_BUS_NAME, SETTINGS_INTERFACE, "SettingChanged", PORTAL_OBJECT_PATH,
        nullptr, G_DBUS_SIGNAL_FLAGS_NONE, portal_setting_changed, nullptr, nullptr);
    read_portal_setting(connection, APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY);
    read_portal_setting(connection, APPEARANCE_NAMESPACE, ACCENT_COLOR_KEY);
    read_portal_setting(connection, APPEARANCE_NAMESPACE, REDUCED_MOTION_KEY);
    read_portal_setting(connection, GNOME_INTERFACE_NAMESPACE, ENABLE_ANIMATIONS_KEY);
    if (!s_qt_has_desktop_font)
        read_portal_setting(connection, GNOME_INTERFACE_NAMESPACE, FONT_NAME_KEY);
    read_portal_setting(connection, KDE_GLOBALS_NAMESPACE, ANIMATION_DURATION_FACTOR_KEY);
}

// NB: Qt's palette does not follow the accent color of desktops such as GNOME, and Qt's color scheme reports the
//     interface theme's override instead of the system's. The settings portal reports both. Everything here is
//     asynchronous, so a missing portal or session bus never holds up startup.
void SystemAppearance::observe_platform_changes()
{
    // NB: On KDE, Qt's KDE platform theme reads KDE's own font, and falls back to the same font where KDE's settings
    //     name none. GNOME's font is not KDE's, so it is never taken there.
    auto desktop = Core::Environment::get("XDG_CURRENT_DESKTOP"sv);
    auto is_kde = desktop.has_value() && desktop->split_view(Core::Environment::PATH_SEPARATOR).contains_slow("KDE"sv);
    auto font = QApplication::font();
    s_qt_has_desktop_font = is_kde || font.family() != QLatin1StringView(QT_FALLBACK_FONT_FAMILY) || font.pointSizeF() != QT_FALLBACK_FONT_POINT_SIZE;

    g_bus_get(G_BUS_TYPE_SESSION, nullptr, did_get_session_bus, nullptr);

    // KDE's portals report no change to the animation speed, which is set in another application. So where the portal
    // has no reduced-motion setting, the speed is read again whenever we become the active application.
    QObject::connect(qGuiApp, &QGuiApplication::applicationStateChanged, this, [](Qt::ApplicationState state) {
        if (state == Qt::ApplicationActive && s_session_bus && !s_portal_prefers_reduced_motion.has_value())
            read_portal_setting(s_session_bus, KDE_GLOBALS_NAMESPACE, ANIMATION_DURATION_FACTOR_KEY);
    });
}
#    else
void SystemAppearance::observe_platform_changes()
{
}
#    endif

#    if defined(AK_OS_LINUX)
bool SystemAppearance::prefers_reduced_motion()
{
    if (s_portal_prefers_reduced_motion.has_value())
        return *s_portal_prefers_reduced_motion;
    if (s_portal_enables_animations == false)
        return true;
    return s_portal_animation_duration_factor.has_value() && *s_portal_animation_duration_factor <= 0;
}
#    else
bool SystemAppearance::prefers_reduced_motion()
{
    // FIXME: Ask the platform.
    return false;
}
#    endif
#endif

}
