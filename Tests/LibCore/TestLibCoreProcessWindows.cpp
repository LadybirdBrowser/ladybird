/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/LexicalPath.h>
#include <AK/StringBuilder.h>
#include <LibCore/Environment.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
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
        .file_actions = { Core::FileAction::DupFd { .write_fd = pipe[1], .fd = STDOUT_FILENO } },
    };
    auto process = MUST(Core::Process::spawn(options));
    MUST(Core::System::close(pipe[1]));

    auto output_file = MUST(Core::File::adopt_fd(pipe[0], Core::File::OpenMode::Read));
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
