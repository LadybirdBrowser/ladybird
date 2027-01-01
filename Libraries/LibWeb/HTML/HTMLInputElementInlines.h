/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Adam Hodgen <ant1441@gmail.com>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLInputElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Utf16View.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/HTML/SelectedFile.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of an input element in the payload of the element and in the class state of its core,
//     and runs its algorithms, see Rust/src/html/html_input_element.rs.

enum class MultipleHandling {
    Replace,
    Append,
};
WEB_API void input_did_select_files(HTMLInputElement&, Span<SelectedFile>, MultipleHandling = MultipleHandling::Replace);

// NB: libweb_rust calls these, see Rust/src/dom/hooks.rs.
void format_date_time_parts(u8 pattern, double const* epoch_milliseconds, size_t sample_count, void* context, void (*on_part)(void*, size_t, DOM::RustFFI::DateTimePartKind, size_t));

}
