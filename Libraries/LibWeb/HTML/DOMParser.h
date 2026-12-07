/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Forward.h>
#include <LibWeb/TrustedTypes/TrustedHTML.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::Bindings {

enum class DOMParserSupportedType : u8;

}

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparser
class DOMParser final : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(DOMParser, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(DOMParser);

public:
    static GC::Ref<DOMParser> create();

    virtual ~DOMParser() override;

    WebIDL::ExceptionOr<GC::Root<DOM::Document>> parse_from_string(EnvironmentSettingsObject& relevant_settings_object, TrustedTypes::TrustedHTMLOrString, Bindings::DOMParserSupportedType);

private:
    DOMParser() = default;
};

}
