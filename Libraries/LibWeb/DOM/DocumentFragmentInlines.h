/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell DocumentFragment.h, which Rust/build.rs generates, ends by including this.

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#concept-documentfragment-host
inline Element* host_of(DocumentFragment const& fragment)
{
    return reinterpret_cast<RustFFI::DocumentFragmentPrefix const&>(fragment).core.host.ptr();
}

}
