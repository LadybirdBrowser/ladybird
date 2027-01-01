/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "ExternalURLHandlerTrial.h"
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Handle.h>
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

// The helper writes the arguments of each launch to a new file in the directory that its command names. It also counts
// its starts in a semaphore with the name of that directory.
class HelperOutput {
public:
    HelperOutput()
        : m_directory(QDir::temp().filePath("handler arguments XXXXXX"))
        , m_starts(CreateSemaphoreW(nullptr, 0, 1000, QDir(path()).dirName().toStdWString().c_str()))
    {
    }

    ~HelperOutput()
    {
        if (m_starts)
            CloseHandle(m_starts);
    }

    bool is_valid() const
    {
        if (!m_directory.isValid())
            warnln("Creating a temporary directory failed: {}", m_directory.errorString());
        if (!m_starts)
            warnln("Creating the semaphore failed");
        return m_directory.isValid() && m_starts;
    }

    QString path() const { return m_directory.path(); }

    // Each launch is only returned once, even if its file can't be read for a while later on.
    Optional<QByteArray> take_launch()
    {
        for (auto const& entry : QDir(path()).entryInfoList({ "*.json" }, QDir::Files)) {
            QFile file(entry.filePath());
            if (m_taken_launches.contains(entry.fileName()) || !file.open(QIODevice::ReadOnly))
                continue;
            auto bytes = file.readAll();
            if (!bytes.endsWith('\n'))
                continue;
            m_taken_launches.append(entry.fileName());
            m_pid = entry.fileName().section('-', 0, 0).toUInt();
            return bytes;
        }
        return {};
    }

    Optional<bool> previous_running() const
    {
        if (!m_pid)
            return {};
        return m_process.is_valid() && WaitForSingleObject(m_process.native(), 0) == WAIT_TIMEOUT;
    }

    bool track_process()
    {
        auto* process = OpenProcess(SYNCHRONIZE, FALSE, m_pid);
        if (!process) {
            auto error = GetLastError();
            m_process.close();
            // Windows can retire the PID between the helper's write and OpenProcess().
            if (error == ERROR_INVALID_PARAMETER && m_pid)
                return true;
            warnln("OpenProcess({}) failed: {}", m_pid, error);
            return false;
        }
        m_process = Core::Handle::adopt(process);
#ifdef WAIT_FOR_HELPER_EXIT
        auto result = WaitForSingleObject(process, 10000);
        if (result != WAIT_OBJECT_0) {
            warnln("Waiting for helper {} failed: {}", m_pid, result);
            return false;
        }
#endif
        return true;
    }

    int take_starts()
    {
        int starts = 0;
        while (WaitForSingleObject(m_starts, 0) == WAIT_OBJECT_0)
            ++starts;
        return starts;
    }

    void log_files() const
    {
        for (auto const& entry : QDir(path()).entryInfoList(QDir::Files)) {
            QFile file(entry.filePath());
            if (file.open(QIODevice::ReadOnly))
                warnln("  {}: {}", entry.filePath(), ak_byte_string_from_qbytearray(file.readAll()));
            else
                warnln("  {} ({} bytes) can't be read: {}", entry.filePath(), entry.size(), file.errorString());
        }
    }

private:
    QTemporaryDir m_directory;
    HANDLE m_starts { nullptr };
    QStringList m_taken_launches;
    DWORD m_pid { 0 };
    Core::Handle m_process;
};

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

static Optional<bool> launch(int number, WebView::ExternalURLHandler& handler, URL::URL const& url, std::initializer_list<HelperOutput*> outputs)
{
    auto result = QSharedPointer<Optional<bool>>::create();
    LaunchDiagnostics diagnostics(number, (*outputs.begin())->previous_running());
    handler.launch(url, [result](bool success) { *result = success; });
    if (!wait_for([&] { return result->has_value(); })) {
        warnln("{}: timed out waiting for launch()", url.serialize());
        EXPECT(result->has_value());
        diagnostics.report_failure();
        return {};
    }
    diagnostics.callback_ms = diagnostics.timer.elapsed();

    HelperOutput* source = nullptr;
    Optional<QByteArray> arguments;
    auto take_launch = [&] {
        for (auto* output : outputs) {
            arguments = output->take_launch();
            if (arguments.has_value()) {
                source = output;
                return true;
            }
        }
        return false;
    };
    auto received = wait_for(take_launch, result->value() ? 10000 : 1000);
    int starts = 0;
    for (auto* output : outputs)
        starts += output->take_starts();
    warnln("{}: launch() returned {}, helper started {} times, wrote arguments={}", url.serialize(), result->value(), starts, received);
    EXPECT_EQ(starts, result->value() ? 1 : 0);
    EXPECT_EQ(received, result->value());
    if (received) {
        check_arguments(source->path(), *arguments, url);
        if (!source->track_process()) {
            diagnostics.report_failure();
            return {};
        }
    } else {
        for (auto* output : outputs)
            output->log_files();
    }
    if (result->value() != (number <= 2) || received != result->value() || starts != (result->value() ? 1 : 0) || Test::current_test_result() != diagnostics.initial_result)
        diagnostics.report_failure();
    if (starts > (received ? 1 : 0))
        return {};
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

    HelperOutput output;
    HelperOutput changed_output;
    auto valid = output.is_valid() && changed_output.is_valid();
    EXPECT(valid);
    if (!valid)
        return;
    auto helper = QString::fromUtf8(URL_HANDLER_HELPER);
    with_registration(helper, output.path(), false, [](StringView scheme, HKEY) {
        EXPECT(!resolve(scheme));
    });
    with_registration(QCoreApplication::applicationFilePath(), output.path(), true, [](StringView scheme, HKEY) {
        auto handler = resolve(scheme);
        EXPECT(handler);
        if (handler)
            EXPECT(handler->is_ladybird());
    });
    with_registration(helper, output.path(), true, [&](StringView scheme, HKEY key) {
        auto handler = resolve(scheme);
        EXPECT(handler);
        if (!handler)
            return;
        EXPECT(!handler->is_ladybird());
        int number = 0;
        for (auto payload : { "plain"sv, "a\" quoted \"word 100% \xc3\xa9\\"sv }) {
            ++number;
            auto url = parse_url(scheme, payload);
            if (url.has_value()) {
                auto result = launch(number, *handler, *url, { &output });
                EXPECT_EQ(result, true);
                if (!result.has_value())
                    return;
            }
        }

        auto blocked = parse_url(scheme, "a%00b"sv);
        if (blocked.has_value()) {
            auto result = launch(3, *handler, *blocked, { &output });
            EXPECT_EQ(result, false);
            if (!result.has_value())
                return;
        }

        if (!set_command(key, helper, changed_output.path()))
            return;
        log_associations(scheme);
        auto changed = parse_url(scheme, "changed"sv);
        if (changed.has_value())
            EXPECT_EQ(launch(4, *handler, *changed, { &output, &changed_output }), false);
    });
}
