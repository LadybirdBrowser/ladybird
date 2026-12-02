/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The title element, https://html.spec.whatwg.org/multipage/semantics.html#the-title-element

use core::cell::UnsafeCell;

use ak::Utf16StringUnits;

use crate::dom::hooks;
use crate::dom::hooks::CreatedElementName;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::insert::insert;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_interface::string_replace_all;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::queries::child_text_content;
use crate::dom::queries::descendant_text_content;
use crate::dom::replace::replace;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::BorrowedString;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The title element whose text the text attribute's setter replaces, while it does.
#[repr(transparent)]
struct TitleTextReplacement(UnsafeCell<Option<NodeRef>>);

// SAFETY: Only the main thread reads or writes the element, which every access proves with its token.
unsafe impl Sync for TitleTextReplacement {}

static TITLE_TEXT_REPLACEMENT: TitleTextReplacement = TitleTextReplacement(UnsafeCell::new(None));

/// The title element whose text the text attribute's setter replaces, if it is doing so.
#[inline(always)]
fn title_text_replacement(_main_thread: &MainThread<'_>) -> Option<NodeRef> {
    // SAFETY: Only the main thread reaches the element, see TitleTextReplacement.
    unsafe { *TITLE_TEXT_REPLACEMENT.0.get() }
}

#[inline(always)]
fn set_title_text_replacement(_main_thread: &mut MainThread<'_>, element: Option<NodeRef>) {
    // SAFETY: Only the main thread reaches the element, see TitleTextReplacement, and nothing borrows it across this.
    unsafe { *TITLE_TEXT_REPLACEMENT.0.get() = element };
}

/// Tells the page of the title of the document of `element`, which `element` may have changed.
fn report_title_change_to_page(main_thread: &mut MainThread<'_>, element: NodeRef) {
    hooks::document_title_changed(main_thread, element.document());
}

/// The insertion steps of a title element.
// NB: Inserting or removing a title element can change which one is the document's title element, and so the
//     document's title, without any change to a title element's own children.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    if inserted_node.is_connected() {
        report_title_change_to_page(main_thread, inserted_node);
    }
}

/// The removing steps of a title element.
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    if old_root.node_type() == NodeType::DOCUMENT_NODE {
        report_title_change_to_page(main_thread, removed_node);
    }
}

/// The children changed steps of a title element.
pub(crate) fn children_changed_steps(main_thread: &mut MainThread<'_>, element: NodeRef, _: Option<NodeRef>) {
    // NB: A disconnected title element isn't the document's title element, so changing its text changes nothing.
    if title_text_replacement(main_thread) != Some(element) && element.is_connected() {
        report_title_change_to_page(main_thread, element);
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
pub(crate) fn text(main_thread: &MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // The text attribute's getter must return this title element's child text content.
    child_text_content(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
pub(crate) fn set_text(main_thread: &mut MainThread<'_>, element: NodeRef, value: BorrowedString) {
    // The text attribute's setter must string replace all with the given value within this title element.
    // NB: Replacing the children removes the old text before it inserts the new one. The page hears the title once,
    //     after both steps, rather than an empty title in between.
    let replacement = title_text_replacement(main_thread);
    set_title_text_replacement(main_thread, Some(element));
    // SAFETY: The list lives for the call.
    unsafe { with_rooted_node_list(|list| string_replace_all(main_thread, element, value, list)) };
    set_title_text_replacement(main_thread, replacement);
    report_title_change_to_page(main_thread, element);
}

/// The first child of `node` for which `predicate` holds, if any.
fn first_child_where(node: NodeRef, predicate: impl Fn(NodeRef) -> bool) -> Option<NodeRef> {
    core::iter::successors(node.first_child(), |child| child.next_sibling()).find(|&child| predicate(child))
}

/// https://dom.spec.whatwg.org/#document-element
fn document_element(document: NodeRef) -> Option<NodeRef> {
    first_child_where(document, NodeRef::is_element)
}

/// The first SVG title element that is a child of `element`, if any.
fn first_svg_title_child(element: NodeRef) -> Option<NodeRef> {
    first_child_where(element, |child| child.class_id().is_a(NodeClassId::SVGTitleElement))
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-title-element-2
pub(crate) fn title_element(document: NodeRef) -> Option<NodeRef> {
    // The title element of a document is the first title element in the document (in tree order), if there is one, or
    // null otherwise.
    core::iter::successors(document.next_in_subtree(document), |node| {
        node.next_in_subtree(document)
    })
    .find(|node| node.class_id().is_a(NodeClassId::HTMLTitleElement))
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-head-element-2
fn head_element(document: NodeRef) -> Option<NodeRef> {
    // The head element of a document is the first head element that is a child of the html element, if there is one,
    // or null otherwise.
    let html = document_element(document).filter(|element| element.class_id().is_a(NodeClassId::HTMLHtmlElement))?;
    first_child_where(html, |child| child.class_id().is_a(NodeClassId::HTMLHeadElement))
}

/// Whether `code_unit` is ASCII whitespace.
/// https://infra.spec.whatwg.org/#ascii-whitespace
#[inline(always)]
fn is_ascii_whitespace(code_unit: u16) -> bool {
    matches!(code_unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// The code units of `units`, with each sequence of ASCII whitespace replaced by a single space, and leading and
/// trailing ASCII whitespace removed.
/// https://infra.spec.whatwg.org/#strip-and-collapse-ascii-whitespace
fn strip_and_collapse_ascii_whitespace<T: Copy + Into<u16>>(units: &[T], space: T) -> Vec<T> {
    let mut result = Vec::with_capacity(units.len());
    let mut pending_space = false;
    for &unit in units {
        if is_ascii_whitespace(unit.into()) {
            pending_space = !result.is_empty();
            continue;
        }
        if pending_space {
            result.push(space);
            pending_space = false;
        }
        result.push(unit);
    }
    result
}

/// https://html.spec.whatwg.org/multipage/dom.html#document.title
pub(crate) fn document_title(main_thread: &MainThread<'_>, document: NodeRef) -> ak::Utf16String {
    // 1. If the document element is an SVG svg element, then let value be the child text content of the first SVG title
    //    element that is a child of the document element.
    // 2. Otherwise, let value be the child text content of the title element, or the empty string if the title element
    //    is null.
    // NB: The text of an HTML title element is its descendant text content, as its text content getter has it.
    let value = match document_element(document) {
        Some(element) if element.class_id().is_a(NodeClassId::SVGSVGElement) => {
            first_svg_title_child(element).map(|title| child_text_content(main_thread, title))
        }
        _ => title_element(document).map(|title| descendant_text_content(main_thread, title)),
    };
    let Some(value) = value else {
        return ak::Utf16String::default();
    };

    // 3. Strip and collapse ASCII whitespace in value.
    // 4. Return value.
    match value.as_units() {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            ak::Utf16String::from_latin1(&strip_and_collapse_ascii_whitespace(units, b' '))
        }
        Utf16StringUnits::Utf16(units) => {
            ak::Utf16String::from_utf16(&strip_and_collapse_ascii_whitespace(units, 0x20))
        }
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#document.title
pub(crate) fn set_document_title(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    value: BorrowedString,
) -> Result<(), PreInsertValidity> {
    let Some(document_element) = document_element(document) else {
        // -> Otherwise
        //    Do nothing.
        return Ok(());
    };

    // -> If the document element is an SVG svg element
    if document_element.class_id().is_a(NodeClassId::SVGSVGElement) {
        // 1. If there is an SVG title element that is a child of the document element, let element be the first such
        //    element.
        let element = match first_svg_title_child(document_element) {
            Some(element) => element,
            // 2. Otherwise:
            None => {
                // 1. Let element be the result of creating an element given the document element's node document,
                //    "title", and the SVG namespace.
                let element = hooks::create_html_element(main_thread, document, CreatedElementName::SvgTitle);

                // 2. Insert element as the first child of the document element.
                insert(
                    main_thread,
                    element,
                    &[element],
                    document_element,
                    document_element.first_child(),
                    false,
                );
                element
            }
        };

        // 3. String replace all with the given value within element.
        hooks::svg_title_element_set_text(main_thread, element, value);
        return Ok(());
    }

    // -> If the document element is in the HTML namespace
    // NB: An element is in the HTML namespace exactly when it is an HTMLElement.
    if !document_element.class_id().is_a(NodeClassId::HTMLElement) {
        // -> Otherwise
        //    Do nothing.
        return Ok(());
    }
    let title_element = title_element(document);
    let head_element = head_element(document);

    // 1. If the title element is null and the head element is null, then return.
    // 2. If the title element is non-null, let element be the title element.
    let element = match (title_element, head_element) {
        (None, None) => return Ok(()),
        (Some(title_element), _) => title_element,
        // 3. Otherwise:
        (None, Some(head_element)) => {
            // 1. Let element be the result of creating an element given the document element's node document, "title",
            //    and the HTML namespace.
            let element = hooks::create_html_element(main_thread, document, CreatedElementName::Title);

            // 2. Append element to the head element.
            match pre_insert(main_thread, element, head_element, None, &[element]) {
                PreInsertValidity::Valid => {}
                validity => return Err(validity),
            }
            element
        }
    };

    // 4. String replace all with the given value within element.
    set_text(main_thread, element, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-body-element-2
pub(crate) fn body_element(document: NodeRef) -> Option<NodeRef> {
    // The body element of a document is the first of the html element's children that is either a body element or a
    // frameset element, or null if there is no such element.
    let html = document_element(document).filter(|element| element.class_id().is_a(NodeClassId::HTMLHtmlElement))?;
    first_child_where(html, is_body_or_frameset)
}

fn is_body_or_frameset(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLBodyElement) || node.class_id().is_a(NodeClassId::HTMLFrameSetElement)
}

/// Why setting the body of a document throws.
pub enum SetBodyError {
    /// A "HierarchyRequestError" DOMException: the new value is not a body or frameset element.
    NotABodyOrFrameset,
    /// A "HierarchyRequestError" DOMException: the document has no document element.
    MissingDocumentElement,
    /// The exception that replacing or appending the new body throws.
    Insertion(PreInsertValidity),
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-body
pub(crate) fn set_document_body(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    new_body: Option<NodeRef>,
) -> Result<(), SetBodyError> {
    // 1. If the new value is not a body or frameset element, then throw a "HierarchyRequestError" DOMException.
    let Some(new_body) = new_body.filter(|&node| is_body_or_frameset(node)) else {
        return Err(SetBodyError::NotABodyOrFrameset);
    };

    // 3. Otherwise, if the body element is not null, then replace the body element with the new value within the body
    //    element's parent and return.
    let validity = if let Some(existing_body) = body_element(document) {
        let parent = existing_body.parent().expect("the body element has a parent");
        replace(main_thread, existing_body, new_body, parent, &[new_body])
    }
    // 4. If there is no document element, then throw a "HierarchyRequestError" DOMException.
    else if let Some(document_element) = document_element(document) {
        // 5. Append the new value to the document element.
        pre_insert(main_thread, new_body, document_element, None, &[new_body])
    } else {
        return Err(SetBodyError::MissingDocumentElement);
    };
    match validity {
        PreInsertValidity::Valid => Ok(()),
        validity => Err(SetBodyError::Insertion(validity)),
    }
}

/// The title of `document`, as the raw word of a string that the caller takes, for C++.
/// https://html.spec.whatwg.org/multipage/dom.html#document.title
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_title(document: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    document_title(&main_thread, document).into_raw()
}

/// The title element of `document`, or null, for C++.
/// https://html.spec.whatwg.org/multipage/dom.html#the-title-element-2
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_title_element(document: &NodeCell) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    title_element(document).map_or(core::ptr::null(), |element| element.cell() as *const NodeCell)
}

/// The body element of `document`, or null, for C++.
/// https://html.spec.whatwg.org/multipage/dom.html#the-body-element-2
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_body_element(document: &NodeCell) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    body_element(document).map_or(core::ptr::null(), |element| element.cell() as *const NodeCell)
}
