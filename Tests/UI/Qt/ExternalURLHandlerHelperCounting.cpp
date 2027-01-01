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

#include <windows.h>

static QString write_to(QString const& path, QByteArray const& bytes)
{
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::NewOnly) || file.write(bytes) != bytes.size() || !file.flush())
        return file.errorString();
    return {};
}

int wmain(int argc, wchar_t** argv)
{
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
