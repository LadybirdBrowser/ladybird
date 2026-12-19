/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>

#include <QApplication>
#include <QDBusConnection>
#include <QDBusError>
#include <QDBusMessage>
#include <QDBusVariant>
#include <QDBusVirtualObject>
#include <QProcess>
#include <QtCore/qtestsupport_core.h>

using Ladybird::SystemAppearance;
namespace Theme = Ladybird::Theme;

static constexpr auto path = "/org/freedesktop/portal/desktop";
static constexpr auto settings = "org.freedesktop.portal.Settings";
static constexpr auto appearance = "org.freedesktop.appearance";

class SettingsPortal final : public QDBusVirtualObject {
public:
    QString introspect(QString const&) const override { return {}; }

    bool handleMessage(QDBusMessage const& message, QDBusConnection const& connection) override
    {
        if (message.interface() != settings || message.signature() != "ss" || message.arguments()[0].toString() != appearance)
            return false;

        auto key = message.arguments()[1].toString();
        auto value = QVariant::fromValue(QDBusVariant(1u));
        if (message.member() == "ReadOne" && key == "color-scheme")
            return connection.send(message.createReply(value));
        if (message.member() == "Read" && key == "reduced-motion")
            return connection.send(message.createReply(QVariant::fromValue(QDBusVariant(value))));
        return connection.send(message.createErrorReply(QDBusError::UnknownMethod, "Unknown method"));
    }
};

TEST_CASE(system_appearance_reads_and_follows_the_settings_portal)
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
    int argc = 1;
    char name[] = "TestSettingsPortal";
    char* argv[] = { name, nullptr };
    QApplication application(argc, argv);

    SettingsPortal portal;
    auto bus = QDBusConnection::connectToBus(QDBusConnection::SessionBus, "portal");
    EXPECT(bus.registerService("org.freedesktop.portal.Desktop"));
    EXPECT(bus.registerVirtualObject(path, &portal));

    auto& system = SystemAppearance::the();
    EXPECT(QTest::qWaitFor([&] { return system.prefers_dark() && Theme::is_dark() && system.prefers_reduced_motion(); }));

    auto change = [&](QString const& key, unsigned value) {
        auto signal = QDBusMessage::createSignal(path, settings, "SettingChanged");
        signal << QString(appearance) << key << QVariant::fromValue(QDBusVariant(value));
        EXPECT(bus.send(signal));
    };
    change("color-scheme", 2);
    change("reduced-motion", 0);
    EXPECT(QTest::qWaitFor([&] { return !system.prefers_dark() && !Theme::is_dark() && !system.prefers_reduced_motion(); }));
}
