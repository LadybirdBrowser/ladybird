/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/Commands.h>
#include <LibWeb/WebDriver/JSON.h>
#include <LibWeb/WebDriver/UserPrompt.h>

namespace Web::WebDriver {

// NB: A command, as CommandInput in Bindings/Rust/src/webdriver/commands.rs lays it out.
struct CommandInput {
    ReadonlyBytes name;
    ReadonlySpan<JSONNode> parameters;
    ReadonlyBytes reference;
    ReadonlyBytes property_name;
    u64 const* implicit_wait_timeout;
    u64 const* script_timeout;
    bool strict_file_interactability;
};

extern "C" {

// Defined in Bindings/Rust/src/webdriver/commands.rs and execute_script.rs.
void web_webdriver_run_command(GC::Ref<GC::ForeignCell> page, HTML::BrowsingContext&, CommandInput const&, GC::Cell& select_files, GC::Cell& on_complete);
void web_webdriver_page_did_open_dialog(GC::Ref<GC::ForeignCell> page);

void web_webdriver_handle_any_user_prompts(HTML::BrowsingContext&, GC::Function<void(Response)>& on_complete, GC::Cell& cell, void (*steps)(GC::Cell*));
void web_webdriver_select_files(SelectFiles&, DOM::Node& input, ReadonlyBytes paths);

void web_webdriver_handle_any_user_prompts(HTML::BrowsingContext& browsing_context, GC::Function<void(Response)>& on_complete, GC::Cell& cell, void (*steps)(GC::Cell*))
{
    handle_any_user_prompts(browsing_context.page(), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { on_complete }, GC::Ref { cell }, steps), [](auto& on_complete, auto& cell, auto steps, Optional<Error> error) {
        if (error.has_value())
            on_complete->function()(error.release_value());
        else
            steps(cell.ptr());
    }));
}

void web_webdriver_select_files(SelectFiles& select_files, DOM::Node& input, ReadonlyBytes paths)
{
    select_files.function()(as<HTML::HTMLInputElement>(input), StringView { paths });
}
}

void run_command(HTML::BrowsingContext& browsing_context, Command const& command, GC::Ref<SelectFiles> select_files, GC::Ref<GC::Function<void(Response)>> on_complete)
{
    lend_json_nodes(command.parameters, [&](ReadonlySpan<JSONNode> parameters) {
        CommandInput input {
            .name = command.name.bytes(),
            .parameters = parameters,
            .reference = command.reference.bytes(),
            .property_name = command.property_name.bytes(),
            .implicit_wait_timeout = command.timeouts.implicit_wait_timeout.has_value() ? &*command.timeouts.implicit_wait_timeout : nullptr,
            .script_timeout = command.timeouts.script_timeout.has_value() ? &*command.timeouts.script_timeout : nullptr,
            .strict_file_interactability = command.strict_file_interactability,
        };
        web_webdriver_run_command(browsing_context.page().state(), browsing_context, input, select_files, on_complete);
    });
}

void page_did_open_dialog(Page& page)
{
    web_webdriver_page_did_open_dialog(page.state());
}

}
