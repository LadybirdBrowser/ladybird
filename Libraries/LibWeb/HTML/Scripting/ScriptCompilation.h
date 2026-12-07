/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibWeb/Export.h>

namespace Web::HTML {

struct ScriptCompilationState;

// The compilation of the source text of a fetched classic script or JavaScript module into the program that its record
// is created from. The Rust bindings parse and compile the source text, and keep the cache of compiled scripts of this
// agent, which a script that loads again links from instead of being parsed and compiled again, in
// Libraries/LibWeb/Bindings/Rust/src/html/script_compilation.rs. C++ only decides where the steps run.
class WEB_API ScriptCompilation {
    AK_MAKE_NONCOPYABLE(ScriptCompilation);

public:
    enum class Type : u8 {
        ClassicScript,
        Module,
    };

    // What a compiled script is stored under, besides its type and line number offset.
    struct CacheKey {
        Utf16String partition;
        Utf16String url_without_fragment;
    };

    // With a cache key, a program that the cache has for the source text finishes the compilation right away, and
    // otherwise the compiled program goes there before anything runs it. Only the main thread may start a compilation.
    static ScriptCompilation start(Utf16String source_filename, Utf16String source_text, Type, size_t line_number_offset, Optional<CacheKey>);

    ScriptCompilation(ScriptCompilation&&);
    ScriptCompilation& operator=(ScriptCompilation&&);
    ~ScriptCompilation();

    // Whether the source text still has to be parsed and compiled, which compile() does on any thread.
    bool needs_compiling() const;
    void compile();

    // Stores the compiled program in the cache. Only the main thread may finish a compilation.
    void finish();

    // Gives up the compilation to the Rust bindings, which create a script's record from it.
    ScriptCompilationState* release_to_rust() && { return exchange(m_state, nullptr); }

    static bool cache_contains(CacheKey const&, Type, size_t line_number_offset);
    static void clear_cache();

private:
    explicit ScriptCompilation(ScriptCompilationState*);

    ScriptCompilationState* m_state { nullptr };
};

}
