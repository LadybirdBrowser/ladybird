/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Selection, https://w3c.github.io/selection-api/#selection-interface
//!
//! The state of a selection and the algorithms that change it are those of its core, see
//! libweb_rust::selection::core, which the object embeds so that the editing algorithms reach it from the document.
//! What needs layout or the editing code, such as modify() and the stringifier, stays behind hooks of the C++ code, in
//! Selection/Selection.cpp, whose Selection::Selection is a thin shell of the object for the C++ callers.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::Trace;
use libweb_rust::dom::bindings::{RangeCell, RangeException, RangeInterface};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::selection::core::{
    self as selection_core, SELECTION_CORE_OFFSET, SelectionCore, SelectionDirection, SelectionError,
    SelectionException, SelectionResult,
};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_node, wrap_wrappable};
use crate::bindings::dom_range::{DomRange, range_exception};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, Wrapped, allocate, cell_into_abi};
use crate::bindings::{CallContext, Exception, WebIdlResult};

unsafe extern "C" {
    /// Writes the selected text of the text control the selection of the document is within to `text`, and answers
    /// whether there is one. Otherwise, brings the layout up to date where `range_has_contents` holds.
    fn web_selection_stringify_text_control_or_update_layout(
        document: *mut c_void,
        range_has_contents: bool,
        text: &mut usize,
    ) -> bool;
    /// Steps 5 to 11 of modify(), which need the directionality of the focus and caret navigation.
    fn web_selection_modify(selection: *mut c_void, move_selection: bool, direction: u8, granularity: u8);
}

/// What a method of a selection that the C++ callers call answers: none, or the exception it throws.
#[repr(C)]
pub(crate) struct SelectionOutcome {
    exception: SelectionException,
    range_exception: RangeException,
    argument: u32,
}

fn into_exception(error: SelectionError) -> Exception {
    let (name, message) = match error {
        SelectionError::Range(exception, argument) => return range_exception(exception, argument),
        SelectionError::Selection(exception) => match exception {
            SelectionException::CollapseDocumentType => {
                ("InvalidNodeTypeError", "Selection.collapse() with DocumentType node")
            }
            SelectionException::CollapseOffsetOutOfRange => (
                "IndexSizeError",
                "Selection.collapse() with offset longer than node's length",
            ),
            SelectionException::CollapseToStartOfEmpty => {
                ("InvalidStateError", "Selection.collapse_to_start() on empty range")
            }
            SelectionException::CollapseToEndOfEmpty => {
                ("InvalidStateError", "Selection.collapse_to_end() on empty range")
            }
            SelectionException::ExtendEmpty => ("InvalidStateError", "Selection.extend() on empty range"),
            SelectionException::AnchorOffsetOutOfRange => {
                ("IndexSizeError", "Anchor offset points outside of the anchor node")
            }
            SelectionException::FocusOffsetOutOfRange => {
                ("IndexSizeError", "Focus offset points outside of the focus node")
            }
            SelectionException::SelectAllChildrenDocumentType => (
                "InvalidNodeTypeError",
                "Selection.selectAllChildren() with DocumentType node",
            ),
            SelectionException::None | SelectionException::Range => {
                unreachable!("an error is an exception")
            }
        },
    };
    Exception::Dom(name, Utf16String::from_utf8(message))
}

fn error_into_outcome(error: SelectionError) -> SelectionOutcome {
    match error {
        SelectionError::Selection(exception) => SelectionOutcome {
            exception,
            range_exception: RangeException::None,
            argument: 0,
        },
        SelectionError::Range(range_exception, argument) => SelectionOutcome {
            exception: SelectionException::Range,
            range_exception,
            argument,
        },
    }
}

fn into_webidl(result: SelectionResult) -> WebIdlResult<()> {
    result.map_err(into_exception)
}

fn into_outcome(result: SelectionResult) -> SelectionOutcome {
    match result {
        Ok(()) => SelectionOutcome {
            exception: SelectionException::None,
            range_exception: RangeException::None,
            argument: 0,
        },
        Err(error) => error_into_outcome(error),
    }
}

/// A boundary point, https://dom.spec.whatwg.org/#concept-range-bp, whose node the range or the caller keeps alive.
type BoundaryPoint<'a> = (&'a NodeCell, u32);

fn node_of(node: CppInterface) -> DomNode {
    DomNode::of_wrapper(&node.wrapper(), NodeClassId::Node).expect("the bindings converted the value to a Node")
}

// https://w3c.github.io/selection-api/#selection-interface
#[derive(Trace)]
#[repr(C)]
pub(crate) struct Selection {
    // NB: The core is first, so that it starts SELECTION_CORE_OFFSET bytes into the cell, where the document reaches it.
    core: SelectionCore,
}

const _: () = assert!(Wrapped::<Selection>::IMPLEMENTATION_OFFSET_IN_CELL == SELECTION_CORE_OFFSET);

impl Wrappable for Selection {}

impl Selection {
    fn anchor(&self) -> Option<BoundaryPoint<'_>> {
        // SAFETY: The selection is live, and the bindings run on the main thread.
        unsafe { selection_core::anchor(&self.core) }
    }

    fn focus(&self) -> Option<BoundaryPoint<'_>> {
        // SAFETY: The selection is live, and the bindings run on the main thread.
        unsafe { selection_core::focus(&self.core) }
    }

    fn range_cell(&self) -> Option<&RangeCell> {
        // SAFETY: The selection keeps its range alive.
        self.core.range().map(|range| unsafe { range.as_ref() })
    }

    fn is_collapsed_steps(&self) -> bool {
        // SAFETY: The selection is live, and the bindings run on the main thread.
        unsafe { selection_core::is_collapsed(&self.core) }
    }

    // https://w3c.github.io/selection-api/#dom-selection-anchornode
    pub(crate) fn anchor_node(&self, cx: &mut CallContext) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.anchor().map(|(node, _)| node_to_js(cx, node)))
    }

    // https://w3c.github.io/selection-api/#dom-selection-anchoroffset
    pub(crate) fn anchor_offset(&self, _: &mut CallContext) -> WebIdlResult<u32> {
        Ok(self.anchor().map_or(0, |(_, offset)| offset))
    }

    // https://w3c.github.io/selection-api/#dom-selection-focusnode
    pub(crate) fn focus_node(&self, cx: &mut CallContext) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.focus().map(|(node, _)| node_to_js(cx, node)))
    }

    // https://w3c.github.io/selection-api/#dom-selection-focusoffset
    pub(crate) fn focus_offset(&self, _: &mut CallContext) -> WebIdlResult<u32> {
        Ok(self.focus().map_or(0, |(_, offset)| offset))
    }

    // https://w3c.github.io/selection-api/#dom-selection-iscollapsed
    pub(crate) fn is_collapsed(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.is_collapsed_steps())
    }

    // https://w3c.github.io/selection-api/#dom-selection-rangecount
    pub(crate) fn range_count(&self, _: &mut CallContext) -> WebIdlResult<u32> {
        Ok(u32::from(!self.core.is_empty()))
    }

    // https://w3c.github.io/selection-api/#dom-selection-type
    pub(crate) fn r#type(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        let Some(range) = self.range_cell() else {
            return Ok(Utf16String::from_utf8("None"));
        };
        // SAFETY: The range is live.
        if unsafe { libweb_rust::dom::bindings::range_collapsed(range) } {
            return Ok(Utf16String::from_utf8("Caret"));
        }
        Ok(Utf16String::from_utf8("Range"))
    }

    // https://w3c.github.io/selection-api/#dom-selection-direction
    pub(crate) fn direction(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from_utf8(
            match (self.core.is_empty(), self.core.direction()) {
                (true, _) | (false, SelectionDirection::Directionless) => "none",
                (false, SelectionDirection::Forwards) => "forward",
                (false, SelectionDirection::Backwards) => "backward",
            },
        ))
    }

    // https://w3c.github.io/selection-api/#dom-selection-getrangeat
    pub(crate) fn get_range_at(&self, cx: &mut CallContext, index: u32) -> WebIdlResult<CppInterface> {
        // The method must throw an IndexSizeError exception if index is not 0, or if this is empty or either focus or
        // anchor is not in the document tree.
        // SAFETY: The selection is live, and the bindings run on the main thread.
        let anchor_and_focus_are_in_document_tree =
            unsafe { selection_core::anchor_and_focus_are_in_document_tree(&self.core) };
        let range = match self.range_cell() {
            Some(range) if index == 0 && anchor_and_focus_are_in_document_tree => range,
            _ => {
                return Err(Exception::Dom(
                    "IndexSizeError",
                    Utf16String::from_utf8("Selection.getRangeAt() on empty Selection or with invalid argument"),
                ));
            }
        };

        // Otherwise, it must return a reference to (not a copy of) this's range.
        // SAFETY: The selection keeps the range alive, a Bindings::GCAllocatedWrappable whose wrapper is a wrapper of a
        //         Range.
        Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, NonNull::from(range).cast())) })
    }

    // https://w3c.github.io/selection-api/#dom-selection-addrange
    pub(crate) fn add_range(this: &Ref<Self>, _: &mut CallContext, range: CppInterface) -> WebIdlResult<()> {
        let range = DomRange::of_wrapper(&range.wrapper(), RangeInterface::Range)
            .expect("the bindings converted the value to a Range");
        // SAFETY: The selection and the range are live, and the bindings run on the main thread.
        unsafe { selection_core::add_range(&this.core, range.cell()) };
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-removerange
    pub(crate) fn remove_range(this: &Ref<Self>, _: &mut CallContext, range: CppInterface) -> WebIdlResult<()> {
        let range = DomRange::of_wrapper(&range.wrapper(), RangeInterface::Range)
            .expect("the bindings converted the value to a Range");
        // SAFETY: The selection and the range are live, and the bindings run on the main thread.
        if unsafe { selection_core::remove_range(&this.core, range.cell()) } {
            return Ok(());
        }
        Err(Exception::Dom(
            "NotFoundError",
            Utf16String::from_utf8("Selection.removeRange() with invalid argument"),
        ))
    }

    fn remove_all_ranges_steps(&self) {
        // SAFETY: The selection is live, and the bindings run on the main thread.
        unsafe { selection_core::remove_all_ranges(&self.core) };
    }

    // https://w3c.github.io/selection-api/#dom-selection-removeallranges
    pub(crate) fn remove_all_ranges(this: &Ref<Self>, _: &mut CallContext) -> WebIdlResult<()> {
        this.remove_all_ranges_steps();
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-empty
    pub(crate) fn empty(this: &Ref<Self>, _: &mut CallContext) -> WebIdlResult<()> {
        // The method must be an alias, and behave identically, to removeAllRanges().
        this.remove_all_ranges_steps();
        Ok(())
    }

    fn collapse_steps(&self, node: Option<&NodeCell>, offset: u32) -> SelectionResult {
        // SAFETY: The selection and the node are live, and the bindings run on the main thread.
        unsafe { selection_core::collapse(&self.core, node, offset) }
    }

    // https://w3c.github.io/selection-api/#dom-selection-collapse
    pub(crate) fn collapse(
        this: &Ref<Self>,
        _: &mut CallContext,
        node: Option<CppInterface>,
        offset: u32,
    ) -> WebIdlResult<()> {
        let node = node.map(node_of);
        into_webidl(this.collapse_steps(node.as_ref().map(DomNode::cell), offset))
    }

    // https://w3c.github.io/selection-api/#dom-selection-setposition
    pub(crate) fn set_position(
        this: &Ref<Self>,
        _: &mut CallContext,
        node: Option<CppInterface>,
        offset: u32,
    ) -> WebIdlResult<()> {
        // The method must be an alias, and behave identically, to collapse().
        let node = node.map(node_of);
        into_webidl(this.collapse_steps(node.as_ref().map(DomNode::cell), offset))
    }

    fn collapse_to_steps(&self, to_start: bool) -> SelectionResult {
        // SAFETY: The selection is live, and the bindings run on the main thread.
        unsafe { selection_core::collapse_to(&self.core, to_start) }
    }

    // https://w3c.github.io/selection-api/#dom-selection-collapsetostart
    pub(crate) fn collapse_to_start(this: &Ref<Self>, _: &mut CallContext) -> WebIdlResult<()> {
        into_webidl(this.collapse_to_steps(true))
    }

    // https://w3c.github.io/selection-api/#dom-selection-collapsetoend
    pub(crate) fn collapse_to_end(this: &Ref<Self>, _: &mut CallContext) -> WebIdlResult<()> {
        into_webidl(this.collapse_to_steps(false))
    }

    // https://w3c.github.io/selection-api/#dom-selection-extend
    pub(crate) fn extend(this: &Ref<Self>, _: &mut CallContext, node: CppInterface, offset: u32) -> WebIdlResult<()> {
        let node = node_of(node);
        // SAFETY: The selection and the node are live, and the bindings run on the main thread.
        into_webidl(unsafe { selection_core::extend(&this.core, node.cell(), offset) })
    }

    // https://w3c.github.io/selection-api/#dom-selection-setbaseandextent
    pub(crate) fn set_base_and_extent(
        this: &Ref<Self>,
        _: &mut CallContext,
        anchor_node: CppInterface,
        anchor_offset: u32,
        focus_node: CppInterface,
        focus_offset: u32,
    ) -> WebIdlResult<()> {
        let (anchor_node, focus_node) = (node_of(anchor_node), node_of(focus_node));
        // SAFETY: The selection and the nodes are live, and the bindings run on the main thread.
        into_webidl(unsafe {
            selection_core::set_base_and_extent(
                &this.core,
                (anchor_node.cell(), anchor_offset),
                (focus_node.cell(), focus_offset),
            )
        })
    }

    // https://w3c.github.io/selection-api/#dom-selection-selectallchildren
    pub(crate) fn select_all_children(this: &Ref<Self>, _: &mut CallContext, node: CppInterface) -> WebIdlResult<()> {
        let node = node_of(node);
        // SAFETY: The selection and the node are live, and the bindings run on the main thread.
        into_webidl(unsafe { selection_core::select_all_children(&this.core, node.cell()) })
    }

    // https://w3c.github.io/selection-api/#dom-selection-modify
    pub(crate) fn modify(
        this: &Ref<Self>,
        _: &mut CallContext,
        alter: Option<Utf16String>,
        direction: Option<Utf16String>,
        granularity: Option<Utf16String>,
    ) -> WebIdlResult<()> {
        let index_of = |value: &Option<Utf16String>, candidates: &[&str]| {
            let value = value.as_ref()?.to_ascii_lowercase();
            candidates.iter().position(|candidate| value == *candidate)
        };

        // 1. If alter is not ASCII case-insensitive match with "extend" or "move", abort these steps.
        let Some(alter) = index_of(&alter, &["extend", "move"]) else {
            return Ok(());
        };

        // 2. If direction is not ASCII case-insensitive match with "forward", "backward", "left", or "right", abort
        //    these steps.
        let Some(direction) = index_of(&direction, &["forward", "backward", "left", "right"]) else {
            return Ok(());
        };

        // 3. If granularity is not ASCII case-insensitive match with "character", "word", "sentence", "line",
        //    "paragraph", "lineboundary", "sentenceboundary", "paragraphboundary", "documentboundary", abort these
        //    steps.
        let Some(granularity) = index_of(
            &granularity,
            &[
                "character",
                "word",
                "line",
                "lineboundary",
                "sentence",
                "paragraph",
                "sentenceboundary",
                "paragraphboundary",
                "documentboundary",
            ],
        ) else {
            return Ok(());
        };

        // 4. If this selection is empty, abort these steps.
        if this.core.is_empty() || this.focus().is_none() {
            return Ok(());
        }

        // TODO: Implement the sentence, paragraph, and document granularity options.
        // NB: The hook runs steps 5 to 11, for the granularities that come first above.
        if granularity > 3 {
            return Ok(());
        }
        // SAFETY: The selection is live.
        unsafe { web_selection_modify(cell_into_abi(*this), alter == 1, direction as u8, granularity as u8) };
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-deletefromdocument
    pub(crate) fn delete_from_document(&self, cx: &mut CallContext) -> WebIdlResult<()> {
        // The method must invoke deleteContents() on this's range if this is not empty.
        // Otherwise the method must do nothing.
        let Some(range) = self.range_cell() else {
            return Ok(());
        };
        // SAFETY: The selection keeps the range alive.
        let range = unsafe { DomRange::from_cell(range) };
        crate::dom::range::delete_contents(&range, cx)
    }

    // https://w3c.github.io/selection-api/#dom-selection-containsnode
    pub(crate) fn contains_node(
        &self,
        _: &mut CallContext,
        node: CppInterface,
        allow_partial_containment: bool,
    ) -> WebIdlResult<bool> {
        let node = node_of(node);
        // SAFETY: The selection and the node are live, and the bindings run on the main thread.
        Ok(unsafe { selection_core::contains_node(&self.core, node.cell(), allow_partial_containment) })
    }

    // https://w3c.github.io/selection-api/#dom-selection-stringifier
    fn stringify(&self) -> Utf16String {
        let range = self.core.range();
        // SAFETY: The selection keeps the range alive.
        let range_has_contents =
            range.is_some_and(|range| unsafe { !libweb_rust::dom::range::range_collapsed(range.as_ref()) });
        // If the selection is within a textarea or input element, it must return the selected substring in its value.
        let mut text = 0;
        // SAFETY: The document is live, and C++ writes a string whose reference passes to the caller.
        if unsafe {
            web_selection_stringify_text_control_or_update_layout(
                selection_core::document_cell(&self.core).as_ptr(),
                range_has_contents,
                &mut text,
            )
        } {
            // SAFETY: As above.
            return unsafe { Utf16String::from_raw_owned(text) };
        }
        match range {
            // SAFETY: The selection keeps the range alive, and the bindings run on the main thread.
            Some(range) if range_has_contents => unsafe { selection_core::stringify_range(range.as_ref()) },
            _ => Utf16String::default(),
        }
    }

    // https://w3c.github.io/selection-api/#dom-selection-stringifier
    pub(crate) fn to_string(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        Ok(self.stringify())
    }
}

fn node_to_js(cx: &CallContext, node: &NodeCell) -> CppInterface {
    // SAFETY: The range keeps the node alive, and the wrapper is a wrapper of a Node.
    unsafe { CppInterface::from_wrapper(wrap_node(cx, DomNode::from_cell(node))) }
}

fn null_or(node: Option<BoundaryPoint<'_>>) -> *mut c_void {
    node.map_or(core::ptr::null_mut(), |(node, _)| {
        core::ptr::from_ref(node).cast_mut().cast()
    })
}

fn selection_of(selection: &InterfaceCell) -> Ref<Selection> {
    selection.object::<Selection>()
}

fn node_from_abi<'a>(node: *mut c_void) -> Option<&'a NodeCell> {
    // SAFETY: C++ passes a live node, or null.
    NonNull::new(node).map(|node| unsafe { node.cast::<NodeCell>().as_ref() })
}

/// A new selection of the document, which C++ creates as it initializes the document.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_create(document: &LentCppCell<cpp_class::Document>) -> *mut c_void {
    let vm = document.vm();
    // SAFETY: A lent document is a live node, whose cell the reference is.
    let document_node = unsafe { &*core::ptr::from_ref(document).cast::<NodeCell>() };
    let selection = allocate(vm, |_| Selection {
        core: SelectionCore::new(document_node),
    });
    cell_into_abi(selection)
}

/// The DOM::Range of the selection, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_range(selection: &InterfaceCell) -> *mut c_void {
    selection
        .implementation::<Selection>()
        .core
        .range()
        .map_or(core::ptr::null_mut(), |range| range.as_ptr().cast())
}

/// The DOM::Document of the selection.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_document(selection: &InterfaceCell) -> *mut c_void {
    selection_core::document_cell(&selection.implementation::<Selection>().core).as_ptr()
}

/// The node of the anchor of the selection, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_anchor_node(selection: &InterfaceCell) -> *mut c_void {
    null_or(selection.implementation::<Selection>().anchor())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_anchor_offset(selection: &InterfaceCell) -> u32 {
    selection
        .implementation::<Selection>()
        .anchor()
        .map_or(0, |(_, offset)| offset)
}

/// The node of the focus of the selection, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_focus_node(selection: &InterfaceCell) -> *mut c_void {
    null_or(selection.implementation::<Selection>().focus())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_focus_offset(selection: &InterfaceCell) -> u32 {
    selection
        .implementation::<Selection>()
        .focus()
        .map_or(0, |(_, offset)| offset)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_is_collapsed(selection: &InterfaceCell) -> bool {
    selection.implementation::<Selection>().is_collapsed_steps()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_add_range(selection: &InterfaceCell, range: *mut c_void) {
    let range = NonNull::new(range).expect("C++ passes a range");
    // SAFETY: C++ passes a live range, on the main thread.
    unsafe { selection_core::add_range(&selection_of(selection).core, range.cast::<RangeCell>().as_ref()) };
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_remove_all_ranges(selection: &InterfaceCell) {
    selection_of(selection).remove_all_ranges_steps();
}

/// collapse(), with a null node or not.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_collapse(
    selection: &InterfaceCell,
    node: *mut c_void,
    offset: u32,
) -> SelectionOutcome {
    into_outcome(selection_of(selection).collapse_steps(node_from_abi(node), offset))
}

/// collapseToStart() if `to_start`, otherwise collapseToEnd().
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_collapse_to(selection: &InterfaceCell, to_start: bool) -> SelectionOutcome {
    into_outcome(selection_of(selection).collapse_to_steps(to_start))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_extend(selection: &InterfaceCell, node: &NodeCell, offset: u32) -> SelectionOutcome {
    // SAFETY: C++ passes a live node, on the main thread.
    into_outcome(unsafe { selection_core::extend(&selection_of(selection).core, node, offset) })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_set_base_and_extent(
    selection: &InterfaceCell,
    anchor_node: &NodeCell,
    anchor_offset: u32,
    focus_node: &NodeCell,
    focus_offset: u32,
) -> SelectionOutcome {
    // SAFETY: C++ passes live nodes, on the main thread.
    into_outcome(unsafe {
        selection_core::set_base_and_extent(
            &selection_of(selection).core,
            (anchor_node, anchor_offset),
            (focus_node, focus_offset),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_select_all_children(selection: &InterfaceCell, node: &NodeCell) -> SelectionOutcome {
    // SAFETY: C++ passes a live node, on the main thread.
    into_outcome(unsafe { selection_core::select_all_children(&selection_of(selection).core, node) })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_contains_node(
    selection: &InterfaceCell,
    node: &NodeCell,
    allow_partial_containment: bool,
) -> bool {
    // SAFETY: C++ passes a live node, on the main thread.
    unsafe {
        selection_core::contains_node(
            &selection.implementation::<Selection>().core,
            node,
            allow_partial_containment,
        )
    }
}

/// The stringifier of the selection, as a string whose reference passes to C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_to_string(selection: &InterfaceCell) -> usize {
    selection.implementation::<Selection>().stringify().into_raw()
}

/// The TextAffinity of the focus of the selection.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_focus_affinity(selection: &InterfaceCell) -> u8 {
    selection.implementation::<Selection>().core.focus_affinity()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_set_focus_affinity(selection: &InterfaceCell, affinity: u8) {
    selection
        .implementation::<Selection>()
        .core
        .set_focus_affinity(affinity);
}

/// Whether the selection has a preferred inline coordinate, which it writes to `coordinate` as raw CSSPixels.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_preferred_inline_coordinate(selection: &InterfaceCell, coordinate: &mut i32) -> bool {
    match selection
        .implementation::<Selection>()
        .core
        .preferred_inline_coordinate()
    {
        Some(value) => {
            *coordinate = value;
            true
        }
        None => false,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_set_preferred_inline_coordinate(
    selection: &InterfaceCell,
    has_coordinate: bool,
    coordinate: i32,
) {
    selection
        .implementation::<Selection>()
        .core
        .set_preferred_inline_coordinate(has_coordinate.then_some(coordinate));
}
