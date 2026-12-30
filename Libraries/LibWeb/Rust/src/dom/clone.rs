/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Cloning a node and its descendants.
//! https://dom.spec.whatwg.org/#concept-node-clone
//!
//! Rust runs "clone a node": it walks the subtree, clones each node, and appends each copy to the copy of its parent.
//! A step that throws a DOMException puts it in the HookException slot of the caller of the clone.
//!
//! The spec clones the descendants by recursing into each child, and into the children of each clonable shadow root.
//! The walk keeps the current node and its copy in local variables. It saves suspended pairs on the stack
//! and, for deeper trees, in a list rooted by C++ (see rooted_nodes.rs). This keeps the order of the recursion
//! without growing the call stack with the depth of the tree or the nesting of shadow trees.

use crate::dom::entry_node::EntryNode;
use crate::dom::entry_node::LentNode;
use smallvec::SmallVec;
use std::rc::Rc;

use super::attributes::copy_attributes;
use super::document::{create_document, set_document_origin};
use super::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use super::element_factory::ElementRegistry;
use super::element_factory::create_an_element;
use super::element_factory::create_an_uncustomized_element;
use super::element_steps;
use super::hooks;
use super::hooks::HookException;
use super::inline_style::clone_inline_style;
use super::node_class::NodeClassId;
use super::node_core::{DOCUMENT_IS_HTML_DOCUMENT, DocumentLoadingFlag, NodeType};
use super::node_objects;
use super::node_ref::NodeRef;
use super::node_ref::NullableNodeRef;
use super::node_ref::RawNodeRef;
use super::node_ref::RawNullableNodeRef;
use super::pre_insert::PreInsertValidity;
use super::pre_insert::pre_insert;
use super::prefix::CUSTOM_ELEMENT_STATE_UNCUSTOMIZED;
use super::rooted_nodes::RootedNodeListCore;
use super::rooted_nodes::RootedNodes;
use super::shadow_root::AttachShadowRootOptions;
use super::shadow_root::attach_a_shadow_root;
use super::shadow_root::core_of;
use super::slots::SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
use super::slots::SHADOW_ROOT_CLONABLE;
use super::slots::SHADOW_ROOT_DECLARATIVE;
use super::slots::SHADOW_ROOT_DELEGATES_FOCUS;
use super::slots::SHADOW_ROOT_KEEP_CUSTOM_ELEMENT_REGISTRY_NULL;
use super::slots::SHADOW_ROOT_SERIALIZABLE;
use super::strings::units_contain_ascii;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::custom_element_registry::RawCustomElementRegistry;
use crate::html::custom_element_registry::is_a_global_custom_element_registry;
use crate::html::custom_element_registry::is_value;
use crate::html::custom_element_registry::keep_custom_element_registry_null;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::html::custom_element_registry::set_custom_element_registry_of_document;
use crate::html::custom_element_registry::set_keep_custom_element_registry_null;
use crate::html::html_or_svg_element;
use crate::namespace;
use crate::stage::MainThread;

unsafe extern "C" {
    /// Sets the mode of the document `copy` to that of the document `node`.
    fn web_dom_document_copy_mode(copy: RawNodeRef, node: RawNodeRef);
}

/// Gives the document `copy` the mode of the document `node`.
/// https://dom.spec.whatwg.org/#concept-document-mode
pub(crate) fn copy_document_mode(_: &mut MainThread<'_>, copy: NodeRef, node: NodeRef) {
    // SAFETY: The documents are live.
    unsafe { web_dom_document_copy_mode(copy, node) };
}

/// Whether the children of `node`, which is cloned with the fallback registry of the scope where
/// `uses_fallback_registry` says so, are cloned with it too, as childFallbackRegistry of step 5 says.
fn children_use_fallback_registry(node: NodeRef, uses_fallback_registry: bool) -> bool {
    // 1. Let childFallbackRegistry be fallbackRegistry.
    // 2. If node is an element, its custom element registry is null, and its keep custom element registry null is
    //    true, then set childFallbackRegistry to null.
    uses_fallback_registry
        && !(node.is_element()
            && keep_custom_element_registry_null(node)
            && look_up_a_custom_element_registry(node).is_none())
}

/// The copy for steps 2.1 to 2.5 when the element is uncustomized and has no inline style or nonce to copy.
/// https://dom.spec.whatwg.org/#clone-a-single-node
fn try_clone_uncustomized_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    node: NodeRef,
    fallback_registry: Option<CustomElementRegistry>,
) -> Option<NodeRef> {
    let element = node.element_prefix()?;
    // The is value, any scoped registry, the keep-registry-null flag and the nonce live in rare data.
    // SAFETY: The element is live, and C++ does not change it during these reads.
    if element.core.custom_element_state() != CUSTOM_ELEMENT_STATE_UNCUSTOMIZED
        || element.core.has_inline_style()
        || unsafe { element.has_rare_data() }
    {
        return None;
    }
    let name = element.core.qualified_name();
    // Only custom element names and is values can require looking up a definition.
    if units_contain_ascii(name.local_name().units(), b'-')
        && name
            .namespace()
            .is_some_and(|ns| ns.raw_identity() == namespace::HTML.raw_identity())
    {
        return None;
    }

    // NB: Map a global registry to the destination document's effective global registry.
    //     A scoped fallback needs the full registry lookup.
    let registry = if element.core.flags() & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY != 0 {
        ElementRegistry::of_effective_global_registry(document)
    } else {
        match ElementRegistry::new(document, fallback_registry) {
            ElementRegistry::Other(Some(_)) => return None,
            registry => registry,
        }
    };
    // OPTIMIZATION: The copy has the same name and namespace, so reuse the original element's interface.
    Some(create_an_uncustomized_element(
        main_thread,
        document,
        node.class_id().into(),
        name.parts(),
        registry,
    ))
}

/// Step 2 of cloning a single node `element`, with `document` and `fallback_registry`, but for step 2.6, which copies
/// the attributes.
/// https://dom.spec.whatwg.org/#clone-a-single-node
///
/// Runs no script, as it creates the element without the synchronous custom elements flag.
fn clone_single_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    element: NodeRef,
    fallback_registry: Option<CustomElementRegistry>,
) -> NodeRef {
    // 1. Let registry be node's custom element registry.
    let mut registry = look_up_a_custom_element_registry(element);

    // 2. If registry is null and node's keep custom element registry null is false, then set registry to
    //    fallbackRegistry.
    let keep_registry_null = keep_custom_element_registry_null(element);
    if registry.is_none() && !keep_registry_null {
        registry = fallback_registry;
    }

    // 3. If registry is a global custom element registry, then set registry to document's custom element registry's
    //    effective global custom element registry.
    let registry = match is_a_global_custom_element_registry(registry) {
        true => ElementRegistry::of_effective_global_registry(document),
        false => ElementRegistry::new(document, registry),
    };

    // 4. Set copy to the result of creating an element, given document, node's local name, node's namespace, node's
    //    namespace prefix, node's is value, false, and registry.
    let name = element.element_core().expect("the node is an element").qualified_name();
    let is = is_value(element);
    let copy = create_an_element(main_thread, document, name.parts(), is.as_ref(), false, registry);

    // 5. Set copy's keep custom element registry null to node's keep custom element registry null.
    // NB: It is false for a new element.
    if keep_registry_null {
        set_keep_custom_element_registry_null(main_thread, copy, true);
    }
    copy
}

/// The copy of a single node `node`, a document, given `document`.
/// https://dom.spec.whatwg.org/#clone-a-single-node
fn clone_single_document(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef) -> NodeRef {
    // 3. Otherwise, if node is a document, set copy to the result of creating a document that implements the same
    //    interfaces as node, given document’s relevant realm.
    let source = node.document_core();
    let is_html_document = source.is_html_document();
    let class_id = match is_html_document {
        true => NodeClassId::HTMLDocument,
        false => NodeClassId::XMLDocument,
    };
    let copy = create_document(main_thread, document, class_id, &source.url.get());

    // 5.1. Set copy’s encoding, content type, URL, origin, type, mode, and allow declarative shadow roots, to those of
    //      node.
    let core = copy.document_core();
    if let Some(encoding) = source.encoding() {
        core.set_encoding(encoding.to_utf16_string());
    }
    core.set_content_type(source.content_type().to_fly_string());
    set_document_origin(main_thread, copy, source.origin.get());
    if is_html_document {
        core.add_flags(DOCUMENT_IS_HTML_DOCUMENT);
    }
    copy_document_mode(main_thread, copy, node);
    core.set_loading_flag(
        DocumentLoadingFlag::AllowDeclarativeShadowRoots,
        source.has_loading_flag(DocumentLoadingFlag::AllowDeclarativeShadowRoots),
    );

    // 5.2. Set copy’s base URL override to the result of running node’s get the base URL.
    core.base_url_override
        .set(Some(Rc::new(node.document_object().base_url())));

    // 5.3. If node's custom element registry's is scoped is true, then set copy's custom element registry to node's
    //      custom element registry.
    if let Some(registry) = CustomElementRegistry::of_document(node)
        && registry.is_scoped()
    {
        set_custom_element_registry_of_document(copy, Some(registry));
    }
    copy
}

/// What every step of one clone works with: the slot of the DOMException a step throws, the fallback
/// registry, and the document it clones into.
pub(crate) struct Cloning<'a> {
    pub(super) exception: &'a mut HookException,
    pub(super) fallback_registry: Option<CustomElementRegistry>,
    pub(super) document: NodeRef,
}

impl<'a> Cloning<'a> {
    /// The steps of a clone into `document`, with a null fallbackRegistry, whose exception goes in `exception`.
    pub(crate) fn new(exception: &'a mut HookException, document: NodeRef) -> Self {
        Self {
            exception,
            fallback_registry: None,
            document,
        }
    }
}

impl Cloning<'_> {
    /// The steps of a clone that is part of this one, and puts its exception in the same slot, but clones into
    /// `document`.
    pub(crate) fn with_document(&mut self, document: NodeRef) -> Cloning<'_> {
        Cloning {
            exception: self.exception,
            fallback_registry: self.fallback_registry,
            document,
        }
    }

    /// The fallback registry a copy is made with, which is null where `uses_fallback_registry` says so.
    fn fallback_registry(&self, uses_fallback_registry: bool) -> Option<CustomElementRegistry> {
        self.fallback_registry.filter(|_| uses_fallback_registry)
    }
}

/// Why cloning a node threw.
pub(crate) enum CloneError {
    /// A step threw, and the exception slot of the clone holds the exception.
    Threw,
    /// Appending a copy to its parent threw this exception.
    Append(PreInsertValidity),
}

/// "Clone a node" given `node`, the document of `cloning`, `subtree`, `parent`, and the fallback registry of `cloning`
/// where `uses_fallback_registry` says so, or null. Deeper walks save suspended pairs above the nodes
/// already in `copies` and restore the original length on success.
/// https://dom.spec.whatwg.org/#concept-node-clone
pub(crate) fn clone_a_node(
    main_thread: &mut MainThread<'_>,
    cloning: &mut Cloning<'_>,
    node: NodeRef,
    subtree: bool,
    parent: Option<NodeRef>,
    uses_fallback_registry: bool,
    copies: &mut RootedNodes<'_>,
) -> Result<NodeRef, CloneError> {
    // To clone a node given a node node and an optional document document (default node's node document), boolean
    // subtree (default false), node-or-null parent (default null), and null or a CustomElementRegistry object
    // fallbackRegistry (default null):

    // 1. Assert: node is not a document or node is document.
    // NB: C++ asserts this as it picks the document.

    // 2. Let copy be the result of cloning a single node given node, document, and fallbackRegistry.
    // 3. Run any cloning steps defined for node in other applicable specifications and pass node, copy, and subtree as
    //    parameters.
    // 4. If parent is non-null, then append copy to parent.
    let copy = clone_and_append(
        main_thread,
        cloning,
        node,
        subtree,
        parent,
        uses_fallback_registry,
        copies,
    )?;

    // 5. If subtree is true:
    //    1. Let childFallbackRegistry be fallbackRegistry.
    //    2. If node is an element, its custom element registry is null, and its keep custom element registry null is
    //       true, then set childFallbackRegistry to null.
    //    3. For each child of node's children, in tree order: clone a node given child with document set to document,
    //       subtree set to subtree, parent set to copy, and fallbackRegistry set to childFallbackRegistry.
    // 6. If node is an element, node is a shadow host, and node's shadow root's clonable is true: ...
    clone_children_and_shadow_roots(
        main_thread,
        cloning,
        node,
        copy,
        subtree,
        uses_fallback_registry,
        copies,
    )?;

    // 7. Return copy.
    Ok(copy)
}

/// Steps 2 to 4 of cloning `node`, see clone_a_node(). Answers the copy.
#[inline(always)]
fn clone_and_append(
    main_thread: &mut MainThread<'_>,
    cloning: &mut Cloning<'_>,
    node: NodeRef,
    subtree: bool,
    parent: Option<NodeRef>,
    uses_fallback_registry: bool,
    copies: &mut RootedNodes<'_>,
) -> Result<NodeRef, CloneError> {
    // 2. Let copy be the result of cloning a single node given node, document, and fallbackRegistry.
    // OPTIMIZATION: An uncustomized element with no inline style or rare data has no declarations or nonce to copy. Its
    //               class can still have cloning steps, such as copying the value and checkedness of an input element.
    let fallback_registry = cloning.fallback_registry(uses_fallback_registry);
    let mut may_have_inline_style_or_nonce = true;
    let copy = match node_objects::clone_single_node(main_thread, cloning.document, node) {
        Some(copy) => copy,
        None => match try_clone_uncustomized_element(main_thread, cloning.document, node, fallback_registry) {
            Some(copy) => {
                may_have_inline_style_or_nonce = false;
                copy
            }
            None if node.is_element() => clone_single_element(main_thread, cloning.document, node, fallback_registry),
            None => clone_single_document(main_thread, cloning.document, node),
        },
    };
    if node.is_element() {
        // https://dom.spec.whatwg.org/#clone-a-single-node
        // 2.6. For each attribute of node's attribute list:
        //      1. Let copyAttribute be the result of cloning a single node given attribute, document, and null.
        //      2. Append copyAttribute to copy.
        copy_attributes(main_thread, node, copy);

        // INTEROP: The copy takes the inline style declarations of node instead of having Content Security Policy
        //          check the style attribute it was given again, so that styles set through CSSOM survive cloning.
        if may_have_inline_style_or_nonce {
            clone_inline_style(main_thread, node, copy);
        }

        // https://dom.spec.whatwg.org/#concept-node-clone
        // 3. Run any cloning steps defined for node in other applicable specifications and pass node, copy, and
        //    subtree as parameters.
        if may_have_inline_style_or_nonce && html_or_svg_element::is_html_or_svg_or_math_ml_element(node) {
            html_or_svg_element::cloning_steps(main_thread, node, copy);
        }
        if let Some(cloning_steps) = element_steps::cloning_steps(node.class_id()) {
            cloning_steps(main_thread, cloning, node, copy, subtree, copies)?;
        }
    } else if node.node_type() == NodeType::DOCUMENT_NODE {
        // https://html.spec.whatwg.org/multipage/dom.html#the-document-object:concept-node-clone-ext
        // The cloning steps for Document nodes given node, copy, and subtree are to set copy's about base URL to node's
        // about base URL.
        copy.document_core()
            .about_base_url
            .set(node.document_core().about_base_url.get());
    }

    // 4. If parent is non-null, then append copy to parent.
    if let Some(parent) = parent {
        // https://dom.spec.whatwg.org/#concept-node-append
        // To append a node to a parent, pre-insert node into parent before null.
        // NB: Inserting a DocumentFragment inserts its children, which a copy has none of yet.
        let nodes: &[NodeRef] = match copy.node_type() {
            NodeType::DOCUMENT_FRAGMENT_NODE => &[],
            _ => &[copy],
        };
        match pre_insert(main_thread, copy, parent, None, nodes) {
            PreInsertValidity::Valid => {}
            validity => return Err(CloneError::Append(validity)),
        }
    }
    Ok(copy)
}

/// How far the walk of clone_children_and_shadow_roots() is with a node whose children it clones.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CloneStep {
    /// Step 5: cloning the node's children.
    Children,
    /// Step 6.7: cloning the children of the node, a shadow root, into the shadow root of the copy of its host.
    ShadowRootChildren,
    /// Past step 6.7 for the node, a shadow host, whose shadow root's children the walk clones.
    Done,
}

/// How to resume cloning the children of a node.
#[derive(Clone, Copy)]
struct CloneFrame {
    step: CloneStep,
    /// Whether the children are cloned with the fallback registry of the scope, rather than null.
    uses_fallback_registry: bool,
}

/// Suspended parents and their copies must remain visible to the collector. Keep the first
/// four pairs on the stack and deeper pairs in the rooted list. Only CloneFrame can spill
/// into the SmallVec's heap storage.
#[derive(Default)]
struct ClonePath {
    frames: SmallVec<[CloneFrame; 8]>,
    parents: [Option<(NodeRef, NodeRef)>; 4],
}

impl ClonePath {
    fn push(&mut self, frame: CloneFrame, parent: NodeRef, copy: NodeRef, roots: &mut RootedNodes<'_>) {
        if let Some(pair) = self.parents.get_mut(self.frames.len()) {
            *pair = Some((parent, copy));
        } else {
            roots.push(parent);
            roots.push(copy);
        }
        self.frames.push(frame);
    }

    fn pop(&mut self, roots: &mut RootedNodes<'_>) -> Option<(CloneFrame, NodeRef, NodeRef)> {
        let frame = self.frames.pop()?;
        let (parent, copy) = if let Some(pair) = self.parents.get_mut(self.frames.len()) {
            pair.take().expect("each frame has a parent and its copy")
        } else {
            let length = roots.len();
            let pair = (roots.get(length - 2), roots.get(length - 1));
            roots.truncate(length - 2);
            pair
        };
        Some((frame, parent, copy))
    }
}

/// Steps 5 and 6 of cloning `node`, whose copy is `copy`, as the recursion of steps 5 and 6.7 runs them: clones the
/// descendants of `node` where `subtree` says so, and the children of each clonable shadow root of `node` and of those
/// descendants, in the same order, with subtree set to true.
fn clone_children_and_shadow_roots(
    main_thread: &mut MainThread<'_>,
    cloning: &mut Cloning<'_>,
    node: NodeRef,
    copy: NodeRef,
    subtree: bool,
    uses_fallback_registry: bool,
    copies: &mut RootedNodes<'_>,
) -> Result<(), CloneError> {
    // Cloning steps can change the tree. Resume with the saved parent and copy, and with
    // the next sibling the child has after completing its steps 5 and 6.
    let mut child = if subtree { node.first_child() } else { None };
    if child.is_none() && node.shadow_root().is_none() {
        return Ok(());
    }

    let base = copies.len();
    let mut path = ClonePath::default();
    let (mut parent, mut parent_copy) = (node, copy);
    let mut frame = CloneFrame {
        step: CloneStep::Children,
        uses_fallback_registry: children_use_fallback_registry(node, uses_fallback_registry),
    };
    loop {
        if let Some(current) = child {
            let current_copy = clone_and_append(
                main_thread,
                cloning,
                current,
                true,
                Some(parent_copy),
                frame.uses_fallback_registry,
                copies,
            )?;
            // NB: Steps 5 and 6 for current clone its children and its shadow root's before its next sibling is cloned.
            let first_child = current.first_child();
            if first_child.is_none() && current.shadow_root().is_none() {
                child = current.next_sibling();
                continue;
            }
            path.push(frame, parent, parent_copy, copies);
            frame = CloneFrame {
                step: CloneStep::Children,
                uses_fallback_registry: children_use_fallback_registry(current, frame.uses_fallback_registry),
            };
            (parent, parent_copy) = (current, current_copy);
            child = first_child;
            continue;
        }

        // NB: Every child of parent is cloned, which ends step 5 for it, or step 6.7 for its host.
        if frame.step == CloneStep::Children
            && let Some(shadow_root) = parent.shadow_root()
        {
            // 6. If node is an element, node is a shadow host, and node's shadow root's clonable is true:
            let core = core_of(&shadow_root);
            if core.flags() & SHADOW_ROOT_CLONABLE != 0 {
                // 1. Assert: copy is not a shadow host.
                assert!(parent_copy.shadow_root().is_none());

                // 2. Let shadowRootRegistry be node's shadow root's custom element registry.
                let mut shadow_root_registry = core.custom_element_registry().get();

                // 3. If shadowRootRegistry is a global custom element registry, then set shadowRootRegistry to
                //    document's custom element registry's effective global custom element registry.
                if is_a_global_custom_element_registry(shadow_root_registry) {
                    shadow_root_registry =
                        ElementRegistry::of_effective_global_registry(cloning.document).registry(cloning.document);
                }

                // 4. Attach a shadow root with copy, node's shadow root's mode, node's shadow root's delegates focus,
                //    node's shadow root's serializable, node's shadow root's slot assignment, true, and
                //    shadowRootRegistry.
                let options = AttachShadowRootOptions {
                    closed: shadow_root.is_closed_shadow_root(),
                    delegates_focus: core.flags() & SHADOW_ROOT_DELEGATES_FOCUS != 0,
                    serializable: core.flags() & SHADOW_ROOT_SERIALIZABLE != 0,
                    slot_assignment: core.slot_assignment(),
                    clonable: true,
                    registry: shadow_root_registry,
                };
                if let Err(error) = attach_a_shadow_root(main_thread, parent_copy, &options) {
                    hooks::throw_not_supported_error(main_thread, cloning.exception, error.message());
                    return Err(CloneError::Threw);
                }
                let shadow_root_copy = parent_copy.shadow_root().expect("a shadow root was attached");

                // 5. Set copy's shadow root's declarative to node's shadow root's declarative.
                // 6. Set copy's shadow root's keep custom element registry null to node's shadow root's keep custom
                //    element registry null.
                // AD-HOC: The copy is not custom yet, so attaching its shadow root did not make it available to element
                //         internals. That is taken from node's shadow root, so that a cloned custom element's
                //         internals reach the shadow root it was cloned with.
                core_of(&shadow_root_copy).add_flags(
                    core.flags()
                        & (SHADOW_ROOT_DECLARATIVE
                            | SHADOW_ROOT_KEEP_CUSTOM_ELEMENT_REGISTRY_NULL
                            | SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS),
                );

                // 7. Clone the children of node's shadow root into copy's shadow root with document set to document and
                //    excludeDescendant set to excludeDescendant.
                // NB: These leave fallbackRegistry at its default, null.
                frame.step = CloneStep::Done;
                path.push(frame, parent, parent_copy, copies);
                frame = CloneFrame {
                    step: CloneStep::ShadowRootChildren,
                    uses_fallback_registry: false,
                };
                (parent, parent_copy) = (shadow_root, shadow_root_copy);
                child = shadow_root.first_child();
                continue;
            }
        }

        // NB: Steps 5 and 6 are done for parent, or step 6.7 for the host of parent, a shadow root, which has no
        //     siblings, so the walk goes on with the host's frame.
        let Some(saved) = path.pop(copies) else {
            debug_assert_eq!(copies.len(), base);
            return Ok(());
        };
        child = parent.next_sibling();
        (frame, parent, parent_copy) = saved;
    }
}

/// "Clone a node" given `node`, `document`, `subtree`, `parent`, and `fallback_registry`, for DOM::Node. `copies` is
/// the core of an empty DOM::RootedNodeList that the caller makes for the call. Sets `copy` to the copy and answers
/// PreInsertValidity::Valid where nothing throws. Answers which DOMException to throw where appending a copy throws,
/// and leaves `copy` null where another step throws, whose exception `exception` then holds.
/// https://dom.spec.whatwg.org/#concept-node-clone
///
/// # Safety
///
/// The nodes must be live, `fallback_registry` null or a live HTML::CustomElementRegistry, `exception` a slot that
/// holds no exception and `copies` the core of a DOM::RootedNodeList that live for the call, and the call must be made
/// on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_clone_a_node(
    node: EntryNode<'_>,
    document: &LentNode,
    subtree: bool,
    parent: RawNullableNodeRef,
    exception: &mut HookException,
    fallback_registry: RawCustomElementRegistry,
    copies: &RootedNodeListCore,
    copy: &mut NullableNodeRef,
) -> PreInsertValidity {
    let (mut main_thread, node) = node.enter();
    let document = document.hold(&main_thread);
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut copies = unsafe { RootedNodes::from_core(copies) };
    // SAFETY: Guaranteed by the caller.
    let fallback_registry = unsafe { fallback_registry.get() };
    match clone_a_node(
        &mut main_thread,
        &mut Cloning {
            exception,
            fallback_registry,
            document,
        },
        node,
        subtree,
        parent.into(),
        fallback_registry.is_some(),
        &mut copies,
    ) {
        Ok(node_copy) => {
            *copy = Some(node_copy).into();
            PreInsertValidity::Valid
        }
        Err(CloneError::Threw) => PreInsertValidity::Valid,
        Err(CloneError::Append(validity)) => validity,
    }
}
