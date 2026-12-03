/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/StringBuilder.h>
#include <LibCore/File.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#else
#    include <sys/stat.h>
#    include <unistd.h>
#endif

static ErrorOr<StringView> describe_handle(StringView name)
{
    auto handle = TRY(Core::take_inherited_handle(name));
#if defined(AK_OS_WINDOWS)
    return handle.is_overlapped() ? "overlapped"sv : "synchronous"sv;
#else
    return "handle"sv;
#endif
}

static ErrorOr<void> write_to_handle(StringView name, StringView text)
{
    auto file = TRY(Core::File::adopt_handle(TRY(Core::take_inherited_handle(name)), Core::File::OpenMode::Write));
    TRY(file->write_until_depleted(text.bytes()));
    return {};
}

static ErrorOr<void> send_on_socket(StringView name, StringView text)
{
    auto socket = TRY(Core::take_inherited_socket(name));
    auto bytes = text.bytes();
    while (!bytes.is_empty())
        bytes = bytes.slice(TRY(Core::System::send(socket.native(), bytes, 0)));
    return {};
}

static ErrorOr<void> echo_input()
{
    auto input = TRY(Core::File::standard_input());
    auto output = TRY(Core::File::standard_output());
    Array<u8, 4 * KiB> buffer;
    while (true) {
        auto bytes = TRY(input->read_some(buffer));
        if (bytes.is_empty())
            return {};
        TRY(output->write_until_depleted(bytes));
    }
}

static ErrorOr<void> write_to_standard_stream(int fd, StringView text)
{
    auto stream = TRY(Core::File::adopt_fd(fd, Core::File::OpenMode::Write, Core::File::ShouldCloseFileDescriptor::No));
    TRY(stream->write_until_depleted(text.bytes()));
    return {};
}

#if defined(AK_OS_WINDOWS)
static StringView describe_standard_stream(DWORD which)
{
    auto* handle = GetStdHandle(which);
    if (!handle || handle == INVALID_HANDLE_VALUE)
        return "none"sv;
    DWORD console_mode = 0;
    if (GetConsoleMode(handle, &console_mode))
        return "terminal"sv;
    switch (GetFileType(handle)) {
    case FILE_TYPE_CHAR:
        return "character-device"sv;
    case FILE_TYPE_PIPE:
        return "pipe"sv;
    case FILE_TYPE_DISK:
        return "file"sv;
    default:
        return "unknown"sv;
    }
}
#else
static StringView describe_standard_stream(int fd)
{
    auto status = Core::System::fstat(fd);
    if (status.is_error())
        return "none"sv;
    if (isatty(fd))
        return "terminal"sv;
    if (S_ISCHR(status.value().st_mode))
        return "character-device"sv;
    if (S_ISFIFO(status.value().st_mode) || S_ISSOCK(status.value().st_mode))
        return "pipe"sv;
    if (S_ISREG(status.value().st_mode))
        return "file"sv;
    return "unknown"sv;
}
#endif

static ErrorOr<StringView> spawn_grandchild_that_takes(StringView executable, StringView name)
{
    Vector<ByteString> arguments { "exit-with-whether-it-takes"sv, name };
    auto grandchild = TRY(Core::Process::spawn({ .executable = executable, .arguments = arguments }));
    return TRY(grandchild.wait_for_termination()) == 0 ? "hidden"sv : "visible"sv;
}

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    auto executable = TRY(Core::System::current_executable_path());
    auto commands = arguments.strings.slice(1);

    if (commands.size() == 2 && commands[0] == "exit-with-whether-it-takes"sv)
        return Core::take_inherited_handle(commands[1]).is_error() ? 0 : 1;

    auto report = TRY(Core::File::adopt_handle(TRY(Core::take_inherited_handle("report"sv)), Core::File::OpenMode::Write));
    StringBuilder words;
    auto add_word = [&](StringView word) {
        if (!words.is_empty())
            words.append(' ');
        words.append(word);
    };
    auto add_outcome = [&](ErrorOr<void> const& result) {
        add_word(result.is_error() ? "error"sv : "ok"sv);
    };

    for (size_t index = 0; index < commands.size(); ++index) {
        auto command = commands[index];
        auto next_argument = [&] { return index + 1 < commands.size() ? commands[++index] : StringView {}; };
        if (command == "take-handle"sv) {
            add_word(Core::take_inherited_handle(next_argument()).is_error() ? "error"sv : "taken"sv);
        } else if (command == "take-socket"sv) {
            add_word(Core::take_inherited_socket(next_argument()).is_error() ? "error"sv : "taken"sv);
        } else if (command == "describe-handle"sv) {
            auto description = describe_handle(next_argument());
            add_word(description.is_error() ? "error"sv : description.value());
        } else if (command == "write-to-handle"sv) {
            auto name = next_argument();
            add_outcome(write_to_handle(name, next_argument()));
        } else if (command == "send-on-socket"sv) {
            auto name = next_argument();
            add_outcome(send_on_socket(name, next_argument()));
        } else if (command == "spawn-grandchild-that-takes"sv) {
            auto visibility = spawn_grandchild_that_takes(executable, next_argument());
            add_word(visibility.is_error() ? "error"sv : visibility.value());
        } else if (command == "echo-input"sv) {
            add_outcome(echo_input());
        } else if (command == "write-output"sv) {
            add_outcome(write_to_standard_stream(STDOUT_FILENO, next_argument()));
        } else if (command == "write-error"sv) {
            add_outcome(write_to_standard_stream(STDERR_FILENO, next_argument()));
        } else if (command == "describe-standard-streams"sv) {
#if defined(AK_OS_WINDOWS)
            add_word(describe_standard_stream(STD_INPUT_HANDLE));
            add_word(describe_standard_stream(STD_OUTPUT_HANDLE));
            add_word(describe_standard_stream(STD_ERROR_HANDLE));
#else
            add_word(describe_standard_stream(STDIN_FILENO));
            add_word(describe_standard_stream(STDOUT_FILENO));
            add_word(describe_standard_stream(STDERR_FILENO));
#endif
        } else {
            add_word("unknown-command"sv);
        }
    }

    TRY(report->write_until_depleted(words.string_view().bytes()));
    return 0;
}
