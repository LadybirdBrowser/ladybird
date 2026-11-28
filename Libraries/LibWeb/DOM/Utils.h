/*
 * Copyright (c) 2020, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, circl <circl.lastname@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#retarget
// NB: libweb_rust retargets, see Rust/src/dom/dispatch.rs.
inline EventTarget* retarget(EventTarget* a, EventTarget* b)
{
    return const_cast<EventTarget*>(RustFFI::rust_dom_retarget(a, b));
}
Element* retarget_from_ua_internal_shadow_root(Element&);

}
