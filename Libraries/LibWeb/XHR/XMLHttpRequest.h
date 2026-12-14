/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/XMLHttpRequest.h>
#include <LibWeb/Forward.h>

namespace Web::XHR {

// https://xhr.spec.whatwg.org/#xmlhttprequest
class XMLHttpRequest final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(XMLHttpRequest, xml_http_request)

public:
    [[nodiscard]] static GC::Ref<XMLHttpRequest> create(HTML::EnvironmentSettingsObject&);
};

// Whether a synchronous send() of this thread waits for a request with this URL and method, which pauses its event loop.
WEB_API bool is_synchronous_request_in_progress(URL::URL const&, StringView method);

}
