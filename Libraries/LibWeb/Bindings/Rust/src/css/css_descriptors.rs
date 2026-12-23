/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the interfaces of the descriptors of an at-rule share: each is a CSSStyleDeclaration with an attribute for each
//! descriptor.

/// An interface of the descriptors of an at-rule, with the getter and the setter of each descriptor.
macro_rules! descriptors_interface {
    (@attributes $interface:ident, $(($getter:ident, $setter:ident, $name:literal)),+ $(,)?) => {
        #[derive(libjs_rust::api::Trace)]
        pub(crate) struct $interface {
            declaration: $crate::css::css_style_declaration::CSSStyleDeclaration,
        }

        $crate::css::css_style_declaration::impl_declaration_wrappable!($interface);

        impl $crate::bindings::interface::Inherits<$crate::css::css_style_declaration::CSSStyleDeclaration>
            for $interface
        {
            fn parent(&self) -> &$crate::css::css_style_declaration::CSSStyleDeclaration {
                &self.declaration
            }
        }

        impl $interface {
            $(
                pub(crate) fn $getter(
                    &self,
                    _: &$crate::bindings::world::BrandedCallContext<'_>,
                ) -> $crate::bindings::WebIdlResult<ak::Utf16String> {
                    Ok(self.declaration.get($name))
                }

                pub(crate) fn $setter(
                    &self,
                    _: &$crate::bindings::world::BrandedCallContext<'_>,
                    value: ak::Utf16String,
                ) -> $crate::bindings::WebIdlResult<()> {
                    self.declaration.set($name, value)
                }
            )+
        }
    };
    (@declarations $interface:ident, $($attributes:tt)+) => {
        $crate::css::css_descriptors::descriptors_interface!(@attributes $interface, $($attributes)+);

        impl $interface {
            /// The descriptors that are the declarations of the rule.
            pub(crate) fn create(
                vm: &libjs_rust::api::Vm,
                rule: $crate::css::css_rule::AnyCSSRule,
            ) -> $crate::bindings::interface::Ref<Self> {
                use $crate::css::css_style_declaration::{CSSStyleDeclaration, DeclarationsOwner, DeclaredDeclarations};
                let block = rule.native_rule().cssom_declarations();
                $crate::bindings::interface::allocate(vm, |_| $interface {
                    declaration: CSSStyleDeclaration::Declared(DeclaredDeclarations::new(
                        DeclarationsOwner::Rule(rule),
                        block,
                    )),
                })
            }
        }
    };
    ($interface:ident, $($attributes:tt)+) => {
        $crate::css::css_descriptors::descriptors_interface!(@attributes $interface, $($attributes)+);

        impl $interface {
            /// The descriptors of the rule, of the at-rule with the id.
            pub(crate) fn create(
                vm: &libjs_rust::api::Vm,
                rule: $crate::css::css_rule::AnyCSSRule,
                at_rule: u8,
            ) -> $crate::bindings::interface::Ref<Self> {
                $crate::bindings::interface::allocate(vm, |_| $interface {
                    declaration: $crate::css::css_style_declaration::CSSStyleDeclaration::Descriptors(rule, at_rule),
                })
            }
        }
    };
}

pub(crate) use descriptors_interface;
