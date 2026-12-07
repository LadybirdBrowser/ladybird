/*
 * Copyright (c) 2021-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Script.h>
#include <LibWeb/HTML/Scripting/ScriptFetchOptions.h>
#include <LibWeb/Page/Page.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(Script);

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
bool web_html_script_has_error_to_rethrow(Script const&);
void web_html_script_reject_promise_with_error_to_rethrow(Script const&, WebIDL::Promise const&);
FlatPtr web_html_script_error_to_rethrow_description(Script const&);

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs and
// Libraries/LibWeb/Bindings/Rust/src/html/exception_reporting.rs.
GC::Cell* web_html_script_javascript_state(Script&);
void web_html_script_set_javascript_state(Script&, GC::Cell&);
RustScriptSources** web_html_script_sources_of_script(Script&);
void web_html_did_register_javascript_source(Script&, u64 script_id, bool is_inline_source, size_t source_line_number, size_t source_length);
bool web_html_script_has_muted_errors(Script&);
FlatPtr web_html_script_filename(Script&);
}

Script::Script(Optional<URL::URL> base_url, ByteString filename, EnvironmentSettingsObject& settings)
    : m_base_url(move(base_url))
    , m_filename(filename)
    , m_display_filename(Utf16String::from_utf8(filename))
    , m_settings(settings)
{
}

Script::Script(Optional<URL::URL> base_url, ByteString filename, Utf16String display_filename, EnvironmentSettingsObject& settings)
    : m_base_url(move(base_url))
    , m_filename(filename)
    , m_display_filename(move(display_filename))
    , m_settings(settings)
{
}

Script::~Script() = default;

ScriptFetchOptions const& Script::fetch_options() const
{
    static NeverDestroyed<ScriptFetchOptions> default_fetch_options { default_script_fetch_options() };
    if (!m_fetch_options)
        return *default_fetch_options;
    return *m_fetch_options;
}

void Script::set_fetch_options(ScriptFetchOptions fetch_options)
{
    m_fetch_options = make<ScriptFetchOptions>(move(fetch_options));
}

EnvironmentSettingsObject& Script::settings_object()
{
    return m_settings;
}

bool Script::has_error_to_rethrow() const
{
    return web_html_script_has_error_to_rethrow(*this);
}

void Script::reject_promise_with_error_to_rethrow(WebIDL::Promise const& promise) const
{
    web_html_script_reject_promise_with_error_to_rethrow(*this, promise);
}

Utf16String Script::error_to_rethrow_description() const
{
    return Utf16String::adopt_raw(web_html_script_error_to_rethrow_description(*this));
}

void Script::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_settings);
    visitor.visit(m_javascript_state);
}

GC::Cell* web_html_script_javascript_state(Script& script)
{
    return script.javascript_state().ptr();
}

void web_html_script_set_javascript_state(Script& script, GC::Cell& javascript_state)
{
    script.set_javascript_state(javascript_state);
}

// The slot of the sources of the script registry of the script's responsible document, or null if it has none.
RustScriptSources** web_html_script_sources_of_script(Script& script)
{
    auto document = script.settings_object().responsible_document();
    if (!document)
        return nullptr;
    return document->script_registry().sources_slot();
}

void web_html_did_register_javascript_source(Script& script, u64 script_id, bool is_inline_source, size_t source_line_number, size_t source_length)
{
    auto document = script.settings_object().responsible_document();
    VERIFY(document);

    auto is_inline = is_inline_source ? ScriptRegistry::IsInlineSource::Yes : ScriptRegistry::IsInlineSource::No;
    if (is_inline == ScriptRegistry::IsInlineSource::Yes)
        source_length = document->source_length_in_code_units();

    auto const& description = document->script_registry().register_javascript_source(
        script_id,
        script.filename(),
        script.display_filename(),
        "scriptElement"_utf16,
        is_inline,
        source_line_number,
        source_length);

    if (document->page().client().has_active_devtools_client())
        document->page().client().page_did_register_javascript_source(*document, description);
}

// Whether the script is a classic script whose muted errors is true.
bool web_html_script_has_muted_errors(Script& script)
{
    auto const* classic_script = as_if<ClassicScript>(script);
    return classic_script && classic_script->muted_errors() == ClassicScript::MutedErrors::Yes;
}

// The filename of the script, as a string that the caller owns.
FlatPtr web_html_script_filename(Script& script)
{
    return Utf16String::from_utf8(script.filename()).into_raw();
}

}
