/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibTest/Macros.h>
#include <UI/Qt/StringUtils.h>

#include <QElapsedTimer>
#include <QProcess>

struct LaunchDiagnostics {
    explicit LaunchDiagnostics(int number, Optional<bool> previous_running = {})
        : number(number)
        , previous_running(previous_running)
    {
        timer.start();
    }

    void report_failure() const
    {
        warnln("Failed launch {}: elapsed {}ms", number, timer.elapsed());
        if (callback_ms >= 0)
            warnln("Launch result received after {}ms", callback_ms);
        if (previous_running.has_value())
            warnln("Previous helper running at launch: {}", *previous_running);

        warnln("tasklist (helper and console processes):");
        QProcess tasklist;
        tasklist.start("tasklist.exe", { "/fo", "csv", "/nh" });
        if (!tasklist.waitForFinished(10000) || tasklist.exitCode() != 0) {
            warnln("tasklist failed: {} {}", tasklist.errorString(), ak_byte_string_from_qbytearray(tasklist.readAllStandardError()));
            return;
        }
        for (auto const& line : tasklist.readAllStandardOutput().split('\n')) {
            auto image = line.left(line.indexOf(',')).toLower();
            if (image.startsWith("\"externalurlhandlerhelper") || image == "\"conhost.exe\"" || image == "\"openconsole.exe\"" || image == "\"windowsterminal.exe\"")
                warnln("{}", ak_byte_string_from_qbytearray(line.trimmed()));
        }
    }

    int number;
    Optional<bool> previous_running;
    QElapsedTimer timer;
    qint64 callback_ms { -1 };
    Test::TestResult initial_result { Test::current_test_result() };
};
