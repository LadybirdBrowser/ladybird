/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSStyleProperties, https://drafts.csswg.org/cssom/#cssstyleproperties

use ak::Utf16String;
use libjs_rust::api::static_properties::{StaticProperty, StaticPropertyValue};
use libjs_rust::api::{
    AccessorPart, Attribute, FunctionObject, Gc, NativeAccessorFunctionMaker, NativeAccessorFunctions, NativeClosure,
    NativeFunction, PropertyAttributes, PropertyKey, Realm, ThrowCompletionOr, Trace, Value, Vm,
};
use libweb_rust::computed_style_read::ComputedStyleDeclarations;
use libweb_rust::dom::bindings::InterfaceObjectRef;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::web_animations::CommittedStyles;
use libweb_rust::{CSS_PROPERTY_NAMES, NativeDeclarationBlock, SharedDeclarationBlock};

use super::css_rule::AnyCSSRule;
use super::css_style_declaration::{
    CSSPropertyID, CSSStyleDeclaration, DeclarationsOwner, DeclaredDeclarations, impl_declaration_wrappable,
};
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, allocate, inherits, interface_cell, interface_object_ref};
use crate::bindings::world::BrandedCallContext;

/// The getter or the setter of the accessors of the CSS properties.
pub(crate) type CSSPropertyFunction = fn(&Vm, &CSSPropertyAccessor) -> ThrowCompletionOr<Value>;

/// The accessor `name` of the CSS property at `property_index` of the property names, whose functions `maker` makes.
/// The bindings generator writes one for each name of css_property_attributes().
#[inline(always)]
pub(crate) const fn css_property_accessor(
    name: &'static str,
    property_index: u32,
    maker: NativeAccessorFunctionMaker,
) -> StaticProperty {
    StaticProperty::new(
        name,
        StaticPropertyValue::Accessor(NativeAccessorFunctions::Made {
            maker,
            payload: property_index,
        }),
        PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::ENUMERABLE),
    )
}

/// The index of the property in the property names.
pub(crate) const fn css_property_index(property: &str) -> u32 {
    let property = property.as_bytes();
    let (mut low, mut high) = (0, CSS_PROPERTY_NAMES.len());
    while low < high {
        let middle = usize::midpoint(low, high);
        let name = CSS_PROPERTY_NAMES[middle].0.as_bytes();
        let mut index = 0;
        while index < name.len() && index < property.len() && name[index] == property[index] {
            index += 1;
        }
        if index == name.len() && index == property.len() {
            return middle as u32;
        }
        if index == name.len() || (index < property.len() && name[index] < property[index]) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    panic!("the CSS parser does not know the property")
}

/// Makes the getter or the setter of the accessor `key` of the CSS property at `property_index` of the property names,
/// which runs `getter` or `setter`.
pub(crate) fn make_property_function(
    vm: &Vm,
    realm: Gc<Realm>,
    key: &PropertyKey,
    property_index: u32,
    part: AccessorPart,
    getter: CSSPropertyFunction,
    setter: CSSPropertyFunction,
) -> Gc<FunctionObject> {
    let (property_name, property_id) = CSS_PROPERTY_NAMES[property_index as usize];
    if part == AccessorPart::Getter {
        let accessor = CSSPropertyAccessor {
            property_name,
            property: CSSPropertyID(property_id),
            function: getter,
        };
        NativeFunction::create_closure(vm, accessor, 0, key, Some(realm), Some("get")).upcast()
    } else {
        let accessor = CSSPropertyAccessor {
            property_name,
            property: CSSPropertyID(property_id),
            function: setter,
        };
        NativeFunction::create_closure(vm, accessor, 1, key, Some(realm), Some("set")).upcast()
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

impl NativeClosure for CSSPropertyAccessor {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        (self.function)(vm, self)
    }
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

    /// Replaces the declarations with those that `text` parses as.
    pub(crate) fn set_declarations_from_text(&self, text: &Utf16String) {
        self.declared().change_declarations(|_| {
            self.declared().set_declarations_from_text(text);
            true
        });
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

pub(crate) fn css_style_properties_is_updating(properties: InterfaceObjectRef) -> bool {
    let properties = interface_cell(&properties).implementation::<CSSStyleProperties>();
    properties.declared().is_updating()
}

pub(crate) fn set_css_style_property(properties: InterfaceObjectRef, property: u16, value: &Utf16String) {
    let properties = interface_cell(&properties).implementation::<CSSStyleProperties>();
    let default = Utf16String::default();
    properties
        .declared()
        .set_supported_property(property, &default, value, &default);
}

/// Sets the declarations an animation commits in the inline style of its target.
pub(crate) fn commit_styles(styles: CommittedStyles) {
    let properties = interface_cell(&styles.inline_style).implementation::<CSSStyleProperties>();
    properties.declared().change_declarations(|block| {
        let mut updated = false;
        for (property, name, value) in styles.declarations {
            updated |= block.cssom_set(property, &name, value, false);
        }
        updated
    });
}
