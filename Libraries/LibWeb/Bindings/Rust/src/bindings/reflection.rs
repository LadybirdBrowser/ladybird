/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The IDL attributes of the element interfaces and of ElementInternals that reflect a content attribute,
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
//!
//! The generated bindings describe each in a line of the table REFLECTED_ATTRIBUTES, and its getter and setter are
//! reflected_getter() and reflected_setter() for its number in the table, which the compiler specializes for the
//! attribute: the type, the content attribute and the interface are constants of each. The C++ bindings define the
//! attribute on its interface prototype object through web_rust_define_reflected_attribute(), at its place among the
//! members of the interface.
//!
//! The getters and setters do what LibWeb's C++ bindings do for the same attributes, whose reflection they replace.

use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};
use libjs_rust::api::{
    Array, Gc, IntegrityLevel, MarkedVec, Must, Object, PrimitiveString, PropertyKey, RawNativeFunctionPointer, Realm,
    ThrowCompletionOr, Value, Vm,
};
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute as ContentAttribute};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::strings::StringField;

use crate::bindings::conversions::{
    UsvString, sequence_from_js, to_dom_string, to_dom_string_treating_null_as_empty, to_long, to_unsigned_long,
    to_usv_string,
};
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::dom_node::{DomNode, this_node, to_dom_node, wrap_node, wrap_wrappable};
use crate::bindings::generated::reflected_attributes::{REFLECTED_ATTRIBUTE_ACCESSORS, REFLECTED_ATTRIBUTES};
use crate::bindings::interface::{SecurityCheckType, define_attribute, this_implementation};
use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::services::web_bindings_encoding_parse_and_serialize_url_relative_to_node_document;
use crate::bindings::world::on_main_thread;
use crate::bindings::{CallContext, Exception, with_custom_element_reactions};
use crate::html::element_internals::ElementInternals;

/// The type of a reflected IDL attribute, which says how it reflects its content attribute.
#[derive(Clone, Copy)]
pub(crate) enum ReflectedType {
    /// DOMString.
    String,
    /// DOMString with [LegacyNullToEmptyString].
    StringTreatingNullAsEmpty,
    /// USVString that is not a URL.
    UsvString,
    /// USVString that is a URL, [URL].
    Url,
    Boolean,
    /// long, with the default value of [ReflectDefault], if it has one.
    Long {
        default_value: Option<i32>,
    },
    /// unsigned long, with the default value of [ReflectDefault] and the range [clampedMin, clampedMax] of
    /// [ReflectRange], if it has them.
    UnsignedLong {
        default_value: Option<u32>,
        clamped_range: Option<(u32, u32)>,
    },
    /// DOMString?.
    NullableString,
    /// DOMString limited to the keywords of an enumerated attribute, [Enumerated].
    Enumerated(&'static ReflectedEnumeration),
    /// DOMString? limited to the keywords of an enumerated attribute, [Enumerated], which is null for a missing
    /// content attribute.
    NullableEnumerated(&'static ReflectedEnumeration),
    /// Element?, which reflects an element reference.
    Element,
    /// FrozenArray<Element>?, which reflects element references.
    Elements,
}

/// The keywords of an enumerated attribute, https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#enumerated-attribute,
/// with what the getter of a reflected IDL attribute returns for a missing and for an invalid content attribute.
pub(crate) struct ReflectedEnumeration {
    keywords: &'static [&'static str],
    missing_value: &'static str,
    invalid_value_default: &'static str,
}

impl ReflectedEnumeration {
    /// The enumeration of the keywords, with the missing value default and the invalid value default.
    pub(crate) const fn new(
        keywords: &'static [&'static str],
        missing_value_default: &'static str,
        invalid_value_default: &'static str,
    ) -> Self {
        Self {
            keywords,
            missing_value: canonical_keyword(keywords, missing_value_default),
            invalid_value_default,
        }
    }

    /// The canonical keyword of the keywords that the value is an ASCII case-insensitive match for, or the invalid
    /// value default.
    #[inline(always)]
    fn keyword_or_invalid_value_default(&self, value: &Utf16StringUnits<'_>) -> &'static str {
        self.keywords
            .iter()
            .find(|keyword| is_ascii_case_insensitive_match(value, keyword))
            .copied()
            .unwrap_or(self.invalid_value_default)
    }
}

/// The canonical keyword of the keywords that `value` is an ASCII case-insensitive match for, or `value` itself.
const fn canonical_keyword(keywords: &'static [&'static str], value: &'static str) -> &'static str {
    let mut index = 0;
    while index < keywords.len() {
        if is_const_ascii_case_insensitive_match(keywords[index].as_bytes(), value.as_bytes()) {
            return keywords[index];
        }
        index += 1;
    }
    value
}

const fn is_const_ascii_case_insensitive_match(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut index = 0;
    while index < left.len() {
        if left[index].to_ascii_lowercase() != right[index].to_ascii_lowercase() {
            return false;
        }
        index += 1;
    }
    true
}

/// An IDL attribute of an interface that reflects a content attribute of the element it runs on.
pub(crate) struct ReflectedAttribute {
    /// The objects of the interface, which the attribute reflects a content attribute of.
    target: ReflectedTarget,
    /// The name of the interface.
    interface: &'static str,
    /// The identifier of the IDL attribute.
    name: &'static str,
    /// The local name of the content attribute, whose namespace is null.
    content_attribute: &'static str,
    reflected_type: ReflectedType,
    /// How the attribute, a long or an unsigned long, is limited.
    limit: NumberLimit,
    /// Whether the setter is [CEReactions].
    custom_element_reactions: bool,
}

/// The objects of an interface with a reflected IDL attribute, https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflected-target
#[derive(Clone, Copy)]
pub(crate) enum ReflectedTarget {
    /// The elements of a node class, which are their own reflected targets.
    Element(NodeClassId),
    /// ElementInternals objects, whose reflected target is the ElementInternals object itself, which reflects the
    /// internal content attribute map of its target element.
    ElementInternals,
}

/// How a reflected IDL attribute of type long or unsigned long is limited.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NumberLimit {
    None,
    /// A long limited to only non-negative numbers, [ReflectNonNegative].
    NonNegative,
    /// An unsigned long limited to only positive numbers, [ReflectPositive].
    Positive,
    /// An unsigned long limited to only positive numbers with fallback, [ReflectPositiveWithFallback].
    PositiveWithFallback,
}

impl ReflectedAttribute {
    const fn new(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
        reflected_type: ReflectedType,
    ) -> Self {
        Self {
            target,
            interface,
            name,
            content_attribute,
            reflected_type,
            limit: NumberLimit::None,
            custom_element_reactions: true,
        }
    }

    pub(crate) const fn string(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(target, interface, name, content_attribute, ReflectedType::String)
    }

    pub(crate) const fn string_treating_null_as_empty(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(
            target,
            interface,
            name,
            content_attribute,
            ReflectedType::StringTreatingNullAsEmpty,
        )
    }

    pub(crate) const fn usv_string(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(target, interface, name, content_attribute, ReflectedType::UsvString)
    }

    pub(crate) const fn url(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(target, interface, name, content_attribute, ReflectedType::Url)
    }

    pub(crate) const fn boolean(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(target, interface, name, content_attribute, ReflectedType::Boolean)
    }

    pub(crate) const fn long(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(
            target,
            interface,
            name,
            content_attribute,
            ReflectedType::Long { default_value: None },
        )
    }

    pub(crate) const fn unsigned_long(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(
            target,
            interface,
            name,
            content_attribute,
            ReflectedType::UnsignedLong {
                default_value: None,
                clamped_range: None,
            },
        )
    }

    pub(crate) const fn enumerated(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
        enumeration: &'static ReflectedEnumeration,
    ) -> Self {
        Self::new(
            target,
            interface,
            name,
            content_attribute,
            ReflectedType::Enumerated(enumeration),
        )
    }

    pub(crate) const fn nullable_string(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(
            target,
            interface,
            name,
            content_attribute,
            ReflectedType::NullableString,
        )
    }

    pub(crate) const fn nullable_enumerated(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
        enumeration: &'static ReflectedEnumeration,
    ) -> Self {
        Self::new(
            target,
            interface,
            name,
            content_attribute,
            ReflectedType::NullableEnumerated(enumeration),
        )
    }

    pub(crate) const fn element(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(target, interface, name, content_attribute, ReflectedType::Element)
    }

    pub(crate) const fn elements(
        target: ReflectedTarget,
        interface: &'static str,
        name: &'static str,
        content_attribute: &'static str,
    ) -> Self {
        Self::new(target, interface, name, content_attribute, ReflectedType::Elements)
    }

    /// The attribute, a long or an unsigned long, with the default value of its [ReflectDefault].
    pub(crate) const fn with_default_value(self, default_value: i64) -> Self {
        let reflected_type = match self.reflected_type {
            ReflectedType::Long { .. } => {
                assert!(default_value >= i32::MIN as i64 && default_value <= i32::MAX as i64);
                ReflectedType::Long {
                    default_value: Some(default_value as i32),
                }
            }
            ReflectedType::UnsignedLong { clamped_range, .. } => {
                assert!(default_value >= 0 && default_value <= MAXIMUM_UNSIGNED_LONG as i64);
                ReflectedType::UnsignedLong {
                    default_value: Some(default_value as u32),
                    clamped_range,
                }
            }
            _ => panic!("only a long or an unsigned long has a default value"),
        };
        Self { reflected_type, ..self }
    }

    /// The attribute, an unsigned long, clamped to the range [clampedMin, clampedMax] of its [ReflectRange].
    pub(crate) const fn clamped_to_range(self, clamped_min: u32, clamped_max: u32) -> Self {
        let ReflectedType::UnsignedLong { default_value, .. } = self.reflected_type else {
            panic!("only an unsigned long is clamped to a range");
        };
        assert!(clamped_min <= clamped_max && clamped_max <= MAXIMUM_UNSIGNED_LONG);
        Self {
            reflected_type: ReflectedType::UnsignedLong {
                default_value,
                clamped_range: Some((clamped_min, clamped_max)),
            },
            ..self
        }
    }

    /// The attribute, a long, limited to only non-negative numbers.
    pub(crate) const fn limited_to_only_non_negative_numbers(self) -> Self {
        assert!(matches!(self.reflected_type, ReflectedType::Long { .. }));
        Self {
            limit: NumberLimit::NonNegative,
            ..self
        }
    }

    /// The attribute, an unsigned long, limited to only positive numbers.
    pub(crate) const fn limited_to_only_positive_numbers(self) -> Self {
        assert!(matches!(self.reflected_type, ReflectedType::UnsignedLong { .. }));
        Self {
            limit: NumberLimit::Positive,
            ..self
        }
    }

    /// The attribute, an unsigned long, limited to only positive numbers with fallback.
    pub(crate) const fn limited_to_only_positive_numbers_with_fallback(self) -> Self {
        assert!(matches!(self.reflected_type, ReflectedType::UnsignedLong { .. }));
        Self {
            limit: NumberLimit::PositiveWithFallback,
            ..self
        }
    }

    /// The attribute, whose setter is not [CEReactions].
    pub(crate) const fn without_custom_element_reactions(self) -> Self {
        Self {
            custom_element_reactions: false,
            ..self
        }
    }
}

/// Defines the table of the reflected attributes, REFLECTED_ATTRIBUTES, from a line for each that gives its number, and
/// the getter and the setter of each, REFLECTED_ATTRIBUTE_ACCESSORS.
macro_rules! reflected_attributes {
    ($($number:literal => $attribute:expr,)*) => {
        pub(crate) const REFLECTED_ATTRIBUTES: &[crate::bindings::reflection::ReflectedAttribute] = &[$($attribute),*];

        pub(crate) static REFLECTED_ATTRIBUTE_ACCESSORS: &[[libjs_rust::api::RawNativeFunctionPointer; 2]] = &[$([
            crate::bindings::world_boundary::web_native!(crate::bindings::reflection::reflected_getter::<$number>),
            crate::bindings::world_boundary::web_native!(crate::bindings::reflection::reflected_setter::<$number>),
        ]),*];

        const _: () = {
            let mut number = 0;
            $(
                assert!($number == number, "the reflected attributes are numbered in order");
                number += 1;
            )*
            let _ = number;
        };
    };
}
pub(crate) use reflected_attributes;

/// The raw words of the interned local names of the content attributes whose names are not short strings, by the
/// numbers of the attributes, which web_rust_define_reflected_attribute() interns before it defines the attribute.
static INTERNED_CONTENT_ATTRIBUTES: [AtomicUsize; REFLECTED_ATTRIBUTES.len()] =
    [const { AtomicUsize::new(0) }; REFLECTED_ATTRIBUTES.len()];

/// The content attribute that the attribute of the number reflects.
#[inline(always)]
fn content_attribute<const NUMBER: usize>() -> ContentAttribute {
    match const { ContentAttribute::short(REFLECTED_ATTRIBUTES[NUMBER].content_attribute) } {
        Some(content_attribute) => content_attribute,
        None => {
            let raw = INTERNED_CONTENT_ATTRIBUTES[NUMBER].load(Ordering::Relaxed);
            debug_assert_ne!(
                raw, 0,
                "the content attribute is interned before the attribute is defined"
            );
            // SAFETY: The raw word is that of an interned string that is never released, see
            //         web_rust_define_reflected_attribute().
            unsafe { ContentAttribute::from_raw(raw) }
        }
    }
}

/// The element that the getter or the setter of the attribute of the number runs on.
#[inline(always)]
fn this_element<const NUMBER: usize>(vm: &Vm, check_type: SecurityCheckType) -> ThrowCompletionOr<DomNode> {
    let class = match const { REFLECTED_ATTRIBUTES[NUMBER].target } {
        ReflectedTarget::Element(class) => class,
        ReflectedTarget::ElementInternals => unreachable!("the attribute reflects a content attribute of an element"),
    };
    let interface = const { REFLECTED_ATTRIBUTES[NUMBER].interface };
    let name = const { REFLECTED_ATTRIBUTES[NUMBER].name };
    let (element, _) = this_node(vm, class, interface, name, check_type)?;
    Ok(element)
}

/// The getter of the reflected attribute of the number.
/// NB: It is inlined into the native function that calls it, which is its only caller.
#[inline(always)]
pub(crate) fn reflected_getter<const NUMBER: usize>(vm: &Vm) -> ThrowCompletionOr<Value> {
    let cx = on_main_thread(vm);
    if let ReflectedTarget::ElementInternals = const { REFLECTED_ATTRIBUTES[NUMBER].target } {
        return element_internals_reflected_getter::<NUMBER>(vm);
    }
    if let ReflectedType::Element | ReflectedType::Elements = const { REFLECTED_ATTRIBUTES[NUMBER].reflected_type } {
        return reflected_element_getter::<NUMBER>(vm);
    }
    let element = this_element::<NUMBER>(vm, SecurityCheckType::Getter)?;
    let element = element.cell();
    let content_attribute = content_attribute::<NUMBER>();
    Ok(match const { REFLECTED_ATTRIBUTES[NUMBER].reflected_type } {
        // If a reflected IDL attribute has the type DOMString:
        // 1. Let element be the result of running this's get the element.
        // 2. Let contentAttributeValue be the result of running this's get the content attribute.
        // 5. If contentAttributeValue is null, then return the empty string.
        // 6. Return contentAttributeValue.
        ReflectedType::String | ReflectedType::StringTreatingNullAsEmpty => {
            let value = dom_bindings::reflected_attribute(cx, element, content_attribute);
            Value::from_string(PrimitiveString::create(vm, value))
        }
        // If a reflected IDL attribute has the type USVString:
        // 1. Let element be the result of running this's get the element.
        // 2. Let contentAttributeValue be the result of running this's get the content attribute.
        // 5. Return contentAttributeValue, converted to a scalar value string.
        // NB: The empty string stands for a missing content attribute, as in the C++ bindings.
        ReflectedType::UsvString => {
            let value = dom_bindings::reflected_attribute(cx, element, content_attribute);
            Value::from_string(PrimitiveString::create(vm, UsvString::from_utf16_string(&value).into()))
        }
        // If a reflected IDL attribute has the type USVString, optionally treated as a URL:
        ReflectedType::Url => {
            let value = {
                // 1. Let element be the result of running this's get the element.
                // 2. Let contentAttributeValue be the result of running this's get the content attribute.
                // SAFETY: The callback does not change the attributes of the element.
                unsafe {
                    dom_bindings::with_reflected_attribute_value(cx, element, content_attribute, |value| {
                        // 3. If the reflected IDL attribute is treated as a URL:
                        //    1. If contentAttributeValue is null, then return the empty string.
                        let value = value?;
                        //    2. Let urlString be the result of encoding-parsing-and-serializing a URL given
                        //       contentAttributeValue, relative to element's node document.
                        //    3. If urlString is not failure, then return urlString.
                        if let Some(url_string) = encoding_parse_and_serialize_url(element, value) {
                            return Some(url_string);
                        }
                        // 4. Return contentAttributeValue, converted to a scalar value string.
                        Some(UsvString::from_utf16_string(&value.to_utf16_string()).into())
                    })
                }
            };
            Value::from_string(PrimitiveString::create(vm, value.unwrap_or_default()))
        }
        // If a reflected IDL attribute has the type DOMString?:
        // 1. Let element be the result of running this's get the element.
        // 2. Let contentAttributeValue be the result of running this's get the content attribute.
        // 3. Let attributeDefinition be the attribute definition of element's content attribute whose namespace is
        //    null and local name is the reflected content attribute name.
        // 4. If attributeDefinition indicates it is an enumerated attribute:
        //    NB: The content attribute is not an enumerated attribute, whose IDL attributes are
        //        ReflectedType::NullableEnumerated.
        // 5. Return contentAttributeValue.
        ReflectedType::NullableString => {
            // SAFETY: The callback does not change the attributes of the element.
            let value = unsafe {
                dom_bindings::with_reflected_attribute_value(cx, element, content_attribute, |value| {
                    value.map(|value| value.to_utf16_string())
                })
            };
            value.map_or(Value::NULL, |value| {
                Value::from_string(PrimitiveString::create(vm, value))
            })
        }
        // If a reflected IDL attribute has the type boolean:
        // 1. Let contentAttributeValue be the result of running this's get the content attribute.
        // 2. If contentAttributeValue is null, then return false.
        // 3. Return true.
        ReflectedType::Boolean => {
            Value::from_bool(dom_bindings::has_reflected_attribute(cx, element, content_attribute))
        }
        // If a reflected IDL attribute has the type long, optionally limited to only non-negative numbers and
        // optionally with a default value defaultValue:
        // 1. Let contentAttributeValue be the result of running this's get the content attribute.
        // 2. If contentAttributeValue is not null:
        //    1. Let parsedValue be the result of integer parsing contentAttributeValue if the reflected IDL attribute
        //       is not limited to only non-negative numbers; otherwise the result of non-negative integer parsing
        //       contentAttributeValue.
        //    2. If parsedValue is not an error and is within the long range, then return parsedValue.
        // 3. If the reflected IDL attribute has a default value, then return defaultValue.
        // 4. If the reflected IDL attribute is limited to only non-negative numbers, then return -1.
        // 5. Return 0.
        ReflectedType::Long { default_value } => {
            let non_negative = const { matches!(REFLECTED_ATTRIBUTES[NUMBER].limit, NumberLimit::NonNegative) };
            // SAFETY: The callback does not change the attributes of the element.
            let value = unsafe {
                dom_bindings::with_reflected_attribute_value(cx, element, content_attribute, |value| {
                    let value = value?;
                    if non_negative {
                        return parse_non_negative_integer(value.units()).and_then(|value| i32::try_from(value).ok());
                    }
                    parse_integer(value.units()).and_then(|value| i32::try_from(value).ok())
                })
            };
            Value::from_i32(value.or(default_value).unwrap_or(if non_negative { -1 } else { 0 }))
        }
        // If a reflected IDL attribute has the type unsigned long, optionally limited to only positive numbers,
        // limited to only positive numbers with fallback, or clamped to the range [clampedMin, clampedMax], and
        // optionally with a default value defaultValue:
        // 1. Let contentAttributeValue be the result of running this's get the content attribute.
        // 2. Let minimum be 0.
        // 3. If the reflected IDL attribute is limited to only positive numbers or limited to only positive numbers
        //    with fallback, then set minimum to 1.
        // 4. If the reflected IDL attribute is clamped to the range, then set minimum to clampedMin.
        // 5. Let maximum be 2147483647 if the reflected IDL attribute is not clamped to the range; otherwise
        //    clampedMax.
        // 6. If contentAttributeValue is not null:
        //    1. Let parsedValue be the result of non-negative integer parsing contentAttributeValue.
        //    2. If parsedValue is not an error and is in the range minimum to maximum, inclusive, then return
        //       parsedValue.
        //    3. If parsedValue is not an error and the reflected IDL attribute is clamped to the range:
        //       1. If parsedValue is less than minimum, then return minimum.
        //       2. Return maximum.
        // 7. If the reflected IDL attribute has a default value, then return defaultValue.
        // 8. Return minimum.
        ReflectedType::UnsignedLong {
            default_value,
            clamped_range,
        } => {
            let positive = const { !matches!(REFLECTED_ATTRIBUTES[NUMBER].limit, NumberLimit::None) };
            let (minimum, maximum) = clamped_range.unwrap_or((u32::from(positive), MAXIMUM_UNSIGNED_LONG));
            // SAFETY: The callback does not change the attributes of the element.
            let value = unsafe {
                dom_bindings::with_reflected_attribute_value(cx, element, content_attribute, |value| {
                    let parsed_value = parse_non_negative_integer(value?.units())?;
                    if (u64::from(minimum)..=u64::from(maximum)).contains(&parsed_value) {
                        return u32::try_from(parsed_value).ok();
                    }
                    clamped_range.map(|_| {
                        if parsed_value < u64::from(minimum) {
                            minimum
                        } else {
                            maximum
                        }
                    })
                })
            };
            Value::from_i32(value.or(default_value).unwrap_or(minimum).cast_signed())
        }
        // If a reflected IDL attribute is an enumerated attribute:
        ReflectedType::Enumerated(enumeration) => {
            // SAFETY: The callback does not change the attributes of the element.
            let keyword = unsafe {
                dom_bindings::with_reflected_attribute_value(cx, element, content_attribute, |value| {
                    // 1. Let contentAttributeValue be the result of running this's get the content attribute.
                    // 2. If contentAttributeValue is null, then set contentAttributeValue to the missing value
                    //    default.
                    let Some(value) = value else {
                        return enumeration.missing_value;
                    };
                    // 3. If contentAttributeValue is an ASCII case-insensitive match for one of the keywords, then
                    //    return that keyword's canonical keyword.
                    // 4. Return the invalid value default.
                    enumeration.keyword_or_invalid_value_default(&value.units())
                })
            };
            keyword_to_js(vm, keyword)
        }
        // If a reflected IDL attribute has the type DOMString?:
        // 1. Let element be the result of running this's get the element.
        // 2. Let contentAttributeValue be the result of running this's get the content attribute.
        // 3. Let attributeDefinition be the attribute definition of element's content attribute whose namespace is
        //    null and local name is the reflected content attribute name.
        // 4. If attributeDefinition indicates it is an enumerated attribute:
        //    3. If contentAttributeValue corresponds to a state of attributeDefinition with no associated keyword
        //       value, then return null.
        //    4. Return the canonical keyword for the state of attributeDefinition that contentAttributeValue
        //       corresponds to.
        // NB: As in the C++ bindings, a missing content attribute is in the state without a keyword, and a value that
        //     is no keyword is in the state of the invalid value default.
        ReflectedType::NullableEnumerated(enumeration) => {
            // SAFETY: The callback does not change the attributes of the element.
            let keyword = unsafe {
                dom_bindings::with_reflected_attribute_value(cx, element, content_attribute, |value| {
                    value.map(|value| enumeration.keyword_or_invalid_value_default(&value.units()))
                })
            };
            keyword.map_or(Value::NULL, |keyword| keyword_to_js(vm, keyword))
        }
        ReflectedType::Element | ReflectedType::Elements => unreachable!("reflected_element_getter() gets it"),
    })
}

/// The result of encoding-parsing-and-serializing a URL given `url`, relative to the node document of the element, or
/// none for failure, https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-and-serializing-a-url
/// NB: The document's base URL and character encoding live in C++, which runs the steps.
#[inline(always)]
fn encoding_parse_and_serialize_url(element: &NodeCell, url: &StringField) -> Option<Utf16String> {
    // SAFETY: The node is live, and the URL is a live string while the call borrows it.
    let url_string = unsafe {
        web_bindings_encoding_parse_and_serialize_url_relative_to_node_document(
            core::ptr::from_ref(element).cast_mut().cast(),
            url.raw(),
        )
    };
    // SAFETY: A raw word other than zero is that of a string whose reference passes to the caller.
    (url_string != 0).then(|| unsafe { Utf16String::from_raw_owned(url_string) })
}

/// The largest value of a reflected unsigned long, which is not clamped to a range.
const MAXIMUM_UNSIGNED_LONG: u32 = 2_147_483_647;

/// The setter of the reflected attribute of the number.
/// NB: It is inlined into the native function that calls it, which is its only caller.
#[inline(always)]
pub(crate) fn reflected_setter<const NUMBER: usize>(vm: &Vm) -> ThrowCompletionOr<Value> {
    let cx = on_main_thread(vm);
    if let ReflectedTarget::ElementInternals = const { REFLECTED_ATTRIBUTES[NUMBER].target } {
        return element_internals_reflected_setter::<NUMBER>(vm);
    }
    if let ReflectedType::Element | ReflectedType::Elements = const { REFLECTED_ATTRIBUTES[NUMBER].reflected_type } {
        return reflected_element_setter::<NUMBER>(vm);
    }
    let value = vm.argument(0);
    let element = this_element::<NUMBER>(vm, SecurityCheckType::Setter)?;
    let element = element.cell();
    let content_attribute = content_attribute::<NUMBER>();
    // NB: The C++ bindings convert the value in the steps that [CEReactions] wraps, which the setter does too.
    let steps = || -> ThrowCompletionOr<()> {
        let new_value = match const { REFLECTED_ATTRIBUTES[NUMBER].reflected_type } {
            // If a reflected IDL attribute has the type DOMString, then its setter steps are to run this's set the
            // content attribute with the given value.
            ReflectedType::String | ReflectedType::Enumerated(_) => to_dom_string(vm, value)?,
            // If a reflected IDL attribute has the type DOMString?, then its setter steps are:
            // 1. If the given value is null, then run this's delete the content attribute.
            // 2. Otherwise, run this's set the content attribute with the given value.
            // NB: Undefined converts to null.
            ReflectedType::NullableString | ReflectedType::NullableEnumerated(_) => {
                if value.is_nullish() {
                    dom_bindings::remove_reflected_attribute(cx, element, content_attribute);
                    return Ok(());
                }
                to_dom_string(vm, value)?
            }
            ReflectedType::StringTreatingNullAsEmpty => to_dom_string_treating_null_as_empty(vm, value)?,
            // If a reflected IDL attribute has the type USVString, then its setter steps are to run this's set the
            // content attribute with the given value.
            ReflectedType::UsvString | ReflectedType::Url => to_usv_string(vm, value)?.into(),
            // If a reflected IDL attribute has the type boolean, then its setter steps are:
            // 1. If the given value is false, then run this's delete the content attribute.
            // 2. If the given value is true, then run this's set the content attribute with the empty string.
            ReflectedType::Boolean => {
                if !value.to_boolean() {
                    dom_bindings::remove_reflected_attribute(cx, element, content_attribute);
                    return Ok(());
                }
                Utf16String::default()
            }
            // If a reflected IDL attribute has the type long, then its setter steps are:
            // 1. If the reflected IDL attribute is limited to only non-negative numbers and the given value is
            //    negative, then throw an "IndexSizeError" DOMException.
            // 2. Run this's set the content attribute with the given value converted to the shortest possible string
            //    representing the number as a valid integer.
            ReflectedType::Long { .. } => {
                let given_value = to_long(vm, value)?;
                if const { matches!(REFLECTED_ATTRIBUTES[NUMBER].limit, NumberLimit::NonNegative) } && given_value < 0 {
                    return Err(Exception::index_size_error(Utf16String::from_ascii(
                        b"The attribute is limited to only non-negative numbers",
                    ))
                    .throw_in_current_realm(vm));
                }
                integer_string(i64::from(given_value))
            }
            // If a reflected IDL attribute has the type unsigned long, then its setter steps are:
            // 1. If the reflected IDL attribute is limited to only positive numbers and the given value is 0, then
            //    throw an "IndexSizeError" DOMException.
            // 2. Let minimum be 0.
            // 3. If the reflected IDL attribute is limited to only positive numbers or limited to only positive
            //    numbers with fallback, then set minimum to 1.
            // 4. Let newValue be minimum.
            // 5. If the reflected IDL attribute has a default value, then set newValue to defaultValue.
            // 6. If the given value is in the range minimum to 2147483647, inclusive, then set newValue to it.
            // 7. Run this's set the content attribute with newValue converted to the shortest possible string
            //    representing the number as a valid non-negative integer.
            ReflectedType::UnsignedLong { default_value, .. } => {
                let limit = const { REFLECTED_ATTRIBUTES[NUMBER].limit };
                let given_value = to_unsigned_long(vm, value)?;
                if limit == NumberLimit::Positive && given_value == 0 {
                    return Err(Exception::index_size_error(Utf16String::from_ascii(
                        b"The attribute is limited to only positive numbers",
                    ))
                    .throw_in_current_realm(vm));
                }
                let minimum = u32::from(limit != NumberLimit::None);
                let new_value = if (minimum..=MAXIMUM_UNSIGNED_LONG).contains(&given_value) {
                    given_value
                } else {
                    default_value.unwrap_or(minimum)
                };
                integer_string(i64::from(new_value))
            }
            ReflectedType::Element | ReflectedType::Elements => unreachable!("reflected_element_setter() sets it"),
        };
        dom_bindings::set_reflected_attribute(cx, element, content_attribute, new_value);
        Ok(())
    };
    if const { REFLECTED_ATTRIBUTES[NUMBER].custom_element_reactions } {
        with_custom_element_reactions(steps)?;
    } else {
        steps()?;
    }
    Ok(Value::UNDEFINED)
}

/// The getter of the reflected attribute of the number, an attribute of ElementInternals, whose reflected target is the
/// ElementInternals object.
#[inline(always)]
fn element_internals_reflected_getter<const NUMBER: usize>(vm: &Vm) -> ThrowCompletionOr<Value> {
    let name = const { REFLECTED_ATTRIBUTES[NUMBER].name };
    let (_, internals, cx) = this_implementation::<ElementInternals>(vm, name, SecurityCheckType::Getter)?;
    let content_attribute = content_attribute::<NUMBER>();
    Ok(match const { REFLECTED_ATTRIBUTES[NUMBER].reflected_type } {
        // If a reflected IDL attribute has the type DOMString?:
        // 1. Let element be the result of running this's get the element.
        // 2. Let contentAttributeValue be the result of running this's get the content attribute.
        // 5. Return contentAttributeValue.
        // NB: ElementInternals has no attribute definitions, and so no enumerated attributes, which steps 3 and 4 are
        //     for.
        ReflectedType::NullableString => internals
            .get_the_content_attribute(content_attribute)
            .map_or(Value::NULL, |value| {
                Value::from_string(PrimitiveString::create(vm, value))
            }),
        // If a reflected IDL attribute has the type T?, where T is either Element or an interface that inherits from
        // Element:
        // The getter steps are to return the result of running this's get the attr-associated element.
        ReflectedType::Element => internals
            .get_the_attr_associated_element(vm, content_attribute)
            .map_or(Value::NULL, |element| {
                Value::from_object(cx.with_brand(|cx| wrap_node(cx, element)))
            }),
        // If a reflected IDL attribute has the type FrozenArray<T>?, where T is either Element or an interface that
        // inherits from Element:
        ReflectedType::Elements => {
            // 1. Let elements be the result of running this's get the attr-associated elements.
            let Some(elements) = internals.get_the_attr_associated_elements(vm, content_attribute) else {
                return Ok(Value::NULL);
            };

            // 2. If the contents of elements is equal to the contents of this's cached attr-associated elements, then
            //    return this's cached attr-associated elements object.
            let cached_object =
                cx.with_brand(|cx| internals.cached_attr_associated_elements_object(cx, content_attribute));
            let elements = elements.values();
            if let Some(cached_object) = cached_object
                && frozen_element_array_contains_same_elements(vm, cached_object, elements.len(), |element| {
                    elements.contains(element)
                })
            {
                return Ok(Value::from_object(cached_object));
            }

            // 3. Let elementsAsFrozenArray be elements, converted to a FrozenArray<T>?.
            let elements_as_frozen_array = frozen_element_array(
                &cx,
                elements
                    .iter()
                    .map(|element| NonNull::from(element.cell()).cast::<c_void>()),
            );

            // 4. Set this's cached attr-associated elements to elements.
            // 5. Set this's cached attr-associated elements object to elementsAsFrozenArray.
            cx.with_brand(|cx| {
                internals.set_cached_attr_associated_elements_object(
                    cx,
                    content_attribute,
                    Some(elements_as_frozen_array),
                );
            });

            // 6. Return elementsAsFrozenArray.
            Value::from_object(elements_as_frozen_array)
        }
        _ => unreachable!("ElementInternals reflects no other type"),
    })
}

/// The setter of the reflected attribute of the number, an attribute of ElementInternals, whose reflected target is the
/// ElementInternals object.
#[inline(always)]
fn element_internals_reflected_setter<const NUMBER: usize>(vm: &Vm) -> ThrowCompletionOr<Value> {
    let name = const { REFLECTED_ATTRIBUTES[NUMBER].name };
    let value = vm.argument(0);
    let (_, internals, cx) = this_implementation::<ElementInternals>(vm, name, SecurityCheckType::Setter)?;
    let content_attribute = content_attribute::<NUMBER>();
    // NB: The value is converted in the steps that [CEReactions] wraps. Undefined converts to null.
    let steps = || -> ThrowCompletionOr<()> {
        match const { REFLECTED_ATTRIBUTES[NUMBER].reflected_type } {
            // If a reflected IDL attribute has the type DOMString?, then its setter steps are:
            ReflectedType::NullableString => {
                // 1. If the given value is null, then run this's delete the content attribute.
                if value.is_nullish() {
                    internals.delete_the_content_attribute(content_attribute);
                }
                // 2. Otherwise, run this's set the content attribute with the given value.
                else {
                    internals.set_the_content_attribute(content_attribute, to_dom_string(vm, value)?);
                }
            }
            // If a reflected IDL attribute has the type T?, where T is either Element or an interface that inherits
            // from Element, then its setter steps are:
            ReflectedType::Element => {
                // 1. If the given value is null:
                if value.is_nullish() {
                    // 1. Set this's explicitly set attr-element to null.
                    internals.set_explicitly_set_attr_element(vm, content_attribute, None);

                    // 2. Run this's delete the content attribute.
                    internals.delete_the_content_attribute(content_attribute);

                    // 3. Return.
                    return Ok(());
                }
                let element = to_dom_node(vm, value, NodeClassId::Element, "Element")?;

                // 2. Run this's set the content attribute with the empty string.
                internals.set_the_content_attribute(content_attribute, Utf16String::default());

                // 3. Set this's explicitly set attr-element to a weak reference to the given value.
                internals.set_explicitly_set_attr_element(vm, content_attribute, Some(element));
            }
            // If a reflected IDL attribute has the type FrozenArray<T>?, where T is either Element or an interface that
            // inherits from Element, then its setter steps are:
            ReflectedType::Elements => {
                let given_value = if value.is_nullish() {
                    None
                } else {
                    Some(sequence_from_js(vm, value, MarkedVec::new(vm), |next| {
                        to_dom_node(vm, next, NodeClassId::Element, "Element")
                    })?)
                };

                // AD-HOC: The getter returns a new array after each set, even where the elements are the same.
                cx.with_brand(|cx| internals.set_cached_attr_associated_elements_object(cx, content_attribute, None));

                // 1. If the given value is null:
                let Some(given_value) = given_value else {
                    // 1. Set this's explicitly set attr-elements to null.
                    internals.set_explicitly_set_attr_elements(vm, content_attribute, None);

                    // 2. Run this's delete the content attribute.
                    internals.delete_the_content_attribute(content_attribute);

                    // 3. Return.
                    return Ok(());
                };

                // 2. Run this's set the content attribute with the empty string.
                internals.set_the_content_attribute(content_attribute, Utf16String::default());

                // 3. Let elements be an empty list.
                // 4. For each element in the given value:
                //    1. Append a weak reference to element to elements.
                // 5. Set this's explicitly set attr-elements to elements.
                internals.set_explicitly_set_attr_elements(vm, content_attribute, Some(&given_value));
            }
            _ => unreachable!("ElementInternals reflects no other type"),
        }
        Ok(())
    };
    if const { REFLECTED_ATTRIBUTES[NUMBER].custom_element_reactions } {
        with_custom_element_reactions(steps)?;
    } else {
        steps()?;
    }
    Ok(Value::UNDEFINED)
}

unsafe extern "C" {
    /// The DOM::Element that the reflected Element? attribute of the element that reflects the interned content
    /// attribute whose raw word is `content_attribute` gets, or null.
    fn web_aria_reflected_element_attribute(element: *const NodeCell, content_attribute: usize) -> *mut c_void;

    /// The frozen array of the wrappers in the Bindings::WrapperWorld of the elements that the reflected
    /// FrozenArray<Element>? attribute of the element that reflects the interned content attribute whose raw word is
    /// `content_attribute` gets, or null. LibWeb keeps the array that it got last, and calls `create_frozen_array` with
    /// the context and the elements for a new one if they changed.
    fn web_aria_reflected_elements_attribute(
        element: *const NodeCell,
        wrapper_world: *mut c_void,
        content_attribute: usize,
        context: *mut c_void,
        create_frozen_array: unsafe extern "C" fn(*mut c_void, *const *mut c_void, usize) -> *mut c_void,
    ) -> *mut c_void;

    /// Sets the reflected Element? or FrozenArray<Element>? attribute of the element, whose wrapper is in the
    /// Bindings::WrapperWorld, that reflects the interned content attribute whose raw word is `content_attribute`, to
    /// null or to the elements.
    fn web_aria_set_reflected_element_attribute(
        element: *const NodeCell,
        wrapper_world: *mut c_void,
        content_attribute: usize,
        is_list: bool,
        is_null: bool,
        elements: *const *mut c_void,
        count: usize,
    );
}

/// The caller keeps the elements alive for the call.
fn frozen_element_array(cx: &CallContext, elements: impl Iterator<Item = NonNull<c_void>>) -> Gc<Object> {
    let vm = cx.vm();
    let wrappers = MarkedVec::new(vm);
    for element in elements {
        // SAFETY: The element is live, and an Element is a Bindings::GCAllocatedWrappable.
        let wrapper = unsafe { cx.with_brand(|cx| wrap_wrappable(cx, element)) };
        wrappers.push(Value::from_object(wrapper));
    }
    let array = Array::create_from_list(vm, cx.realm(), &wrappers);
    array.set_integrity_level(vm, IntegrityLevel::Frozen).must();
    array.upcast()
}

unsafe extern "C" fn create_frozen_element_array(
    cx: *mut c_void,
    elements: *const *mut c_void,
    count: usize,
) -> *mut c_void {
    // SAFETY: The getter passes its call context, which outlives the call.
    let cx = unsafe { &*cx.cast::<CallContext>() };
    // SAFETY: LibWeb lends the live elements for the call.
    let elements = unsafe { ak::slice_from_raw_parts(elements, count) };
    let elements = elements
        .iter()
        .map(|&element| NonNull::new(element).expect("LibWeb lends elements"));
    frozen_element_array(cx, elements).as_ptr().cast()
}

/// Compares the elements in any order.
fn frozen_element_array_contains_same_elements(
    vm: &Vm,
    array: Gc<Object>,
    count: usize,
    contains: impl Fn(&DomNode) -> bool,
) -> bool {
    let size = array.indexed_array_like_size();
    if u32::try_from(count) != Ok(size) {
        return false;
    }
    (0..size).all(|index| {
        let cached_value = array.get_without_side_effects(vm, &PropertyKey::from(index));
        let cached_element = (cached_value.is_object())
            .then(|| DomNode::of_wrapper(&cached_value.as_object(), NodeClassId::Element))
            .flatten()
            .expect("the frozen array holds the wrappers of elements");
        contains(&cached_element)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_frozen_element_array_contains_same_elements(
    array: NonNull<c_void>,
    elements: *const *mut c_void,
    count: usize,
) -> bool {
    // SAFETY: LibWeb lends a live array.
    let array = unsafe { Gc::<Object>::from_non_null(array.cast()) };
    // SAFETY: LibWeb lends the elements for the call.
    let elements = unsafe { ak::slice_from_raw_parts(elements, count) };
    frozen_element_array_contains_same_elements(vm_of_array(array), array, count, |element| {
        elements.contains(&element.as_ptr())
    })
}

/// The VM whose heap the array lives in.
fn vm_of_array<'a>(array: Gc<Object>) -> &'a Vm {
    // SAFETY: The array is live.
    unsafe { vm_of_cell(array.as_ptr().cast_const().cast()) }
}

/// The getter of the reflected attribute of the number, an Element? or a FrozenArray<Element>? of an element,
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
fn reflected_element_getter<const NUMBER: usize>(vm: &Vm) -> ThrowCompletionOr<Value> {
    let is_list = matches!(
        const { REFLECTED_ATTRIBUTES[NUMBER].reflected_type },
        ReflectedType::Elements
    );
    let content_attribute = content_attribute::<NUMBER>().raw();
    let class = match const { REFLECTED_ATTRIBUTES[NUMBER].target } {
        ReflectedTarget::Element(class) => class,
        ReflectedTarget::ElementInternals => unreachable!("element_internals_reflected_getter() gets it"),
    };
    let interface = const { REFLECTED_ATTRIBUTES[NUMBER].interface };
    let name = const { REFLECTED_ATTRIBUTES[NUMBER].name };
    let (element, realm) = this_node(vm, class, interface, name, SecurityCheckType::Getter)?;
    let cx = CallContext::new(vm, realm);
    if !is_list {
        // SAFETY: The element is live, which its wrapper keeps alive, and the content attribute is interned for as long
        //         as the program runs.
        let element = unsafe { web_aria_reflected_element_attribute(element.cell(), content_attribute) };
        let Some(element) = NonNull::new(element) else {
            return Ok(Value::NULL);
        };
        // SAFETY: The element is live, as nothing has run since LibWeb returned it, and an Element is a
        //         Bindings::GCAllocatedWrappable.
        return Ok(Value::from_object(unsafe {
            cx.with_brand(|cx| wrap_wrappable(cx, element))
        }));
    }
    // SAFETY: The element is live, which its wrapper keeps alive, the realm keeps its wrapper world alive, the content
    //         attribute is interned for as long as the program runs, and the call context outlives the call.
    let array = unsafe {
        web_aria_reflected_elements_attribute(
            element.cell(),
            wrapper_world_of(vm, realm).as_ptr(),
            content_attribute,
            core::ptr::from_ref(&cx).cast_mut().cast(),
            create_frozen_element_array,
        )
    };
    let Some(array) = NonNull::new(array) else {
        return Ok(Value::NULL);
    };
    // SAFETY: LibWeb returns a live array, which it keeps alive.
    Ok(Value::from_object(unsafe { Gc::<Object>::from_non_null(array.cast()) }))
}

/// The setter of the reflected attribute of the number, an Element? or a FrozenArray<Element>? of an element,
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
fn reflected_element_setter<const NUMBER: usize>(vm: &Vm) -> ThrowCompletionOr<Value> {
    let is_list = matches!(
        const { REFLECTED_ATTRIBUTES[NUMBER].reflected_type },
        ReflectedType::Elements
    );
    let value = vm.argument(0);
    let class = match const { REFLECTED_ATTRIBUTES[NUMBER].target } {
        ReflectedTarget::Element(class) => class,
        ReflectedTarget::ElementInternals => unreachable!("element_internals_reflected_setter() sets it"),
    };
    let interface = const { REFLECTED_ATTRIBUTES[NUMBER].interface };
    let name = const { REFLECTED_ATTRIBUTES[NUMBER].name };
    let (element, realm) = this_node(vm, class, interface, name, SecurityCheckType::Setter)?;
    let content_attribute = content_attribute::<NUMBER>().raw();
    let wrapper_world = wrapper_world_of(vm, realm).as_ptr();
    let set = |is_null: bool, elements: &[*mut c_void]| {
        // SAFETY: The element, which its wrapper keeps alive, the wrapper world, which the realm keeps alive, and the
        //         elements are live, and the content attribute is interned for as long as the program runs.
        unsafe {
            web_aria_set_reflected_element_attribute(
                element.cell(),
                wrapper_world,
                content_attribute,
                is_list,
                is_null,
                elements.as_ptr(),
                elements.len(),
            );
        }
    };
    // NB: The C++ bindings convert the value in the steps that [CEReactions] wraps, which the setter does too.
    let steps = || -> ThrowCompletionOr<()> {
        // NB: Undefined converts to null.
        if value.is_nullish() {
            set(true, &[]);
            return Ok(());
        }
        if !is_list {
            let element = to_dom_node(vm, value, NodeClassId::Element, "Element")?;
            set(false, &[NonNull::from(element.cell()).cast().as_ptr()]);
            return Ok(());
        }
        // NB: The sequence holds the wrappers of the elements, which keep them alive while the rest are converted.
        let wrappers = sequence_from_js(vm, value, MarkedVec::new(vm), |next| {
            to_dom_node(vm, next, NodeClassId::Element, "Element")?;
            Ok(next.as_object())
        })?;
        let elements: Vec<*mut c_void> = wrappers
            .values()
            .iter()
            .map(|wrapper| {
                let element = DomNode::of_wrapper(wrapper, NodeClassId::Element).expect("the wrapper is an element's");
                NonNull::from(element.cell()).cast().as_ptr()
            })
            .collect();
        set(false, &elements);
        Ok(())
    };
    if const { REFLECTED_ATTRIBUTES[NUMBER].custom_element_reactions } {
        with_custom_element_reactions(steps)?;
    } else {
        steps()?;
    }
    Ok(Value::UNDEFINED)
}

/// A keyword of an enumerated attribute, or one of its defaults, converted to a JS string.
#[inline(always)]
fn keyword_to_js(vm: &Vm, keyword: &'static str) -> Value {
    if let Some(raw) = ak::utf16_short_string_raw(keyword) {
        // NB: A short string is its own fly string, so the VM finds the string it made for it before without building
        //     the string again.
        // SAFETY: A short string owns no allocation or reference count.
        let string = unsafe { Utf16FlyString::from_raw_owned(raw) };
        return Value::from_string(PrimitiveString::create_from_fly_string(vm, &string));
    }
    Value::from_string(PrimitiveString::create_from_ascii(vm, keyword.as_bytes()))
}

/// Whether the string is an ASCII case-insensitive match for an ASCII keyword,
/// https://infra.spec.whatwg.org/#ascii-case-insensitive
fn is_ascii_case_insensitive_match(string: &Utf16StringUnits<'_>, keyword: &str) -> bool {
    let keyword = keyword.as_bytes();
    match string {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.eq_ignore_ascii_case(keyword),
        Utf16StringUnits::Utf16(units) => {
            units.len() == keyword.len()
                && units
                    .iter()
                    .zip(keyword)
                    .all(|(&unit, &byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
        }
    }
}

/// The shortest string that represents the integer as a valid integer, https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-integer
fn integer_string(value: i64) -> Utf16String {
    let mut digits = [0_u8; 20];
    let mut start = digits.len();
    let mut magnitude = value.unsigned_abs();
    loop {
        start -= 1;
        digits[start] = b'0' + (magnitude % 10) as u8;
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    if value < 0 {
        start -= 1;
        digits[start] = b'-';
    }
    Utf16String::from_ascii(&digits[start..])
}

/// The rules for parsing integers, https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers
/// NB: As in LibWeb's C++ (HTML/Numbers.cpp), a value that is not a 64-bit integer is an error.
fn parse_integer(input: Utf16StringUnits<'_>) -> Option<i64> {
    let (is_negative, magnitude) = parse_integer_sign_and_magnitude(input)?;
    if is_negative && magnitude == i64::MIN.unsigned_abs() {
        return Some(i64::MIN);
    }
    let value = i64::try_from(magnitude).ok()?;
    Some(if is_negative { -value } else { value })
}

/// The rules for parsing non-negative integers, https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-non-negative-integers
/// NB: A value too large for a u64 is u64::MAX, which is larger than any maximum a reflected attribute has.
fn parse_non_negative_integer(input: Utf16StringUnits<'_>) -> Option<u64> {
    // 1. Let input be the string being parsed.
    // 2. Let value be the result of parsing input using the rules for parsing integers.
    // 3. If value is an error, return an error.
    let (is_negative, magnitude) = parse_integer_sign_and_magnitude(input)?;
    // 4. If value is less than zero, return an error.
    if is_negative && magnitude != 0 {
        return None;
    }
    // 5. Return value.
    Some(magnitude)
}

/// The sign and the magnitude of the integer that the rules for parsing integers parse, or none for an error, with a
/// magnitude too large for a u64 as u64::MAX.
fn parse_integer_sign_and_magnitude(input: Utf16StringUnits<'_>) -> Option<(bool, u64)> {
    match input {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            parse_integer_units(units.iter().map(|&unit| u16::from(unit)))
        }
        Utf16StringUnits::Utf16(units) => parse_integer_units(units.iter().copied()),
    }
}

fn parse_integer_units(mut input: impl Iterator<Item = u16>) -> Option<(bool, u64)> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    // 3. Let sign have the value "positive".
    // 4. Skip ASCII whitespace within input given position.
    // 5. If position is past the end of input, return an error.
    let mut current = input.find(|&unit| !is_ascii_whitespace(unit))?;

    // 6. If the character indicated by position (the first character) is a U+002D HYPHEN-MINUS character (-):
    //    1. Let sign be "negative".
    //    2. Advance position to the next character.
    //    3. If position is past the end of input, return an error.
    // 7. Otherwise, if the character indicated by position (the first character) is a U+002B PLUS SIGN character (+):
    //    1. Advance position to the next character. (The "+" is ignored, but it is not conforming.)
    //    2. If position is past the end of input, return an error.
    let is_negative = current == u16::from(b'-');
    if is_negative || current == u16::from(b'+') {
        current = input.next()?;
    }

    // 8. If the character indicated by position is not an ASCII digit, then return an error.
    if !is_ascii_digit(current) {
        return None;
    }

    // 9. Collect a sequence of code points that are ASCII digits from input given position, and interpret the
    //    resulting sequence as a base-ten integer. Let value be that integer.
    let mut magnitude = u64::from(current - u16::from(b'0'));
    for unit in input.take_while(|&unit| is_ascii_digit(unit)) {
        magnitude = magnitude
            .saturating_mul(10)
            .saturating_add(u64::from(unit - u16::from(b'0')));
    }

    // 10. If sign is "positive", return value, otherwise return the result of subtracting value from zero.
    Some((is_negative, magnitude))
}

/// https://infra.spec.whatwg.org/#ascii-whitespace
fn is_ascii_whitespace(unit: u16) -> bool {
    matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// https://infra.spec.whatwg.org/#ascii-digit
fn is_ascii_digit(unit: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&unit)
}

/// Defines the reflected attribute of the number on an interface prototype object.
pub(crate) fn define_reflected_attribute(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>, number: usize) {
    let attribute = &REFLECTED_ATTRIBUTES[number];
    if ContentAttribute::short(attribute.content_attribute).is_none() {
        let interned = &INTERNED_CONTENT_ATTRIBUTES[number];
        if interned.load(Ordering::Relaxed) == 0 {
            // NB: The interned string lives for as long as the program does, as its raw word is never released.
            interned.store(
                ContentAttribute::leak(Utf16FlyString::from_utf8(attribute.content_attribute)).raw(),
                Ordering::Relaxed,
            );
        }
    }
    let [getter, setter]: [RawNativeFunctionPointer; 2] = REFLECTED_ATTRIBUTE_ACCESSORS[number];
    define_attribute(vm, realm, prototype, attribute.name, getter, setter);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(string: &str) -> Option<i64> {
        parse_integer(Utf16String::from_utf8(string).as_units())
    }

    #[test]
    fn parses_integers_as_the_cpp_bindings_do() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("  "), None);
        assert_eq!(parse("-"), None);
        assert_eq!(parse("+"), None);
        assert_eq!(parse("x1"), None);
        assert_eq!(parse("\u{a0}1"), None);
        assert_eq!(parse("0"), Some(0));
        assert_eq!(parse("-0"), Some(0));
        assert_eq!(parse("+5"), Some(5));
        assert_eq!(parse(" \t\n\r\x0c12abc"), Some(12));
        assert_eq!(parse("-01"), Some(-1));
        assert_eq!(parse("000000000000000000000000000042"), Some(42));
        assert_eq!(parse("9223372036854775807"), Some(i64::MAX));
        assert_eq!(parse("9223372036854775808"), None);
        assert_eq!(parse("-9223372036854775808"), Some(i64::MIN));
        assert_eq!(parse("-9223372036854775809"), None);
        assert_eq!(parse("99999999999999999999"), None);
        assert_eq!(parse("1.5"), Some(1));
    }

    #[test]
    fn parses_non_negative_integers() {
        let parse = |string: &str| parse_non_negative_integer(Utf16String::from_utf8(string).as_units());
        assert_eq!(parse(""), None);
        assert_eq!(parse("-1"), None);
        assert_eq!(parse("-0"), Some(0));
        assert_eq!(parse(" 7x"), Some(7));
        assert_eq!(parse("+1000"), Some(1000));
        assert_eq!(parse("99999999999999999999"), Some(u64::MAX));
        assert_eq!(parse("-99999999999999999999"), None);
    }

    #[test]
    fn writes_integers() {
        for value in [0, 7, -7, 2_147_483_647, -2_147_483_648, 4_294_967_295] {
            assert_eq!(integer_string(value), Utf16String::from_utf8(&value.to_string()));
        }
    }
}
