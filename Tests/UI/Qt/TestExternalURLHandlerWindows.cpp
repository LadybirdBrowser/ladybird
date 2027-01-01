/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "ExternalURLHandlerTrial.h"
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <UI/Qt/ExternalURLHandler.h>
#include <UI/Qt/StringUtils.h>

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QSharedPointer>
#include <QTemporaryDir>
#include <QtCore/qtestsupport_core.h>

#include <AK/Windows.h>
#include <objbase.h>
#include <shellapi.h>
#include <shlobj.h>
#include <shlwapi.h>

static ByteString unique_scheme()
{
    return ByteString::formatted("ladybird-test-{}", generate_random_uuid());
}

static bool set_command(HKEY key, QString const& executable, QString const& output)
{
    auto command = qformatted("\"{}\" \"{}\" \"%1\"", QDir::toNativeSeparators(executable), QDir::toNativeSeparators(output));
    auto wide_command = command.toStdWString();
    auto size = static_cast<DWORD>((wide_command.size() + 1) * sizeof(wchar_t));
    auto status = RegSetKeyValueW(key, L"shell\\open\\command", nullptr, REG_SZ, wide_command.c_str(), size);
    warnln("RegSetKeyValueW(shell\\open\\command, {}) = {}", command, status);
    EXPECT_EQ(status, ERROR_SUCCESS);
    if (status != ERROR_SUCCESS)
        return false;
    SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);
    return true;
}

static void with_registration(QString const& executable, QString const& output, bool is_protocol, auto test)
{
    auto scheme = unique_scheme();
    auto path = MUST(to_wide_string(ByteString::formatted("Software\\Classes\\{}", scheme)));
    HKEY key = nullptr;
    DWORD disposition = 0;
    auto status = RegCreateKeyExW(HKEY_CURRENT_USER, path.data(), 0, nullptr, REG_OPTION_NON_VOLATILE, KEY_WRITE, nullptr, &key, &disposition);
    warnln("RegCreateKeyExW({}) = {}, disposition = {}", scheme, status, disposition);
    EXPECT_EQ(status, ERROR_SUCCESS);
    if (status != ERROR_SUCCESS)
        return;
    ScopeGuard cleanup = [&] {
        EXPECT_EQ(RegCloseKey(key), ERROR_SUCCESS);
        if (disposition == REG_CREATED_NEW_KEY) {
            EXPECT_EQ(RegDeleteTreeW(HKEY_CURRENT_USER, path.data()), ERROR_SUCCESS);
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);
        }
    };
    EXPECT(disposition == REG_CREATED_NEW_KEY);
    if (disposition != REG_CREATED_NEW_KEY)
        return;

    if (is_protocol) {
        status = RegSetKeyValueW(key, nullptr, L"URL Protocol", REG_SZ, L"", sizeof(wchar_t));
        EXPECT_EQ(status, ERROR_SUCCESS);
        if (status != ERROR_SUCCESS)
            return;
    }
    if (set_command(key, executable, output))
        test(scheme, key);
}

static bool log_associations(StringView scheme)
{
    auto wide_scheme = MUST(to_wide_string(scheme));
    bool has_protocol_handler = false;
    for (bool protocol : { false, true }) {
        ASSOCF flags = ASSOCF_INIT_IGNOREUNKNOWN;
        if (protocol)
            flags |= ASSOCF_IS_PROTOCOL;
        auto query = [&](ASSOCSTR type, StringView name) {
            DWORD length = 0;
            auto hr = AssocQueryStringW(flags, type, wide_scheme.data(), L"open", nullptr, &length);
            Vector<wchar_t> buffer;
            QString value;
            if (hr == S_FALSE && length > 0) {
                buffer.resize(length);
                hr = AssocQueryStringW(flags, type, wide_scheme.data(), L"open", buffer.data(), &length);
                if (hr == S_OK && length > 0)
                    value = QString::fromWCharArray(buffer.data());
            }
            warnln("{}: AssocQueryStringW(ASSOCF_IS_PROTOCOL={}, {}) HRESULT={:#08x} \"{}\"", scheme, protocol, name, static_cast<u32>(hr), value);
            if (protocol && !value.isEmpty())
                has_protocol_handler = true;
        };
        query(ASSOCSTR_PROGID, "ASSOCSTR_PROGID"sv);
        query(ASSOCSTR_FRIENDLYAPPNAME, "ASSOCSTR_FRIENDLYAPPNAME"sv);
        query(ASSOCSTR_EXECUTABLE, "ASSOCSTR_EXECUTABLE"sv);
        query(ASSOCSTR_COMMAND, "ASSOCSTR_COMMAND"sv);
        query(ASSOCSTR_DELEGATEEXECUTE, "ASSOCSTR_DELEGATEEXECUTE"sv);
        query(ASSOCSTR_DROPTARGET, "ASSOCSTR_DROPTARGET"sv);
    }
    return has_protocol_handler;
}

static bool wait_for(auto condition, int timeout_ms = 10000)
{
    return QTest::qWaitFor([&] {
        (void)Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
        return condition();
    },
        timeout_ms);
}

static Optional<URL::URL> parse_url(StringView scheme, StringView payload)
{
    auto input = ByteString::formatted("{}:{}", scheme, payload);
    auto url = URL::Parser::basic_parse(input);
    if (!url.has_value())
        warnln("Failed to parse {}", input);
    EXPECT(url.has_value());
    return url;
}

static RefPtr<WebView::ExternalURLHandler> resolve(StringView scheme)
{
    auto registered = log_associations(scheme);
    auto url = parse_url(scheme, "open"sv);
    if (!url.has_value())
        return nullptr;
    auto result = QSharedPointer<Optional<RefPtr<WebView::ExternalURLHandler>>>::create();
    Ladybird::resolve_external_url_handler(*url, [result](RefPtr<WebView::ExternalURLHandler> handler) { *result = move(handler); });
    if (!wait_for([&] { return result->has_value(); })) {
        warnln("{}: timed out resolving the handler", scheme);
        EXPECT(result->has_value());
        return nullptr;
    }
    auto handler = result->release_value();
    if (handler) {
        warnln("{}: resolved to \"{}\", is_ladybird={}", scheme, handler->application_name(), handler->is_ladybird());
        EXPECT(!handler->application_name().is_empty());
    } else {
        warnln("{}: no handler", scheme);
    }
    if (scheme == "ms-windows-store"sv && registered)
        EXPECT(handler);
    return handler;
}

// The helper adds one line for each launch.
static QByteArrayList recorded_launches(QString const& path)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly))
        return {};
    auto lines = file.readAll().split('\n');
    lines.removeLast();
    return lines;
}

static void check_arguments(QString const& path, QByteArray const& bytes, URL::URL const& url)
{
    warnln("{}: argv = {}", path, ak_byte_string_from_qbytearray(bytes));
    auto arguments = QJsonDocument::fromJson(bytes).array();
    EXPECT_EQ(arguments.size(), 3);
    EXPECT(QFileInfo(arguments.at(0).toString()) == QFileInfo(QString::fromUtf8(URL_HANDLER_HELPER)));
    EXPECT_EQ(arguments.at(1).toString(), QDir::toNativeSeparators(path));
    auto expected = WebView::escape_url_for_external_command(url);
    EXPECT(expected.has_value());
    if (expected.has_value())
        EXPECT_EQ(arguments.at(2).toString(), qstring_from_ak_string(*expected));
}

static Optional<bool> launch(int number, WebView::ExternalURLHandler& handler, URL::URL const& url, QString const& output, QString const& changed_output = {})
{
    auto earlier_launches = recorded_launches(output).size();
    auto result = QSharedPointer<Optional<bool>>::create();
    LaunchDiagnostics diagnostics(number);
    handler.launch(url, [result](bool success) { *result = success; });
    if (!wait_for([&] { return result->has_value(); })) {
        warnln("{}: timed out waiting for launch()", url.serialize());
        EXPECT(result->has_value());
        diagnostics.report_failure();
        return {};
    }
    diagnostics.callback_ms = diagnostics.timer.elapsed();

    auto was_recorded = [&] { return recorded_launches(output).size() > earlier_launches; };
    auto change_was_recorded = [&] { return !changed_output.isEmpty() && !recorded_launches(changed_output).isEmpty(); };
    auto received = wait_for([&] { return was_recorded() || change_was_recorded(); }, result->value() ? 10000 : 1000);
    warnln("{}: launch() returned {}, helper wrote arguments={}", url.serialize(), result->value(), received);
    EXPECT_EQ(received, result->value());
    if (received) {
        EXPECT_NE(was_recorded(), change_was_recorded());
        auto const& path = was_recorded() ? output : changed_output;
        check_arguments(path, recorded_launches(path).last(), url);
    }
    if (result->value() != (number <= 2) || received != result->value() || Test::current_test_result() != diagnostics.initial_result)
        diagnostics.report_failure();
    return *result;
}

TEST_CASE(windows_external_url_handlers)
{
    Core::EventLoop loop;
    auto hr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    ScopeGuard uninitialize_com = [&] {
        if (SUCCEEDED(hr))
            CoUninitialize();
    };
    if (FAILED(hr))
        warnln("CoInitializeEx HRESULT={:#08x}", static_cast<u32>(hr));

    EXPECT(!resolve(unique_scheme()));
    (void)resolve("ms-windows-store"sv);

    QTemporaryDir directory;
    if (!directory.isValid()) {
        warnln("Creating temporary directory failed: {}", directory.errorString());
        EXPECT(directory.isValid());
        return;
    }
    auto helper = QString::fromUtf8(URL_HANDLER_HELPER);
    auto output = directory.filePath("handler arguments.json");
    with_registration(helper, output, false, [](StringView scheme, HKEY) {
        EXPECT(!resolve(scheme));
    });
    with_registration(QCoreApplication::applicationFilePath(), output, true, [](StringView scheme, HKEY) {
        auto handler = resolve(scheme);
        EXPECT(handler);
        if (handler)
            EXPECT(handler->is_ladybird());
    });
    with_registration(helper, output, true, [&](StringView scheme, HKEY key) {
        auto handler = resolve(scheme);
        EXPECT(handler);
        if (!handler)
            return;
        EXPECT(!handler->is_ladybird());
        int number = 0;
        for (auto payload : { "plain"sv, "a\" quoted \"word 100% \xc3\xa9\\"sv }) {
            ++number;
            auto url = parse_url(scheme, payload);
            if (url.has_value())
                EXPECT_EQ(launch(number, *handler, *url, output), true);
        }

        auto blocked = parse_url(scheme, "a%00b"sv);
        if (blocked.has_value())
            EXPECT_EQ(launch(3, *handler, *blocked, output), false);

        auto changed_output = directory.filePath("changed command.json");
        if (!set_command(key, helper, changed_output))
            return;
        log_associations(scheme);
        auto changed = parse_url(scheme, "changed"sv);
        if (changed.has_value())
            EXPECT_EQ(launch(4, *handler, *changed, output, changed_output), false);
    });
}
