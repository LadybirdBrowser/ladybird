/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/HTMLCollection.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::DOM {

// NOTE: HTMLCollection is in the DOM namespace because it's part of the DOM specification.

// https://dom.spec.whatwg.org/#interface-htmlcollection
// NB: The Rust bindings implement the interface, see Bindings/Rust/src/dom/html_collection.rs.
class HTMLCollection : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(HTMLCollection, html_collection)
};

}
