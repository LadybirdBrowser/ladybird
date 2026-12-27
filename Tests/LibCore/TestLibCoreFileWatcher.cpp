/*
 * Copyright (c) 2021, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/FileWatcher.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <fcntl.h>
#include <unistd.h>

#ifdef AK_OS_MACOS
constexpr int TIMEOUT_PER_STEP_IN_MS = 350;
#else
constexpr int TIMEOUT_PER_STEP_IN_MS = 75;
#endif

TEST_CASE(file_watcher_child_events)
{
    auto event_loop = Core::EventLoop();
    auto maybe_file_watcher = Core::FileWatcher::create();
    EXPECT_NE(maybe_file_watcher.is_error(), true);

    Test::TemporaryDirectory directory { "TestLibCoreFileWatcher"sv };
    auto test_path = directory.path().append("testfile"sv).string();

    auto file_watcher = maybe_file_watcher.release_value();
    auto watch_result = file_watcher->add_watch(directory.path().string(),
        Core::FileWatcherEvent::Type::ChildCreated
            | Core::FileWatcherEvent::Type::ChildDeleted);
    EXPECT_NE(watch_result.is_error(), true);

    int event_count = 0;
    file_watcher->on_change = [&](Core::FileWatcherEvent const& event) {
        if (event.event_path != test_path)
            return;

        if (event_count == 0) {
            EXPECT(has_flag(event.type, Core::FileWatcherEvent::Type::ChildCreated));
        } else if (event_count == 1) {
            EXPECT(has_flag(event.type, Core::FileWatcherEvent::Type::ChildDeleted));
            EXPECT(MUST(file_watcher->remove_watch(directory.path().string())));

            event_loop.quit(0);
        }

        event_count++;
    };

    auto timer1 = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1 * TIMEOUT_PER_STEP_IN_MS), [&] {
        int rc = creat(test_path.characters(), 0777);
        EXPECT_NE(rc, -1);
    });
    timer1->start();

    auto timer2 = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(2 * TIMEOUT_PER_STEP_IN_MS), [&] {
        MUST(Core::System::unlink(test_path));
    });
    timer2->start();

    auto catchall_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(3 * TIMEOUT_PER_STEP_IN_MS), [&] {
        VERIFY_NOT_REACHED();
    });
    catchall_timer->start();

    event_loop.exec();
}

TEST_CASE(contents_changed)
{
    auto event_loop = Core::EventLoop();

    Test::TemporaryDirectory directory { "TestLibCoreFileWatcher"sv };
    auto test_path = directory.path().append("testfile"sv);

    auto write_file = [&](auto contents) {
        auto file = MUST(Core::File::open(test_path.string(), Core::File::OpenMode::Write));
        MUST(file->write_until_depleted(contents));
    };

    write_file("line1\n"sv);

    auto file_watcher = MUST(Core::FileWatcher::create());
    MUST(file_watcher->add_watch(test_path.string(), Core::FileWatcherEvent::Type::ContentModified));

    int event_count = 0;
    file_watcher->on_change = [&](Core::FileWatcherEvent const& event) {
        EXPECT_EQ(event.event_path, test_path.string());
        EXPECT(has_flag(event.type, Core::FileWatcherEvent::Type::ContentModified));

        if (++event_count == 2) {
            MUST(Core::System::unlink(test_path.string()));
            event_loop.quit(0);
        }
    };

    auto timer1 = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1 * TIMEOUT_PER_STEP_IN_MS), [&] { write_file("line2\n"sv); });
    timer1->start();

    auto timer2 = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(2 * TIMEOUT_PER_STEP_IN_MS), [&] { write_file("line3\n"sv); });
    timer2->start();

    auto catchall_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(3 * TIMEOUT_PER_STEP_IN_MS), [&] {
        VERIFY_NOT_REACHED();
    });
    catchall_timer->start();

    event_loop.exec();
}

TEST_CASE(symbolic_link)
{
    auto event_loop = Core::EventLoop();

    Test::TemporaryDirectory directory { "TestLibCoreFileWatcher"sv };
    auto test_file = directory.path().append("testfile"sv);
    auto test_link1 = directory.path().append("testlink1"sv);
    auto test_link2 = directory.path().append("testlink2"sv);

    (void)MUST(Core::File::open(test_link1.string(), Core::File::OpenMode::ReadWrite));
    (void)MUST(Core::File::open(test_link2.string(), Core::File::OpenMode::ReadWrite));
    MUST(Core::System::symlink(test_link1.string(), test_file.string()));

    auto file_watcher = MUST(Core::FileWatcher::create());
    MUST(file_watcher->add_watch(test_file.string(), Core::FileWatcherEvent::Type::Deleted | Core::FileWatcherEvent::Type::DoNotFollowLink));

    int event_count = 0;
    file_watcher->on_change = [&](Core::FileWatcherEvent const& event) {
        EXPECT_EQ(event.event_path, test_file.string());
        EXPECT(has_flag(event.type, Core::FileWatcherEvent::Type::Deleted));

        MUST(file_watcher->add_watch(test_file.string(), Core::FileWatcherEvent::Type::Deleted | Core::FileWatcherEvent::Type::DoNotFollowLink));

        if (++event_count == 2) {
            MUST(Core::System::unlink(test_file.string()));
            MUST(Core::System::unlink(test_link1.string()));
            MUST(Core::System::unlink(test_link2.string()));
            event_loop.quit(0);
        }
    };

    auto timer1 = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1 * TIMEOUT_PER_STEP_IN_MS), [&] {
        MUST(Core::System::unlink(test_file.string()));
        MUST(Core::System::symlink(test_link1.string(), test_file.string()));
    });
    timer1->start();

    auto timer2 = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(2 * TIMEOUT_PER_STEP_IN_MS), [&] {
        MUST(Core::System::unlink(test_file.string()));
        MUST(Core::System::symlink(test_link2.string(), test_file.string()));
    });
    timer2->start();

    auto catchall_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(3 * TIMEOUT_PER_STEP_IN_MS), [&] {
        VERIFY_NOT_REACHED();
    });
    catchall_timer->start();

    event_loop.exec();
}

TEST_CASE(events_that_arrive_together)
{
    auto event_loop = Core::EventLoop();
    auto file_watcher = MUST(Core::FileWatcher::create());

    Test::TemporaryDirectory directory { "TestLibCoreFileWatcher"sv };
    auto path_of = [&](StringView name) { return directory.path().append(name).string(); };
    auto create_file = [&](StringView name) { (void)MUST(Core::File::open(path_of(name), Core::File::OpenMode::Write)); };
    create_file("old-name"sv);
    MUST(file_watcher->add_watch(directory.path().string(), Core::FileWatcherEvent::Type::ChildCreated | Core::FileWatcherEvent::Type::ChildDeleted));

    Vector<ByteString> created;
    Vector<ByteString> deleted;
    file_watcher->on_change = [&](Core::FileWatcherEvent const& event) {
        if (has_flag(event.type, Core::FileWatcherEvent::Type::ChildCreated))
            created.append(event.event_path);
        if (has_flag(event.type, Core::FileWatcherEvent::Type::ChildDeleted))
            deleted.append(event.event_path);
        if (created.size() == 3 && deleted.size() == 1)
            event_loop.quit(0);
    };

    create_file("first"sv);
    create_file("second"sv);
    MUST(Core::System::rename(path_of("old-name"sv), path_of("new-name"sv)));

    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { event_loop.quit(1); });
    timeout->start();
    EXPECT_EQ(event_loop.exec(), 0);
    EXPECT_EQ(created, (Vector { path_of("first"sv), path_of("second"sv), path_of("new-name"sv) }));
    EXPECT_EQ(deleted, Vector { path_of("old-name"sv) });
}

TEST_CASE(removing_some_watches_keeps_the_others)
{
    auto event_loop = Core::EventLoop();
    auto file_watcher = MUST(Core::FileWatcher::create());
    Test::TemporaryDirectory directory { "TestLibCoreFileWatcher"sv };

    Vector<ByteString> kept_paths;
    Vector<ByteString> removed_paths;
    for (size_t i = 0; i < 32; ++i) {
        auto path = directory.path().append(ByteString::number(i)).string();
        (void)MUST(Core::File::open(path, Core::File::OpenMode::Write));
        MUST(file_watcher->add_watch(path, Core::FileWatcherEvent::Type::ContentModified));
        (i % 2 == 0 ? kept_paths : removed_paths).append(path);
    }
    for (auto const& path : removed_paths)
        EXPECT(MUST(file_watcher->remove_watch(path)));

    HashTable<ByteString> modified_paths;
    file_watcher->on_change = [&](Core::FileWatcherEvent const& event) {
        modified_paths.set(event.event_path);
        if (modified_paths.contains(kept_paths.last()))
            event_loop.quit(0);
    };

    for (auto const& paths : { removed_paths, kept_paths }) {
        for (auto const& path : paths)
            MUST(MUST(Core::File::open(path, Core::File::OpenMode::Write))->write_until_depleted("changed"sv));
    }

    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { event_loop.quit(1); });
    timeout->start();
    EXPECT_EQ(event_loop.exec(), 0);
    EXPECT_EQ(modified_paths.size(), kept_paths.size());
    for (auto const& path : kept_paths)
        EXPECT(modified_paths.contains(path));
}
