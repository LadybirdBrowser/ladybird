/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Scripting/ScriptCompilation.h>

namespace Web::HTML {

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/script_compilation.rs.
ScriptCompilationState* web_html_script_compilation_start(FlatPtr source_filename, FlatPtr source_text, bool is_module, size_t line_number_offset, bool has_cache_key, FlatPtr cache_partition, FlatPtr cache_url_without_fragment);
bool web_html_script_compilation_needs_compiling(ScriptCompilationState*);
void web_html_script_compilation_compile(ScriptCompilationState*);
void web_html_script_compilation_finish(ScriptCompilationState*);
void web_html_script_compilation_destroy(ScriptCompilationState*);
bool web_html_compiled_script_cache_contains(FlatPtr partition, FlatPtr url_without_fragment, bool is_module, size_t line_number_offset);
void web_html_compiled_script_cache_clear();
}

ScriptCompilation ScriptCompilation::start(Utf16String source_filename, Utf16String source_text, Type type, size_t line_number_offset, Optional<CacheKey> cache_key)
{
    auto has_cache_key = cache_key.has_value();
    auto partition = has_cache_key ? move(cache_key->partition) : Utf16String {};
    auto url_without_fragment = has_cache_key ? move(cache_key->url_without_fragment) : Utf16String {};
    return ScriptCompilation { web_html_script_compilation_start(
        move(source_filename).into_raw(),
        move(source_text).into_raw(),
        type == Type::Module,
        line_number_offset,
        has_cache_key,
        move(partition).into_raw(),
        move(url_without_fragment).into_raw()) };
}

ScriptCompilation::ScriptCompilation(ScriptCompilationState* state)
    : m_state(state)
{
}

ScriptCompilation::ScriptCompilation(ScriptCompilation&& other)
    : m_state(exchange(other.m_state, nullptr))
{
}

ScriptCompilation& ScriptCompilation::operator=(ScriptCompilation&& other)
{
    if (this != &other) {
        web_html_script_compilation_destroy(m_state);
        m_state = exchange(other.m_state, nullptr);
    }
    return *this;
}

ScriptCompilation::~ScriptCompilation()
{
    web_html_script_compilation_destroy(m_state);
}

bool ScriptCompilation::needs_compiling() const
{
    return web_html_script_compilation_needs_compiling(m_state);
}

void ScriptCompilation::compile()
{
    web_html_script_compilation_compile(m_state);
}

void ScriptCompilation::finish()
{
    web_html_script_compilation_finish(m_state);
}

bool ScriptCompilation::cache_contains(CacheKey const& key, Type type, size_t line_number_offset)
{
    return web_html_compiled_script_cache_contains(key.partition.raw_identity(), key.url_without_fragment.raw_identity(), type == Type::Module, line_number_offset);
}

void ScriptCompilation::clear_cache()
{
    web_html_compiled_script_cache_clear();
}

}
