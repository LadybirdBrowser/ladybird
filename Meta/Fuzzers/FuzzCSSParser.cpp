/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/StyleEngineRustFFI.h>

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
    Web::CSS::StyleEngineFFI::rust_css_parse_style_sheet_for_fuzzing(Web::CSS::Parser::ffi_utf16_view(text.utf16_view()));
    return 0;
}
