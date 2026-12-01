/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The setters of the innerText and outerText IDL attributes of HTML elements.
//! https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute
//!
//! Their getters lay the element out, and are C++'s.

use ak::Utf16StringUnits;

use crate::dom::character_data::replace_data;
use crate::dom::character_data::units_of_view;
use crate::dom::hooks;
use crate::dom::hooks::CreatedElementName;
use crate::dom::insert::with_nodes_to_insert;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_objects::create_document_fragment;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::remove::remove;
use crate::dom::replace::replace;
use crate::dom::replace::replace_all_collecting;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether `node` is a Text node.
fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

/// Appends `node`, a new node, to `fragment`, a new DocumentFragment node.
fn append_to_fragment(main_thread: &mut MainThread<'_>, node: NodeRef, fragment: NodeRef) {
    let validity = pre_insert(main_thread, node, fragment, None, &[node]);
    debug_assert!(
        validity == PreInsertValidity::Valid,
        "a DocumentFragment node takes a Text node or an element"
    );
}

/// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-fragment
fn rendered_text_fragment(main_thread: &mut MainThread<'_>, input: Utf16StringUnits<'_>, document: NodeRef) -> NodeRef {
    match input {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            rendered_text_fragment_of(main_thread, units, document, ak::Utf16String::from_latin1)
        }
        Utf16StringUnits::Utf16(units) => {
            rendered_text_fragment_of(main_thread, units, document, ak::Utf16String::from_utf16)
        }
    }
}

/// The rendered text fragment for `input`, whose code units are of type T, which `string_of` makes a string of.
/// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-fragment
fn rendered_text_fragment_of<T: Copy + Into<u16>>(
    main_thread: &mut MainThread<'_>,
    input: &[T],
    document: NodeRef,
    string_of: fn(&[T]) -> ak::Utf16String,
) -> NodeRef {
    let is_newline = |unit: T| matches!(unit.into(), 0x0A | 0x0D);

    // 1. Let fragment be a new DocumentFragment whose node document is document.
    let fragment = create_document_fragment(main_thread, document);

    // 2. Let position be a position variable for input, initially pointing at the start of input.
    let mut position = 0;

    // 3. Let text be the empty string.
    // 4. While position is not past the end of input:
    while position < input.len() {
        let start = position;

        // 1. Collect a sequence of code points that are not U+000A LF or U+000D CR from input given position, and set
        //    text to the result.
        while position < input.len() && !is_newline(input[position]) {
            position += 1;
        }
        let text = &input[start..position];

        // 2. If text is not the empty string, then append a new Text node whose data is text and node document is
        //    document to fragment.
        if !text.is_empty() {
            let text = create_text(main_thread, document, string_of(text));
            append_to_fragment(main_thread, text, fragment);
        }

        // 3. While position is not past the end of input, and the code point at position is either U+000A LF or U+000D
        //    CR:
        while position < input.len() && is_newline(input[position]) {
            // 1. If the code point at position is U+000D CR and the next code point is U+000A LF, then advance position
            //    to the next code point in input.
            if input[position].into() == 0x0D && input.get(position + 1).is_some_and(|&next| next.into() == 0x0A) {
                position += 1;
            }

            // 2. Advance position to the next code point in input.
            position += 1;

            // 3. Append the result of creating an element given document, "br", and the HTML namespace to fragment.
            let br = hooks::create_html_element(main_thread, document, CreatedElementName::Br);
            append_to_fragment(main_thread, br, fragment);
        }
    }

    // 5. Return fragment.
    fragment
}

/// https://html.spec.whatwg.org/multipage/dom.html#set-the-inner-text-steps
fn set_the_inner_text_steps(main_thread: &mut MainThread<'_>, element: NodeRef, value: Utf16StringUnits<'_>) {
    // 1. Let fragment be the rendered text fragment for value given element's node document.
    let fragment = rendered_text_fragment(main_thread, value, element.document());

    // 2. Replace all with fragment within element.
    // SAFETY: The list is only used for the call.
    unsafe {
        with_rooted_node_list(|list| replace_all_collecting(main_thread, Some(fragment), element, list));
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#merge-with-the-next-text-node
fn merge_with_the_next_text_node(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // 1. Let next be node's next sibling.
    let next = node.next_sibling();

    // 2. If next is not a Text node, then return.
    let Some(next) = next.filter(|next| is_text(*next)) else {
        return;
    };

    // 3. Replace data with node, node's data's length, 0, and next's data.
    let length = node.read(main_thread).length();
    let data = next.read(main_thread).data().to_utf16_string();
    let replaced = replace_data(main_thread, node, length, 0, data.as_units(), None);
    debug_assert!(replaced, "the offset is the node's length");
    drop(data);

    // 4. Remove next.
    // NB: next is node's next sibling, so it has a parent.
    remove(main_thread, next, false);
}

/// Why setting the outerText IDL attribute throws.
enum OuterTextException {
    /// A "NoModificationAllowedError" DOMException: the element has no parent.
    ParentIsNull,
    /// The exception that replacing the element with the fragment throws.
    Replace(PreInsertValidity),
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute:dom-outertext-2
fn set_outer_text(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    value: Utf16StringUnits<'_>,
) -> Result<(), OuterTextException> {
    // 1. If this's parent is null, then throw a "NoModificationAllowedError" DOMException.
    let Some(parent) = this.parent() else {
        return Err(OuterTextException::ParentIsNull);
    };

    // 2. Let next be this's next sibling.
    let next = this.next_sibling();

    // 3. Let previous be this's previous sibling.
    let previous = this.previous_sibling();

    // 4. Let fragment be the rendered text fragment for the given value given this's node document.
    let document = this.document();
    let fragment = rendered_text_fragment(main_thread, value, document);

    // 5. If fragment has no children, then append a new Text node whose data is the empty string and node document is
    //    this's node document to fragment.
    if fragment.first_child().is_none() {
        let text = create_text(main_thread, document, ak::Utf16String::default());
        append_to_fragment(main_thread, text, fragment);
    }

    // 6. Replace this with fragment within this's parent.
    // SAFETY: The list is only used for the call.
    let validity = unsafe {
        with_rooted_node_list(|list| {
            with_nodes_to_insert(fragment, list, |nodes| {
                replace(main_thread, this, fragment, parent, nodes)
            })
        })
    };
    if validity != PreInsertValidity::Valid {
        return Err(OuterTextException::Replace(validity));
    }

    // 7. If next is non-null and next's previous sibling is a Text node, then merge with the next text node given next's
    //    previous sibling.
    if let Some(previous_of_next) = next
        .and_then(|next| next.previous_sibling())
        .filter(|node| is_text(*node))
    {
        merge_with_the_next_text_node(main_thread, previous_of_next);
    }

    // 8. If previous is a Text node, then merge with the next text node given previous.
    if let Some(previous) = previous.filter(|previous| is_text(*previous)) {
        merge_with_the_next_text_node(main_thread, previous);
    }

    Ok(())
}

/// Runs the set the inner text steps for `element`, an HTML element, with the value whose code units C++ passes as a
/// view of `length` Latin-1 code units at `latin1`, where it is not null, or UTF-16 code units at `utf16`.
///
/// # Safety
///
/// The element must be live, the code units live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_set_the_inner_text_steps(
    element: &NodeCell,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The code units are live for the call.
    let value = unsafe { units_of_view(latin1, utf16, length) };
    set_the_inner_text_steps(&mut main_thread, element, value);
}

/// Sets the outerText IDL attribute of `element`, an HTML element, to the value whose code units C++ passes as a view
/// of `length` Latin-1 code units at `latin1`, where it is not null, or UTF-16 code units at `utf16`. Answers false
/// where it throws a "NoModificationAllowedError" DOMException; otherwise sets `validity` to which DOMException to throw
/// where replacing the element throws one.
///
/// # Safety
///
/// The element must be live, the code units live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_set_outer_text(
    element: &NodeCell,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    validity: &mut PreInsertValidity,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The code units are live for the call.
    let value = unsafe { units_of_view(latin1, utf16, length) };
    *validity = PreInsertValidity::Valid;
    match set_outer_text(&mut main_thread, element, value) {
        Ok(()) => true,
        Err(OuterTextException::ParentIsNull) => false,
        Err(OuterTextException::Replace(replace_validity)) => {
            *validity = replace_validity;
            true
        }
    }
}
