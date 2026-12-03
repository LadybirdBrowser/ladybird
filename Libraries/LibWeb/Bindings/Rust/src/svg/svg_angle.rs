/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAngle, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAngle

use core::cell::Cell;
use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::typed_om::serialize_a_number;

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::dom::element::CppElement;

unsafe extern "C" {
    fn web_svg_angle_parse(input: usize, out_factor: *mut f32, out_unit: *mut u8) -> bool;
}

const SVG_ANGLETYPE_UNKNOWN: u16 = 0;
const SVG_ANGLETYPE_UNSPECIFIED: u16 = 1;
const SVG_ANGLETYPE_DEG: u16 = 2;
const SVG_ANGLETYPE_RAD: u16 = 3;
const SVG_ANGLETYPE_GRAD: u16 = 4;

/// The units of an <angle>, in the order of CSS::AngleUnit.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AngleUnit {
    Deg,
    Grad,
    Rad,
    Turn,
}

impl AngleUnit {
    fn from_index(index: u8) -> Self {
        match index {
            0 => Self::Deg,
            1 => Self::Grad,
            2 => Self::Rad,
            3 => Self::Turn,
            _ => unreachable!("CSS::AngleUnit has four units"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Deg => "deg",
            Self::Grad => "grad",
            Self::Rad => "rad",
            Self::Turn => "turn",
        }
    }

    fn ratio_to_degrees(self) -> f64 {
        match self {
            Self::Deg => 1.0,
            Self::Grad => 0.9,
            Self::Rad => 57.29577951308232,
            Self::Turn => 360.0,
        }
    }

    /// The ratio of a degree to this unit, as CSS::ratio_between_units(AngleUnit::Deg, unit) has it.
    fn ratio_from_degrees(self) -> f64 {
        if self == Self::Deg {
            return 1.0;
        }
        1.0 / self.ratio_to_degrees()
    }
}

/// An <angle> or <number> value. A number has no unit.
#[derive(Clone, Copy, Default)]
struct AngleValue {
    factor: f32,
    unit: Option<AngleUnit>,
}

/// Parses a value using the CSS syntax [ <number> | <angle> ].
fn parse(input: &Utf16String) -> Option<AngleValue> {
    let mut factor = 0.0;
    let mut unit = 0;
    // SAFETY: The input is lent for the call, and the factor and the unit outlive it.
    if !unsafe { web_svg_angle_parse(input.raw_identity(), &raw mut factor, &raw mut unit) } {
        return None;
    }
    // NB: LibWeb gives 0 for a <number>, or 1 more than the CSS::AngleUnit of an <angle>.
    Some(AngleValue {
        factor,
        unit: (unit != 0).then(|| AngleUnit::from_index(unit - 1)),
    })
}

/// Whether the input is an <angle> or a <number>.
pub(crate) fn is_angle_or_number(input: &Utf16String) -> bool {
    parse(input).is_some()
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__valueAsString
fn serialize(value: AngleValue) -> Utf16String {
    // 2. Let string be an empty string.
    let mut string = String::new();

    // 3. Let factor be value's numeric factor, if it is an <angle>, or value itself it is a <number>.
    // 4. Append to string an implementation specific string that, if parsed as a <number> using CSS syntax, would
    //    return the number value closest to factor, given the implementation's supported real number precision.
    serialize_a_number(&mut string, f64::from(value.factor));

    // 5. If value is an <angle>, then append to string the canonical spelling of value's unit.
    if let Some(unit) = value.unit {
        string.push_str(unit.name());
    }

    // 6. Return string.
    Utf16String::from_utf8(&string)
}

fn angle_unit_for_unit_type(unit_type: u16) -> Option<AngleUnit> {
    match unit_type {
        SVG_ANGLETYPE_DEG => Some(AngleUnit::Deg),
        SVG_ANGLETYPE_RAD => Some(AngleUnit::Rad),
        SVG_ANGLETYPE_GRAD => Some(AngleUnit::Grad),
        _ => None,
    }
}

// Every SVGAngle object operates in one of two modes. It can:
#[derive(Trace)]
enum Source {
    // 1. reflect the base value of a reflected animatable attribute (being exposed through the baseVal member of an
    //    SVGAnimatedAngle),
    ReflectedAttribute {
        element: CppElement,
        #[gc(untraced)]
        name: Utf16FlyString,
    },
    // 2. be detached, which is the case for SVGAngle objects created with createSVGAngle.
    Detached(#[gc(untraced)] Cell<AngleValue>),
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAngle
#[derive(Trace)]
pub(crate) struct SVGAngle {
    source: Source,
    // https://svgwg.org/svg2-draft/types.html#ReadOnlyAngle
    read_only: bool,
}

impl Wrappable for SVGAngle {}

impl SVGAngle {
    fn internal_value(&self) -> AngleValue {
        match &self.source {
            // NB: The value of a reflected attribute that is not present or invalid is its initial value. The only
            //     attribute reflected by an SVGAngle is orient, whose initial value is 0.
            Source::ReflectedAttribute { element, name } => element
                .get_attribute_ns(None, name)
                .and_then(|value| parse(&value))
                .unwrap_or_default(),
            Source::Detached(value) => value.get(),
        }
    }

    fn set_internal_value(&self, value: AngleValue) {
        match &self.source {
            // https://svgwg.org/svg2-draft/types.html#TermReserialize
            Source::ReflectedAttribute { element, name } => element.set_attribute_value(name, serialize(value)),
            Source::Detached(source) => source.set(value),
        }
    }

    fn ensure_not_read_only(&self) -> WebIdlResult<()> {
        if self.read_only {
            return Err(Exception::Dom(
                "NoModificationAllowedError",
                Utf16String::from_ascii(b"Cannot modify a read-only SVGAngle"),
            ));
        }
        Ok(())
    }

    fn degrees(&self) -> f32 {
        // 1. Let value be the SVGAngle's value.
        let value = self.internal_value();

        // 2. If value is a <number>, return that number.
        let Some(unit) = value.unit else {
            return value.factor;
        };

        // 3. Return the result of converting value to an angle in degrees.
        (unit.ratio_to_degrees() * f64::from(value.factor)) as f32
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__unitType
    pub(crate) fn unit_type(&self, _: &mut CallContext) -> WebIdlResult<u16> {
        // 1. If the SVGAngle's value is a unitless <number> or a <length> with a deg, rad or grad unit, then return the
        //    corresponding constant value from the angle unit type table above.
        Ok(match self.internal_value().unit {
            None => SVG_ANGLETYPE_UNSPECIFIED,
            Some(AngleUnit::Deg) => SVG_ANGLETYPE_DEG,
            Some(AngleUnit::Rad) => SVG_ANGLETYPE_RAD,
            Some(AngleUnit::Grad) => SVG_ANGLETYPE_GRAD,
            // 2. Otherwise, return SVG_ANGLETYPE_UNKNOWN.
            Some(AngleUnit::Turn) => SVG_ANGLETYPE_UNKNOWN,
        })
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__value
    pub(crate) fn value(&self, _: &mut CallContext) -> WebIdlResult<f32> {
        Ok(self.degrees())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__value
    pub(crate) fn set_value(&self, _: &mut CallContext, value: f32) -> WebIdlResult<()> {
        // 1. If the SVGAngle object is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. Let value be the value being assigned to value.
        // 3. Set the SVGAngle's value to a <number> whose value is value.
        // 4. If the SVGAngle reflects the base value of a reflected attribute, then reserialize the reflected attribute.
        self.set_internal_value(AngleValue {
            factor: value,
            unit: None,
        });
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__valueInSpecifiedUnits
    pub(crate) fn value_in_specified_units(&self, _: &mut CallContext) -> WebIdlResult<f32> {
        // 1. Let value be the SVGAngle's value.
        // 2. If value is a <number>, return that number.
        // 3. Otherwise, value is an <angle> value. Return the numeric factor before its unit.
        Ok(self.internal_value().factor)
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__valueInSpecifiedUnits
    pub(crate) fn set_value_in_specified_units(&self, _: &mut CallContext, value: f32) -> WebIdlResult<()> {
        // 1. If the SVGAngle object is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. Let value be the value being assigned to valueInSpecifiedUnits.
        // 3. If the SVGAngle's value is a <number>, then update its value to value.
        // 4. Otherwise, if the SVGAngle's value is an <angle>, then update its numeric factor to value.
        let mut new_value = self.internal_value();
        new_value.factor = value;

        // 5. If the SVGAngle reflects the base value of a reflected attribute or reflects an element of the base value
        //    of a reflected attribute, then reserialize the reflected attribute.
        self.set_internal_value(new_value);
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__valueAsString
    pub(crate) fn value_as_string(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        // 1. Let value be the SVGAngle's value.
        Ok(serialize(self.internal_value()))
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__valueAsString
    pub(crate) fn set_value_as_string(&self, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
        // 1. If the SVGAngle object is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. Let value be the value being assigned to valueAsString.
        // 3. Parse value using the CSS syntax [ <number> | <angle> ].
        let parsed_value = parse(&value);

        // 4. If parsing failed, then throw a SyntaxError.
        let Some(parsed_value) = parsed_value else {
            return Err(Exception::syntax_error(Utf16String::from_ascii(
                b"Failed to parse value as a <number> or <angle>",
            )));
        };

        // 5. Otherwise, parsing succeeded. Set SVGAngle's value to the parsed value.
        // 6. If the SVGAngle reflects the base value of a reflected attribute or reflects an element of the base value
        //    of a reflected attribute, then reserialize the reflected attribute.
        self.set_internal_value(parsed_value);
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__newValueSpecifiedUnits
    pub(crate) fn new_value_specified_units(
        &self,
        _: &mut CallContext,
        unit_type: u16,
        value_in_specified_units: f32,
    ) -> WebIdlResult<()> {
        // 1. If the SVGAngle object is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. If unitType is SVG_ANGLETYPE_UNKNOWN or is a value that does not appear in the angle unit type table
        //    above, then throw a NotSupportedError.
        if unit_type == SVG_ANGLETYPE_UNKNOWN || unit_type > SVG_ANGLETYPE_GRAD {
            return Err(not_supported_error());
        }

        // 3. Set SVGAngle's value depending on the value of unitType:
        //    SVG_ANGLETYPE_UNSPECIFIED: a <number> whose value is valueInSpecifiedUnits
        //    anything else: an <angle> whose numeric factor is valueInSpecifiedUnits and whose unit is as indicated by
        //    the angle unit type table above
        // 4. If the SVGAngle reflects the base value of a reflected attribute or reflects an element of the base value
        //    of a reflected attribute, then reserialize the reflected attribute.
        self.set_internal_value(AngleValue {
            factor: value_in_specified_units,
            unit: angle_unit_for_unit_type(unit_type),
        });
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAngle__convertToSpecifiedUnits
    pub(crate) fn convert_to_specified_units(&self, _: &mut CallContext, unit_type: u16) -> WebIdlResult<()> {
        // 1. If the SVGAngle object is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. If unitType is SVG_ANGLETYPE_UNKNOWN or is a value that does not appear in the angle unit type table
        //    above, then throw a NotSupportedError.
        if unit_type == SVG_ANGLETYPE_UNKNOWN || unit_type > SVG_ANGLETYPE_GRAD {
            return Err(not_supported_error());
        }

        // 3. Let degrees be the value that would be returned from the value member.
        let degrees = self.degrees();

        // 4. If unitType is SVG_ANGLETYPE_UNSPECIFIED, then:
        if unit_type == SVG_ANGLETYPE_UNSPECIFIED {
            // 1. Set the SVGAngle's value to a <number> whose value is degrees.
            self.set_internal_value(AngleValue {
                factor: degrees,
                unit: None,
            });
        }
        // 5. Otherwise:
        else {
            // 1. Set the SVGAngle's value to the result of converting degrees to an <angle> with the unit found by
            //    looking up unitType in the angle unit type table above.
            let unit = angle_unit_for_unit_type(unit_type).expect("the unit type is one of an angle unit");
            self.set_internal_value(AngleValue {
                factor: (f64::from(degrees) * unit.ratio_from_degrees()) as f32,
                unit: Some(unit),
            });
        }

        // 6. If the SVGAngle reflects the base value of a reflected attribute or reflects an element of the base value
        //    of a reflected attribute, then reserialize the reflected attribute.
        // NB: This happens as part of setting the value above.
        Ok(())
    }
}

fn not_supported_error() -> Exception {
    Exception::Dom(
        "NotSupportedError",
        Utf16String::from_ascii(b"Unsupported angle unit type"),
    )
}

/// An SVGAngle that reflects the attribute with the name of the element.
pub(crate) fn create_reflected_attribute(
    vm: &Vm,
    element: CppElement,
    name: Utf16FlyString,
    read_only: bool,
) -> Ref<SVGAngle> {
    allocate(vm, |_| SVGAngle {
        source: Source::ReflectedAttribute { element, name },
        read_only,
    })
}

/// A new, detached SVGAngle whose value is the unitless <number> 0, as createSVGAngle() creates.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_angle_create_detached(vm: &Vm) -> *mut c_void {
    cell_into_abi(allocate(vm, |_| SVGAngle {
        source: Source::Detached(Cell::new(AngleValue::default())),
        read_only: false,
    }))
}

/// The valueAsString of the SVGAngle that `angle` is, with a reference of its own.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_angle_value_as_string(angle: &InterfaceCell) -> usize {
    serialize(angle.implementation::<SVGAngle>().internal_value()).into_raw()
}
