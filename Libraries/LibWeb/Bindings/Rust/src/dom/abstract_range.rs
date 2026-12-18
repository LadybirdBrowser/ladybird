/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AbstractRange, https://dom.spec.whatwg.org/#interface-abstractrange

use core::ffi::c_void;

use libjs_rust::api::{Gc, Object, ThrowCompletionOr, Trace, Value};
use libweb_rust::dom::bindings::{self as dom_bindings, RangeCell};
use libweb_rust::dom::direct_getters::Field;
use libweb_rust::dom::range::{RANGE_CORE_OFFSET, RangeCore};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::ToJs;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Inherits, Interface, Ref, Wrappable, Wrapped, implementation_if, wrap};
use crate::bindings::world::BrandedCallContext;
use crate::dom::range::Range;
use crate::dom::static_range::StaticRange;

// https://dom.spec.whatwg.org/#abstractrange
#[derive(Trace)]
#[repr(transparent)]
pub(crate) struct AbstractRange {
    core: RangeCore,
}

const _: () = assert!(Wrapped::<AbstractRange>::IMPLEMENTATION_OFFSET_IN_CELL == RANGE_CORE_OFFSET);

impl Wrappable for AbstractRange {}

impl AbstractRange {
    pub(crate) const START_CONTAINER_GETTER: Field = RangeCore::START_CONTAINER_GETTER;
    pub(crate) const START_OFFSET_GETTER: Field = RangeCore::START_OFFSET_GETTER;
    pub(crate) const END_CONTAINER_GETTER: Field = RangeCore::END_CONTAINER_GETTER;
    pub(crate) const END_OFFSET_GETTER: Field = RangeCore::END_OFFSET_GETTER;

    pub(super) fn from_core(core: &RangeCore) -> &Self {
        // SAFETY: An AbstractRange is a transparent wrapper of its core.
        unsafe { &*core::ptr::from_ref(core).cast::<Self>() }
    }

    // https://dom.spec.whatwg.org/#dom-range-startcontainer
    #[inline(always)]
    pub(crate) fn start_container(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
        // SAFETY: The node is wrapped before anything calls into C++.
        let node = unsafe { dom_bindings::range_start_container(cx, &self.core) };
        // SAFETY: A range keeps its start node alive.
        Ok(unsafe { DomNode::from_cell(node) })
    }

    // https://dom.spec.whatwg.org/#dom-range-startoffset
    #[inline(always)]
    pub(crate) fn start_offset(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(dom_bindings::range_start_offset(&self.core))
    }

    // https://dom.spec.whatwg.org/#dom-range-endcontainer
    #[inline(always)]
    pub(crate) fn end_container(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
        // SAFETY: The node is wrapped before anything calls into C++.
        let node = unsafe { dom_bindings::range_end_container(cx, &self.core) };
        // SAFETY: A range keeps its end node alive.
        Ok(unsafe { DomNode::from_cell(node) })
    }

    // https://dom.spec.whatwg.org/#dom-range-endoffset
    #[inline(always)]
    pub(crate) fn end_offset(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(dom_bindings::range_end_offset(&self.core))
    }

    // https://dom.spec.whatwg.org/#dom-range-collapsed
    #[inline(always)]
    pub(crate) fn collapsed(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(dom_bindings::range_collapsed(&self.core))
    }
}

#[inline(always)]
pub(crate) fn cell_of_range<T: Interface + Inherits<AbstractRange>>(range: &Ref<T>) -> &RangeCell {
    // SAFETY: The cell is that of a range, which the reference keeps alive.
    unsafe { range.as_non_null().cast::<RangeCell>().as_ref() }
}

#[derive(Clone, Copy, Trace)]
pub(crate) enum AnyAbstractRange {
    AbstractRange(Ref<AbstractRange>),
    Range(Ref<Range>),
    StaticRange(Ref<StaticRange>),
}

impl AnyAbstractRange {
    pub(crate) fn of_wrapper(wrapper: Gc<Object>) -> Self {
        match implementation_if::<Range>(wrapper) {
            Some(range) => Self::Range(range),
            None => Self::StaticRange(implementation_if(wrapper).expect("the wrapper wraps a range")),
        }
    }

    pub(crate) fn wrap(self, cx: &BrandedCallContext<'_>) -> Gc<Object> {
        match self {
            Self::AbstractRange(range) => wrap(cx, range),
            Self::Range(range) => wrap(cx, range),
            Self::StaticRange(range) => wrap(cx, range),
        }
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        match self {
            Self::AbstractRange(range) => range.as_ptr().cast(),
            Self::Range(range) => range.as_ptr().cast(),
            Self::StaticRange(range) => range.as_ptr().cast(),
        }
    }
}

/// https://webidl.spec.whatwg.org/#js-interface
impl ToJs for AnyAbstractRange {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(self.wrap(cx)))
    }
}
