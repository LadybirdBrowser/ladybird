/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGLength, https://svgwg.org/svg2-draft/types.html#InterfaceSVGLength

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::typed_om::{DimensionType, dimension_for_unit, serialize_a_number_with_six_fraction_digits};

use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::svg_length_list::SVGLengthList;
use crate::svg::svg_list::reserialize_reflected_attribute;

unsafe extern "C" {
    fn web_svg_animated_length(element: *mut c_void, name: usize) -> usize;
    fn web_svg_length_parse(text: usize, out_value: *mut LengthValue, out_serialization: *mut usize) -> u8;
    fn web_svg_length_value(
        element: *mut c_void,
        directionality: Directionality,
        scalar_value: *const LengthValue,
        text: usize,
        out_value: *mut f32,
    ) -> bool;
    fn web_svg_length_convert_px_to_specified_units(
        element: *mut c_void,
        directionality: Directionality,
        value: f32,
        target: *const LengthValue,
        out_value: *mut LengthValue,
    ) -> bool;
    fn web_svg_length_serialize_non_scalar_value(text: usize) -> usize;
}

const SVG_LENGTHTYPE_UNKNOWN: u16 = 0;
const SVG_LENGTHTYPE_NUMBER: u16 = 1;
const SVG_LENGTHTYPE_PERCENTAGE: u16 = 2;
const SVG_LENGTHTYPE_PC: u16 = 10;

/// The units of the length unit type table, from SVG_LENGTHTYPE_EMS on.
const LENGTH_UNIT_TYPE_UNITS: [&str; 8] = ["em", "ex", "px", "cm", "mm", "in", "pt", "pc"];

/// The directionality of an SVGLength, as SVG::SVGLength::Directionality has it.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Directionality {
    Horizontal,
    Vertical,
    Unspecified,
}

/// What a scalar value is, as SVG::SVGLengthValue::Kind has it.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum LengthKind {
    Number,
    Length,
    Percentage,
}

/// A plain <number> | <length> | <percentage> value, as LibWeb's SVG::SVGLengthValue has it. The unit is a
/// CSS::LengthUnit, which only a <length> has.
#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
pub(crate) struct LengthValue {
    kind: LengthKind,
    unit: u8,
    value: f64,
}

const _: () = assert!(
    size_of::<LengthValue>() == 16
        && core::mem::offset_of!(LengthValue, kind) == 0
        && core::mem::offset_of!(LengthValue, unit) == 1
        && core::mem::offset_of!(LengthValue, value) == 8
);

impl LengthValue {
    pub(crate) fn new(kind: LengthKind, unit: u8, value: f64) -> Self {
        Self { kind, unit, value }
    }

    /// The percentage `value`, as SVG::SVGLengthValue::percentage() makes it.
    pub(crate) fn percentage(value: f64) -> Self {
        Self::new(LengthKind::Percentage, length_unit("px"), value)
    }

    /// The number `value`, as SVG::SVGLengthValue::number() makes it.
    pub(crate) fn number(value: f64) -> Self {
        Self::new(LengthKind::Number, 0, value)
    }

    fn unit_name(self) -> &'static str {
        DimensionType::Length.unit_name(self.unit)
    }

    /// Serializes exactly as the equivalent number, length or percentage style value would.
    fn serialize(self) -> Utf16String {
        let mut string = String::new();
        // NB: The reflected attribute is parsed back into the length, so it keeps the precision of six fraction
        //     digits.
        serialize_a_number_with_six_fraction_digits(&mut string, self.value);
        match self.kind {
            LengthKind::Number => {}
            LengthKind::Length => string.push_str(self.unit_name()),
            LengthKind::Percentage => string.push('%'),
        }
        Utf16String::from_utf8(&string)
    }
}

/// The value of an SVGLength: a scalar value, or the text of a non-scalar value (a math function or a tree counting
/// function), which always parses.
#[derive(Clone)]
pub(crate) enum InternalValue {
    Scalar(LengthValue),
    NonScalar(Utf16String),
}

impl InternalValue {
    fn scalar(&self) -> Option<LengthValue> {
        match self {
            Self::Scalar(value) => Some(*value),
            Self::NonScalar(_) => None,
        }
    }

    fn serialize(&self) -> Utf16String {
        match self {
            Self::Scalar(value) => value.serialize(),
            // SAFETY: The text is lent for the call, and the caller adopts the serialization.
            Self::NonScalar(text) => unsafe {
                Utf16String::from_raw_owned(web_svg_length_serialize_non_scalar_value(text.raw_identity()))
            },
        }
    }
}

/// The result of parsing a value using the CSS syntax [ <number> | <length> | <percentage> ], given whether to
/// serialize a non-scalar value.
enum Parsed {
    Failure,
    Scalar(LengthValue),
    NonScalar(Option<Utf16String>),
}

fn parse(text: &Utf16String, serialize_non_scalar_value: bool) -> Parsed {
    let mut value = LengthValue::number(0.0);
    let mut serialization = 0;
    let out_serialization = if serialize_non_scalar_value {
        &raw mut serialization
    } else {
        core::ptr::null_mut()
    };
    // SAFETY: The text is lent for the call, and the value and the serialization outlive it.
    match unsafe { web_svg_length_parse(text.raw_identity(), &raw mut value, out_serialization) } {
        0 => Parsed::Failure,
        1 => Parsed::Scalar(value),
        // SAFETY: The caller adopts the serialization.
        _ => {
            Parsed::NonScalar(serialize_non_scalar_value.then(|| unsafe { Utf16String::from_raw_owned(serialization) }))
        }
    }
}

fn is_container_relative(unit: &str) -> bool {
    // NB: Every container-relative unit, and only those, begins with "cq".
    unit.starts_with("cq")
}

pub(crate) fn length_unit(name: &str) -> u8 {
    let Some((DimensionType::Length, unit)) = dimension_for_unit(name) else {
        unreachable!("{name} is a length unit");
    };
    unit
}

fn read_only_error() -> Exception {
    Exception::Dom(
        "NoModificationAllowedError",
        Utf16String::from_ascii(b"Cannot modify value of read-only SVGLength"),
    )
}

fn unsupported_unit_type_error() -> Exception {
    Exception::Dom(
        "NotSupportedError",
        Utf16String::from_ascii(b"Unsupported SVGLength unit type"),
    )
}

// Every SVGLength object operates in one of four modes. It can:
#[derive(Trace)]
enum Source {
    // 1. reflect the base value of a reflected animatable attribute (being exposed through the baseVal member of an
    //    SVGAnimatedLength),
    ReflectedAttribute {
        #[gc(untraced)]
        name: Utf16FlyString,
        #[gc(untraced)]
        default_value: LengthValue,
    },

    // 2. reflect a presentation attribute value (such as by SVGRectElement.width.baseVal),
    // AD-HOC: This mode isn't used anywhere so we don't implement it - see https://github.com/w3c/svgwg/issues/1153

    // 3. reflect an element of the base value of a reflected animatable attribute (being exposed through the methods on
    //    the baseVal member of an SVGAnimatedLengthList), or
    // NB: Such a length holds its value like a detached one, and additionally has the list it is an element of.

    // 4. be detached, which is the case for SVGLength objects created with createSVGLength.
    // NB: Scalar values live here as plain data; non-scalar values (math functions, tree counting functions) as their
    //     canonical serialization, reparsed on demand.
    Detached(#[gc(untraced)] RefCell<InternalValue>),
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGLength
#[derive(Trace)]
pub(crate) struct SVGLength {
    // An SVGLength object can be associated with a particular element, as well as being designated with a
    // directionality: horizontal, vertical or unspecified.
    element: GcRefCell<Option<CppElement>>,
    #[gc(untraced)]
    directionality: Cell<Directionality>,
    source: Source,
    // The list this length is an element of, if it reflects an element of the base value of a reflected attribute.
    list: GcRefCell<Option<Ref<SVGLengthList>>>,
    // https://svgwg.org/svg2-draft/types.html#ReadOnlyLength
    read_only: Cell<bool>,
}

impl Wrappable for SVGLength {}

impl SVGLength {
    /// A new, detached SVGLength with the value.
    pub(crate) fn create_detached(vm: &Vm, value: InternalValue) -> Ref<Self> {
        allocate(vm, |_| Self {
            element: GcRefCell::new(None),
            directionality: Cell::new(Directionality::Unspecified),
            source: Source::Detached(RefCell::new(value)),
            list: GcRefCell::new(None),
            read_only: Cell::new(false),
        })
    }

    /// A new SVGLength that reflects the base value of the attribute of the element.
    pub(crate) fn create_reflected_attribute(
        vm: &Vm,
        element: CppElement,
        name: Utf16FlyString,
        directionality: Directionality,
        default_value: LengthValue,
        read_only: bool,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            element: GcRefCell::new(Some(element)),
            directionality: Cell::new(directionality),
            source: Source::ReflectedAttribute { name, default_value },
            list: GcRefCell::new(None),
            read_only: Cell::new(read_only),
        })
    }

    /// A new, detached SVGLength whose value is the unitless <number> 0.
    pub(crate) fn create_detached_number(vm: &Vm) -> Ref<Self> {
        Self::create_detached(vm, InternalValue::Scalar(LengthValue::number(0.0)))
    }

    /// Creates a detached, writable SVGLength that has the same value as this one.
    pub(crate) fn create_detached_copy(&self, vm: &Vm) -> Ref<Self> {
        let value = match self.internal_value() {
            InternalValue::Scalar(value) => InternalValue::Scalar(value),
            value @ InternalValue::NonScalar(_) => InternalValue::NonScalar(value.serialize()),
        };
        Self::create_detached(vm, value)
    }

    pub(crate) fn is_detached(&self) -> bool {
        self.list.borrow().is_none() && matches!(self.source, Source::Detached(_))
    }

    // https://svgwg.org/svg2-draft/types.html#TermAttach
    pub(crate) fn attach(
        &self,
        vm: &Vm,
        list: Ref<SVGLengthList>,
        element: CppElement,
        directionality: Directionality,
        read_only: bool,
    ) {
        // Associate the SVGLength with the element that the list interface object is associated with and set its
        // directionality to that specified by the attribute being reflected. Additionally, depending on which IDL
        // attribute the list interface object is reflected through:
        // baseVal: Set the SVGLength to reflect an element of the base value.
        // animVal: Set the SVGLength to reflect an element of the base value. Set the SVGLength to be read only.
        assert!(matches!(self.source, Source::Detached(_)));
        *self.list.borrow_mut(vm) = Some(list);
        *self.element.borrow_mut(vm) = Some(element);
        self.directionality.set(directionality);
        self.read_only.set(read_only);
    }

    // https://svgwg.org/svg2-draft/types.html#TermDetach
    pub(crate) fn detach(&self, vm: &Vm) {
        // Set the SVGLength to no longer be associated with any element. If the SVGLength is read only, set it to be no
        // longer read only. Set the SVGLength to have unspecified directionality.
        assert!(matches!(self.source, Source::Detached(_)));
        *self.list.borrow_mut(vm) = None;
        *self.element.borrow_mut(vm) = None;
        self.read_only.set(false);
        self.directionality.set(Directionality::Unspecified);
    }

    /// Sets the value when the list this length belongs to is synchronized with its reflected attribute.
    pub(crate) fn set_value_from_reflected_attribute(&self, value: LengthValue) {
        let Source::Detached(stored_value) = &self.source else {
            unreachable!("only a length in a list is synchronized");
        };
        *stored_value.borrow_mut() = InternalValue::Scalar(value);
    }

    fn element_ptr(&self) -> *mut c_void {
        self.element
            .borrow()
            .as_ref()
            .map_or(core::ptr::null_mut(), CppElement::as_ptr)
    }

    // An SVGLength object maintains an internal <length> or <percentage> or <number> value, which is called its value.
    pub(crate) fn internal_value(&self) -> InternalValue {
        match &self.source {
            Source::ReflectedAttribute { name, default_value } => {
                // NB: All attribute reflecting lengths should have an associated element
                let element = self.element.borrow();
                let element = element.as_ref().expect("a reflecting length has an associated element");

                // FIXME: Respect attribute namespaces
                let animated = self
                    .read_only
                    .get()
                    .then(|| {
                        // SAFETY: The reflecting length keeps its element and attribute name alive for the call.
                        unsafe { web_svg_animated_length(self.element_ptr(), name.raw_identity()) }
                    })
                    .filter(|&value| value != 0)
                    .map(|value| {
                        // SAFETY: The host transferred ownership of the serialized value.
                        unsafe { Utf16String::from_raw_owned(value) }
                    });
                let Some(attribute_value) = animated.or_else(|| element.get_attribute(name)) else {
                    return InternalValue::Scalar(*default_value);
                };
                match parse(&attribute_value, false) {
                    Parsed::Failure => InternalValue::Scalar(*default_value),
                    Parsed::Scalar(value) => InternalValue::Scalar(value),
                    Parsed::NonScalar(_) => InternalValue::NonScalar(attribute_value),
                }
            }
            Source::Detached(value) => value.borrow().clone(),
        }
    }

    /// Sets the value to the new value, as the setters of the members of SVGLength do.
    fn set_internal_value(&self, new_value: InternalValue) {
        // NB: Modes other than DetachedSource have their value set implicitly when reserializing the reflected
        //     attribute.
        if let Source::Detached(value) = &self.source {
            *value.borrow_mut() = new_value;
        }
    }

    /// Reserializes the reflected attribute, where the SVGLength reflects the base value of a reflected attribute or
    /// reflects an element of the base value of a reflected attribute, after its value changed to the value with the
    /// serialization.
    fn reserialize_reflected_attribute(&self, vm: &Vm, serialization: impl FnOnce() -> Utf16String) {
        let list = *self.list.borrow();
        if let Some(list) = list {
            reserialize_reflected_attribute(&list, vm);
        }
        if let Source::ReflectedAttribute { name, .. } = &self.source {
            // NB: All attribute reflecting lengths should have an associated element
            let element = self.element.borrow().clone();
            let element = element.expect("a reflecting length has an associated element");
            element.set_attribute_value(name, serialization());
        }
    }

    /// https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__value, on getting.
    pub(crate) fn value_steps(&self) -> WebIdlResult<f32> {
        // 1. Let value be the SVGLength's value.
        let value = self.internal_value();

        // 2. If value is a <number>, return that number.
        // AD-HOC: We only return literal numbers here, non-literal values (e.g. math and tree counting functions) are
        //         returned once they have been absolutized in step 4.
        if let Some(scalar) = value.scalar()
            && scalar.kind == LengthKind::Number
        {
            return Ok(scalar.value as f32);
        }

        // NB: LibWeb runs the remaining steps.
        let scalar = value.scalar();
        let text = match &value {
            InternalValue::NonScalar(text) => text.raw_identity(),
            InternalValue::Scalar(_) => 0,
        };
        let mut result = 0.0;
        // SAFETY: The element is live, the text is lent for the call, and the result outlives it.
        let converted = unsafe {
            web_svg_length_value(
                self.element_ptr(),
                self.directionality.get(),
                scalar.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
                text,
                &raw mut result,
            )
        };
        if !converted {
            // AD-HOC: Chrome raises an error rather than returning 0 so we do the same here.
            return Err(Exception::Dom("NotSupportedError", Utf16String::default()));
        }
        Ok(result)
    }

    /// The value of `value` px converted to the kind and unit of the target value.
    fn convert_px_to_specified_units(&self, value: f32, target: LengthValue) -> WebIdlResult<LengthValue> {
        let mut new_value = LengthValue::number(0.0);
        // SAFETY: The element is live, and the target and the new value outlive the call.
        let converted = unsafe {
            web_svg_length_convert_px_to_specified_units(
                self.element_ptr(),
                self.directionality.get(),
                value,
                &raw const target,
                &raw mut new_value,
            )
        };
        if !converted {
            return Err(Exception::Dom(
                "NotSupportedError",
                Utf16String::from_ascii(b"Cannot convert to relative length without an associated element"),
            ));
        }
        Ok(new_value)
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__value
    pub(crate) fn value(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        self.value_steps()
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGLength__value
    pub(crate) fn set_value(&self, cx: &BrandedCallContext<'_>, value: f32) -> WebIdlResult<()> {
        // 1. If the SVGLength object is read only, then throw a NoModificationAllowedError.
        if self.read_only.get() {
            return Err(read_only_error());
        }

        // 2. Let value be the value being assigned to value.

        // AD-HOC: Other browsers set the value to the equivalent value using the existing value's unit (i.e. if the
        //         existing value is 1em and the value is set to 32, with a font-size of 16px, the new value is 2em) - the
        //         exception is if the old value is non-scalar (e.g. calc) or is a container unit in which case it is
        //         always set to a number.
        let target_unit = match self.internal_value().scalar() {
            Some(scalar) if scalar.kind == LengthKind::Length && is_container_relative(scalar.unit_name()) => {
                LengthValue::number(0.0)
            }
            Some(scalar) => scalar,
            None => LengthValue::number(0.0),
        };

        let new_value = self.convert_px_to_specified_units(value, target_unit)?;

        // 3. Set the SVGLength's value to a <number> whose value is value.
        self.set_internal_value(InternalValue::Scalar(new_value));

        // 4. If the SVGLength reflects the base value of a reflected attribute, reflects a presentation attribute, or
        //    reflects an element of the base value of a reflected attribute, then reserialize the reflected attribute.
        // FIXME: Implement this for "reflects a presentation attribute" if/when we support that mode.
        self.reserialize_reflected_attribute(cx.vm(), || new_value.serialize());
        Ok(())
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__unitType
    pub(crate) fn unit_type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // 1. If the SVGLength's value is a unitless <number>, a <percentage>, or a <length> with an em, ex, px, cm, mm,
        //    in, pt or pc unit, then return the corresponding constant value from the length unit type table above.
        if let Some(scalar) = self.internal_value().scalar() {
            match scalar.kind {
                LengthKind::Number => return Ok(SVG_LENGTHTYPE_NUMBER),
                LengthKind::Percentage => return Ok(SVG_LENGTHTYPE_PERCENTAGE),
                LengthKind::Length => {
                    if let Some(index) = LENGTH_UNIT_TYPE_UNITS
                        .iter()
                        .position(|unit| *unit == scalar.unit_name())
                    {
                        return Ok(SVG_LENGTHTYPE_PERCENTAGE + 1 + index as u16);
                    }
                }
            }
        }

        // 2. Otherwise, return SVG_LENGTHTYPE_UNKNOWN.
        Ok(SVG_LENGTHTYPE_UNKNOWN)
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__valueInSpecifiedUnits
    pub(crate) fn value_in_specified_units(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        // On getting valueInSpecifiedUnits, the following steps are run:

        // 1. Let value be the SVGLength's value.
        // 2. If value is a <number>, return that number.
        // 3. Otherwise, if value is a <percentage> or any scalar <length> value, return the numeric factor before its
        //    unit.
        if let Some(scalar) = self.internal_value().scalar() {
            return Ok(scalar.value as f32);
        }

        // 4. Otherwise, return 0.
        Ok(0.0)

        // NOTE: Thus valueInSpecifiedUnits would return 12 for both '12%' and 12em, but 0 would be returned for
        //       non-scalar values like calc(12px + 5%).
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__valueInSpecifiedUnits
    pub(crate) fn set_value_in_specified_units(&self, cx: &BrandedCallContext<'_>, value: f32) -> WebIdlResult<()> {
        // On setting valueInSpecifiedUnits, the following steps are run:

        let existing_value = self.internal_value();

        // 1. If the SVGLength object is read only, then throw a NoModificationAllowedError.
        if self.read_only.get() {
            return Err(read_only_error());
        }

        // 2. Let value be the value being assigned to valueInSpecifiedUnits.
        let value = f64::from(value);

        let new_value = match existing_value.scalar() {
            // 3. If the SVGLength's value is a <number>, then update its value to value.
            // 4. Otherwise, if the SVGLength's value is a <percentage> or a scalar-valued <length>, then update its
            //    numeric factor to value.
            Some(scalar) => LengthValue { value, ..scalar },
            // 5. Otherwise, the SVGLength's value is of some other type. Set it to a <number> whose value is value.
            None => LengthValue::number(value),
        };
        self.set_internal_value(InternalValue::Scalar(new_value));

        // 6. If the SVGLength reflects the base value of a reflected attribute or reflects an element of the base value
        //    of a reflected attribute, then reserialize the reflected attribute.
        // FIXME: Should this also happen for "reflects a presentation attribute" as we do with set_value()?
        self.reserialize_reflected_attribute(cx.vm(), || new_value.serialize());
        Ok(())
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__valueAsString
    pub(crate) fn value_as_string(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.value_as_string_steps())
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__valueAsString
    pub(crate) fn value_as_string_steps(&self) -> Utf16String {
        // On getting valueAsString, the following steps are run:

        // 1. Let value be the SVGLength's value.

        // 2. Let string be an empty string.

        // 3. If value is a <number>, <percentage> or scalar <length> value, then:
        //    1. Let factor be value's numeric factor, if it is a <percentage> or <length>, or value itself it is a
        //       <number>.
        //    2. Append to string an implementation specific string that, if parsed as a <number> using CSS syntax,
        //       would return the number value closest to factor, given the implementation's supported real number
        //       precision.
        //    3. If value is a <percentage> then append to string a single U+0025 PERCENT SIGN character.
        //    4. Otherwise, if value is a <length>, then append to string the canonical spelling of value's unit.
        //    5. Return string.

        // 6. Otherwise, return an implementation specific string that, if parsed as a <length>, would return the
        //    closest length value to value, given the implementation's supported real number precision.

        // AD-HOC: We can achieve the same functionality by just serializing the internal value to a string.
        self.internal_value().serialize()
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__valueAsString
    pub(crate) fn set_value_as_string(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        // On setting valueAsString, the following steps are run:

        // 1. If the SVGLength object is read only, then throw a NoModificationAllowedError.
        if self.read_only.get() {
            return Err(read_only_error());
        }

        // 2. Let value be the value being assigned to valueAsString.

        // 3. Parse value using the CSS syntax [ <number> | <length> | <percentage> ].
        let (new_value, serialization) = match parse(&value, true) {
            // 4. If parsing failed, then throw a SyntaxError.
            Parsed::Failure => {
                return Err(Exception::syntax_error(Utf16String::from_ascii(
                    b"Failed to parse value as a <number>, <length> or <percentage>",
                )));
            }
            Parsed::Scalar(value) => (InternalValue::Scalar(value), None),
            Parsed::NonScalar(serialization) => {
                let serialization = serialization.expect("the serialization was asked for");
                (InternalValue::NonScalar(serialization.clone()), Some(serialization))
            }
        };

        // 5. Otherwise, parsing succeeded. Set SVGLength's value to the parsed value.
        self.set_internal_value(new_value.clone());

        // 6. If the SVGLength reflects the base value of a reflected attribute or reflects an element of the base value
        //    of a reflected attribute, then reserialize the reflected attribute.
        // FIXME: Should this also happen for "reflects a presentation attribute" as we do with set_value()?
        self.reserialize_reflected_attribute(cx.vm(), || match (serialization, &new_value) {
            (Some(serialization), _) => serialization,
            (None, value) => value.serialize(),
        });
        Ok(())
    }

    /// The value of the length unit type, for a unit type other than SVG_LENGTHTYPE_UNKNOWN in the length unit type
    /// table.
    fn value_for_unit_type(unit_type: u16, value: f64) -> LengthValue {
        match unit_type {
            SVG_LENGTHTYPE_NUMBER => LengthValue::number(value),
            SVG_LENGTHTYPE_PERCENTAGE => LengthValue::new(LengthKind::Percentage, 0, value),
            _ => LengthValue::new(
                LengthKind::Length,
                length_unit(LENGTH_UNIT_TYPE_UNITS[usize::from(unit_type - SVG_LENGTHTYPE_PERCENTAGE - 1)]),
                value,
            ),
        }
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__newValueSpecifiedUnits
    pub(crate) fn new_value_specified_units(
        &self,
        cx: &BrandedCallContext<'_>,
        unit_type: u16,
        value_in_specified_units: f32,
    ) -> WebIdlResult<()> {
        // The newValueSpecifiedUnits method is used to set the SVGLength's value in a typed manner. When
        // newValueSpecifiedUnits(unitType, valueInSpecifiedUnits) is called, the following steps are run:
        //
        // 1. If the SVGLength object is read only, then throw a NoModificationAllowedError.
        if self.read_only.get() {
            return Err(read_only_error());
        }

        // 2. If unitType is SVG_LENGTHTYPE_UNKNOWN or is a value that does not appear in the length unit type table
        //    above, then throw a NotSupportedError.
        if unit_type == SVG_LENGTHTYPE_UNKNOWN || unit_type > SVG_LENGTHTYPE_PC {
            return Err(unsupported_unit_type_error());
        }

        // 3. Set SVGLength's value depending on the value of unitType:
        // - SVG_LENGTHTYPE_NUMBER
        //     a <number> whose value is valueInSpecifiedUnits
        // - SVG_LENGTHTYPE_PERCENTAGE
        //     a <percentage> whose numeric factor is valueInSpecifiedUnits
        // - anything else
        //     a <length> whose numeric factor is valueInSpecifiedUnits and whose unit is as indicated by the length unit
        //     type table above
        let new_value = Self::value_for_unit_type(unit_type, f64::from(value_in_specified_units));
        self.set_internal_value(InternalValue::Scalar(new_value));

        // 4. If the SVGLength reflects the base value of a reflected attribute or reflects an element of the base value
        //    of a reflected attribute, then reserialize the reflected attribute.
        // FIXME: Should this also happen for "reflects a presentation attribute" as we do with set_value()?
        self.reserialize_reflected_attribute(cx.vm(), || new_value.serialize());
        Ok(())
    }

    // https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__convertToSpecifiedUnits
    pub(crate) fn convert_to_specified_units(&self, cx: &BrandedCallContext<'_>, unit_type: u16) -> WebIdlResult<()> {
        // 1. If the SVGLength object is read only, then throw a NoModificationAllowedError.
        if self.read_only.get() {
            return Err(read_only_error());
        }

        // 2. If unitType is SVG_LENGTHTYPE_UNKNOWN or is a value that does not appear in the length unit type table
        //    above, then throw a NotSupportedError.
        if unit_type == SVG_LENGTHTYPE_UNKNOWN || unit_type > SVG_LENGTHTYPE_PC {
            return Err(unsupported_unit_type_error());
        }

        // 3. Let absolute be the value that would be returned from the value member.
        let absolute = self.value_steps()?;

        // 4. If unitType is SVG_LENGTHTYPE_NUMBER, then:
        //    1. Set the SVGLength's value to a <number> whose value is absolute.

        // 5. Otherwise, if unitType is SVG_LENGTHTYPE_PERCENTAGE, then:
        //    1. Let viewport size be a basis to resolve percentages against, based on the SVGLength's associated
        //       element and directionality:
        //    2. Set the SVGLength's value to the result of converting absolute to a <percentage>, using viewport size
        //       as the percentage basis.

        // 6. Otherwise, if unitType is SVG_LENGTHTYPE_EMS or SVG_LENGTHTYPE_EXS, then:
        //    1. Let font size be a basis to resolve font size values against, based on the SVGLength's associated
        //       element:
        //    2. Set the SVGLength's value to the result of converting absolute to a <length> with an em or ex unit
        //       (depending on unitType), using font size as the font-size basis.

        // 7. Otherwise:
        //    1. Set the SVGLength's value to the result of converting absolute to a <length> with the unit found by
        //       looking up unitType in the length unit type table above.

        // AD-HOC: We implement this out of line since it's also used in an set_value
        let target_unit = Self::value_for_unit_type(unit_type, 0.0);
        let new_value = self.convert_px_to_specified_units(absolute, target_unit)?;
        self.set_internal_value(InternalValue::Scalar(new_value));

        // 8. If the SVGLength reflects the base value of a reflected attribute or reflects an element of the base value
        //    of a reflected attribute, then reserialize the reflected attribute.
        // FIXME: Should this also happen for "reflects a presentation attribute" as we do with set_value()?
        self.reserialize_reflected_attribute(cx.vm(), || new_value.serialize());
        Ok(())
    }
}
