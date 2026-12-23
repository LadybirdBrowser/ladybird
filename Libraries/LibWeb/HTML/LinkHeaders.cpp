/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/HeaderList.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/RustFFI.h>
#include <LibWeb/HTML/LinkHeaders.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/html_link_element.rs.
void web_html_process_link_headers(DOM::Document&, ReadonlySpan<Fetch::FFI::FfiHeader> response_header_list, URL::FFI::RustUrl const& response_url, u8 phase);
}

// https://html.spec.whatwg.org/multipage/semantics.html#process-link-headers
void process_link_headers(DOM::Document& document, NonnullRefPtr<HTTP::HeaderList> response_header_list, URL::URL const& response_url, LinkHeaderPhase phase)
{
    Vector<Fetch::FFI::FfiHeader> headers;
    headers.ensure_capacity(response_header_list->headers().size());
    for (auto const& header : *response_header_list)
        headers.unchecked_append({ header.name.bytes(), header.value.bytes() });
    web_html_process_link_headers(document, headers.span(), response_url.to_rust(), to_underlying(phase));
}

}
