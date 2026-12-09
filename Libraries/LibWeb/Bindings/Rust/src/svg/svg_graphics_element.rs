/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGGraphicsElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/types.html#InterfaceSVGGraphicsElement

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Vm;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::svg::reflection::reflected_object;
use crate::svg::svg_animated_transform_list::SVGAnimatedTransformList;
use crate::svg::svg_string_list::{SVGStringList, Separator};

/// Synchronizes the SVGStringList whose cell starts at `cell` with its reflected attribute.
/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
fn synchronize_cell(cell: NonNull<c_void>) {
    // SAFETY: The element passes the cell of an SVGStringList that it keeps.
    let list = unsafe { cell_from_abi::<SVGStringList>(cell.as_ptr()) };
    list.synchronize(Vm::of_this_thread());
}

/// The list that reflects the content attribute of the element, whose strings are separated as `separator` says. The
/// element keeps the list, so it is the same object each time.
fn tests_list(this: &DomNode, attribute: &'static str, separator: Separator) -> Ref<SVGStringList> {
    reflected_object(
        this,
        attribute,
        0,
        Some(synchronize_cell),
        |vm, element, reflected_attribute| SVGStringList::create(vm, element, reflected_attribute, separator),
    )
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGraphicsElement__transform
pub(crate) fn transform(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Ref<SVGAnimatedTransformList>> {
    // The transform IDL attribute reflects the computed value of the transform property and its corresponding
    // ‘transform’ presentation attribute.
    // FIXME: Reflect the computed value of the transform property rather than only the presentation attribute.
    Ok(SVGAnimatedTransformList::reflect(this, "transform"))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGTests__requiredExtensions
pub(crate) fn required_extensions(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Ref<SVGStringList>> {
    // The requiredExtensions IDL attribute reflects the ‘requiredExtensions’ content attribute.
    // NB: The attribute's value is a set of space-separated tokens.
    Ok(tests_list(this, "requiredExtensions", Separator::Whitespace))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGTests__systemLanguage
pub(crate) fn system_language(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Ref<SVGStringList>> {
    // The systemLanguage IDL attribute reflects the ‘systemLanguage’ content attribute.
    // NB: The attribute's value is a set of comma-separated tokens.
    Ok(tests_list(this, "systemLanguage", Separator::Comma))
}
