/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibCore/EventLoopImplementation.h>
#include <LibURL/Parser.h>
#include <UI/Qt/EventLoopImplementationQt.h>
#include <UI/Qt/ExternalURLHandler.h>
#include <UI/Qt/StringUtils.h>
#include <stdio.h>

#include <QCoreApplication>
#include <QDateTime>
#include <QDeadlineTimer>
#include <QDir>
#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QtCore/qtestsupport_core.h>

#include <AK/Windows.h>
#include <objbase.h>
#include <shellapi.h>
#include <shlobj.h>

namespace Ladybird {

extern decltype(&ShellExecuteExW) trial_shell_execute;

}

static HANDLE starts;
static HANDLE process;
static qint64 shell_return_ms;
static DWORD pump_result;

static BOOL WINAPI keep_handle(SHELLEXECUTEINFOW* info)
{
    info->fMask |= SEE_MASK_NOCLOSEPROCESS;
    if (!ShellExecuteExW(info))
        return FALSE;
    process = info->hProcess;
    shell_return_ms = QDateTime::currentMSecsSinceEpoch();
    return TRUE;
}

static BOOL WINAPI pump_until_start(SHELLEXECUTEINFOW* info)
{
    if (!ShellExecuteExW(info))
        return FALSE;
    shell_return_ms = QDateTime::currentMSecsSinceEpoch();
    QDeadlineTimer deadline(10000);
    do {
        pump_result = MsgWaitForMultipleObjectsEx(1, &starts, static_cast<DWORD>(deadline.remainingTime()), QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        if (pump_result == WAIT_OBJECT_0) {
            ReleaseSemaphore(starts, 1, nullptr);
            break;
        }
        if (pump_result != WAIT_OBJECT_0 + 1)
            break;
        MSG message;
        while (!deadline.hasExpired() && PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    } while (!deadline.hasExpired());
    return TRUE;
}

static qint64 unix_ms(FILETIME time)
{
    auto ticks = (static_cast<qint64>(time.dwHighDateTime) << 32) | time.dwLowDateTime;
    return ticks / 10000 - 11644473600000LL;
}

static void record_process(QJsonObject& row, HANDLE handle)
{
    row["handle"] = static_cast<qint64>(reinterpret_cast<quintptr>(handle));
    if (!handle)
        return;
    row["handle_pid"] = static_cast<qint64>(GetProcessId(handle));
    auto wait = WaitForSingleObject(handle, 2000);
    row["wait"] = static_cast<qint64>(wait);
    DWORD code;
    if (wait == WAIT_OBJECT_0 && GetExitCodeProcess(handle, &code))
        row["exit_code"] = static_cast<qint64>(code);
    FILETIME created, exited, kernel, user;
    if (GetProcessTimes(handle, &created, &exited, &kernel, &user)) {
        row["created_ms"] = unix_ms(created);
        if (wait == WAIT_OBJECT_0)
            row["exit_ms"] = unix_ms(exited);
    }
    CloseHandle(handle);
}

static void wait_for(auto condition)
{
    while (!condition()) {
        (void)Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
        if (!condition())
            QTest::qWait(10);
    }
}

int main(int argc, char** argv)
{
    QCoreApplication application(argc, argv);
    Core::EventLoopManager::install(*new Ladybird::EventLoopManagerQt);
    Core::EventLoop loop;
    auto args = application.arguments();
    if (args.size() != 5 || args[2].size() != 2)
        return 1;
    auto mode = args[1];
    auto order = args[2];
    auto scheme = args[3];
    QDir output(args[4]);
    if (!scheme.startsWith("ladybird-test-") || scheme.size() != 50 || scheme.contains('\\'))
        return 1;
    if (mode == "handle")
        Ladybird::trial_shell_execute = keep_handle;
    if (mode == "pump")
        Ladybird::trial_shell_execute = pump_until_start;

    if (FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)))
        return 2;
    ScopeGuard uninitialize = [] { CoUninitialize(); };
    starts = CreateSemaphoreW(nullptr, 0, 1000, output.dirName().toStdWString().c_str());
    if (!starts)
        return 3;
    ScopeGuard close = [] { CloseHandle(starts); };

    auto path = ("Software\\Classes\\" + scheme).toStdWString();
    HKEY key;
    DWORD disposition;
    if (RegCreateKeyExW(HKEY_CURRENT_USER, path.c_str(), 0, nullptr, REG_OPTION_NON_VOLATILE, KEY_WRITE, nullptr, &key, &disposition) != ERROR_SUCCESS)
        return 4;
    ScopeGuard cleanup = [&] {
        RegCloseKey(key);
        if (disposition == REG_CREATED_NEW_KEY) {
            RegDeleteTreeW(HKEY_CURRENT_USER, path.c_str());
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);
        }
    };
    auto helper = QDir::toNativeSeparators(QString::fromUtf8(URL_HANDLER_HELPER));
    auto directory = QDir::toNativeSeparators(output.absolutePath());
    auto command = qformatted("\"{}\" \"{}\" \"%1\"", helper, directory).toStdWString();
    if (disposition != REG_CREATED_NEW_KEY
        || RegSetKeyValueW(key, nullptr, L"URL Protocol", REG_SZ, L"", sizeof(wchar_t)) != ERROR_SUCCESS
        || RegSetKeyValueW(key, L"shell\\open\\command", nullptr, REG_SZ, command.c_str(), static_cast<DWORD>((command.size() + 1) * sizeof(wchar_t))) != ERROR_SUCCESS)
        return 5;
    SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);

    auto parse = [&](StringView payload) {
        auto input = ByteString::formatted("{}:{}", ak_byte_string_from_qstring(scheme), payload);
        return URL::Parser::basic_parse(input).release_value();
    };
    Optional<RefPtr<WebView::ExternalURLHandler>> handler;
    Ladybird::resolve_external_url_handler(parse("open"sv), [&](RefPtr<WebView::ExternalURLHandler> result) { handler = move(result); });
    wait_for([&] { return handler.has_value(); });
    if (!*handler || (*handler)->is_ladybird())
        return 6;

    QJsonObject rows[2];
    HANDLE handles[2] {};
    QStringList seen;
    for (int i = 0; i < 2; ++i) {
        auto url = parse(order[i] == 'P' ? "plain"sv : "a\" quoted \"word 100% \xc3\xa9\\"sv);
        auto& row = rows[i];
        row["url"] = qstring_from_ak_string(WebView::escape_url_for_external_command(url).value());
        Optional<bool> result;
        if (i && mode == "pause")
            QTest::qWait(1000);
        shell_return_ms = 0;
        process = nullptr;
        row["start_ms"] = QDateTime::currentMSecsSinceEpoch();
        (*handler)->launch(url, [&](bool ok) { result = ok; });
        wait_for([&] { return result.has_value(); });
        row["callback_ms"] = QDateTime::currentMSecsSinceEpoch();
        row["accepted"] = *result;
        handles[i] = process;
        if (shell_return_ms)
            row["shell_ms"] = shell_return_ms;
        if (mode == "pump" && *result)
            row["pump"] = static_cast<qint64>(pump_result);

        auto received = QTest::qWaitFor([&] {
            if (row.contains("pid"))
                return true;
            for (auto const& name : output.entryList({ "*.json" }, QDir::Files)) {
                QFile file(output.filePath(name));
                if (seen.contains(name) || !file.open(QIODevice::ReadOnly))
                    continue;
                auto bytes = file.readAll();
                if (!bytes.endsWith('\n'))
                    continue;
                seen.append(name);
                row["pid"] = name.section('-', 0, 0).toInt();
                row["argv_ok"] = QJsonDocument::fromJson(bytes).array() == QJsonArray { helper, directory, row.value("url") };
                return true;
            }
            return false;
        },
            mode == "pump" && *result && pump_result == WAIT_TIMEOUT ? 0 : 10000);
        int count = 0;
        while (WaitForSingleObject(starts, 0) == WAIT_OBJECT_0)
            ++count;
        row["starts"] = count;
        row["end_ms"] = QDateTime::currentMSecsSinceEpoch();
        row["ok"] = *result && received && count == 1 && row.value("argv_ok").toBool();
        for (auto stage : { "init", "main", "error" }) {
            QJsonArray pids;
            for (auto const& name : output.entryList({ QString("*.") + stage }, QDir::Files)) {
                if (!seen.contains(name)) {
                    seen.append(name);
                    pids.append(name.section('.', 0, 0).section('-', 0, 0).toInt());
                }
            }
            row[stage] = pids;
        }
    }

    // Waiting for the first process before the second launch would change the interval we're measuring.
    for (int i = 0; i < 2; ++i) {
        if (mode == "handle")
            record_process(rows[i], handles[i]);
        puts(QJsonDocument(rows[i]).toJson(QJsonDocument::Compact).constData());
    }
    return 0;
}
