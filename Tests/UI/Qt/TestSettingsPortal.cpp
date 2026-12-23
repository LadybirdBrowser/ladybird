/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WindowControlButton.h>

#include <QApplication>
#include <QDBusConnection>
#include <QDBusError>
#include <QDBusMessage>
#include <QDBusVariant>
#include <QDBusVirtualObject>
#include <QDir>
#include <QFile>
#include <QIcon>
#include <QProcess>
#include <QTemporaryDir>
#include <QtCore/qtestsupport_core.h>

using Ladybird::SystemAppearance;
namespace Theme = Ladybird::Theme;

static constexpr auto path = "/org/freedesktop/portal/desktop";
static constexpr auto settings = "org.freedesktop.portal.Settings";
static constexpr auto appearance = "org.freedesktop.appearance";
static constexpr auto gnome_interface = "org.gnome.desktop.interface";

class SettingsPortal final : public QDBusVirtualObject {
public:
    QString introspect(QString const&) const override { return {}; }

    bool handleMessage(QDBusMessage const& message, QDBusConnection const& connection) override
    {
        if (message.interface() != settings || message.signature() != "ss")
            return false;

        auto namespace_ = message.arguments()[0].toString();
        auto key = message.arguments()[1].toString();
        if (namespace_ == "org.gnome.desktop.wm.preferences" && key == "button-layout") {
            if (message.member() == "ReadOne" && !legacy)
                return connection.send(message.createReply(QVariant::fromValue(QDBusVariant("appmenu:close"))));
            if (message.member() == "Read" && legacy) {
                auto layout = QVariant::fromValue(QDBusVariant(":minimize,close"));
                return connection.send(message.createReply(QVariant::fromValue(QDBusVariant(layout))));
            }
            return connection.send(message.createErrorReply(QDBusError::UnknownMethod, "Unknown method"));
        }
        if (namespace_ == gnome_interface && key == "icon-theme" && message.member() == "ReadOne")
            return connection.send(message.createReply(QVariant::fromValue(QDBusVariant("First"))));
        if (namespace_ != appearance)
            return false;
        auto value = QVariant::fromValue(QDBusVariant(1u));
        if (message.member() == "ReadOne" && key == "color-scheme")
            return connection.send(message.createReply(value));
        if (message.member() == "Read" && key == "reduced-motion")
            return connection.send(message.createReply(QVariant::fromValue(QDBusVariant(value))));
        return connection.send(message.createErrorReply(QDBusError::UnknownMethod, "Unknown method"));
    }

    bool legacy { false };
};

TEST_CASE(desktop_appearance_and_window_buttons_from_the_settings_portal)
{
    QProcess daemon;
    daemon.start("dbus-daemon", { "--session", "--nofork", "--print-address=1" });
    ScopeGuard stop_daemon = [&] {
        daemon.terminate();
        daemon.waitForFinished();
    };
    if (!daemon.waitForReadyRead() || !daemon.canReadLine()) {
        FAIL("Couldn't start a private session bus");
        return;
    }
    qputenv("DBUS_SESSION_BUS_ADDRESS", daemon.readLine().trimmed());
    qputenv("QT_QPA_PLATFORM", "offscreen");
    qputenv("QT_NO_GLIB", "1");
    qunsetenv("QT_QPA_PLATFORMTHEME");
    qunsetenv("XDG_CURRENT_DESKTOP");
    // Qt ignores an empty icon theme in the environment, so the portal still provides one.
    qputenv("QT_QPA_SYSTEM_ICON_THEME", "");
    int argc = 1;
    char name[] = "TestSettingsPortal";
    char* argv[] = { name, nullptr };
    QApplication application(argc, argv);

    QTemporaryDir icon_themes;
    for (auto const* theme : { "First", "Second" }) {
        EXPECT(QDir(icon_themes.path()).mkpath(theme));
        QFile index(icon_themes.filePath(QString("%1/index.theme").arg(theme)));
        EXPECT(index.open(QIODevice::WriteOnly));
        index.write("[Icon Theme]\nName=Test\nDirectories=\n");
    }
    QIcon::setThemeSearchPaths({ icon_themes.path() });

    SettingsPortal portal;
    auto bus = QDBusConnection::connectToBus(QDBusConnection::SessionBus, "portal");
    EXPECT(bus.registerService("org.freedesktop.portal.Desktop"));
    EXPECT(bus.registerVirtualObject(path, &portal));

    auto& system = SystemAppearance::the();
    EXPECT(QTest::qWaitFor([&] { return system.prefers_dark() && Theme::is_dark() && system.prefers_reduced_motion(); }));
    EXPECT(Theme::system_is_dark(Qt::ColorScheme::Light));
    EXPECT(QTest::qWaitFor([] { return QIcon::themeName() == "First"; }));

    unsigned appearance_changes = 0;
    auto connection = QObject::connect(&system, &SystemAppearance::interface_appearance_changed, [&] { ++appearance_changes; });
    ScopeGuard disconnect = [&] { QObject::disconnect(connection); };
    auto change_in = [&](QString const& namespace_, QString const& key, QVariant const& value) {
        auto signal = QDBusMessage::createSignal(path, settings, "SettingChanged");
        signal << namespace_ << key << QVariant::fromValue(QDBusVariant(value));
        EXPECT(bus.send(signal));
    };
    auto change = [&](QString const& key, unsigned value) { change_in(appearance, key, value); };
    change("color-scheme", 2);
    change("reduced-motion", 0);
    EXPECT(QTest::qWaitFor([&] { return !system.prefers_dark() && !Theme::is_dark() && !system.prefers_reduced_motion(); }));
    EXPECT_EQ(appearance_changes, 1u);
    EXPECT(!Theme::system_is_dark(Qt::ColorScheme::Dark));

    change("color-scheme", 1);
    EXPECT(QTest::qWaitFor([&] { return system.prefers_dark() && Theme::is_dark(); }));
    EXPECT_EQ(appearance_changes, 2u);
    EXPECT(Theme::system_is_dark(Qt::ColorScheme::Light));

    change("color-scheme", 0);
    EXPECT(QTest::qWaitFor([] { return !Theme::desktop_prefers_dark().has_value(); }));
    EXPECT(Theme::system_is_dark(Qt::ColorScheme::Dark));
    EXPECT(!Theme::system_is_dark(Qt::ColorScheme::Light));

    // A theme that is not installed leaves the current one in place.
    change_in(gnome_interface, "icon-theme", "Second");
    EXPECT(QTest::qWaitFor([] { return QIcon::themeName() == "Second"; }));
    change_in(gnome_interface, "icon-theme", "Missing");
    change("color-scheme", 1);
    EXPECT(QTest::qWaitFor([&] { return system.prefers_dark(); }));
    EXPECT_EQ(QIcon::themeName(), "Second");

    QWidget window;
    auto buttons = Ladybird::create_window_control_buttons(window, "buttons", { 16, 16 }, { 24, 24 });
    Ladybird::read_portal_button_layout();
    EXPECT(QTest::qWaitFor([&] { return buttons.minimize->isHidden() && buttons.maximize->isHidden() && !buttons.close->isHidden(); }));

    auto later_buttons = Ladybird::create_window_control_buttons(window, "later", { 16, 16 }, { 24, 24 });
    EXPECT(later_buttons.minimize->isHidden() && later_buttons.maximize->isHidden() && !later_buttons.close->isHidden());

    portal.legacy = true;
    Ladybird::read_portal_button_layout();
    EXPECT(QTest::qWaitFor([&] { return !buttons.minimize->isHidden() && buttons.maximize->isHidden() && !buttons.close->isHidden(); }));
}
