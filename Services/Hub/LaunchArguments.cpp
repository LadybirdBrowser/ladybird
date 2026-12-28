/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/LaunchArguments.h>
#include <LibCore/ArgsParser.h>
#include <LibWebView/BrowserArguments.h>

namespace Hub {

void UIArguments::add_options(Core::ArgsParser& parser)
{
    parser.add_option(encoded_info, "What the UI tells the Hub to start with", "ui-info", 0, "hex");
    parser.add_option(mach_server_name, "Mach server to get the connection to the UI from", "ui-mach-server", 0, "name");
    parser.add_option(pid, "Process of the UI, which the Hub ends with", "ui-pid", 0, "pid");
}

Optional<pid_t> UIArguments::process_id() const
{
    auto value = pid.to_number<pid_t>();
    if (!value.has_value() || *value <= 0)
        return {};
    return value;
}

LaunchArguments LaunchArguments::inspect(ReadonlySpan<StringView> arguments)
{
    // Both the launcher and the Hub's exit watcher need these options before the browser starts.
    // Use the browser's option declarations without running handlers or rearranging the arguments.
    WebView::BrowserArguments browser;
    UIArguments ui;
    Core::ArgsParser parser;
    browser.add_options(parser);
    ui.add_options(parser);

    LaunchArguments result { .options_end = arguments.size() };
    for (size_t i = 0; i < arguments.size(); ++i) {
        auto argument = arguments[i];
        if (argument == "--"sv) {
            result.options_end = i;
            break;
        }
        if (argument == "--headless"sv || argument.starts_with("--headless="sv))
            result.headless = true;
        if (argument.is_one_of("--help"sv, "--version"sv))
            result.prints_information = true;
        if (argument.starts_with("--ui-pid="sv))
            ui.pid = argument.substring_view("--ui-pid="sv.length());
        if (parser.option_consumes_next_argument(argument) && i + 1 < arguments.size()) {
            ++i;
            if (argument == "--ui-pid"sv)
                ui.pid = arguments[i];
        }
    }
    result.ui_process_id = ui.process_id();
    return result;
}

}
