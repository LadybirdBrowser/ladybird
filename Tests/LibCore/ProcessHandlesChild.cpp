/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/StringBuilder.h>
#include <LibCore/File.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>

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
        } else {
            add_word("unknown-command"sv);
        }
    }

    TRY(report->write_until_depleted(words.string_view().bytes()));
    return 0;
}
