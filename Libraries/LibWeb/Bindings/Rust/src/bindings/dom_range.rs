/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Ranges as the bindings of the members of AbstractRange and Range that are implemented in Rust hold them: the C++
//! object behind a wrapper, found and checked without calling into C++, and handed to libweb_rust's entry points for
//! the bindings, libweb_rust::dom::bindings.

use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{ErrorKind, ErrorType, Gc, Object, Realm, ThrowCompletionOr, Value, Vm, wrappable_of};
use libweb_rust::dom::bindings::{self as dom_bindings, RangeCell, RangeException, RangeInterface, RangeOutcome};

use crate::bindings::conversions::ToJs;
use crate::bindings::dom_node::{validity_exception, wrap_wrappable};
use crate::bindings::interface::{SecurityCheckType, perform_a_security_check};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// A range that a binding runs on or receives, as the start of its cell.
///
/// NB: A DomRange lives only on the stack, where the conservative scan recognizes the start of the range's cell and
///     keeps the range alive, as it does for a GC::Ref<DOM::Range> in C++. Nothing that the collector does not scan
///     holds one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DomRange(NonNull<RangeCell>);

impl DomRange {
    /// The range whose cell starts at `cell`.
    ///
    /// # Safety
    ///
    /// `cell` must be the start of a live range.
    #[inline(always)]
    pub(crate) unsafe fn from_cell(cell: &RangeCell) -> Self {
        Self(NonNull::from(cell))
    }

    #[inline(always)]
    pub(crate) fn cell(&self) -> &RangeCell {
        // SAFETY: A DomRange holds a live range, see above.
        unsafe { self.0.as_ref() }
    }

    /// The range that implements `interface` that the object wraps, if it is a wrapper of one.
    #[inline(always)]
    pub(crate) fn of_wrapper(object: &Object, interface: RangeInterface) -> Option<Self> {
        let wrappable = wrappable_of(object)?;
        // SAFETY: The wrappable slot of a platform object holds a live Bindings::Wrappable, which its wrapper keeps
        //         alive.
        let is_range = unsafe { dom_bindings::wrappable_is_range(wrappable, interface) };
        is_range.then(|| Self(wrappable.cast()))
    }
}

/// https://webidl.spec.whatwg.org/#js-interface
impl ToJs for DomRange {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        // SAFETY: A range is a live Bindings::GCAllocatedWrappable.
        Ok(Value::from_object(unsafe { wrap_wrappable(cx, self.0.cast()) }))
    }
}

/// The range an attribute or an operation of AbstractRange or Range runs on, if the this value is a wrapper of a range
/// that implements `interface`, with the wrapper's realm. A nullish this value stands for the global object of the
/// current realm. https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_range(
    vm: &Vm,
    interface: RangeInterface,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomRange, Gc<Realm>)> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if let Some(range) = DomRange::of_wrapper(&object, interface) {
            return Ok((range, object.shape().realm()));
        }
    }
    this_is_not_a_range(vm, this_value, name, identifier, check_type)
}

#[cold]
#[inline(never)]
fn this_is_not_a_range(
    vm: &Vm,
    this_value: Value,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomRange, Gc<Realm>)> {
    // NB: This runs after the check above, which no Window or Location object passes.
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name])
}

/// A range that implements `interface`, whose name is `name`, converted from a JS value,
/// https://webidl.spec.whatwg.org/#js-interface
#[inline(always)]
pub(crate) fn to_dom_range(
    vm: &Vm,
    value: Value,
    interface: RangeInterface,
    name: &str,
) -> ThrowCompletionOr<DomRange> {
    // 1. If V implements I, then return the IDL interface type value that represents a reference to that platform
    //    object.
    if value.is_object()
        && let Some(range) = DomRange::of_wrapper(&value.as_object(), interface)
    {
        return Ok(range);
    }
    // 2. Throw a TypeError.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name])
}

/// Throws the DOMException that libweb_rust's answer `exception` to a range method says to throw, if any, given the
/// argument that caused it, as DOM::Range does for the C++ callers.
#[inline(always)]
pub(crate) fn check_range_exception(exception: RangeException, argument: u32) -> WebIdlResult<()> {
    match exception {
        RangeException::None => Ok(()),
        _ => Err(range_exception(exception, argument)),
    }
}

/// The DOMException that libweb_rust's answer `exception` to a range method, which is not RangeException::None, says to
/// throw, given the argument that caused it.
#[cold]
#[inline(never)]
pub(crate) fn range_exception(exception: RangeException, argument: u32) -> Exception {
    let (name, message) = match exception {
        RangeException::None => unreachable!("no exception throws nothing"),
        RangeException::InvalidNodeTypeError => ("InvalidNodeTypeError", "Node cannot be a DocumentType.".to_owned()),
        RangeException::IndexSizeError => (
            "IndexSizeError",
            format!("Node does not contain a child at offset {argument}"),
        ),
        RangeException::NotSupportedError => (
            "NotSupportedError",
            format!(
                "Expected 'how' to be one of START_TO_START (0), START_TO_END (1), END_TO_END (2) or END_TO_START (3), \
                 got {argument}"
            ),
        ),
        RangeException::WrongDocumentError => (
            "WrongDocumentError",
            "Given node is not in the same tree as the range.".to_owned(),
        ),
        RangeException::NodeHasNoParent => ("InvalidNodeTypeError", "Given node has no parent.".to_owned()),
        RangeException::ContainedChildIsADoctype => {
            ("HierarchyRequestError", "Contained child is a DocumentType".to_owned())
        }
        RangeException::InappropriateStartNodeForInsertion => (
            "HierarchyRequestError",
            "Range has inappropriate start node for insertion".to_owned(),
        ),
        RangeException::NonTextNodeIsPartiallyContained => (
            "InvalidStateError",
            "Non-Text node is partially contained in range.".to_owned(),
        ),
        RangeException::InvalidNewParentType => ("InvalidNodeTypeError", "Invalid parent node type".to_owned()),
        RangeException::SubstringOffsetOutOfRange => ("IndexSizeError", "Substring offset out of range.".to_owned()),
        RangeException::ReplacementOffsetOutOfRange => {
            ("IndexSizeError", "Replacement offset out of range.".to_owned())
        }
        RangeException::SplitOffsetOutOfRange => ("IndexSizeError", "Split offset is greater than length".to_owned()),
        RangeException::PreInsertValidity => unreachable!("a range method that inserts answers a RangeOutcome"),
        RangeException::CloneThrew => unreachable!("the slot of the clone holds the exception"),
    };
    Exception::Dom(name, Utf16String::from_utf8(&message))
}

/// The DOMException that libweb_rust's answer `outcome` to a range method that changes the tree says to throw, which is
/// neither RangeException::None nor RangeException::CloneThrew.
#[cold]
#[inline(never)]
pub(crate) fn range_outcome_exception(outcome: RangeOutcome) -> Exception {
    match outcome.pre_insert_validity() {
        Some(validity) => validity_exception(validity),
        None => range_exception(outcome.exception, outcome.argument),
    }
}
