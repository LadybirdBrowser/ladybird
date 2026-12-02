/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

namespace Web::HTML {

// NB: The XML serialization algorithm runs in libweb_rust, see Rust/src/dom/xml_serialization.rs.
enum class RequireWellFormed {
    No,
    Yes,
};

}
