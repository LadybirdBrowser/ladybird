/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Parser/RustUtf16View.h>
#include <LibWeb/HTML/Parser/TokenDump.h>
#include <LibWeb/HTMLTokenizerRustFFI.h>

namespace Web::HTML {

Optional<u64> dump_html_tokens(Utf16View input, StringView initial_state_name, Function<void(StringView)> const* write_output)
{
    auto write = [](void* context, u8 const* output, size_t length) {
        (*static_cast<Function<void(StringView)> const*>(context))(StringView { output, length });
    };
    u64 token_count = 0;
    if (!rust_html_dump_tokens(utf16_view_to_ffi(input), initial_state_name.bytes(), const_cast<Function<void(StringView)>*>(write_output), write_output ? +write : nullptr, &token_count))
        return {};
    return token_count;
}

}
