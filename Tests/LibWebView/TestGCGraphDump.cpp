/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/ScopeGuard.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <LibWebView/HeadlessWebView.h>
#include <sys/stat.h>

TEST_CASE(gc_graph_dumps_are_new_files_that_only_their_owner_can_read)
{
    Test::HeadlessTestEnvironment environment { "TestGCGraphDump"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();

    auto previous_umask = umask(0);
    ScopeGuard restore_umask = [&] { umask(previous_umask); };

    auto first = TRY_OR_FAIL(view->dump_gc_graph());
    ScopeGuard remove_first = [&] { (void)Core::System::unlink(first.string()); };
    auto second = TRY_OR_FAIL(view->dump_gc_graph());
    ScopeGuard remove_second = [&] { (void)Core::System::unlink(second.string()); };
    EXPECT_NE(first.string(), second.string());

    for (auto const& path : { first, second }) {
        EXPECT(path.basename().starts_with("gc-graph-"sv));
        EXPECT_EQ(TRY_OR_FAIL(Core::System::stat(path.string())).st_mode & 0777, static_cast<mode_t>(0600));

        auto file = TRY_OR_FAIL(Core::File::open(path.string(), Core::File::OpenMode::Read));
        auto content = TRY_OR_FAIL(file->read_until_eof());
        EXPECT(StringView { content }.starts_with("var GC_GRAPH_DUMP = {"sv));
        EXPECT(StringView { content }.ends_with("};\n"sv));
    }
}
