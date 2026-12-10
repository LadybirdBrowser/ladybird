/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedEnumeration, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedEnumeration

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::Trace;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_angle;

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__SVG_MARKER_ORIENT_ANGLE
pub(crate) const SVG_MARKER_ORIENT_ANGLE: u16 = 2;

/// A keyword of the reflected attribute, and the numeric type value it maps to, as the static tables of C++
/// (SVGAnimatedEnumeration::Keyword) lay them out.
#[repr(C)]
pub struct Keyword {
    characters: *const u8,
    length: usize,
    value: u16,
}

// SAFETY: A keyword points at static, immutable characters.
unsafe impl Sync for Keyword {}

impl Keyword {
    /// The keyword `keyword`, which maps to the numeric type value `value`.
    pub(crate) const fn new(keyword: &'static str, value: u16) -> Self {
        Self {
            characters: keyword.as_ptr(),
            length: keyword.len(),
            value,
        }
    }

    fn keyword(&self) -> &'static [u8] {
        // SAFETY: The keyword is a string literal of a static C++ table.
        unsafe { ak::slice_from_raw_parts(self.characters, self.length) }
    }
}

/// Whether a value of the attribute is the keyword, which is ASCII.
fn is_keyword(value: &[u16], keyword: &[u8]) -> bool {
    value.len() == keyword.len() && value.iter().zip(keyword).all(|(unit, byte)| *unit == u16::from(*byte))
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedEnumeration
#[derive(Trace)]
pub(crate) struct SVGAnimatedEnumeration {
    element: CppElement,
    #[gc(untraced)]
    reflected_attribute: Utf16FlyString,
    #[gc(untraced)]
    keywords: &'static [Keyword],
    initial_value: u16,
    /// Whether the reflecting IDL attribute is SVGMarkerElement's orientType, whose reflected attribute can also take
    /// an angle value.
    reflects_orient_type: bool,
}

impl Wrappable for SVGAnimatedEnumeration {}

impl SVGAnimatedEnumeration {
    /// The SVGAnimatedEnumeration of the reflecting IDL attribute of `this` that reflects `attribute`, whose values are
    /// `keywords`, and whose initial value is `initial_value`.
    pub(crate) fn reflect(
        this: &DomNode,
        attribute: &'static str,
        keywords: &'static [Keyword],
        initial_value: u16,
    ) -> Ref<Self> {
        reflected_object(this, attribute, 0, None, |vm, element, reflected_attribute| {
            allocate(vm, |_| Self {
                element,
                reflected_attribute,
                keywords,
                initial_value,
                reflects_orient_type: false,
            })
        })
    }

    /// The SVGAnimatedEnumeration of the orientType IDL attribute of the marker element `this`, whose reflected
    /// attribute ‘orient’ takes the keywords `keywords` or an angle.
    /// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__orientType
    pub(crate) fn reflect_orient_type(this: &DomNode, keywords: &'static [Keyword]) -> Ref<Self> {
        reflected_object(this, "orient", 0, None, |vm, element, reflected_attribute| {
            allocate(vm, |_| Self {
                element,
                reflected_attribute,
                keywords,
                initial_value: SVG_MARKER_ORIENT_ANGLE,
                reflects_orient_type: true,
            })
        })
    }
}

impl SVGAnimatedEnumeration {
    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedEnumeration__baseVal
    fn base_or_anim_value(&self) -> u16 {
        // 1. Let value be the value of the reflected attribute (using the attribute's initial value if it is not
        //    present or invalid).
        let value = self
            .element
            .get_attribute_ns(None, &self.reflected_attribute)
            .unwrap_or_default();

        // 2. Return the numeric type value for value, according to the reflecting IDL attribute's definition.
        // NB: Keywords are matched case-sensitively, and any other value is invalid.
        let units = value.to_utf16();
        if let Some(mapping) = self
            .keywords
            .iter()
            .find(|mapping| is_keyword(&units, mapping.keyword()))
        {
            return mapping.value;
        }
        // NB: For orientType, an <angle> or <number> value maps to SVG_MARKER_ORIENT_ANGLE.
        if self.reflects_orient_type && svg_angle::is_angle_or_number(&value) {
            return SVG_MARKER_ORIENT_ANGLE;
        }
        self.initial_value
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedEnumeration__baseVal
    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.base_or_anim_value())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedEnumeration__baseVal
    pub(crate) fn set_base_val(&self, _: &BrandedCallContext<'_>, base_val: u16) -> WebIdlResult<()> {
        // 1. Let value be the value being assigned to baseVal.
        let value = base_val;

        // 2. If value is 0 or is not the numeric type value for any value of the reflected attribute, then throw a
        //    TypeError.
        let keyword = (value != 0)
            .then(|| self.keywords.iter().find(|mapping| mapping.value == value))
            .flatten();
        let is_orient_angle = self.reflects_orient_type && value == SVG_MARKER_ORIENT_ANGLE;
        if keyword.is_none() && !is_orient_angle {
            return Err(Exception::type_error("Invalid value for baseVal"));
        }

        // 3. Otherwise, if the reflecting IDL attribute is orientType and value is SVG_MARKER_ORIENT_ANGLE, then set the
        //    reflected attribute to the string "0".
        if is_orient_angle {
            self.element
                .set_attribute_value(&self.reflected_attribute, Utf16String::from_ascii(b"0"));
            return Ok(());
        }

        // 4. Otherwise, value is the numeric type value for a specific, single keyword value for the reflected
        //    attribute. Set the reflected attribute to that value.
        let keyword = keyword.expect("the value is the numeric type value of a keyword");
        self.element
            .set_attribute_value(&self.reflected_attribute, Utf16String::from_ascii(keyword.keyword()));
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedEnumeration__animVal
    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.base_or_anim_value())
    }
}
