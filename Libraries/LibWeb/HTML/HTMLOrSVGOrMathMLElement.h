/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/DOMStringMap.h>
#include <LibWebCommon/Bindings/HTMLElement.h>

namespace Web::HTML {

// The members of the HTMLOrSVGOrMathMLElement mixin, for an element that includes it.
// https://html.spec.whatwg.org/multipage/dom.html#htmlorsvgelement
class HTMLOrSVGOrMathMLElement {
public:
    [[nodiscard]] static GC::Ref<DOMStringMap> dataset(DOM::Element&);

    // https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
    static Utf16String const& nonce(DOM::Element const&);
    static void set_nonce(DOM::Element&, Utf16View nonce);

    static void attribute_changed(DOM::Element&, Utf16FlyString const& local_name, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_);
    static void cloned(DOM::Element const&, DOM::Element& copy);
    static void inserted(DOM::Element&);
};

}
