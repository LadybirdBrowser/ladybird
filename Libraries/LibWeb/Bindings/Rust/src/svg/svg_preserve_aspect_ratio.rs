/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGPreserveAspectRatio, https://svgwg.org/svg2-draft/coords.html#InterfaceSVGPreserveAspectRatio

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::parse_svg_preserve_aspect_ratio;

use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::element::CppElement;

const SVG_PRESERVEASPECTRATIO_UNKNOWN: u16 = 0;
const SVG_PRESERVEASPECTRATIO_NONE: u16 = 1;
const SVG_PRESERVEASPECTRATIO_XMAXYMAX: u16 = 10;

const SVG_MEETORSLICE_UNKNOWN: u16 = 0;
const SVG_MEETORSLICE_MEET: u16 = 1;
const SVG_MEETORSLICE_SLICE: u16 = 2;

const ALIGN_KEYWORDS: [&str; 10] = [
    "none", "xMinYMin", "xMidYMin", "xMaxYMin", "xMinYMid", "xMidYMid", "xMaxYMid", "xMinYMax", "xMidYMax", "xMaxYMax",
];

/// The index of xMidYMid in the alignment keywords, which the initial value "xMidYMid meet" has.
const ALIGN_X_MID_Y_MID: u8 = 5;

/// The index of slice in the meet-or-slice keywords that the attribute parser gives.
const MEET_OR_SLICE_SLICE: u8 = 1;

fn meet_or_slice_keyword(meet_or_slice: u16) -> &'static str {
    if meet_or_slice == SVG_MEETORSLICE_SLICE {
        "slice"
    } else {
        "meet"
    }
}

fn preserve_aspect_ratio_name() -> Utf16FlyString {
    Utf16FlyString::from_utf8("preserveAspectRatio")
}

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGPreserveAspectRatio
#[derive(Trace)]
pub(crate) struct SVGPreserveAspectRatio {
    element: CppElement,
    read_only: bool,
}

impl Wrappable for SVGPreserveAspectRatio {}

impl SVGPreserveAspectRatio {
    pub(crate) fn create(vm: &Vm, element: CppElement, read_only: bool) -> Ref<Self> {
        allocate(vm, |_| Self { element, read_only })
    }

    /// The alignment and meet-or-slice indices of the value of the attribute.
    fn value(&self) -> (u8, u8) {
        // NB: An attribute that is not present or invalid takes its initial value, which is "xMidYMid meet".
        self.element
            .get_attribute_ns(None, &preserve_aspect_ratio_name())
            .and_then(|value| parse_svg_preserve_aspect_ratio(value.as_units()))
            .unwrap_or((ALIGN_X_MID_Y_MID, 0))
    }

    fn ensure_not_read_only(&self) -> WebIdlResult<()> {
        if self.read_only {
            return Err(Exception::Dom(
                "NoModificationAllowedError",
                Utf16String::from_ascii(b"Cannot modify a read-only SVGPreserveAspectRatio"),
            ));
        }
        Ok(())
    }

    fn set_attribute(&self, align: u16, meet_or_slice: u16) {
        let string = format!(
            "{} {}",
            ALIGN_KEYWORDS[usize::from(align - SVG_PRESERVEASPECTRATIO_NONE)],
            meet_or_slice_keyword(meet_or_slice)
        );
        self.element.set_attribute_value(
            &preserve_aspect_ratio_name(),
            Utf16String::from_ascii(string.as_bytes()),
        );
    }

    fn current_align(&self) -> u16 {
        // 1. Let value reflect the base value of a ‘preserveAspectRatio’ attribute. value is the current non-animated
        //    value of the attribute (using the attribute's initial value if it is not present or invalid).
        let (align, _) = self.value();

        // 2. Return the constant value as specified in the alignment constant table above for the alignment keyword in
        //    value.
        u16::from(align) + SVG_PRESERVEASPECTRATIO_NONE
    }

    fn current_meet_or_slice(&self) -> u16 {
        // 1. Let value be a ‘preserveAspectRatio’ value that reflects the base value of a ‘preserveAspectRatio’
        //    attribute value is the current non-animated value of the attribute.
        let (_, meet_or_slice) = self.value();

        // 2. If the meet-or-slice value is not present in value, then return SVG_MEETORSLICE_MEET.
        // 3. Otherwise, the meet-or-slice value is present. Return the constant value as specified in the meet-or-slice
        //    constant table above for the meet-or-slice keyword in value.
        // NB: A missing meet-or-slice value parses as meet.
        if meet_or_slice == MEET_OR_SLICE_SLICE {
            SVG_MEETORSLICE_SLICE
        } else {
            SVG_MEETORSLICE_MEET
        }
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGPreserveAspectRatio__align
    pub(crate) fn align(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.current_align())
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGPreserveAspectRatio__align
    pub(crate) fn set_align(&self, _: &BrandedCallContext<'_>, value: u16) -> WebIdlResult<()> {
        // 1. If the SVGPreserveAspectRatio is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. If value is SVG_PRESERVEASPECTRATIO_UNKNOWN or does not have a corresponding entry in the alignment keyword
        //    table above, then throw a TypeError.
        if value == SVG_PRESERVEASPECTRATIO_UNKNOWN || value > SVG_PRESERVEASPECTRATIO_XMAXYMAX {
            return Err(Exception::type_error("Invalid alignment value"));
        }

        // 3. Let string be the corresponding keyword in the alignment keyword table above for value.
        // 4. Append a single U+0020 SPACE character to string.
        // 5. Let meet or slice be the value that would be returned from the meetOrSlice member on this
        //    SVGPreserveAspectRatio.
        let meet_or_slice = self.current_meet_or_slice();

        // 6. Append to string the corresponding keyword in the meet-or-slice keyword table above for meet or slice.
        // 7. Set the reflected ‘preserveAspectRatio’ attribute to string.
        self.set_attribute(value, meet_or_slice);
        Ok(())
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGPreserveAspectRatio__meetOrSlice
    pub(crate) fn meet_or_slice(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.current_meet_or_slice())
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGPreserveAspectRatio__meetOrSlice
    pub(crate) fn set_meet_or_slice(&self, _: &BrandedCallContext<'_>, value: u16) -> WebIdlResult<()> {
        // 1. If the SVGPreserveAspectRatio is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. If value is SVG_MEETORSLICE_UNKNOWN or does not have a corresponding entry in the meet-or-slice keyword
        //    table above, then throw a TypeError.
        if value == SVG_MEETORSLICE_UNKNOWN || value > SVG_MEETORSLICE_SLICE {
            return Err(Exception::type_error("Invalid meet-or-slice value"));
        }

        // 3. Let align be the value that would be returned from the align member on this SVGPreserveAspectRatio.
        let align = self.current_align();

        // 4. Let string be the corresponding keyword in the alignment keyword table above for align.
        // 5. Append a single U+0020 SPACE character to string.
        // 6. Append to string the corresponding keyword in the meet-or-slice keyword table above for value.
        // 7. Set the reflected ‘preserveAspectRatio’ attribute to string.
        self.set_attribute(align, value);
        Ok(())
    }
}
