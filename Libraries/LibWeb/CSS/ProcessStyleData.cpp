/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibWeb/CSS/ProcessStyleData.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/StyleEngineRustFFI.h>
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

static bool s_user_agent_rules_were_prepared_before_any_document = false;

// Has the process keep the rules of the default user agent sheet and index them on a thread of their own, before the
// first document needing them does, once a task after this one runs.
void StyleEngineFFI::web_css_prepare_user_agent_rules(DOM::Node const* document)
{
    // NB: A document outside an event loop has no task to do this in, and is only there to be looked at by a test.
    static bool prepared = false;
    if (prepared || !Core::EventLoop::is_running())
        return;
    prepared = true;
    if (!s_user_agent_rules_were_prepared_before_any_document) {
        Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *document }), [](auto& document) {
            StyleEngineFFI::rust_css_prepare_user_agent_rules(document.ptr());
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
    Parser::ValueParserFFI::rust_css_prepare_user_agent_rules_before_any_document();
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
