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

        impl $crate::bindings::interface::Wrappable for $interface {
            fn cpp_parent(&self) -> Option<core::ptr::NonNull<core::ffi::c_void>> {
                self.declaration.as_cpp_parent()
            }
        }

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
    ($interface:ident, $create:ident, $($attributes:tt)+) => {
        $crate::css::css_descriptors::descriptors_interface!(@attributes $interface, $($attributes)+);

        /// A new object that owns the descriptors, which LibWeb created.
        ///
        /// # Safety
        ///
        /// `descriptors` must be the live cell of a Web::CSS::CSSStyleProperties, and `block` its declarations.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $create(
            descriptors: *mut core::ffi::c_void,
            block: *const libweb_rust::NativeDeclarationBlock,
        ) {
            // SAFETY: The caller passes a live cell.
            let (vm, descriptors) = unsafe {
                (
                    $crate::bindings::cpp_cell::vm_of_cell(descriptors),
                    $crate::bindings::cpp_cell::CppCell::from_raw(descriptors),
                )
            };
            let object = $crate::bindings::interface::allocate(vm, |_| $interface {
                declaration: $crate::css::css_style_declaration::CSSStyleDeclaration::new(descriptors, block),
            });
            object.declaration.set_owner(object);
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
