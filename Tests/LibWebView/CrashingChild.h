/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/DirIterator.h>
#include <LibCore/File.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibWebView/CrashReport.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

// Keeps this process from dumping core when it crashes. A limit of 0 does not keep Linux from piping a core dump to a
// program, and the process then only ends once that has read all of it, but a limit of exactly 1 byte does.
inline void prevent_core_dump()
{
    struct rlimit limit { 1, 1 };
    // NB: This fails if the hard limit is 0, which is as close as it gets.
    setrlimit(RLIMIT_CORE, &limit);
}

// Runs `crash` in a child process whose crash handler writes to `report`, and returns how the child ended. The child
// dumps no core, and exits with 0 if `crash` returns.
template<typename Crash>
int crash_child_running(WebView::CrashReport& report, Crash crash)
{
    auto pid = fork();
    VERIFY(pid >= 0);
    if (pid == 0) {
        prevent_core_dump();
        MUST(Core::CrashHandler::initialize(report.fd()));
        crash();
        _exit(0);
    }
    int status;
    VERIFY(waitpid(pid, &status, 0) == pid);
    return status;
}

// The text of the report that `report` saves for a process that ended with `status`, or nothing if it saves none, in
// which case it makes no directory for reports either.
inline Optional<ByteString> saved_report_text(WebView::CrashReport& report, int status)
{
    Test::TemporaryDirectory temporary_directory { "crash-report"sv };
    auto directory = temporary_directory.path().append("reports"sv).string();
    MUST(report.save(status, directory));
    if (!FileSystem::exists(directory))
        return {};

    Core::DirIterator iterator(directory, Core::DirIterator::SkipDots);
    VERIFY(iterator.has_next());
    auto file = MUST(Core::File::open(iterator.next_full_path(), Core::File::OpenMode::Read));
    VERIFY(!iterator.has_next());
    auto contents = MUST(file->read_until_eof());
    return ByteString { StringView { contents } };
}
