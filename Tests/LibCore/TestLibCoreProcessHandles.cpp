/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/LexicalPath.h>
#include <LibCore/Environment.h>
#include <LibCore/File.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/Process.h>
#include <LibCore/SocketAddress.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <fcntl.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#else
#    include <unistd.h>
#endif

static ByteString child_path()
{
    auto directory = LexicalPath::dirname(MUST(Core::System::current_executable_path()));
#if defined(AK_OS_WINDOWS)
    return LexicalPath::join(directory, "TestLibCoreProcessHandlesChild.exe"sv).string();
#else
    return LexicalPath::join(directory, "TestLibCoreProcessHandlesChild"sv).string();
#endif
}

struct ChildRun {
    Vector<ByteString> commands;
    Optional<Vector<ByteString>> environment {};
    Core::StandardStream standard_input {};
    Core::StandardStream standard_output {};
    Core::StandardStream standard_error {};
    Vector<Core::InheritedHandle> inherited_handles {};
};

static ByteString run_child(ChildRun run)
{
    auto report = MUST(Core::System::pipe2(O_CLOEXEC));
    run.inherited_handles.append({ "report"sv, report[1] });
    auto process = MUST(Core::Process::spawn({
        .executable = child_path(),
        .arguments = run.commands,
        .environment = move(run.environment),
        .standard_input = run.standard_input,
        .standard_output = run.standard_output,
        .standard_error = run.standard_error,
        .inherited_handles = move(run.inherited_handles),
    }));
    report[1].close();

    auto report_file = MUST(Core::File::adopt_handle(move(report[0]), Core::File::OpenMode::Read));
    auto words = MUST(report_file->read_until_eof());
    EXPECT_EQ(MUST(process.wait_for_termination()), 0);
    return ByteString { words.bytes() };
}

TEST_CASE(child_writes_to_a_handle_it_takes_by_name)
{
    auto data = MUST(Core::System::pipe2(O_CLOEXEC));
    auto report = run_child({
        .commands = { "write-to-handle"sv, "data"sv, "hello"sv },
        .inherited_handles = { { "data"sv, data[1] } },
    });
    EXPECT_EQ(report, "ok"sv);

    data[1].close();
    auto data_file = MUST(Core::File::adopt_handle(move(data[0]), Core::File::OpenMode::Read));
    auto data_read = MUST(data_file->read_until_eof());
    EXPECT_EQ(StringView { data_read.bytes() }, "hello"sv);
}

TEST_CASE(child_sends_on_a_socket_it_takes_by_name)
{
    auto sockets = MUST(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0));
    auto report = run_child({
        .commands = { "send-on-socket"sv, "peer"sv, "hello"sv },
        .inherited_handles = { { "peer"sv, sockets[1] } },
    });
    EXPECT_EQ(report, "ok"sv);

    sockets[1].close();
    Array<u8, 16> buffer;
    size_t received = 0;
    while (received < 5) {
        auto bytes = MUST(Core::System::recv(sockets[0].native(), buffer.span().slice(received), 0));
        if (bytes == 0)
            break;
        received += bytes;
    }
    EXPECT_EQ(StringView { buffer.span().trim(received) }, "hello"sv);
}

#if defined(AK_OS_WINDOWS)
TEST_CASE(child_gets_the_overlapped_flag_of_each_handle)
{
    auto duplex = MUST(Core::System::duplex_pipe());
    auto pipe = MUST(Core::System::pipe2(O_CLOEXEC));
    EXPECT(duplex[1].is_overlapped());
    EXPECT(!pipe[1].is_overlapped());

    auto report = run_child({
        .commands = { "describe-handle"sv, "duplex"sv, "describe-handle"sv, "pipe"sv },
        .inherited_handles = { { "duplex"sv, duplex[1] }, { "pipe"sv, pipe[1] } },
    });
    EXPECT_EQ(report, "overlapped synchronous"sv);
}
#endif

TEST_CASE(taking_a_name_that_was_not_given_fails)
{
    EXPECT_EQ(run_child({ .commands = { "take-handle"sv, "missing"sv, "take-socket"sv, "missing"sv } }), "error error"sv);
}

TEST_CASE(taking_a_handle_of_the_other_kind_fails)
{
    auto pipe = MUST(Core::System::pipe2(O_CLOEXEC));
    auto sockets = MUST(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0));
    auto report = run_child({
        .commands = { "take-socket"sv, "pipe"sv, "take-handle"sv, "socket"sv, "take-handle"sv, "pipe"sv, "take-socket"sv, "socket"sv },
        .inherited_handles = { { "pipe"sv, pipe[1] }, { "socket"sv, sockets[1] } },
    });
    EXPECT_EQ(report, "error error taken taken"sv);
}

TEST_CASE(a_handle_is_taken_once)
{
    auto pipe = MUST(Core::System::pipe2(O_CLOEXEC));
    auto report = run_child({
        .commands = { "take-handle"sv, "pipe"sv, "take-handle"sv, "pipe"sv },
        .inherited_handles = { { "pipe"sv, pipe[1] } },
    });
    EXPECT_EQ(report, "taken error"sv);
}

TEST_CASE(grandchild_does_not_see_the_handles_of_its_parent)
{
    auto pipe = MUST(Core::System::pipe2(O_CLOEXEC));
    auto report = run_child({
        .commands = { "take-handle"sv, "pipe"sv, "spawn-grandchild-that-takes"sv, "report"sv },
        .inherited_handles = { { "pipe"sv, pipe[1] } },
    });
    EXPECT_EQ(report, "taken hidden"sv);
}

TEST_CASE(table_in_a_given_environment_does_not_reach_the_child)
{
    Vector<ByteString> environment { ByteString::formatted("{}=stale:handle:4", Core::inherited_handles_environment_variable) };
    if (auto system_root = Core::Environment::get("SystemRoot"sv); system_root.has_value())
        environment.append(ByteString::formatted("SystemRoot={}", *system_root));
    auto report = run_child({
        .commands = { "take-handle"sv, "stale"sv },
        .environment = move(environment),
    });
    EXPECT_EQ(report, "error"sv);
}

TEST_CASE(handles_with_bad_names_are_refused)
{
    auto pipe = MUST(Core::System::pipe2(O_CLOEXEC));
    for (auto name : { ""sv, "a:b"sv, "a;b"sv, "a=b"sv }) {
        Vector<Core::InheritedHandle> inherited_handles { { name, pipe[1] } };
        EXPECT(Core::Process::spawn({ .executable = child_path(), .inherited_handles = inherited_handles }).is_error());
    }

    Vector<Core::InheritedHandle> inherited_handles { { "same"sv, pipe[0] }, { "same"sv, pipe[1] } };
    EXPECT(Core::Process::spawn({ .executable = child_path(), .inherited_handles = inherited_handles }).is_error());
}

static ByteString read_until_end(Core::Handle read_end)
{
    auto file = MUST(Core::File::adopt_handle(move(read_end), Core::File::OpenMode::Read));
    auto contents = MUST(file->read_until_eof());
    return ByteString { contents.bytes() };
}

TEST_CASE(child_reads_its_standard_input_from_a_handle)
{
    auto input = MUST(Core::System::pipe2(O_CLOEXEC, Core::System::PipeReadEnd::ReadExternally));
    auto output = MUST(Core::System::pipe2(O_CLOEXEC));
    {
        auto input_writer = MUST(Core::File::adopt_handle(move(input[1]), Core::File::OpenMode::Write));
        MUST(input_writer->write_until_depleted("from the parent"sv.bytes()));
    }

    auto report = run_child({
        .commands = { "echo-input"sv },
        .standard_input = Core::StandardStream::handle(input[0]),
        .standard_output = Core::StandardStream::handle(output[1]),
    });
    EXPECT_EQ(report, "ok"sv);

    output[1].close();
    EXPECT_EQ(read_until_end(move(output[0])), "from the parent"sv);
}

TEST_CASE(child_writes_its_standard_output_and_error_to_handles)
{
    auto output = MUST(Core::System::pipe2(O_CLOEXEC));
    auto error = MUST(Core::System::pipe2(O_CLOEXEC));
    auto report = run_child({
        .commands = { "write-output"sv, "to output"sv, "write-error"sv, "to error"sv },
        .standard_output = Core::StandardStream::handle(output[1]),
        .standard_error = Core::StandardStream::handle(error[1]),
    });
    EXPECT_EQ(report, "ok ok"sv);

    output[1].close();
    error[1].close();
    EXPECT_EQ(read_until_end(move(output[0])), "to output"sv);
    EXPECT_EQ(read_until_end(move(error[0])), "to error"sv);
}

TEST_CASE(child_gets_the_null_device_as_its_standard_streams)
{
    auto report = run_child({
        .commands = { "describe-standard-streams"sv, "echo-input"sv, "write-output"sv, "lost"sv, "write-error"sv, "lost"sv },
        .standard_input = Core::StandardStream::null_device(),
        .standard_output = Core::StandardStream::null_device(),
        .standard_error = Core::StandardStream::null_device(),
    });
    EXPECT_EQ(report, "character-device character-device character-device ok ok ok"sv);
}

TEST_CASE(child_inherits_the_standard_streams_of_this_process)
{
    auto output = MUST(Core::System::pipe2(O_CLOEXEC));
#if defined(AK_OS_WINDOWS)
    auto* own_output = GetStdHandle(STD_OUTPUT_HANDLE);
    VERIFY(SetStdHandle(STD_OUTPUT_HANDLE, output[1].native()));
    auto report = run_child({ .commands = { "write-output"sv, "inherited"sv } });
    VERIFY(SetStdHandle(STD_OUTPUT_HANDLE, own_output));
#else
    auto own_output = dup(STDOUT_FILENO);
    VERIFY(own_output >= 0);
    VERIFY(dup2(output[1].fd(), STDOUT_FILENO) == STDOUT_FILENO);
    auto report = run_child({ .commands = { "write-output"sv, "inherited"sv } });
    VERIFY(dup2(own_output, STDOUT_FILENO) == STDOUT_FILENO);
    close(own_output);
#endif
    EXPECT_EQ(report, "ok"sv);

    output[1].close();
    EXPECT_EQ(read_until_end(move(output[0])), "inherited"sv);
}
