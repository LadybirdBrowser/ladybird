/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The use element, and the element instances of its shadow tree.
//! https://svgwg.org/svg2-draft/struct.html#UseElement

use crate::bindings_hooks::bindings_hooks;
use crate::css::css_enums::keyword;
use crate::css::parser::value_parser::parse_attribute_as_css_value;
use crate::css::property_metadata::property_id;
use crate::css::style::arrival_walk::note_awaiting_preparation_for_style_computation;
use crate::css::style_value::StyleValueData;
use crate::dom::attributes::changed_attribute_value;
use crate::dom::attributes::{remove_an_attribute_by_name, set_an_attribute_value};
use crate::dom::bindings::{may_run_script_and_node, node};
use crate::dom::clone::{Cloning, clone_a_node};
use crate::dom::document::is_temporary_document_for_fragment_parsing;
use crate::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use crate::dom::element::as_element;
use crate::dom::hooks::{HookException, IsSubtreeRoot};
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::layout_invalidation::{LayoutTreeUpdateReason, set_needs_layout_tree_update};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DocumentReadyState, NodeMember, NodePointer};
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::{PreInsertValidity, pre_insert};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rare_extras::{ensure_svg_extras, svg_extras};
use crate::dom::remove::remove_all_children;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::shadow_root::create_user_agent_shadow_root_of_new_element;
use crate::dom::slots::set_uses_document_style_sheets;
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::dom::weak_node::WeakNode;
use crate::html::hyperlink::href_or_xlink_href_value;
use crate::html::image_provider::SharedResourceRequestMember;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::{attribute, in_quirks_mode};
use crate::html::style_element::StyleCore;
use crate::stage::MainThreadToken;
use crate::stage::MayRunScript;
use crate::stage::ScriptHook;
use crate::stage::TreeChange;
use crate::stage::{MainThread, OnMainThread};
use crate::svg::referrers::{DocumentReferrers, ReferencingStyle, ResourceIds, set_referenced_resource_ids};
use crate::svg::svg_image_element::ImageElementState;
use crate::svg::svg_svg_element::ActiveSvgView;
use ak::Utf16StringUnits;
use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use libgc_api::Trace;
use libsnapshot_rust::{SnapshotInParts, Writer};
use liburl_rust::Url;
use liburl_rust::url::{ExcludeFragment, percent_decode_bytes};
use std::collections::{HashMap, HashSet};

/// How the bindings fetch the documents that use elements refer to.
///
/// Only a ScriptHook can run script, or update style or layout.
#[expect(clippy::type_complexity, reason = "the types name the arguments")]
pub struct ResourceDocumentHooks {
    /// Fetches the document at the URL, which has no fragment, for the use element, or shares the fetch of another use
    /// element. Calls resource_document_done() with the use element once the fetch has ended, at once if it has.
    /// Answers what the use element waits for, a cell, if it does. Can update style as the use element clones the
    /// document.
    pub fetch: ScriptHook<fn(use_element: &NodeCell, &Url) -> Option<NonNull<c_void>>>,
    /// Has the use element no longer wait for the fetch.
    ///
    /// # Safety
    ///
    /// The cell must be a live one that fetch() answered.
    pub stop_waiting: unsafe fn(NonNull<c_void>, use_element: &NodeCell),
}

fn resource_document_hooks(_main_thread: &mut MainThread<'_>) -> &'static ResourceDocumentHooks {
    &bindings_hooks().resource_documents
}

const WIDTH: usize = ak::fly_string_raw!("width");
const HEIGHT: usize = ak::fly_string_raw!("height");

#[derive(Clone, Copy)]
enum Dimension {
    Width,
    Height,
}

impl Dimension {
    fn of_attribute(local_name: usize) -> Option<Self> {
        match local_name {
            WIDTH => Some(Self::Width),
            HEIGHT => Some(Self::Height),
            _ => None,
        }
    }

    fn attribute_name(self) -> BorrowedString<'static> {
        match self {
            Self::Width => const { BorrowedString::constant("width") },
            Self::Height => const { BorrowedString::constant("height") },
        }
    }

    fn property(self) -> u16 {
        match self {
            Self::Width => property_id::WIDTH,
            Self::Height => property_id::HEIGHT,
        }
    }
}

/// The field of the SVG extras of a node that holds the element instances of an SVG element, the state of
/// a use element, the active SVG view of an svg element, the state of an SVG style or image element, the resource
/// request of an feImage element, or the use elements and the other SVG referrers of a document.
#[derive(Default)]
pub(crate) struct SvgUseField(OnceCell<Box<SvgUse>>);

impl SnapshotInParts for SvgUseField {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        match self.0.get().map(|state| &**state) {
            Some(SvgUse::SvgElement(_, view)) => view.refuse_what_files_lack(writer),
            // NB: These elements refuse the page themselves.
            Some(
                SvgUse::UseElement(_)
                | SvgUse::StyleElement(..)
                | SvgUse::FeImageElement(..)
                | SvgUse::ImageElement(..),
            ) => {}
            // NB: The instances of an element are in the shadow trees of use elements. The elements that a document
            //     keeps track of register again as they are inserted, or get their style.
            Some(SvgUse::Element(_) | SvgUse::Document(_)) | None => {}
        }
    }
}

// NB: A document can have many thousands of use elements, so the state of the others is boxed where it is larger.
enum SvgUse {
    Element(InstancesField),
    UseElement(UseElementState),
    SvgElement(InstancesField, Box<ActiveSvgView>),
    StyleElement(InstancesField, Box<StyleCore>),
    FeImageElement(InstancesField, SharedResourceRequestMember),
    ImageElement(InstancesField, Box<ImageElementState>),
    Document(Box<DocumentUseElements>),
}

/// The element instances of an SVG element, from when a use element first copies it.
// NB: A plain element instance keeps nothing itself, as a document can have many thousands of them. The use element
//     whose shadow tree it is in knows what it copied.
type InstancesField = OnceCell<Box<ElementInstances>>;

/// https://svgwg.org/svg2-draft/struct.html#TermElementInstance
#[derive(Default)]
struct ElementInstances {
    // NB: An element instance that dies leaves its entry, which the next prune drops.
    instances: RefCell<HashMap<NodePointer, WeakNode>>,
    /// How many entries there are to be before the next prune: twice as many as the last one left.
    prune_at: Cell<usize>,
}

struct UseElementState {
    element_instances: InstancesField,
    /// The corresponding element of the use element, if it is itself an element instance.
    /// https://svgwg.org/svg2-draft/struct.html#TermCorrespondingElement
    corresponding_element: NodeMember,
    /// The corresponding element of the instance root in the shadow tree of the use element.
    corresponding_element_of_instance_root: NodeMember,
    href: RefCell<Option<Url>>,
    reclone_pending: Cell<bool>,
    needs_parsing_complete_reclone: Cell<bool>,
    /// What the use element waits for to have the document that its URL refers to, unless that is its own document.
    awaited_resource_document: WrappableMember,
    /// That document, once it is fetched.
    resource_document: NodeMember,
    load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
    // NB: The links of the list of the registered use elements of the document, see DocumentUseElements.
    is_registered: Cell<bool>,
    previous_registered: NodeMember,
    next_registered: NodeMember,
}

/// The use elements of a document that hear of changes to the elements they may reference: those that are connected,
/// but for the element instances in the shadow trees of use elements, in the order they connected.
struct DocumentUseElements {
    first: NodeMember,
    last: NodeMember,
    referrers: DocumentReferrers,
}

// SAFETY: Visits the nodes in place, in memory that the node owns, which nothing frees or moves but the destruction of
//         its rare data.
unsafe impl Trace for SvgUseField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        match self.0.get().map(|state| &**state) {
            Some(SvgUse::SvgElement(_, view)) => view.view_element.trace(visitor),
            Some(SvgUse::StyleElement(_, core)) => core.trace(visitor),
            Some(SvgUse::FeImageElement(_, resource_request)) => resource_request.trace(visitor),
            Some(SvgUse::ImageElement(_, state)) => state.trace(visitor),
            Some(SvgUse::UseElement(state)) => {
                state.corresponding_element.trace(visitor);
                state.corresponding_element_of_instance_root.trace(visitor);
                state.awaited_resource_document.trace(visitor);
                state.resource_document.trace(visitor);
                state.previous_registered.trace(visitor);
                state.next_registered.trace(visitor);
            }
            Some(SvgUse::Document(list)) => {
                list.first.trace(visitor);
                list.last.trace(visitor);
            }
            Some(SvgUse::Element(_)) | None => {}
        }
    }
}

fn svg_use<'a>(node: NodeRef) -> Option<&'a SvgUse> {
    svg_extras(node)?.svg_use.0.get().map(|state| &**state)
}

fn ensure_svg_use<'a>(main_thread: &mut MainThread<'_>, node: NodeRef, create: impl FnOnce() -> SvgUse) -> &'a SvgUse {
    ensure_svg_extras(main_thread, node)
        .svg_use
        .0
        .get_or_init(|| Box::new(create()))
}

fn instances_field(state: &SvgUse) -> Option<&InstancesField> {
    match state {
        SvgUse::Element(instances)
        | SvgUse::SvgElement(instances, _)
        | SvgUse::StyleElement(instances, _)
        | SvgUse::FeImageElement(instances, _)
        | SvgUse::ImageElement(instances, _) => Some(instances),
        SvgUse::UseElement(state) => Some(&state.element_instances),
        SvgUse::Document(_) => None,
    }
}

fn element_instances<'a>(element: NodeRef) -> Option<&'a ElementInstances> {
    instances_field(svg_use(element)?)?.get().map(|instances| &**instances)
}

fn ensure_element_instances<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a ElementInstances {
    instances_field(ensure_svg_use(main_thread, element, || new_element_state(element)))
        .expect("an element keeps no list of use elements")
        .get_or_init(Box::default)
}

fn new_element_state(element: NodeRef) -> SvgUse {
    if element.class_id() == NodeClassId::SVGSVGElement {
        return SvgUse::SvgElement(InstancesField::new(), Box::default());
    }
    if element.class_id() == NodeClassId::SVGStyleElement {
        return SvgUse::StyleElement(InstancesField::new(), Box::default());
    }
    if element.class_id() == NodeClassId::SVGFEImageElement {
        return SvgUse::FeImageElement(InstancesField::new(), SharedResourceRequestMember::null());
    }
    if element.class_id() == NodeClassId::SVGImageElement {
        return SvgUse::ImageElement(InstancesField::new(), Box::default());
    }
    SvgUse::Element(InstancesField::new())
}

/// The state of the SVG style element `style`, if it has some.
pub(crate) fn svg_style_state<'a>(style: NodeRef) -> Option<&'a StyleCore> {
    match svg_use(style)? {
        SvgUse::StyleElement(_, core) => Some(core),
        _ => None,
    }
}

pub(crate) fn ensure_svg_style_state<'a>(main_thread: &mut MainThread<'_>, style: NodeRef) -> &'a StyleCore {
    match ensure_svg_use(main_thread, style, || new_element_state(style)) {
        SvgUse::StyleElement(_, core) => core,
        _ => unreachable!("an SVG style element keeps its state with its element instances"),
    }
}

/// The resource request of the feImage element `fe_image`, if it has some state.
pub(crate) fn svg_fe_image_state<'a>(fe_image: NodeRef) -> Option<&'a SharedResourceRequestMember> {
    match svg_use(fe_image)? {
        SvgUse::FeImageElement(_, resource_request) => Some(resource_request),
        _ => None,
    }
}

pub(crate) fn ensure_svg_fe_image_state<'a>(
    main_thread: &mut MainThread<'_>,
    fe_image: NodeRef,
) -> &'a SharedResourceRequestMember {
    match ensure_svg_use(main_thread, fe_image, || new_element_state(fe_image)) {
        SvgUse::FeImageElement(_, resource_request) => resource_request,
        _ => unreachable!("an feImage element keeps its resource request with its element instances"),
    }
}

/// The state of the SVG image element `image`, if it has some.
pub(crate) fn svg_image_state<'a>(image: NodeRef) -> Option<&'a ImageElementState> {
    match svg_use(image)? {
        SvgUse::ImageElement(_, state) => Some(state),
        _ => None,
    }
}

pub(crate) fn ensure_svg_image_state<'a>(main_thread: &mut MainThread<'_>, image: NodeRef) -> &'a ImageElementState {
    match ensure_svg_use(main_thread, image, || new_element_state(image)) {
        SvgUse::ImageElement(_, state) => state,
        _ => unreachable!("an SVG image element keeps its state with its element instances"),
    }
}

/// The active SVG view of the svg element `svg`, if it has had one.
pub(crate) fn svg_svg_state<'a>(svg: NodeRef) -> Option<&'a ActiveSvgView> {
    match svg_use(svg)? {
        SvgUse::SvgElement(_, view) => Some(view),
        _ => None,
    }
}

pub(crate) fn ensure_svg_svg_state<'a>(main_thread: &mut MainThread<'_>, svg: NodeRef) -> &'a ActiveSvgView {
    match ensure_svg_use(main_thread, svg, || new_element_state(svg)) {
        SvgUse::SvgElement(_, view) => view,
        _ => unreachable!("an svg element keeps its active SVG view with its element instances"),
    }
}

fn use_state<'a>(use_element: NodeRef) -> &'a UseElementState {
    match svg_use(use_element) {
        Some(SvgUse::UseElement(state)) => state,
        _ => unreachable!("a use element keeps its state from its creation"),
    }
}

fn document_use_elements<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a DocumentUseElements {
    let SvgUse::Document(list) = ensure_svg_use(main_thread, document, || {
        SvgUse::Document(Box::new(DocumentUseElements {
            first: NodeMember::null(),
            last: NodeMember::null(),
            referrers: DocumentReferrers::default(),
        }))
    }) else {
        unreachable!("a document keeps a list of use elements");
    };
    list
}

/// The SVG referrers of `document`, if it keeps any.
pub(crate) fn document_references<'a>(document: NodeRef) -> Option<&'a DocumentReferrers> {
    match svg_use(document)? {
        SvgUse::Document(list) => Some(&list.referrers),
        _ => None,
    }
}

pub(crate) fn ensure_document_references<'a>(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> &'a DocumentReferrers {
    &document_use_elements(main_thread, document).referrers
}

fn member(member: &NodeMember) -> Option<NodeRef> {
    // SAFETY: The members are fields of the rare data of a live node, which keeps the nodes they name alive.
    unsafe { NodeRef::from_member(member) }
}

/// The corresponding element of `use_element`, if it is an element instance.
/// https://svgwg.org/svg2-draft/struct.html#TermCorrespondingElement
fn corresponding_element(use_element: NodeRef) -> Option<NodeRef> {
    member(&use_state(use_element).corresponding_element)
}

/// The corresponding element of the instance root in the shadow tree of `use_element`.
fn corresponding_element_of_instance_root(use_element: NodeRef) -> Option<NodeRef> {
    member(&use_state(use_element).corresponding_element_of_instance_root)
}

fn note_element_instance(main_thread: &mut MainThread<'_>, instance: NodeRef, corresponding_element: NodeRef) {
    if is_use_element(instance) {
        use_state(instance)
            .corresponding_element
            .set(Some(corresponding_element.pointer()));
    }
    let element_instances = ensure_element_instances(main_thread, corresponding_element);
    let mut instances = element_instances.instances.borrow_mut();
    if instances.len() >= element_instances.prune_at.get().max(64) {
        instances.retain(|_, instance| instance.get().is_some());
        element_instances.prune_at.set(instances.len() * 2);
    }
    instances.insert(instance.pointer(), WeakNode::new(instance));
}

fn is_use_element(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::SVGUseElement)
}

fn is_use_element_shadow_root(node: NodeRef) -> bool {
    node.is_shadow_root() && node.host().is_some_and(is_use_element)
}

/// https://svgwg.org/svg2-draft/struct.html#TermInstanceRoot
fn instance_root(use_element: NodeRef) -> Option<NodeRef> {
    use_element
        .shadow_root()?
        .children()
        .find(|child| child.class_id().is_a(NodeClassId::SVGElement))
}

pub(crate) fn creation_steps(main_thread: &mut MainThread<'_>, use_element: NodeRef) {
    ensure_svg_use(main_thread, use_element, || {
        SvgUse::UseElement(UseElementState {
            element_instances: InstancesField::new(),
            corresponding_element: NodeMember::null(),
            corresponding_element_of_instance_root: NodeMember::null(),
            href: RefCell::new(None),
            reclone_pending: Cell::new(false),
            needs_parsing_complete_reclone: Cell::new(false),
            awaited_resource_document: WrappableMember::null(),
            resource_document: NodeMember::null(),
            load_event_delayer: RefCell::new(None),
            is_registered: Cell::new(false),
            previous_registered: NodeMember::null(),
            next_registered: NodeMember::null(),
        })
    });

    // NOTE: The spec says "The shadow tree is open (inspectable by script), but read-only."
    //       This doesn't actually match other browsers, and there's a spec issue to change it.
    //       Spec bug: https://github.com/w3c/svgwg/issues/875
    // The user agent must create a use-element shadow tree whose host is the ‘use’ element itself
    create_user_agent_shadow_root_of_new_element(main_thread, use_element);
}

fn register_for_referenced_element_changes(main_thread: &mut MainThread<'_>, use_element: NodeRef) {
    let state = use_state(use_element);
    if state.is_registered.replace(true) {
        return;
    }
    let list = document_use_elements(main_thread, use_element.document());
    let last = member(&list.last);
    state.previous_registered.set(last.map(NodeRef::pointer));
    state.next_registered.set(None);
    match last {
        Some(last) => use_state(last).next_registered.set(Some(use_element.pointer())),
        None => list.first.set(Some(use_element.pointer())),
    }
    list.last.set(Some(use_element.pointer()));
}

fn unregister_for_referenced_element_changes(main_thread: &mut MainThread<'_>, use_element: NodeRef) {
    let state = use_state(use_element);
    if !state.is_registered.replace(false) {
        return;
    }
    let list = document_use_elements(main_thread, use_element.document());
    let previous = member(&state.previous_registered);
    let next = member(&state.next_registered);
    match previous {
        Some(previous) => use_state(previous).next_registered.set(next.map(NodeRef::pointer)),
        None => list.first.set(next.map(NodeRef::pointer)),
    }
    match next {
        Some(next) => use_state(next).previous_registered.set(previous.map(NodeRef::pointer)),
        None => list.last.set(previous.map(NodeRef::pointer)),
    }
    state.previous_registered.set(None);
    state.next_registered.set(None);
}

/// Calls `steps` with each registered use element of the document of `node`.
fn for_each_registered_use_element<'host, T: MainThreadToken<'host>>(
    main_thread: &mut T,
    node: NodeRef,
    mut steps: impl FnMut(&mut T, NodeRef),
) {
    let Some(SvgUse::Document(list)) = svg_use(node.document()) else {
        return;
    };
    let mut use_element = member(&list.first);
    while let Some(current) = use_element {
        use_element = member(&use_state(current).next_registered);
        steps(main_thread, current);
    }
}

pub(crate) fn adopting_steps(tree: &mut TreeChange<'_, '_>, use_element: NodeRef, _old_document: NodeRef) {
    // NB: Adoption removed us from our tree, so nothing of ours renders, and our shadow tree is a clone made for the
    //     old document; our href may resolve to something else in this one. Drop it, and leave the new clone to the
    //     insertion steps, once we're in a document tree again. A clone made here would join the tree being adopted,
    //     so a nested use element in it would then run the adopting steps as if it had come from the old document.
    tree.owe(discard_the_url_of_adopted_element, use_element);
}

fn discard_the_url_of_adopted_element(main_thread: &mut MayRunScript<'_>, use_element: NodeRef) {
    discard_the_url(main_thread, use_element);
    // NB: Script can have inserted the use element already, and then its insertion steps have run before this.
    if use_element.is_connected() && use_state(use_element).href.borrow().is_none() {
        process_the_url_of_href(main_thread, use_element);
    }
}

fn process_the_url_of_href(main_thread: &mut MayRunScript<'_>, use_element: NodeRef) {
    let href = href_or_xlink_href_value(as_element(main_thread, use_element)).map(|value| value.to_utf16_string());
    process_the_url(main_thread, use_element, href);
}

pub(crate) fn insertion_steps(main_thread: &mut MayRunScript<'_>, use_element: NodeRef) {
    if !use_element.is_connected() {
        return;
    }
    if !is_use_element_shadow_root(use_element.root()) {
        register_for_referenced_element_changes(main_thread, use_element);
    }

    // NB: A use element that was disconnected as its document became interactive missed the steps that clone its
    //     shadow tree anew where the referenced subtree changed while the document was still being parsed.
    let state = use_state(use_element);
    let missed_parsing_complete_reclone = state.needs_parsing_complete_reclone.get()
        && use_element.document_core().readiness() != DocumentReadyState::Loading;
    if missed_parsing_complete_reclone {
        state.needs_parsing_complete_reclone.set(false);
    }

    // NB: The insertion that connected us may have inserted our referenced element along with us, with its insertion
    //     steps running before ours, i.e. before we were registered to be notified about changes to it. Adoption also
    //     drops our shadow tree (see adopting_steps()), we may now be in an author's shadow tree, and an external
    //     document may have finished loading while we were disconnected. If our shadow tree has not been populated yet,
    //     or was copied from an element our reference no longer resolves to, try resolving the reference again.
    if instance_root(use_element).is_some() {
        if missed_parsing_complete_reclone
            || corresponding_element_of_instance_root(use_element) != referenced_element(use_element)
        {
            request_reclone(main_thread, use_element);
        }
        return;
    }

    if state.href.borrow().is_none() {
        process_the_url_of_href(main_thread, use_element);
        return;
    }

    if let Some(to_clone) = referenced_element(use_element) {
        clone_element_tree_as_our_shadow_tree(main_thread, use_element, Some(to_clone));
    }
}

pub(crate) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    use_element: NodeRef,
    _: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    unregister_for_referenced_element_changes(tree, use_element);

    // NB: The request of a disconnected use element must not delay the load event, which matters for an instance in a
    //     shadow tree that is being discarded. The insertion steps process the URL again.
    let state = use_state(use_element);
    if !use_element.is_connected() && state.load_event_delayer.borrow().is_some() {
        stop_using_resource_document(tree, use_element);
        state.href.replace(None);
    }
}

fn clone_the_referenced_element_unless_done(main_thread: &mut MayRunScript<'_>, use_element: NodeRef) {
    if instance_root(use_element).is_none()
        && let Some(to_clone) = referenced_element(use_element)
    {
        clone_element_tree_as_our_shadow_tree(main_thread, use_element, Some(to_clone));
    }
}

pub(crate) fn moving_steps(
    tree: &mut TreeChange<'_, '_>,
    use_element: NodeRef,
    _: IsSubtreeRoot,
    _old_ancestor: NodeRef,
) {
    // NB: A move into another node tree may change the element our reference resolves to.
    if instance_root(use_element).is_some() {
        if corresponding_element_of_instance_root(use_element) != referenced_element(use_element) {
            request_reclone(tree, use_element);
        }
        return;
    }

    tree.owe(clone_the_referenced_element_unless_done, use_element);
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    use_element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    if local_name == ak::fly_string_raw!("href") || local_name == ak::fly_string_raw!("xlink:href") {
        // AD-HOC: A disconnected use element processes the URL once it is inserted. By then, an instance is linked to
        //         its corresponding element, and cycle checks can see its enclosing instances.
        if !use_element.is_connected() {
            discard_the_url(main_thread, use_element);
            return;
        }
        // When the ‘href’ attribute is set (or, in the absence of an ‘href’ attribute, an ‘xlink:href’ attribute), the
        // user agent must process the URL.
        let value = changed_attribute_value(main_thread, use_element, name, |value| value.to_utf16_string());
        process_the_url(main_thread, use_element, value);
    }

    if name.namespace().is_none()
        && let Some(dimension) = Dimension::of_attribute(local_name)
        && let Some(instance_root) = instance_root(use_element)
    {
        override_size_of_instance_root(main_thread, use_element, instance_root, dimension);
    }
}

/// The node whose document a reference of `use_element` is relative to: its corresponding element, if it has one.
fn node_containing_reference(use_element: NodeRef) -> NodeRef {
    corresponding_element(use_element).unwrap_or(use_element)
}

fn parse_href(use_element: NodeRef, href: &ak::Utf16String) -> Option<Url> {
    node_containing_reference(use_element)
        .document_object()
        .encoding_parse_url(href.as_units())
}

// https://www.w3.org/TR/SVG2/linking.html#processingURL
fn process_the_url(main_thread: &mut MayRunScript<'_>, use_element: NodeRef, href: Option<ak::Utf16String>) {
    // NB: A request for a document that is no longer referenced must neither update the shadow tree nor delay the load
    //     event.
    stop_using_resource_document(main_thread, use_element);

    // In all other cases, the URL is for a resource to be used in this SVG document. The user agent
    // must parse the URL to separate out the target fragment from the rest of the URL, and compare
    // it with the document base URL. If all parts other than the target fragment are equal, this is
    // a same-document URL reference, and processing the URL must continue as indicated in Identifying
    // the target element with the current document as the referenced document.
    let href = parse_href(use_element, &href.unwrap_or_default());
    let is_same_document = href
        .as_ref()
        .is_some_and(|href| is_referenced_element_same_document(use_element, href));
    let url_to_fetch = href.as_ref().filter(|_| !is_same_document).cloned();
    use_state(use_element).href.replace(href);
    if is_same_document {
        let to_clone = referenced_element(use_element);
        clone_element_tree_as_our_shadow_tree(main_thread, use_element, to_clone);
        return;
    }

    // If either the ‘use’ element or the referenced element is altered in a way that causes the ‘use’ element’s URL
    // reference to become unresolved again, then the entire shadow tree for that use element is discarded.
    clone_element_tree_as_our_shadow_tree(main_thread, use_element, None);

    if let Some(url) = url_to_fetch {
        fetch_the_document(main_thread, use_element, url);
    }
}

fn is_referenced_element_same_document(use_element: NodeRef, href: &Url) -> bool {
    let document = node_containing_reference(use_element).document();
    let href = href.serialize(ExcludeFragment::Yes);
    document.document_object().base_url().serialize(ExcludeFragment::Yes) == href
        || document.document_core().url.get().serialize(ExcludeFragment::Yes) == href
}

fn references(use_element: NodeRef, svg_element: NodeRef) -> bool {
    // NOTE: We need to check the ancestor because attribute_changed of a child doesn't call children_changed on the parent(s)
    referenced_element(use_element).is_some_and(|to_clone| to_clone.is_inclusive_ancestor_of(svg_element))
}

fn referenced_svg_element_changed(main_thread: &mut MainThread<'_>, use_element: NodeRef, svg_element: NodeRef) {
    if !use_state(use_element).reclone_pending.get() && references(use_element, svg_element) {
        request_reclone(main_thread, use_element);
    }
}

fn svg_element_changed_before_parsing_complete(use_element: NodeRef, svg_element: NodeRef) {
    if references(use_element, svg_element) {
        use_state(use_element).needs_parsing_complete_reclone.set(true);
    }
}

fn element_instance_changed(main_thread: &mut MainThread<'_>, use_element: NodeRef) {
    let state = use_state(use_element);
    if use_element.is_connected() && use_element.document_core().readiness() == DocumentReadyState::Loading {
        state.needs_parsing_complete_reclone.set(true);
        return;
    }

    if !state.reclone_pending.get() {
        request_reclone(main_thread, use_element);
    }
}

fn request_reclone(main_thread: &mut MainThread<'_>, use_element: NodeRef) {
    use_state(use_element).reclone_pending.set(true);
    if !use_element.is_connected() {
        return;
    }
    note_awaiting_preparation_for_style_computation(main_thread, use_element);
    set_needs_layout_tree_update(
        main_thread,
        use_element,
        LayoutTreeUpdateReason::SVGUseElementShadowTreeRebuild,
    );
}

/// Whether `use_element` waits for its shadow tree to be cloned anew as it is prepared for its style computation.
pub(crate) fn needs_preparation_for_style_computation(use_element: NodeRef) -> bool {
    use_state(use_element).reclone_pending.get()
}

fn svg_element_removed(tree: &mut TreeChange<'_, '_>, use_element: NodeRef, svg_element: NodeRef) {
    if instance_root(use_element).is_none() || corresponding_element_of_instance_root(use_element) != Some(svg_element)
    {
        return;
    }

    use_state(use_element).corresponding_element_of_instance_root.set(None);
    tree.owe(discard_the_instance_of_a_removed_element, use_element);
}

fn discard_the_instance_of_a_removed_element(main_thread: &mut MayRunScript<'_>, use_element: NodeRef) {
    // NB: Script can have had the use element clone another element, whose instance stays.
    if corresponding_element_of_instance_root(use_element).is_some() {
        return;
    }
    let shadow_root = use_element.shadow_root().expect("a use element has a shadow root");
    remove_all_children(main_thread, shadow_root, false);
    if referenced_element(use_element).is_some() {
        request_reclone(main_thread, use_element);
    }
}

/// The decoded fragment identifier `fragment`, as the URL serializes it.
pub(crate) fn decode_fragment_identifier(fragment: &str) -> Vec<u16> {
    if !fragment.contains('%') {
        return fragment.encode_utf16().collect();
    }
    String::from_utf8_lossy(&percent_decode_bytes(fragment.as_bytes()))
        .encode_utf16()
        .collect()
}

// https://svgwg.org/svg2-draft/linking.html#processingURL-target
fn referenced_element(use_element: NodeRef) -> Option<NodeRef> {
    let href = use_state(use_element).href.borrow();
    element_referenced_by(use_element, href.as_ref()?)
}

/// The element `use_element` references, or will reference once its insertion steps have processed its URL.
fn referenced_element_after_insertion(main_thread: &mut MainThread<'_>, use_element: NodeRef) -> Option<NodeRef> {
    if use_state(use_element).href.borrow().is_some() {
        return referenced_element(use_element);
    }
    let href = href_or_xlink_href_value(as_element(main_thread, use_element))?.to_utf16_string();
    element_referenced_by(use_element, &parse_href(use_element, &href)?)
}

fn element_referenced_by(use_element: NodeRef, href: &Url) -> Option<NodeRef> {
    let id = decode_fragment_identifier(href.fragment()?);
    if !is_referenced_element_same_document(use_element, href) {
        let resource_document = member(&use_state(use_element).resource_document)?;
        return get_an_element_by_id(resource_document, Utf16StringUnits::Utf16(&id));
    }

    // NB: A same-document reference resolves in the node tree that contains the use element, so a use element in a
    //     shadow tree references elements in that shadow tree. An element instance resolves its reference in the tree
    //     of its corresponding element, or, once unlinked from it, in the tree of the use element whose shadow tree it
    //     is in.
    let node_containing_reference = node_containing_reference(use_element);
    let mut shadow_root = Some(node_containing_reference.root()).filter(|root| root.is_shadow_root());
    while let Some(root) = shadow_root
        && let Some(host) = root.host()
        && is_use_element(host)
    {
        shadow_root = Some(host.root()).filter(|root| root.is_shadow_root());
    }
    let scope = shadow_root.unwrap_or_else(|| node_containing_reference.document());
    get_an_element_by_id(scope, Utf16StringUnits::Utf16(&id))
}

fn discard_the_url(main_thread: &mut MayRunScript<'_>, use_element: NodeRef) {
    clone_element_tree_as_our_shadow_tree(main_thread, use_element, None);
    stop_using_resource_document(main_thread, use_element);
    use_state(use_element).href.replace(None);
}

fn stop_using_resource_document(main_thread: &mut MainThread<'_>, use_element: NodeRef) {
    let state = use_state(use_element);
    if let Some(awaited) = state.awaited_resource_document.get() {
        // SAFETY: The member keeps the cell alive.
        unsafe { (resource_document_hooks(main_thread).stop_waiting)(awaited, use_element.cell()) };
    }
    state.awaited_resource_document.clear();
    state.resource_document.set(None);
    state.load_event_delayer.replace(None);
}

// https://svgwg.org/svg2-draft/linking.html#processingURL-fetch
fn fetch_the_document(main_thread: &mut MayRunScript<'_>, use_element: NodeRef, mut url: Url) {
    // NB: The fragment only identifies the target element within the fetched document, so every reference to the same
    //     external document shares one fetch and one parsed document. The spec allows this re-use under "Processing
    //     the subresource document".
    url.set_fragment(None);

    // https://svgwg.org/svg2-draft/struct.html#UseElement
    // User agents may restrict external resource documents for security reasons. In particular, this specification
    // does not allow cross-origin and data URL resource requests in ‘use’.
    if url.scheme() == "data" {
        return;
    }

    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The document is fetched once the element is inserted into another document.
    if is_temporary_document_for_fragment_parsing(use_element.document()) {
        return;
    }

    let state = use_state(use_element);
    state
        .load_event_delayer
        .replace(Some(DocumentLoadEventDelayer::new(use_element.document())));
    if let Some(awaited) = (resource_document_hooks(main_thread).fetch.get(main_thread))(use_element.cell(), &url) {
        state.awaited_resource_document.set(awaited);
    }
}

/// Runs the steps of `use_element` for the end of the fetch of its resource document, which gave a document unless it
/// failed.
pub fn resource_document_done(cx: impl OnMainThread, use_element: &NodeCell, resource_document: Option<&NodeCell>) {
    let (mut main_thread, use_element) = may_run_script_and_node(cx, use_element);
    let state = use_state(use_element);
    state.awaited_resource_document.clear();
    state
        .resource_document
        .set(resource_document.map(|document| node(cx, document).pointer()));
    // NB: Only a connected use element builds its shadow tree; the insertion steps build it otherwise.
    if use_element.is_connected() {
        let to_clone = referenced_element(use_element);
        clone_element_tree_as_our_shadow_tree(&mut main_thread, use_element, to_clone);
    }
    state.load_event_delayer.replace(None);
}

// https://svgwg.org/svg2-draft/struct.html#UseShadowTree
fn clone_element_tree_as_our_shadow_tree(
    main_thread: &mut MayRunScript<'_>,
    use_element: NodeRef,
    to_clone: Option<NodeRef>,
) {
    use_state(use_element).reclone_pending.set(false);
    let shadow_root = use_element.shadow_root().expect("a use element has a shadow root");
    remove_all_children(main_thread, shadow_root, false);
    use_state(use_element).corresponding_element_of_instance_root.set(None);

    // https://svgwg.org/svg2-draft/struct.html#UseStyleInheritance
    // When the referenced element is from the same document as the ‘use’ element, the same document stylesheets will
    // apply in both the original document and the shadow tree document fragment.
    set_uses_document_style_sheets(
        shadow_root,
        to_clone.is_some_and(|to_clone| to_clone.document() == use_element.document()),
    );

    let Some(to_clone) = to_clone else {
        return;
    };
    if !is_valid_reference_element(main_thread, use_element, to_clone) {
        return;
    }
    // The ‘use’ element references another element, a copy of which is rendered in place of the ‘use’ in the document.
    // Each node in the shadow tree is an instance of a corresponding node from the referenced document subtree.
    // FIXME: If the referenced element is in an external file, then all URL references in attributes and style
    //        properties must be made absolute as described in Generating the absolute URL, before copying the value
    //        to the element instances. The shadow tree itself uses the same document base URL as the document that
    //        includes it.
    with_rooted_nodes(main_thread, |main_thread, list| {
        let instance_root = clone_as_element_instance(main_thread, use_element, to_clone, None, list);
        use_state(use_element)
            .corresponding_element_of_instance_root
            .set(Some(to_clone.pointer()));
        override_size_of_instance_root(main_thread, use_element, instance_root, Dimension::Width);
        override_size_of_instance_root(main_thread, use_element, instance_root, Dimension::Height);
        let validity = pre_insert(main_thread, instance_root, shadow_root, None, &[instance_root]);
        assert!(
            validity == PreInsertValidity::Valid,
            "a shadow root takes an element instance"
        );
    });
}

// https://svgwg.org/svg2-draft/struct.html#UseLayout
fn override_size_of_instance_root(
    main_thread: &mut MayRunScript<'_>,
    use_element: NodeRef,
    instance_root: NodeRef,
    dimension: Dimension,
) {
    let class = instance_root.class_id();
    if !class.is_a(NodeClassId::SVGSVGElement) && !class.is_a(NodeClassId::SVGSymbolElement) {
        return;
    }
    let name = dimension.attribute_name();

    // The width and height properties on the ‘use’ element override the values for the corresponding
    // properties on a referenced ‘svg’ or ‘symbol’ element when determining the used value for that property
    // on the instance root element. However, if the computed value for the property on the ‘use’ element is
    // auto, then the property is computed as normal for the element instance.
    // NB: The override follows the use element's attribute as it changes, and without one, the instance root takes
    //     the value of its corresponding element again.
    // NB: An attribute that isn't a valid value of the property leaves the property auto, as the keyword itself does.
    let element = as_element(main_thread, use_element);
    if let Some(value) = attribute(element, name.raw()) {
        let parsed_value = parse_attribute_as_css_value(
            in_quirks_mode(element),
            true,
            dimension.property(),
            &code_units(value.units()),
        );
        if parsed_value.is_some_and(
            |parsed_value| !matches!(&*parsed_value, StyleValueData::Keyword { keyword } if *keyword == keyword::AUTO),
        ) {
            let value = value.to_utf16_string();
            set_an_attribute_value(main_thread, instance_root, name, value, None, None);
            return;
        }
    }
    let corresponding_value = corresponding_element_of_instance_root(use_element).and_then(|corresponding_element| {
        attribute(as_element(main_thread, corresponding_element), name.raw()).map(|value| value.to_utf16_string())
    });
    match corresponding_value {
        Some(value) => set_an_attribute_value(main_thread, instance_root, name, value, None, None),
        None => {
            remove_an_attribute_by_name(main_thread, instance_root, name);
        }
    }
}

fn is_allowed_in_use_element_shadow_tree(node: NodeRef) -> bool {
    if !node.is_element() {
        return true;
    }

    // AD-HOC: The spec lets a use element copy any element. Content that is not SVG can run script when it enters the
    //         shadow tree, so it is left out, along with the foreignObject elements that hold it.
    let class = node.class_id();
    class.is_a(NodeClassId::SVGElement) && !class.is_a(NodeClassId::SVGForeignObjectElement)
}

// https://svgwg.org/svg2-draft/struct.html#TermCorrespondingElement
fn clone_as_element_instance(
    main_thread: &mut MayRunScript<'_>,
    use_element: NodeRef,
    original: NodeRef,
    parent: Option<NodeRef>,
    list: &mut RootedNodes<'_>,
) -> NodeRef {
    let mut exception = HookException::None;
    let mut cloning = Cloning::new(&mut exception, use_element.document());
    let Ok(instance) = clone_a_node(main_thread, &mut cloning, original, false, parent, false, list) else {
        unreachable!("cloning an SVG element or a non-element node into an SVG element instance does not throw");
    };
    if parent.is_none() {
        list.push(instance);
    }
    if original.class_id().is_a(NodeClassId::SVGElement) {
        note_element_instance(main_thread, instance, original);
    }

    let mut child = original.first_child();
    while let Some(current) = child {
        if is_allowed_in_use_element_shadow_tree(current) {
            clone_as_element_instance(main_thread, use_element, current, Some(instance), list);
        }
        child = current.next_sibling();
    }
    instance
}

fn is_valid_reference_element(
    main_thread: &mut MainThread<'_>,
    use_element: NodeRef,
    reference_element: NodeRef,
) -> bool {
    // If the referenced element that results from resolving the URL is not an SVG element, then the reference is
    // invalid and the ‘use’ element is in error.
    // AD-HOC: So is a reference to a foreignObject element, whose content is not copied.
    if !is_allowed_in_use_element_shadow_tree(reference_element) {
        return false;
    }

    // https://svgwg.org/svg2-draft/struct.html#UseShadowTree
    // When a ‘use’ references another element which is another ‘use’ or whose content contains a ‘use’ element, then
    // the shadow DOM cloning approach described above is recursive. However, a set of references that directly or
    // indirectly reference a element to create a circular dependency is an invalid circular reference. The ‘use’
    // element or element instance whose shadow tree would create the circular reference is in error and must not be
    // rendered by the user agent.
    // AD-HOC: So is one whose shadow tree would have too many instances of other ‘use’ elements in it. References that
    //         each lead to several others make their number grow exponentially.
    !would_create_circular_reference_or_too_many_instances(main_thread, use_element, reference_element)
}

/// How many instances of other use elements the shadow tree of a use element can have in it, nested ones included.
const MAXIMUM_NESTED_INSTANCES: usize = 10_000;

fn would_create_circular_reference_or_too_many_instances(
    main_thread: &mut MainThread<'_>,
    use_element: NodeRef,
    target: NodeRef,
) -> bool {
    let mut visited = HashSet::new();
    let mut shadow_root = Some(use_element.root()).filter(|root| root.is_shadow_root());
    while let Some(root) = shadow_root
        && let Some(host) = root.host()
    {
        if is_use_element(host)
            && instance_root(host).is_some()
            && let Some(source) = corresponding_element_of_instance_root(host)
        {
            visited.insert(source.pointer());
        }
        shadow_root = Some(host.root()).filter(|root| root.is_shadow_root());
    }
    let mut remaining_instances = MAXIMUM_NESTED_INSTANCES;
    would_create_circular_reference_or_too_many_instances_from(
        main_thread,
        target,
        &mut visited,
        &mut remaining_instances,
    )
}

fn would_create_circular_reference_or_too_many_instances_from(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    visited: &mut HashSet<NodePointer>,
    remaining_instances: &mut usize,
) -> bool {
    if !visited.insert(target.pointer()) {
        return true;
    }
    let found = target
        .inclusive_descendants()
        .filter(|node| is_use_element(*node))
        .any(|nested| {
            if *remaining_instances == 0 {
                return true;
            }
            *remaining_instances -= 1;
            referenced_element_after_insertion(main_thread, nested).is_some_and(|referenced| {
                would_create_circular_reference_or_too_many_instances_from(
                    main_thread,
                    referenced,
                    visited,
                    remaining_instances,
                )
            })
        });
    visited.remove(&target.pointer());
    found
}

/// Runs the steps of `use_element` for its preparation for its style computation, which clone its shadow tree anew
/// where it waits for that.
pub(crate) fn prepare_for_style_computation(main_thread: &mut MayRunScript<'_>, use_element: NodeRef) {
    if use_state(use_element).reclone_pending.get() {
        let to_clone = referenced_element(use_element);
        clone_element_tree_as_our_shadow_tree(main_thread, use_element, to_clone);
    }
}

/// Runs the steps of the use elements of `document`, which has become interactive.
pub(crate) fn document_became_interactive(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    fn collect_nested(use_element: NodeRef, list: &mut RootedNodes<'_>) {
        let Some(shadow_root) = use_element.shadow_root() else {
            return;
        };
        for nested in shadow_root.descendants().filter(|node| is_use_element(*node)) {
            list.push(nested);
            collect_nested(nested, list);
        }
    }

    with_rooted_nodes(main_thread, |main_thread, list| {
        // NB: The use elements in the shadow trees of use elements are not registered, so they are found through those.
        for_each_registered_use_element(main_thread, document, |_, use_element| {
            list.push(use_element);
            collect_nested(use_element, list);
        });
        for index in 0..list.len() {
            let use_element = list.get(index);
            let state = use_state(use_element);
            // NB: The href processing path already populated the shadow tree for resolved references, unless the
            //     referenced subtree changed while the document was still being parsed.
            if instance_root(use_element).is_some() && !state.needs_parsing_complete_reclone.get() {
                continue;
            }
            state.needs_parsing_complete_reclone.set(false);
            let to_clone = referenced_element(use_element);
            clone_element_tree_as_our_shadow_tree(main_thread, use_element, to_clone);
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ElementInstancesToInvalidate {
    All,
    InDocument,
}

fn invalidate_element_instances(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    which: ElementInstancesToInvalidate,
) {
    let Some(element_instances) = element_instances(element) else {
        return;
    };
    with_rooted_nodes(main_thread, |main_thread, list| {
        for instance in element_instances.instances.borrow().values().filter_map(WeakNode::get) {
            if which == ElementInstancesToInvalidate::All
                || NodeRef::from(instance.read(main_thread).shadow_including_root()).is_document()
            {
                list.push(instance);
            }
        }
        for index in 0..list.len() {
            let instance = list.get(index);
            element_instances.instances.borrow_mut().remove(&instance.pointer());
            if is_use_element(instance) {
                use_state(instance).corresponding_element.set(None);
            }
            let root = instance.root();
            if is_use_element_shadow_root(root) {
                let use_element = root.host().expect("a shadow root has a host");
                if instance_root(use_element) == Some(instance) {
                    use_state(use_element).corresponding_element_of_instance_root.set(None);
                }
                element_instance_changed(main_thread, use_element);
            }
        }
    });
}

fn update_use_elements_that_reference(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if !element.is_connected()
        || element.element_core().and_then(|core| core.id()).is_none()
        || is_use_element(element)
        || is_use_element_shadow_root(element.root())
    {
        return;
    }

    let root = element.root();
    let is_loading = element.document_core().readiness() == DocumentReadyState::Loading;
    for_each_registered_use_element(main_thread, element, |main_thread, use_element| {
        if use_element.root() != root {
            return;
        }
        if is_loading {
            svg_element_changed_before_parsing_complete(use_element, element);
        } else {
            referenced_svg_element_changed(main_thread, use_element, element);
        }
    });
}

fn remove_from_use_elements_that_reference(tree: &mut TreeChange<'_, '_>, element: NodeRef, old_root: NodeRef) {
    if is_use_element(element) || element.element_core().and_then(|core| core.id()).is_none() {
        return;
    }

    for_each_registered_use_element(tree, element, |tree, use_element| {
        if use_element.root() == old_root {
            svg_element_removed(tree, use_element, element);
        }
    });
}

/// Has the element instances of `element`, an SVG element that changed, and the use elements that reference it, follow
/// the change.
pub(crate) fn svg_element_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    invalidate_element_instances(main_thread, element, ElementInstancesToInvalidate::All);
    update_use_elements_that_reference(main_thread, element);
}

/// Has the use elements that reference `element`, an SVG element that was inserted, follow the insertion.
pub(super) fn svg_element_inserted(main_thread: &mut MainThread<'_>, element: NodeRef) {
    update_use_elements_that_reference(main_thread, element);
}

/// Runs the removing steps of `element`, an SVG element that was removed from the tree whose root is `old_root`, for
/// the markers or the shape it names, its element instances and the use elements that reference it. Answers whether the
/// element was referenceable, rather than in or under the shadow tree of a use element.
pub(super) fn svg_element_removed_from_tree(
    tree: &mut TreeChange<'_, '_>,
    element: NodeRef,
    old_root: NodeRef,
) -> bool {
    set_referenced_resource_ids(tree, element, ReferencingStyle::Element, ResourceIds::default());
    set_referenced_resource_ids(tree, element, ReferencingStyle::Href, ResourceIds::default());

    let root = element.root();
    // NB: The entry of any other element instance that leaves its shadow tree does nothing until a prune drops it.
    if is_use_element(element)
        && let Some(corresponding_element) = corresponding_element(element)
        && !is_use_element_shadow_root(root)
    {
        if let Some(element_instances) = element_instances(corresponding_element) {
            element_instances.instances.borrow_mut().remove(&element.pointer());
        }
        use_state(element).corresponding_element.set(None);
    }

    // NB: If this element is in a shadow root hosted by a use element, it already represents a clone and is not itself
    //     referenced.
    // NB: We check both old_root (for when the element is removed from the shadow tree directly)
    //     and root (for when the use element host is removed from the document).
    if is_use_element_shadow_root(old_root) || is_use_element_shadow_root(root) {
        return false;
    }

    if !root.is_shadow_root() {
        remove_from_use_elements_that_reference(tree, element, old_root);
    }
    invalidate_element_instances(tree, element, ElementInstancesToInvalidate::InDocument);
    true
}
