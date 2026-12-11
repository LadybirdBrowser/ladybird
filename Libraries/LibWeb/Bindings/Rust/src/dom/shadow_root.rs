/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of ShadowRoot that are implemented in Rust, https://dom.spec.whatwg.org/#interface-shadowroot

use libjs_rust::api::MarkedVec;
use libweb_rust::dom::bindings::{self as dom_bindings, ShadowRootFlag};

pub(crate) use super::document_or_shadow_root::{
    active_element, adopted_style_sheets, custom_element_registry, element_from_point, elements_from_point,
    fullscreen_element, picture_in_picture_element, pointer_lock_element, set_adopted_style_sheets, style_sheets,
};
use super::node::node_of;
use crate::animations::animation::AnyAnimation;
use crate::animations::document_or_shadow_root;
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://drafts.csswg.org/web-animations-1/#dom-documentorshadowroot-getanimations
pub(crate) fn get_animations<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<MarkedVec<'vm, AnyAnimation>> {
    document_or_shadow_root::get_animations(this, cx)
}

/// The enumeration ShadowRootMode of DOM/ShadowRoot.idl.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShadowRootMode {
    Open,
    Closed,
}

/// The enumeration SlotAssignmentMode of DOM/ShadowRoot.idl.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotAssignmentMode {
    Manual,
    Named,
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-mode
#[inline(always)]
pub(crate) fn mode(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<ShadowRootMode> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(match unsafe { dom_bindings::shadow_root_mode_is_closed(this.cell()) } {
        true => ShadowRootMode::Closed,
        false => ShadowRootMode::Open,
    })
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-delegatesfocus
#[inline(always)]
pub(crate) fn delegates_focus(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::shadow_root_flag(this.cell(), ShadowRootFlag::DelegatesFocus) })
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-serializable
#[inline(always)]
pub(crate) fn serializable(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::shadow_root_flag(this.cell(), ShadowRootFlag::Serializable) })
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-slotassignment
#[inline(always)]
pub(crate) fn slot_assignment(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<SlotAssignmentMode> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(
        match unsafe { dom_bindings::shadow_root_slot_assignment_is_manual(this.cell()) } {
            true => SlotAssignmentMode::Manual,
            false => SlotAssignmentMode::Named,
        },
    )
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-clonable
#[inline(always)]
pub(crate) fn clonable(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::shadow_root_flag(this.cell(), ShadowRootFlag::Clonable) })
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-host
#[inline(always)]
pub(crate) fn host(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(node_of(unsafe { dom_bindings::shadow_root_host(this.cell()) }))
}
