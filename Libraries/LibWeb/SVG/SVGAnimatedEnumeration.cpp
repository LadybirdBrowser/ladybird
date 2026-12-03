/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedEnumeration.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

static_assert(offsetof(SVGAnimatedEnumeration::Keyword, characters) == 0);
static_assert(offsetof(SVGAnimatedEnumeration::Keyword, length) == sizeof(void*));
static_assert(offsetof(SVGAnimatedEnumeration::Keyword, value) == 2 * sizeof(void*));

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_enumeration.rs.
SVGAnimatedEnumeration* web_rust_svg_animated_enumeration_create(JSVM*, SVGElement*, size_t reflected_attribute, SVGAnimatedEnumeration::Keyword const* keywords, size_t keyword_count, u16 initial_value, bool reflects_orient_type);
u16 web_rust_svg_animated_enumeration_base_val(SVGAnimatedEnumeration const*);
}

GC::Ref<SVGAnimatedEnumeration> SVGAnimatedEnumeration::create(SVGElement& element, Utf16FlyString const& reflected_attribute, ReadonlySpan<Keyword> keywords, u16 initial_value, ReflectsOrientType reflects_orient_type)
{
    return *web_rust_svg_animated_enumeration_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element,
        reflected_attribute.to_utf16_string().into_raw(), keywords.data(), keywords.size(), initial_value,
        reflects_orient_type == ReflectsOrientType::Yes);
}

u16 SVGAnimatedEnumeration::base_val() const
{
    return web_rust_svg_animated_enumeration_base_val(this);
}

}
