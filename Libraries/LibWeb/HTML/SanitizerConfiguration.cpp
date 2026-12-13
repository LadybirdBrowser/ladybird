/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/WindowEventHandlers.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/sanitizer_configuration.rs.
void web_sanitizer_event_handler_content_attributes(ReadonlySpan<FlatPtr>*);
}

static auto const& event_handler_content_attributes()
{
    struct Attributes {
        Vector<Utf16String> names;
        Vector<FlatPtr> representations;
    };
    static NeverDestroyed<Attributes const> attributes { [] {
        Attributes attributes;
#define __ENUMERATE(attribute_name, event_name) \
    attributes.names.append(HTML::AttributeNames::attribute_name.to_utf16_string());
        ENUMERATE_GLOBAL_EVENT_HANDLERS(__ENUMERATE)
        ENUMERATE_WINDOW_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE
        attributes.names.append("onbegin"_utf16);
        attributes.names.append("onend"_utf16);
        attributes.names.append("onrepeat"_utf16);
        attributes.representations.ensure_capacity(attributes.names.size());
        for (auto const& name : attributes.names)
            attributes.representations.unchecked_append(name.raw_identity());
        return attributes;
    }() };
    return *attributes;
}

void web_sanitizer_event_handler_content_attributes(ReadonlySpan<FlatPtr>* names)
{
    *names = event_handler_content_attributes().representations;
}

}
