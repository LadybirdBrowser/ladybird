/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Utf16String.h>
#include <LibWeb/Export.h>

namespace Web::HTML {

struct ScriptCompilationState;

// The compilation of the source text of a fetched classic script or JavaScript module into the program that its record
// is created from. The Rust bindings start and finish it, and keep the cache of compiled scripts of this agent, in
// Libraries/LibWeb/Bindings/Rust/src/html/script_compilation.rs.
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

    // Takes a compilation that the Rust bindings give up.
    explicit ScriptCompilation(ScriptCompilationState*);

    ScriptCompilation(ScriptCompilation&&);
    ScriptCompilation& operator=(ScriptCompilation&&);
    ~ScriptCompilation();

    // Parses and compiles the source text. Any thread may call this.
    void compile();

    // Gives up the compilation to the Rust bindings, which create a script's record from it.
    ScriptCompilationState* release_to_rust() && { return exchange(m_state, nullptr); }

    static bool cache_contains(CacheKey const&, Type, size_t line_number_offset);
    static void clear_cache();

private:
    ScriptCompilationState* m_state { nullptr };
};

}
