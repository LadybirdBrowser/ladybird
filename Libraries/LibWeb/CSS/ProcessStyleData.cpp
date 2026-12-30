/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibWeb/CSS/ProcessStyleData.h>
#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/ValueParserRustFFI.h>

extern "C" void rust_register_preparsed_user_agent_stylesheets();

namespace Web::CSS {

namespace {

// Registers the compile-time parsed UA style sheets and their static atom table before main() so
// ProcessAtoms pre-interns them at their fixed IDs before any document or style engine is created.
struct RegisterPreparsedUserAgentStyleSheets {
    RegisterPreparsedUserAgentStyleSheets()
    {
        rust_register_preparsed_user_agent_stylesheets();
    }
};
RegisterPreparsedUserAgentStyleSheets s_register_preparsed_user_agent_stylesheets;

}

using Parser::ValueParserFFI::UserAgentIndexThread;

static bool s_user_agent_rules_were_prepared_before_any_document = false;

void prepare_user_agent_rules(DOM::Document& document)
{
    // NB: A document outside an event loop has no task to do this in, and is only there to be looked at by a test.
    static bool prepared = false;
    if (prepared || !Core::EventLoop::is_running())
        return;
    prepared = true;
    if (!s_user_agent_rules_were_prepared_before_any_document) {
        Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(document.heap(), GC::captures(GC::Ref { document }), [](auto& document) {
            MediaEnvironmentSnapshot environment { document };
            Parser::ValueParserFFI::rust_user_agent_style_sheet_prepare(environment.ffi_environment(nullptr), UserAgentIndexThread::OfItsOwn);
        }));
    }

    // What only the process keeps goes some time after its last use, however idle the process is by then.
    static auto& prune_timer = *new RefPtr<Core::Timer>;
    prune_timer = Core::Timer::create_repeating(AK::Duration::from_seconds(60), [] { Parser::ValueParserFFI::rust_style_prune_kept_data(); });
    prune_timer->start();
}

void prepare_user_agent_rules_before_any_document()
{
    VERIFY(!s_user_agent_rules_were_prepared_before_any_document);
    s_user_agent_rules_were_prepared_before_any_document = true;
    auto environment = MediaEnvironmentSnapshot::of_a_page_with_scripting();
    Parser::ValueParserFFI::rust_user_agent_style_sheet_prepare(environment.ffi_environment(nullptr), UserAgentIndexThread::Calling);
}

void release_kept_style_data()
{
    Parser::ValueParserFFI::rust_style_release_kept_data();
}

void release_shaped_texts()
{
    Parser::ValueParserFFI::rust_style_release_shaped_texts();
}

}
