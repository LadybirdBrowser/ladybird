/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Loader/SourceHighlighter.h>

namespace Web {

// Defined in Libraries/LibWeb/Bindings/Rust/src/loader/source_highlighter.rs.
extern "C" FlatPtr web_loader_highlight_source(FlatPtr source, URL::FFI::RustUrl const& url, URL::FFI::RustUrl const& base_url);

String highlight_source(DOM::Document const& document)
{
    auto source = document.source();
    auto base_url = document.base_url();
    return Utf16String::adopt_raw(web_loader_highlight_source(source.raw_identity(), document.url().to_rust(), base_url.to_rust())).to_utf8();
}

}
