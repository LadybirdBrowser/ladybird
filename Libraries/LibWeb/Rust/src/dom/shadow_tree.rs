/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Build a user agent shadow tree and keep traced references to its named elements.
//!
//! Each tag denotes a `CreatedElementName`. An optional `as name` gives the generated struct a field
//! and an accessor for the element. Only elements inside an `if` have optional accessors.
//! Parenthesize conditions containing top-level braces so they aren't mistaken for the branch body.
//! See `html/media_controls/tree.rs` for an example.

macro_rules! shadow_tree {
    ($vis:vis struct $parts:ident($($arg:ident: $ty:ty),* $(,)?) { $($tree:tt)* }) => {
        $crate::dom::shadow_tree::shadow_tree!(@fields [$vis $parts] [] required; $($tree)*);

        impl $parts {
            /// Appends the tree to `root` and fills in the named parts.
            ///
            /// # Safety
            ///
            /// The host must trace these parts from before construction until they are cleared or dropped.
            $vis unsafe fn build(
                &self,
                main_thread: &mut $crate::stage::MayRunScript<'_>,
                root: $crate::dom::node_ref::NodeRef,
                $($arg: $ty,)*
            ) {
                $crate::dom::shadow_tree::shadow_tree!(@append self main_thread root; $($tree)*);
            }
        }
    };

    // An expr matcher can't be followed by a brace. Gather the condition up to the body,
    // then give the calling pass the same branch with the condition in parentheses.
    (@condition [$($pass:tt)*] [$($condition:tt)+] { $($body:tt)* } $($rest:tt)*) => {
        $crate::dom::shadow_tree::shadow_tree!($($pass)* if ($($condition)+) { $($body)* } $($rest)*);
    };
    (@condition $pass:tt [$($condition:tt)*] $next:tt $($rest:tt)*) => {
        $crate::dom::shadow_tree::shadow_tree!(@condition $pass [$($condition)* $next] $($rest)*);
    };

    // Collect the names first, since a macro must emit the whole struct at once.
    // Restore the enclosing branch's kind after visiting the children of an if.
    (@fields $decl:tt $fields:tt $kind:ident; if $condition:tt { $($children:tt)* } $($rest:tt)*) => {
        $crate::dom::shadow_tree::shadow_tree!(@fields $decl $fields optional; $($children)* @resume $kind; $($rest)*);
    };
    (@fields $decl:tt $fields:tt $kind:ident; if $($tokens:tt)*) => {
        $crate::dom::shadow_tree::shadow_tree!(@condition [@fields $decl $fields $kind;] [] $($tokens)*);
    };
    (@fields $decl:tt $fields:tt $kind:ident; @resume $outer:ident; $($rest:tt)*) => {
        $crate::dom::shadow_tree::shadow_tree!(@fields $decl $fields $outer; $($rest)*);
    };
    (@fields $decl:tt [$($fields:tt)*] $kind:ident;
        $tag:ident $(as $field:ident)? ($($attrs:tt)*) { $($children:tt)* } $($rest:tt)*) => {
        $crate::dom::shadow_tree::shadow_tree!(@fields $decl [$($fields)* $(($field $kind))?] $kind; $($children)* $($rest)*);
    };
    (@fields $decl:tt $fields:tt $kind:ident; text($text:expr); $($rest:tt)*) => {
        $crate::dom::shadow_tree::shadow_tree!(@fields $decl $fields $kind; $($rest)*);
    };
    (@fields [$vis:vis $parts:ident] [$(($name:ident $kind:ident))*] required;) => {
        #[derive(Default, libgc_api::Trace)]
        $vis struct $parts {
            $($name: $crate::dom::node_core::NodeMember,)*
        }

        impl $parts {
            $vis fn clear(&self) {
                $(self.$name.set(None);)*
            }

            $($crate::dom::shadow_tree::shadow_tree!(@accessor $kind $vis $name);)*
        }
    };
    (@accessor required $vis:vis $name:ident) => {
        $vis fn $name(&self) -> $crate::dom::node_ref::NodeRef {
            // SAFETY: The caller of build keeps the parts traced until clear.
            unsafe { $crate::dom::node_ref::NodeRef::from_member(&self.$name) }
                .expect(concat!(stringify!($name), " is always present in the built shadow tree"))
        }
    };
    (@accessor optional $vis:vis $name:ident) => {
        $vis fn $name(&self) -> Option<$crate::dom::node_ref::NodeRef> {
            // SAFETY: The caller of build keeps the parts traced until clear.
            unsafe { $crate::dom::node_ref::NodeRef::from_member(&self.$name) }
        }
    };

    (@append $parts:ident $main:ident $parent:ident;) => {};
    (@append $parts:ident $main:ident $parent:ident; if ($condition:expr) { $($children:tt)* } $($rest:tt)*) => {
        if $condition {
            $crate::dom::shadow_tree::shadow_tree!(@append $parts $main $parent; $($children)*);
        }
        $crate::dom::shadow_tree::shadow_tree!(@append $parts $main $parent; $($rest)*);
    };
    (@append $parts:ident $main:ident $parent:ident; if $($tokens:tt)*) => {
        $crate::dom::shadow_tree::shadow_tree!(@condition [@append $parts $main $parent;] [] $($tokens)*);
    };
    (@append $parts:ident $main:ident $parent:ident; text($text:expr); $($rest:tt)*) => {
        let text = $crate::dom::node_objects::create_text($main, $parent, ak::Utf16String::from_utf8($text));
        $crate::dom::pre_insert::append($main, $parent, text);
        $crate::dom::shadow_tree::shadow_tree!(@append $parts $main $parent; $($rest)*);
    };
    (@append $parts:ident $main:ident $parent:ident;
        $tag:ident $(as $field:ident)? ($($attr:literal = $value:expr),* $(,)?) { $($children:tt)* } $($rest:tt)*) => {
        {
            use $crate::dom::element_factory::{CreatedElementName, create_html_element};
            let element = create_html_element($main, $parent.document(), CreatedElementName::$tag);
            $(
                $crate::html::html_element::set_attribute_value(
                    $main,
                    element,
                    const { $crate::dom::strings::BorrowedString::constant($attr) },
                    ak::Utf16String::from_utf8($value),
                );
            )*
            $crate::dom::pre_insert::append($main, $parent, element);
            $($parts.$field.set(Some(element.pointer()));)?
            $crate::dom::shadow_tree::shadow_tree!(@append $parts $main element; $($children)*);
        }
        $crate::dom::shadow_tree::shadow_tree!(@append $parts $main $parent; $($rest)*);
    };
}

pub(crate) use shadow_tree;
