/*
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/SourceCode.h>
#include <LibURL/Parser.h>
#include <LibWeb/HTML/Scripting/ScriptRegistry.h>

namespace Web::HTML {

static_assert(sizeof(ScriptRegistry::BreakpointPosition) == 2 * sizeof(u32));

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/script_registry.rs.
void web_html_destroy_script_sources(RustScriptSources*);
void web_html_script_sources_set_document_source(RustScriptSources**, FlatPtr source);
void web_html_script_sources_clear_document_source(RustScriptSources const*);
FlatPtr web_html_script_sources_document_source(RustScriptSources const*);
size_t web_html_script_sources_document_source_length(RustScriptSources const*);
bool web_html_script_sources_text(RustScriptSources const*, u64 script_id, FlatPtr* text);
ScriptRegistry::BreakpointPosition const* web_html_script_sources_breakpoint_positions(RustScriptSources const*, u64 script_id, size_t* count);
JS::SourceCode const* web_html_script_sources_source_code(RustScriptSources const*, u64 script_id);
u64 web_html_script_sources_script_id_of_source_code(RustScriptSources const*, JS::SourceCode const*);
}

ScriptRegistry::~ScriptRegistry()
{
    if (m_sources)
        web_html_destroy_script_sources(m_sources);
}

ScriptRegistry::Description const& ScriptRegistry::register_javascript_source(u64 script_id, ByteString const& filename, Utf16String display_url, Utf16String introduction_type, IsInlineSource is_inline_source, size_t source_line_number, size_t source_length)
{
    auto parsed_url = URL::Parser::basic_parse(filename);
    auto is_inline = is_inline_source == IsInlineSource::Yes;
    m_scripts.set(script_id, {
                                 .id = { .document_id = {}, .script_id = script_id },
                                 .url = move(parsed_url),
                                 .display_url = move(display_url),
                                 .introduction_type = move(introduction_type),
                                 .content_type = is_inline ? "text/html"_utf16 : "text/javascript"_utf16,
                                 .is_inline_source = is_inline,
                                 .source_start_line = static_cast<u32>(source_line_number),
                                 .source_start_column = 0,
                                 .source_length = source_length,
                             });

    return m_scripts.find(script_id)->value;
}

Optional<ScriptRegistry::Description const&> ScriptRegistry::script_for_source_code(JS::SourceCode const& source_code) const
{
    auto script_id = web_html_script_sources_script_id_of_source_code(m_sources, &source_code);
    if (script_id == 0)
        return {};
    auto script = m_scripts.find(script_id);
    if (script == m_scripts.end())
        return {};
    return script->value;
}

Optional<NonnullRefPtr<JS::SourceCode const>> ScriptRegistry::source_code(u64 script_id) const
{
    auto const* source_code = web_html_script_sources_source_code(m_sources, script_id);
    if (!source_code)
        return {};
    return adopt_ref(*source_code);
}

Optional<ScriptRegistry::Content> ScriptRegistry::script_content(u64 script_id, Utf16View document_source) const
{
    auto script = m_scripts.find(script_id);
    if (script == m_scripts.end())
        return {};

    if (script->value.is_inline_source && !document_source.is_empty())
        return Content { .content_type = script->value.content_type, .text = Utf16String::from_utf16(document_source) };

    FlatPtr text = 0;
    if (!web_html_script_sources_text(m_sources, script_id, &text))
        return {};
    return Content { .content_type = script->value.content_type, .text = Utf16String::adopt_raw(text) };
}

ReadonlySpan<ScriptRegistry::BreakpointPosition> ScriptRegistry::breakpoint_positions(u64 script_id) const
{
    size_t count = 0;
    auto const* positions = web_html_script_sources_breakpoint_positions(m_sources, script_id, &count);
    if (!positions)
        return {};
    return { positions, count };
}

void ScriptRegistry::set_document_source(Utf16String source)
{
    web_html_script_sources_set_document_source(&m_sources, source.raw_identity());
}

void ScriptRegistry::clear_document_source()
{
    web_html_script_sources_clear_document_source(m_sources);
}

Utf16String ScriptRegistry::document_source() const
{
    return Utf16String::adopt_raw(web_html_script_sources_document_source(m_sources));
}

size_t ScriptRegistry::document_source_length_in_code_units() const
{
    return web_html_script_sources_document_source_length(m_sources);
}

}
