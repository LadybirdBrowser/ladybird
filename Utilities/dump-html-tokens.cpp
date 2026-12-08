/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/Utf16String.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/ElapsedTimer.h>
#include <LibCore/File.h>
#include <LibMain/Main.h>
#include <LibWeb/HTML/Parser/TokenDump.h>

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    StringView file_path;
    StringView initial_state_name;
    bool silent = false;
    int iterations = 1;

    Core::ArgsParser args_parser;
    args_parser.set_general_help(
        "Tokenize HTML and dump tokens in a canonical format. "
        "Use --silent and --iterations for perf work on the tokenizer itself.");
    args_parser.add_positional_argument(file_path, "Path to HTML file (or - for stdin)", "file", Core::ArgsParser::Required::No);
    args_parser.add_option(initial_state_name, "Initial tokenizer state", "initial-state", 's', "state");
    args_parser.add_option(silent, "Don't print tokens (for benchmarking)", "silent", 'q');
    args_parser.add_option(iterations, "Run the tokenizer N times and report timing", "iterations", 'n', "count");
    args_parser.parse(arguments);

    if (iterations < 1) {
        warnln("--iterations must be at least 1");
        return 1;
    }

    ByteBuffer input_data;
    if (file_path.is_empty() || file_path == "-"sv) {
        auto stdin_file = TRY(Core::File::standard_input());
        input_data = TRY(stdin_file->read_until_eof());
    } else {
        auto file = TRY(Core::File::open(file_path, Core::File::OpenMode::Read));
        input_data = TRY(file->read_until_eof());
    }

    StringView input { input_data };

    auto timer = Core::ElapsedTimer::start_new();
    u64 total_tokens = 0;

    Function<void(StringView)> write_output = [](StringView output) { out("{}", output); };
    for (int i = 0; i < iterations; i++) {
        auto token_count = Web::HTML::dump_html_tokens(Utf16String::from_utf8_with_replacement_character(input), initial_state_name, !silent && i == 0 ? &write_output : nullptr);
        if (!token_count.has_value()) {
            warnln("Unknown tokenizer state: '{}'", initial_state_name);
            return 1;
        }
        total_tokens += *token_count;
    }

    if (iterations > 1 || silent) {
        auto elapsed_ms = timer.elapsed_milliseconds();
        warnln("input={}B iterations={} tokens/iter={} total={}ms ({:.3f}ms/iter)",
            input_data.size(),
            iterations,
            total_tokens / iterations,
            elapsed_ms,
            static_cast<double>(elapsed_ms) / iterations);
    }

    return 0;
}
