/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>

int wmain(int argc, wchar_t** argv)
{
    if (argc < 2)
        return 1;

    QJsonArray arguments;
    for (int i = 0; i < argc; ++i)
        arguments.append(QString::fromWCharArray(argv[i]));

    // Append, since the test could see a file that's renamed into place before Windows lets it open that file.
    QFile output(QString::fromWCharArray(argv[1]));
    auto bytes = QJsonDocument(arguments).toJson(QJsonDocument::Compact) + '\n';
    if (!output.open(QIODevice::WriteOnly | QIODevice::Append) || output.write(bytes) != bytes.size() || !output.flush()) {
        qWarning("Writing %s failed: %s", qPrintable(output.fileName()), qPrintable(output.errorString()));
        return 1;
    }
    return 0;
}
