/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibThreading/ThreadPool.h>
#include <LibURL/Parser.h>
#include <UI/Qt/ExternalURLHandler.h>
#include <UI/Qt/StringUtils.h>

#include <QDBusConnection>
#include <QDBusError>
#include <QDBusMessage>
#include <QDBusVirtualObject>
#include <QDir>
#include <QFile>
#include <QProcess>
#include <QTemporaryDir>
#include <QtCore/qtestsupport_core.h>

class URLHandler final : public QDBusVirtualObject {
public:
    QString introspect(QString const&) const override { return {}; }

    bool handleMessage(QDBusMessage const& message, QDBusConnection const& connection) override
    {
        if (message.interface() != "org.freedesktop.Application" || message.member() != "Open")
            return false;
        urls = message.arguments().first().toStringList();
        if (urls == QStringList { "ladybird-test:wait" }) {
            message.setDelayedReply(true);
            pending_replies.append(message.createReply());
            return true;
        }
        if (urls == QStringList { "ladybird-test:reject" })
            return connection.send(message.createErrorReply(QDBusError::Failed, "Rejected"));
        return connection.send(message.createReply());
    }

    QStringList urls;
    QList<QDBusMessage> pending_replies;
};

TEST_CASE(external_url_launch_reports_the_dbus_activation_result)
{
    QTemporaryDir home;
    VERIFY(home.isValid());
    qputenv("XDG_DATA_HOME", home.path().toUtf8());
    qputenv("XDG_CONFIG_HOME", home.path().toUtf8());
    VERIFY(QDir(home.path()).mkdir("applications"));
    auto write_file = [&](QString const& path, QByteArray const& contents) {
        QFile file(home.filePath(path));
        VERIFY(file.open(QIODevice::WriteOnly));
        VERIFY(file.write(contents) == contents.size());
    };
    write_file("applications/org.example.Handler.desktop", R"([Desktop Entry]
Type=Application
Name=Handler
Exec=/bin/true %U
DBusActivatable=true
MimeType=x-scheme-handler/ladybird-test;
)");
    write_file("mimeapps.list", "[Default Applications]\nx-scheme-handler/ladybird-test=org.example.Handler.desktop;\n");

    QProcess daemon;
    daemon.start("dbus-daemon", { "--session", "--nofork", "--print-address=1" });
    ScopeGuard stop_daemon = [&] {
        daemon.terminate();
        daemon.waitForFinished();
    };
    VERIFY(daemon.waitForReadyRead() && daemon.canReadLine());
    auto address = daemon.readLine().trimmed();
    qputenv("DBUS_SESSION_BUS_ADDRESS", address);
    auto bus = QDBusConnection::connectToBus(QString::fromUtf8(address), "handler");
    URLHandler application;
    VERIFY(bus.registerService("org.example.Handler"));
    VERIFY(bus.registerVirtualObject("/org/example/Handler", &application));

    Core::EventLoop loop;
    Ladybird::initialize_external_url_handler(loop);
    auto wait_for = [&](auto condition) {
        return QTest::qWaitFor([&] {
            (void)loop.pump(Core::EventLoop::WaitMode::PollForEvents);
            return condition();
        });
    };
    auto worker_count = Threading::ThreadPool::the().worker_count();
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t completed = 0;
    auto delayed_url = URL::Parser::basic_parse("ladybird-test:wait"sv).release_value();
    Ladybird::resolve_external_url_handler(delayed_url, {}, [&, delayed_url, worker_count](RefPtr<WebView::ExternalURLHandler> handler) {
        VERIFY(handler);
        for (size_t i = 0; i < worker_count; ++i) {
            handler->launch(delayed_url, [&](bool success) {
                EXPECT(success);
                ++completed;
            });
        }
    });
    VERIFY(wait_for([&] { return application.pending_replies.size() == static_cast<qsizetype>(worker_count); }));

    auto launch = [&](StringView uri, bool expected) {
        auto url = URL::Parser::basic_parse(uri).release_value();
        IGNORE_USE_IN_ESCAPING_LAMBDA Optional<bool> result;
        application.urls.clear();
        Ladybird::resolve_external_url_handler(url, {}, [&, url](RefPtr<WebView::ExternalURLHandler> handler) {
            VERIFY(handler);
            handler->launch(url, [&](bool success) { result = success; });
        });
        VERIFY(wait_for([&] { return result.has_value() && !application.urls.isEmpty(); }));
        EXPECT(application.urls == QStringList { qstring_from_ak_string(uri) });
        EXPECT_EQ(*result, expected);
    };
    launch("ladybird-test:open"sv, true);
    launch("ladybird-test:reject"sv, false);
    EXPECT_EQ(completed, 0u);
    for (auto const& reply : application.pending_replies)
        VERIFY(bus.send(reply));
    VERIFY(wait_for([&] { return completed == worker_count; }));
}
