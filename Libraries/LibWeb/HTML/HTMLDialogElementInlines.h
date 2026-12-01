/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLDialogElement.h, which Rust/build.rs generates, ends by including this.

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of a dialog element in the payload of the element and in the class state of its
//     core, and runs its algorithms, see Rust/src/html/dialog.rs.

// https://html.spec.whatwg.org/multipage/interactive-elements.html#is-modal
inline bool dialog_is_modal(HTMLDialogElement const& dialog)
{
    return dialog.class_state() & DOM::RustFFI::DIALOG_IS_MODAL;
}

}
