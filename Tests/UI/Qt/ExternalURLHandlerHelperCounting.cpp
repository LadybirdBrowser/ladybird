/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <QDir>
#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QUuid>
#include <string>
#include <string_view>

#include <windows.h>

static void trace(wchar_t const* stage)
{
    std::wstring_view command = GetCommandLineW();
    auto directory = command.find(L"\\handler arguments ");
    if (directory == command.npos)
        return;
    auto start = command.rfind(L'"', directory);
    auto end = command.find(L'"', directory);
    if (start == command.npos || end == command.npos)
        return;
    auto path = std::wstring(command.substr(start + 1, end - start - 1)) + L"\\" + std::to_wstring(GetCurrentProcessId()) + stage;
    auto file = CreateFileW(path.c_str(), GENERIC_WRITE, FILE_SHARE_READ, nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file != INVALID_HANDLE_VALUE)
        CloseHandle(file);
}

static struct StartupTrace {
    StartupTrace() { trace(L".init"); }
} startup_trace;

static QString write_to(QString const& path, QByteArray const& bytes)
{
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::NewOnly) || file.write(bytes) != bytes.size() || !file.flush())
        return file.errorString();
    return {};
}

int wmain(int argc, wchar_t** argv)
{
    trace(L".main");
    if (argc < 2)
        return 1;

    // Tells the test that this program runs, without needing a file.
    QDir directory(QString::fromWCharArray(argv[1]));
    if (auto* semaphore = OpenSemaphoreW(SEMAPHORE_MODIFY_STATE, FALSE, directory.dirName().toStdWString().c_str())) {
        ReleaseSemaphore(semaphore, 1, nullptr);
        CloseHandle(semaphore);
    }

    QJsonArray arguments;
    for (int i = 0; i < argc; ++i)
        arguments.append(QString::fromWCharArray(argv[i]));

    auto path = directory.filePath(QString::number(GetCurrentProcessId()) + "-" + QUuid::createUuid().toString(QUuid::WithoutBraces));
    auto error = write_to(path + ".json", QJsonDocument(arguments).toJson(QJsonDocument::Compact) + '\n');
    if (error.isNull())
        return 0;
    write_to(path + ".error", error.toUtf8());
    return 1;
}
