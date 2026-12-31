/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The template element, https://html.spec.whatwg.org/multipage/scripting.html#the-template-element

use crate::dom::adopt::adopt_from_other_document;
use crate::dom::entry_node::EntryNode;
use core::ptr::NonNull;

use libgc_api::Trace;

use crate::dom::clone::CloneError;
use crate::dom::clone::Cloning;
use crate::dom::clone::clone_a_node;
use crate::dom::document::create_document;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DOCUMENT_IS_HTML_DOCUMENT, NodeMember};
use crate::dom::node_objects::create_document_fragment;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::RootedNodes;
use crate::html::navigable_container::about_blank;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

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
pub(crate) fn set_template_contents(template: NodeRef, contents: NodeRef) {
    template_core(&template).contents.set(Some(contents.pointer()));
}

/// https://html.spec.whatwg.org/multipage/scripting.html#appropriate-template-contents-owner-document
pub(crate) fn appropriate_template_contents_owner_document(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> NodeRef {
    let core = document.document_core();
    // 1. If document is not a Document created by this algorithm:
    if !core.created_for_appropriate_template_contents() {
        // SAFETY: The document keeps its associated inert template document alive.
        let inert_template_document = unsafe { NodeRef::from_member(&core.associated_inert_template_document) };
        // 1. If document does not yet have an associated inert template document:
        // 2. Set document to document's associated inert template document.
        return inert_template_document.unwrap_or_else(|| {
            // 1. Let newDocument be a new Document (whose browsing context is null). This is "a Document created by
            //    this algorithm" for the purposes of the step above.
            let new_document = create_document(main_thread, document, NodeClassId::HTMLDocument, &about_blank());
            let new_core = new_document.document_core();
            new_core.set_created_for_appropriate_template_contents();

            // 2. If document is an HTML document, then mark newDocument as an HTML document also.
            if core.is_html_document() {
                new_core.add_flags(DOCUMENT_IS_HTML_DOCUMENT);
            }

            // 3. Set document's associated inert template document to newDocument.
            core.associated_inert_template_document
                .set(Some(new_document.pointer()));
            new_document
        });
    }
    // 2. Return document.
    document
}

/// The creation steps of a template element.
/// https://html.spec.whatwg.org/multipage/scripting.html#template-contents
pub(crate) fn creation_steps(main_thread: &mut MainThread<'_>, template: NodeRef) {
    // When a template element is created, the user agent must run the following steps to establish the template
    // contents:

    // 1. Let document be the template element's node document's appropriate template contents owner document.
    let document = appropriate_template_contents_owner_document(main_thread, template.document());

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
    main_thread: &mut MayRunScript<'_>,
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
pub(crate) fn adopting_steps(tree: &mut TreeChange<'_, '_>, node: NodeRef, _old_document: NodeRef) {
    // The adopting steps (with node and oldDocument as parameters) for template elements are the following:

    // 1. Let document be node's node document's appropriate template contents owner document.
    let document = appropriate_template_contents_owner_document(tree, node.document());

    // 2. Adopt node's template contents (a DocumentFragment object) into document.
    // NB: The contents have no parent.
    // AD-HOC: Contents that are a shadow root stay in the document of its host, see adopt().
    let contents = template_contents(node);
    if contents.is_shadow_root() {
        return;
    }
    let old_document = contents.document();
    if document != old_document {
        adopt_from_other_document(tree, contents, old_document, document);
    }
}

/// The template contents of `template`, a template element.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_template_contents(template: EntryNode<'_>) -> NonNull<NodeCell> {
    let (_, template) = template.enter();
    NonNull::from(template_contents(template).cell())
}
