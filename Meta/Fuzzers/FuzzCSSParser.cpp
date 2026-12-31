/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace {

struct Globals {
    Globals();
} globals;

Globals::Globals()
{
    Web::Platform::EventLoopPlugin::install(*new Web::Platform::EventLoopPlugin);
    Web::Bindings::initialize_agent(Web::HTML::AgentType::SimilarOriginWindow);
}

}

extern "C" int LLVMFuzzerTestOneInput(uint8_t const* data, size_t size)
{
    AK::set_debug_enabled(false);

    auto text = Utf16String::from_utf8({ data, size });
    auto view = text.utf16_view();
    Web::CSS::StyleEngineFFI::rust_css_parse_style_sheet_for_fuzzing({
        .latin1 = view.has_latin1_storage() ? view.latin1_span().data() : nullptr,
        .utf16 = view.has_latin1_storage() ? nullptr : reinterpret_cast<u16 const*>(view.utf16_span().data()),
        .length = view.length_in_code_units(),
    });
    return 0;
}
