/*
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <LibJS/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/Scripting/ScriptRegistryTypes.h>

namespace Web::HTML {

// NB: The sources of the scripts, which the Rust bindings hold, in Libraries/LibWeb/Bindings/Rust/src/html/script_registry.rs.
struct RustScriptSources;

class WEB_API ScriptRegistry {
    AK_MAKE_NONCOPYABLE(ScriptRegistry);
    AK_MAKE_NONMOVABLE(ScriptRegistry);

public:
    using Content = ScriptRegistryContent;

    using Identifier = ScriptRegistryIdentifier;

    using Description = ScriptRegistryDescription;

    enum class IsInlineSource : u8 {
        No,
        Yes,
    };

    struct BreakpointPosition {
        u32 line { 0 };
        // NB: Counted from 1.
        u32 column { 0 };
    };

    ScriptRegistry() = default;
    ~ScriptRegistry();

    // NB: The source code of the script is registered with the sources under the identifier already.
    Description const& register_javascript_source(u64 script_id, ByteString const& filename, Utf16String display_url, Utf16String introduction_type, IsInlineSource, size_t source_line_number, size_t source_length);

    OrderedHashMap<u64, Description> const& scripts() const { return m_scripts; }
    Optional<Content> script_content(u64 script_id, Utf16View document_source) const;
    ReadonlySpan<BreakpointPosition> breakpoint_positions(u64 script_id) const;

    // NB: For the debugger, which sets breakpoints in the source code of a script, and finds the script of the source
    //     code that a stack frame runs.
    Optional<Description const&> script_for_source_code(JS::SourceCode const&) const;
    Optional<NonnullRefPtr<JS::SourceCode const>> source_code(u64 script_id) const;

    void set_document_source(Utf16String);
    void clear_document_source();
    Utf16String document_source() const;
    size_t document_source_length_in_code_units() const;

    // NB: For the Rust bindings, which create the sources when they first register some.
    RustScriptSources** sources_slot() { return &m_sources; }

private:
    OrderedHashMap<u64, Description> m_scripts;
    RustScriptSources* m_sources { nullptr };
};

}
