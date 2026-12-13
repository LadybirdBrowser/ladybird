/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Cell.h>
#include <LibGC/Root.h>
#include <LibWeb/HTML/Scripting/ScriptCompilation.h>
#include <LibWeb/Platform/ThreadPoolWork.h>

namespace Web::HTML {

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/script_compilation.rs.
void web_html_script_compilation_compile(ScriptCompilationState*);
void web_html_script_compilation_destroy(ScriptCompilationState*);
bool web_html_compiled_script_cache_contains(FlatPtr partition, FlatPtr url_without_fragment, bool is_module, size_t line_number_offset);
void web_html_compiled_script_cache_clear();

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/fetching.rs.
void web_html_script_compiled(GC::Cell& script, ScriptCompilationState*);

// Called by Libraries/LibWeb/Bindings/Rust/src/html/fetching.rs.
void web_html_compile_script_on_thread_pool(ScriptCompilationState*, GC::Cell& script);
}

void web_html_compile_script_on_thread_pool(ScriptCompilationState* state, GC::Cell& script)
{
    auto compile = [compilation = ScriptCompilation { state }]() mutable {
        compilation.compile();
        return move(compilation);
    };
    auto on_compiled = [script = GC::make_root(script)](ScriptCompilation compilation) {
        web_html_script_compiled(*script, move(compilation).release_to_rust());
    };
    Platform::run_on_thread_pool<ScriptCompilation>(move(compile), move(on_compiled));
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

void ScriptCompilation::compile()
{
    web_html_script_compilation_compile(m_state);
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
