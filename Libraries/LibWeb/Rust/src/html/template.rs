/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The template element, https://html.spec.whatwg.org/multipage/scripting.html#the-template-element

use core::ptr::NonNull;

use libgc_api::Trace;

use crate::dom::adopt::adopt;
use crate::dom::clone::CloneError;
use crate::dom::clone::Cloning;
use crate::dom::clone::clone_a_node;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_objects::create_document_fragment;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::RootedNodes;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The state of a template element.
#[derive(Trace)]
#[repr(C)]
pub struct TemplateCore {
    /// https://html.spec.whatwg.org/multipage/scripting.html#template-contents, a DocumentFragment, or the shadow root
    /// that the parser attached in its place. It is null only until the creation steps of the element ran.
    contents: NodeMember,
}

impl RustPayload for TemplateCore {
    const NAME: &'static str = "HTMLTemplateElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            contents: NodeMember::null(),
        }
    }
}

/// The class of the template elements, whose state is a TemplateCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<TemplateCore>();

/// The core of `template`, a template element.
#[inline(always)]
fn template_core(template: &NodeRef) -> &TemplateCore {
    assert!(template.class_id() == NodeClassId::HTMLTemplateElement);
    // SAFETY: The payload of a template element is a TemplateCore.
    unsafe { template.payload::<TemplateCore>() }
}

/// https://html.spec.whatwg.org/multipage/scripting.html#template-contents
pub(crate) fn template_contents(template: NodeRef) -> NodeRef {
    // SAFETY: The element keeps its template contents alive.
    unsafe { NodeRef::from_member(&template_core(&template).contents) }
        .expect("a template element has template contents once it is created")
}

/// Sets the template contents of `template` to `contents`.
fn set_template_contents(template: NodeRef, contents: NodeRef) {
    template_core(&template).contents.set(Some(contents.pointer()));
}

/// The creation steps of a template element.
/// https://html.spec.whatwg.org/multipage/scripting.html#template-contents
pub(crate) fn creation_steps(main_thread: &mut MainThread<'_>, template: NodeRef) {
    // When a template element is created, the user agent must run the following steps to establish the template
    // contents:

    // 1. Let document be the template element's node document's appropriate template contents owner document.
    let document = hooks::appropriate_template_contents_owner_document(main_thread, template.document());

    // 2. Create a DocumentFragment object whose node document is document and host is the template element.
    let document_fragment = create_document_fragment(main_thread, document);
    document_fragment
        .document_fragment_core()
        .expect("a DocumentFragment has a DocumentFragment core")
        .set_host(Some(template.pointer()));

    // 3. Set the template element's template contents to the newly created DocumentFragment object.
    set_template_contents(template, document_fragment);
}

/// The cloning steps of a template element.
/// https://html.spec.whatwg.org/multipage/scripting.html#the-template-element:concept-node-clone-ext
pub(crate) fn cloning_steps(
    main_thread: &mut MainThread<'_>,
    cloning: &mut Cloning<'_>,
    node: NodeRef,
    copy: NodeRef,
    subtree: bool,
    copies: &mut RootedNodes<'_>,
) -> Result<(), CloneError> {
    // The cloning steps for template elements given node, copy, and subtree are:

    // 1. If subtree is false, then return.
    if !subtree {
        return Ok(());
    }

    // 2. For each child of node's template contents's children, in tree order: clone a node given child with document
    //    set to copy's template contents's node document, subtree set to true, and parent set to copy's template
    //    contents.
    // NB: These leave fallbackRegistry at its default, null.
    let copy_contents = template_contents(copy);
    let mut child = template_contents(node).first_child();
    while let Some(current) = child {
        let mut contents_cloning = cloning.with_document(copy_contents.document());
        clone_a_node(
            main_thread,
            &mut contents_cloning,
            current,
            true,
            Some(copy_contents),
            false,
            copies,
        )?;
        child = current.next_sibling();
    }
    Ok(())
}

/// The adopting steps of a template element.
/// https://html.spec.whatwg.org/multipage/scripting.html#the-template-element:concept-node-adopt-ext
pub(crate) fn adopting_steps(main_thread: &mut MainThread<'_>, node: NodeRef, _old_document: NodeRef) {
    // The adopting steps (with node and oldDocument as parameters) for template elements are the following:

    // 1. Let document be node's node document's appropriate template contents owner document.
    let document = hooks::appropriate_template_contents_owner_document(main_thread, node.document());

    // 2. Adopt node's template contents (a DocumentFragment object) into document.
    adopt(main_thread, template_contents(node), document);
}

/// The template contents of `template`, a template element.
///
/// # Safety
///
/// The element must be a live template element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_template_contents(template: &NodeCell) -> NonNull<NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let template = unsafe { NodeRef::from_cell(template, &main_thread) };
    NonNull::from(template_contents(template).cell())
}

/// Sets the template contents of `template`, a template element, to `contents`, a DocumentFragment, for the HTML
/// parser, which attaches a declarative shadow root in their place.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_set_template_contents(template: &NodeCell, contents: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (template, contents) = unsafe {
        (
            NodeRef::from_cell(template, &main_thread),
            NodeRef::from_cell(contents, &main_thread),
        )
    };
    assert!(
        contents.document_fragment_core().is_some(),
        "template contents are a DocumentFragment"
    );
    set_template_contents(template, contents);
}
