/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSStyleProperties, https://drafts.csswg.org/cssom/#cssstyleproperties

use core::cell::Cell;
use core::ffi::c_void;
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{
    AccessorPart, Attribute, FunctionObject, Gc, NativeAccessorFunctions, NativeFunction, Object, PropertyAttributes,
    PropertyKey, Realm, ThrowCompletionOr, Trace, Value, Vm,
};
use libweb_rust::computed_style_read::ComputedStyleDeclarations;
use libweb_rust::dom::bindings::InterfaceObjectRef;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::{NativeDeclarationBlock, SharedDeclarationBlock, css_property_names};

use super::css_rule::AnyCSSRule;
use super::css_style_declaration::{
    CSSPropertyID, CSSStyleDeclaration, DeclarationsOwner, DeclaredDeclarations, impl_declaration_wrappable,
};
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{InterfaceCell, Ref, allocate, inherits, interface_cell, interface_object_ref};
use crate::bindings::world::BrandedCallContext;
use crate::html::environments::agent_data;

/// The getter or the setter of the accessors of the CSS properties.
pub(crate) type CSSPropertyFunction = fn(&Vm, &CSSPropertyAccessor) -> ThrowCompletionOr<Value>;

thread_local! {
    /// The getter and the setter of the accessors of the CSS properties, which the bindings pass to
    /// define_property_accessors().
    static PROPERTY_FUNCTIONS: Cell<Option<(CSSPropertyFunction, CSSPropertyFunction)>> = const { Cell::new(None) };
}

/// The name of each accessor of the CSS properties with the index of its property in the property names, in the order
/// the accessors are defined in.
// NB: Every realm of the agent defines the same accessors, so the agent makes their names once.
fn property_accessor_names(vm: &Vm) -> Rc<[(Utf16FlyString, u32)]> {
    agent_data(vm)
        .css_property_accessor_names
        .get_or_init(|| {
            let mut names = Vec::new();
            for (property_index, (property, _)) in css_property_names().enumerate() {
                let property_index = u32::try_from(property_index).expect("the CSS property count fits in u32");
                // https://drafts.csswg.org/cssom/#dom-cssstyleproperties-camel_cased_attribute
                let camel_cased = css_property_to_idl_attribute(property, false);
                names.push((Utf16FlyString::from_utf8(&camel_cased), property_index));
                // https://drafts.csswg.org/cssom/#dom-cssstyleproperties-webkit_cased_attribute
                if property.starts_with("-webkit-") {
                    let webkit_cased = css_property_to_idl_attribute(property, true);
                    names.push((Utf16FlyString::from_utf8(&webkit_cased), property_index));
                }
                // https://drafts.csswg.org/cssom/#dom-cssstyleproperties-dashed_attribute
                if property.contains('-') {
                    names.push((Utf16FlyString::from_utf8(property), property_index));
                }
            }
            names.into()
        })
        .clone()
}

/// Makes the getter or the setter of the accessor `key` of the CSS property at `property_index` of the property names.
fn make_property_function(
    vm: &Vm,
    realm: Gc<Realm>,
    key: &PropertyKey,
    property_index: u32,
    part: AccessorPart,
) -> Gc<FunctionObject> {
    let (property_name, property_id) = css_property_names()
        .nth(property_index as usize)
        .expect("the accessor is that of a CSS property");
    let (getter, setter) = PROPERTY_FUNCTIONS
        .get()
        .expect("the accessors of the CSS properties were defined");
    let call = |vm: &Vm, accessor: &CSSPropertyAccessor| (accessor.function)(vm, accessor);
    if part == AccessorPart::Getter {
        let capture = CSSPropertyAccessor {
            property_name,
            property: CSSPropertyID(property_id),
            function: getter,
        };
        NativeFunction::create(vm, capture, call, 0, key, Some(realm), Some("get"), None).upcast()
    } else {
        let capture = CSSPropertyAccessor {
            property_name,
            property: CSSPropertyID(property_id),
            function: setter,
        };
        NativeFunction::create(vm, capture, call, 1, key, Some(realm), Some("set"), None).upcast()
    }
}

/// What an accessor of a CSS property captures. NB: The name is static, so the collector has nothing to see in it.
#[derive(Trace)]
pub(crate) struct CSSPropertyAccessor {
    #[gc(untraced)]
    property_name: &'static str,
    /// The property, which LibWeb is asked for by its ID, so that no call looks its name up.
    #[gc(untraced)]
    property: CSSPropertyID,
    /// The getter or the setter that the accessor function runs.
    #[gc(untraced)]
    function: CSSPropertyFunction,
}

impl CSSPropertyAccessor {
    /// The accessor's security check identifier, which differs from the attribute's only where that cannot matter.
    pub(crate) fn property_name(&self) -> &'static str {
        self.property_name
    }
}

#[derive(Trace)]
#[repr(C)]
pub(crate) struct CSSStyleProperties {
    pub(crate) declaration: CSSStyleDeclaration,
}

impl_declaration_wrappable!(CSSStyleProperties);

inherits!(CSSStyleProperties, CSSStyleDeclaration, declaration);

/// https://drafts.csswg.org/cssom/#css-property-to-idl-attribute
fn css_property_to_idl_attribute(property: &str, lowercase_first: bool) -> String {
    // 1. Let output be the empty string.
    let mut output = String::new();

    // 2. Let uppercase next be unset.
    let mut uppercase_next = false;

    // 3. If the lowercase first flag is set, remove the first character from property.
    let property = if lowercase_first { &property[1..] } else { property };

    // 4. For each character c in property:
    for c in property.chars() {
        // 1. If c is "-", set uppercase next.
        if c == '-' {
            uppercase_next = true;
        }
        // 2. Otherwise, if uppercase next is set, unset uppercase next and append c converted to ASCII uppercase to
        //    output.
        else if uppercase_next {
            uppercase_next = false;
            output.push(c.to_ascii_uppercase());
        }
        // 3. Otherwise, append c to output.
        else {
            output.push(c);
        }
    }

    // 5. Return output.
    output
}

impl CSSStyleProperties {
    /// The object that getComputedStyle() returns.
    pub(crate) fn create_computed(
        vm: &Vm,
        element: CppCell,
        declarations: Option<ComputedStyleDeclarations>,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            declaration: CSSStyleDeclaration::computed(element, declarations),
        })
    }

    /// The object of the declarations of the rule.
    pub(crate) fn create_for_rule(vm: &Vm, rule: AnyCSSRule) -> Ref<Self> {
        // https://drafts.csswg.org/cssom/#dom-cssstylerule-style
        // The style attribute must return a CSSStyleProperties object for the style rule, with the following properties:
        //     computed flag: Unset.
        //     readonly flag: Unset.
        //     declarations: The declared declarations in the rule, in specified order.
        //     parent CSS rule: The context object.
        //     owner node: Null.
        let block = rule.native_rule().cssom_declarations();
        allocate(vm, |_| Self {
            declaration: CSSStyleDeclaration::Declared(DeclaredDeclarations::new(DeclarationsOwner::Rule(rule), block)),
        })
    }

    fn declared(&self) -> &DeclaredDeclarations {
        self.declaration.declared().expect("C++ holds no computed style")
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyleproperties-cssfloat
    pub(crate) fn css_float(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The cssFloat attribute, on getting, must return the result of invoking getPropertyValue() with float as
        // argument.
        Ok(self.declaration.get("float"))
    }

    pub(crate) fn set_css_float(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        // On setting, the attribute must invoke setProperty() with float as first argument, as second argument the
        // given value, and no third argument. Any exceptions thrown must be re-thrown.
        self.declaration.set("float", value)
    }

    pub(crate) fn property_value(
        &self,
        _: &BrandedCallContext<'_>,
        property: &CSSPropertyAccessor,
    ) -> WebIdlResult<Utf16String> {
        Ok(self.declaration.get_by_id(property.property, property.property_name))
    }

    pub(crate) fn set_property_value(
        &self,
        _: &BrandedCallContext<'_>,
        property: &CSSPropertyAccessor,
        value: Utf16String,
    ) -> WebIdlResult<()> {
        self.declaration
            .set_by_id(property.property, property.property_name, value)
    }

    /// Defines the accessors of the CSS properties on the interface prototype object. Their functions are made when
    /// something first asks for them.
    pub(crate) fn define_property_accessors(
        vm: &Vm,
        realm: Gc<Realm>,
        prototype: Gc<Object>,
        getter: CSSPropertyFunction,
        setter: CSSPropertyFunction,
    ) {
        PROPERTY_FUNCTIONS.set(Some((getter, setter)));
        let attributes = PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::ENUMERABLE);
        for (name, property_index) in property_accessor_names(vm).iter() {
            let key = PropertyKey::from(name.clone());
            let functions = NativeAccessorFunctions::Made {
                maker: make_property_function,
                payload: *property_index,
            };
            prototype.define_native_accessor_with_functions(vm, realm, &key, functions, attributes);
        }
    }
}

/// The CSSStyleProperties of the inline style of the element, which takes over the block.
pub(crate) fn create_css_style_properties(element: &NodeCell, block: NativeDeclarationBlock) -> InterfaceObjectRef {
    // https://drafts.csswg.org/cssom/#dom-elementcssinlinestyle-style
    // The style attribute must return a CSS declaration block object whose readonly flag is unset, whose parent CSS
    // rule is null, and whose owner node is the context object.
    let owner = DeclarationsOwner::Element(CppCell::of_node(element));
    interface_object_ref(allocate(Vm::of_this_thread(), |_| CSSStyleProperties {
        declaration: CSSStyleDeclaration::Declared(DeclaredDeclarations::new(owner, block)),
    }))
}

/// create_css_style_properties(), for C++.
///
/// # Safety
///
/// `block` must be a block that the caller owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_css_style_properties_create(
    element: &NodeCell,
    block: *mut NativeDeclarationBlock,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let block = unsafe { *Box::from_raw(block) };
    create_css_style_properties(element, block).cell().as_ptr()
}

pub(crate) fn css_style_properties_declarations(properties: InterfaceObjectRef) -> SharedDeclarationBlock {
    let properties = interface_cell(&properties).implementation::<CSSStyleProperties>();
    properties.declared().block().data()
}

pub(crate) fn with_css_style_properties_block(
    properties: InterfaceObjectRef,
    callback: &mut dyn FnMut(&NativeDeclarationBlock),
) {
    let properties = interface_cell(&properties).implementation::<CSSStyleProperties>();
    callback(properties.declared().block());
}

/// The declarations, which live as long as the object.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_declarations(properties: &InterfaceCell) -> *const NativeDeclarationBlock {
    properties.object::<CSSStyleProperties>().declared().block()
}

pub(crate) fn css_style_properties_is_updating(properties: InterfaceObjectRef) -> bool {
    let properties = interface_cell(&properties).implementation::<CSSStyleProperties>();
    properties.declared().is_updating()
}

/// Sets the property to the text, or removes it if the text is empty.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_set_property(properties: &InterfaceCell, property_id: u16, value: usize) {
    // SAFETY: LibWeb hands over the string.
    let value = unsafe { Utf16String::from_raw_owned(value) };
    let properties = properties.object::<CSSStyleProperties>();
    let declared = properties.declared();
    declared.set_supported_property(property_id, &Utf16String::default(), &value, &Utf16String::default());
}

/// Sets the properties that the block declares.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_set_properties(properties: &InterfaceCell, block: &NativeDeclarationBlock) {
    let properties = properties.object::<CSSStyleProperties>();
    let declared = properties.declared();
    declared.change_declarations(|declarations| declarations.cssom_set_all(block));
}

/// Takes the declarations of the block as they are, without updating the style attribute.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_set_declarations(
    properties: &InterfaceCell,
    block: &NativeDeclarationBlock,
) {
    let properties = properties.object::<CSSStyleProperties>();
    properties.declared().block().cssom_replace(block);
}

/// Takes the declarations that the text parses as, without updating the style attribute.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_set_declarations_from_text(properties: &InterfaceCell, text: usize) {
    // SAFETY: LibWeb hands over the string.
    let text = unsafe { Utf16String::from_raw_owned(text) };
    let properties = properties.object::<CSSStyleProperties>();
    properties.declared().set_declarations_from_text(&text);
}
