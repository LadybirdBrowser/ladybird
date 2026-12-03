/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/LexicalPath.h>
#include <AK/StringBuilder.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibTest/TestCase.h>
#include <fcntl.h>

// The child is a program of its own, built next to this one, because what a spawn hands over is only seen from the
// other side: the arguments as the child's C runtime takes the command line apart, and the environment as the system
// gives it to the child.
static ByteString child_path()
{
    auto directory = LexicalPath::dirname(MUST(Core::System::current_executable_path()));
    return LexicalPath::join(directory, "TestLibCoreProcessChild.exe"sv).string();
}

static ByteString run_child_and_read_output(Vector<ByteString> const& arguments, Optional<Vector<ByteString>> environment = {})
{
    auto pipe = MUST(Core::System::pipe2(O_CLOEXEC));
    Core::ProcessSpawnOptions options {
        .executable = child_path(),
        .arguments = arguments,
        .environment = move(environment),
        .file_actions = { Core::FileAction::DupFd { .write_fd = to_fd(pipe[1].native()), .fd = STDOUT_FILENO } },
    };
    auto process = MUST(Core::Process::spawn(options));
    pipe[1].close();

    auto output_file = MUST(Core::File::adopt_handle(move(pipe[0]), Core::File::OpenMode::Read));
    auto output = MUST(output_file->read_until_eof());
    EXPECT_EQ(MUST(process.wait_for_termination()), 0);
    return ByteString { output.bytes() };
}

TEST_CASE(spawned_process_gets_its_arguments_as_they_are)
{
    Vector<ByteString> arguments {
        "plain"sv,
        "with a space"sv,
        ""sv,
        "a \"quoted\" word"sv,
        "C:\\directory\\"sv,
        "C:\\a directory\\"sv,
        "backslashes\\\\before\\\"a quote"sv,
        "\\\\"sv,
        "tab\there"sv,
        "na\xc3\xafve"sv,
    };

    StringBuilder expected;
    for (auto const& argument : arguments) {
        expected.append(argument);
        expected.append('\n');
    }
    EXPECT_EQ(run_child_and_read_output(arguments), expected.string_view());
}

TEST_CASE(spawned_process_gets_the_given_environment)
{
    MUST(Core::Environment::set("TEST_LIBCORE_PROCESS_SECRET"sv, "secret"sv, Core::Environment::Overwrite::Yes));
    Vector<ByteString> print_environment { "--environment"sv };

    // The child gets the variables sorted by name without regard to case, which is how the system looks them up.
    auto output = run_child_and_read_output(print_environment, Vector<ByteString> { "ONLY=1"sv, "zebra=3"sv, "also=2"sv, "na\xc3\xafve=na\xc3\xafve"sv });
    EXPECT_EQ(output, "also=2\nna\xc3\xafve=na\xc3\xafve\nONLY=1\nzebra=3\n"sv);

    EXPECT_EQ(run_child_and_read_output(print_environment, Vector<ByteString> {}), ""sv);

    // Without an environment of its own, the child inherits the one of this process.
    EXPECT(run_child_and_read_output(print_environment).contains("TEST_LIBCORE_PROCESS_SECRET=secret"sv));
}

TEST_CASE(spawned_process_exits_with_its_exit_code)
{
    Vector<ByteString> arguments { "--exit-with"sv, "7"sv };
    auto process = MUST(Core::Process::spawn({ .executable = child_path(), .arguments = arguments }));
    EXPECT_EQ(MUST(process.wait_for_termination()), 7);
}

TEST_CASE(process_ended_through_its_process_exits_with_code_1)
{
    Vector<ByteString> arguments { "--sleep"sv };
    auto process = MUST(Core::Process::spawn({ .executable = child_path(), .die_with_parent = true, .arguments = arguments }));
    MUST(process.terminate(Core::Process::TerminationMode::Forceful));
    EXPECT_EQ(MUST(process.wait_for_termination()), 1);
}

TEST_CASE(ending_a_process_that_has_exited_succeeds)
{
    auto process = MUST(Core::Process::spawn({ .executable = child_path() }));
    EXPECT_EQ(MUST(process.wait_for_termination()), 0);
    EXPECT(!process.terminate(Core::Process::TerminationMode::Forceful).is_error());
}

TEST_CASE(moved_process_keeps_its_handle)
{
    Vector<ByteString> arguments { "--exit-with"sv, "4"sv };
    auto spawned = MUST(Core::Process::spawn({ .executable = child_path(), .arguments = arguments }));
    auto pid = spawned.pid();
    auto process = move(spawned);
    EXPECT(!spawned.handle().is_valid());
    EXPECT(process.handle().is_valid());
    EXPECT_EQ(process.pid(), pid);
    EXPECT_EQ(MUST(process.wait_for_termination()), 4);
}

struct ReportedExit {
    pid_t pid { 0 };
    Optional<int> exit_code;
};

static Optional<ReportedExit> wait_for_reported_exit(Core::EventLoop& event_loop, Core::Process const& process)
{
    Optional<ReportedExit> reported_exit;
    MUST(Core::EventLoop::register_process(process, [&](pid_t pid, Optional<int> exit_code) {
        reported_exit = ReportedExit { pid, exit_code };
        event_loop.quit(0);
    }));
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [&] { event_loop.quit(1); });
    timeout->start();
    EXPECT_EQ(event_loop.exec(), 0);
    return reported_exit;
}

TEST_CASE(registered_process_reports_its_exit_code)
{
    Core::EventLoop event_loop;

    Vector<ByteString> arguments { "--exit-with"sv, "3"sv };
    auto process = MUST(Core::Process::spawn({ .executable = child_path(), .arguments = arguments }));

    auto reported_exit = wait_for_reported_exit(event_loop, process);
    EXPECT(reported_exit.has_value());
    if (reported_exit.has_value()) {
        EXPECT_EQ(reported_exit->pid, process.pid());
        EXPECT_EQ(reported_exit->exit_code, 3);
    }
    EXPECT_EQ(MUST(process.wait_for_termination()), 3);
}

TEST_CASE(registered_process_that_has_already_exited_reports_its_exit_code)
{
    Core::EventLoop event_loop;

    Vector<ByteString> arguments { "--exit-with"sv, "5"sv };
    auto process = MUST(Core::Process::spawn({ .executable = child_path(), .arguments = arguments }));
    EXPECT_EQ(MUST(process.wait_for_termination()), 5);

    auto reported_exit = wait_for_reported_exit(event_loop, process);
    EXPECT(reported_exit.has_value());
    if (reported_exit.has_value()) {
        EXPECT_EQ(reported_exit->pid, process.pid());
        EXPECT_EQ(reported_exit->exit_code, 5);
    }
}

TEST_CASE(registered_process_that_is_ended_reports_exit_code_1)
{
    Core::EventLoop event_loop;

    Vector<ByteString> arguments { "--sleep"sv };
    auto process = MUST(Core::Process::spawn({ .executable = child_path(), .die_with_parent = true, .arguments = arguments }));

    Optional<int> reported_exit_code;
    MUST(Core::EventLoop::register_process(process, [&](pid_t, Optional<int> exit_code) {
        reported_exit_code = exit_code;
        event_loop.quit(0);
    }));
    MUST(process.terminate(Core::Process::TerminationMode::Forceful));
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [&] { event_loop.quit(1); });
    timeout->start();

    EXPECT_EQ(event_loop.exec(), 0);
    EXPECT_EQ(reported_exit_code, 1);
}

TEST_CASE(registered_process_reports_its_exit_after_its_process_is_destroyed)
{
    Core::EventLoop event_loop;

    Vector<ByteString> arguments { "--exit-with"sv, "6"sv };
    Optional<Core::Process> process = MUST(Core::Process::spawn({ .executable = child_path(), .arguments = arguments }));
    auto pid = process->pid();

    Optional<ReportedExit> reported_exit;
    MUST(Core::EventLoop::register_process(*process, [&](pid_t exited_pid, Optional<int> exit_code) {
        reported_exit = ReportedExit { exited_pid, exit_code };
        event_loop.quit(0);
    }));
    process.clear();
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [&] { event_loop.quit(1); });
    timeout->start();

    EXPECT_EQ(event_loop.exec(), 0);
    EXPECT(reported_exit.has_value());
    if (reported_exit.has_value()) {
        EXPECT_EQ(reported_exit->pid, pid);
        EXPECT_EQ(reported_exit->exit_code, 6);
    }
}

TEST_CASE(unregistered_process_does_not_report_its_exit)
{
    Core::EventLoop event_loop;

    auto process = MUST(Core::Process::spawn({ .executable = child_path() }));

    bool exited = false;
    MUST(Core::EventLoop::register_process(process, [&](pid_t, Optional<int>) { exited = true; }));
    Core::EventLoop::unregister_process(process.pid());
    EXPECT_EQ(MUST(process.wait_for_termination()), 0);

    // Long enough for an exit that was still queued to have been delivered.
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(200), [&] { event_loop.quit(0); });
    timer->start();
    EXPECT_EQ(event_loop.exec(), 0);
    EXPECT(!exited);
}
