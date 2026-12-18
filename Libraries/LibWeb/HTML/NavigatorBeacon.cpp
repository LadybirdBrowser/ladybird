/*
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Fetch/Fetching/Fetching.h>

namespace Web::HTML {

extern "C" {

// Called by Bindings/Rust/src/html/navigator.rs.
u64 web_html_beacon_keepalive_maximum_size();
}

u64 web_html_beacon_keepalive_maximum_size()
{
    return Fetch::Fetching::keepalive_maximum_size;
}

}
