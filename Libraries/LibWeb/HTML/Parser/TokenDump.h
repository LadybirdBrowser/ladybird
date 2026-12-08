/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <AK/Utf16View.h>
#include <LibWeb/Export.h>

namespace Web::HTML {

// Tokenizes the input for the token dump utility, starting in the tokenizer state with the given name, or in the data
// state for an empty name, and hands the dump to write_output if there is one. Gives the number of tokens, or nothing
// if there is no state with that name.
WEB_API Optional<u64> dump_html_tokens(Utf16View input, StringView initial_state_name, Function<void(StringView)> const* write_output);

}
