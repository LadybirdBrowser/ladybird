/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The view transition tree of a document: the elements that stand for the view transition pseudo-elements of its
//! document element while its active view transition shows them.
//! https://drafts.csswg.org/css-view-transitions-1/#view-transition-pseudo-elements
//!
//! The elements hang below a closed shadow root that is user agent internal and whose host is the document element, but
//! which is not the shadow root of the document element. Nothing that reaches a shadow tree through its host reaches
//! this one, and script reaches none of its nodes. The style engine styles each element from the rules of the host for
//! the pseudo-element the element stands for. Each element keeps that pseudo-element, with its view transition name and
//! its originating element, after it has left the tree.

use core::cell::{Cell, OnceCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use hashbrown::HashMap;
use libgc_api::Trace;

use super::bindings::OnMainThread;
use super::cssom_view::document_element;
use super::element_core::ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER;
use super::element_factory::{CreatedElementName, create_html_element};
use super::hooks::{self, ShadowHostPseudoElement};
use super::links::change_associated_animation_count;
use super::node::NodeCell;
use super::node_core::NodeMember;
use super::node_ref::{NodeRef, RawNullableNodeRef};
use super::pre_insert::{PreInsertValidity, pre_insert};
use super::rare_extras::{ensure_rare_extras, rare_extras};
use super::remove::remove_all_children;
use crate::animations::animation::AnimationHandle;
use crate::animations::timeline::TimelineKind;
use crate::animations::timeline_host::document_animations;
use crate::animations::timing::AnimationPlayState;
use crate::css::style::{arrival_walk, departure_walk};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A view transition pseudo-element.
/// https://drafts.csswg.org/css-view-transitions-1/#view-transition-pseudo-elements
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewTransitionPseudoElement {
    ViewTransition,
    Group,
    ImagePair,
    Old,
    New,
}

impl ViewTransitionPseudoElement {
    fn shadow_host_pseudo_element(self) -> ShadowHostPseudoElement {
        match self {
            Self::ViewTransition => ShadowHostPseudoElement::ViewTransition,
            Self::Group => ShadowHostPseudoElement::ViewTransitionGroup,
            Self::ImagePair => ShadowHostPseudoElement::ViewTransitionImagePair,
            Self::Old => ShadowHostPseudoElement::ViewTransitionOld,
            Self::New => ShadowHostPseudoElement::ViewTransitionNew,
        }
    }

    /// The name of the pseudo-element, without its argument.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::ViewTransition => "view-transition",
            Self::Group => "view-transition-group",
            Self::ImagePair => "view-transition-image-pair",
            Self::Old => "view-transition-old",
            Self::New => "view-transition-new",
        }
    }
}

/// What a document keeps of its view transition tree, or what an element of such a tree keeps of the pseudo-element it
/// stands for.
struct ViewTransitionExtras {
    /// The root of the view transition tree of a document, while it has one.
    tree_root: NodeMember,
    /// The element whose pseudo-element an element of a view transition tree stands for.
    originating_element: NodeMember,
    pseudo_element: Option<ViewTransitionPseudoElement>,
    /// The view transition name of the named view transition pseudo-element an element stands for.
    name: Option<Utf16FlyString>,
    /// The natural width and height in CSS pixels of the replaced content of a ::view-transition-old() or a
    /// ::view-transition-new(), which is that of its captured image, once it has one.
    natural_size: Cell<Option<(f64, f64)>>,
}

/// The field of the rarer extras of a document or an element that holds its ViewTransitionExtras.
#[derive(Default)]
pub(crate) struct ViewTransitionField(OnceCell<Box<ViewTransitionExtras>>);

// SAFETY: Visits the nodes in place, in memory that the node owns, which only the algorithms here write while it lives,
//         never a finalizer or sweep callback.
unsafe impl Trace for ViewTransitionField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(extras) = self.0.get() else {
            return;
        };
        // SAFETY: See above.
        unsafe {
            visitor.visit_owned_slots(&extras.tree_root);
            visitor.visit_owned_slots(&extras.originating_element);
        }
    }
}

fn view_transition_extras<'a>(node: NodeRef) -> Option<&'a ViewTransitionExtras> {
    rare_extras(node)?
        .rarer()?
        .view_transition
        .0
        .get()
        .map(|extras| &**extras)
}

/// The root of the view transition tree of `document`, if it has one.
#[must_use]
pub(crate) fn view_transition_tree_root(document: NodeRef) -> Option<NodeRef> {
    // SAFETY: The document traces the root.
    view_transition_extras(document).and_then(|extras| unsafe { NodeRef::from_member(&extras.tree_root) })
}

/// The pseudo-element `element` stands for in a view transition tree, with its view transition name where it is a named
/// one, and its originating element, whether or not the element is still in the tree.
#[must_use]
pub(crate) fn view_transition_pseudo_element_of<'a>(
    element: NodeRef,
) -> Option<(ViewTransitionPseudoElement, Option<&'a Utf16FlyString>, NodeRef)> {
    let extras = view_transition_extras(element)?;
    let pseudo_element = extras.pseudo_element?;
    // SAFETY: The element traces its originating element.
    let originating_element = unsafe { NodeRef::from_member(&extras.originating_element) }?;
    Some((pseudo_element, extras.name.as_ref(), originating_element))
}

/// The view transition name of the named view transition pseudo-element `element` stands for.
#[must_use]
pub(crate) fn view_transition_name<'a>(element: NodeRef) -> Option<&'a Utf16FlyString> {
    view_transition_extras(element)?.name.as_ref()
}

/// What setup transition pseudo-elements appends below the ::view-transition for a captured element: its
/// ::view-transition-group(), which holds its ::view-transition-image-pair(), which holds its ::view-transition-old()
/// where it has an old image, and its ::view-transition-new() where it has a new element.
/// https://drafts.csswg.org/css-view-transitions-1/#setup-transition-pseudo-elements
pub struct ViewTransitionGroupEntry<'a> {
    pub name: &'a Utf16FlyString,
    /// The natural width and height in CSS pixels of the old image, where there is one.
    pub old_image_natural_size: Option<(f64, f64)>,
    pub has_new: bool,
}

/// Builds the view transition tree of `document`, which has none: the element standing for the ::view-transition of its
/// document element, with the elements standing for the pseudo-elements of `groups` below it, in order. A document
/// without a document element gets none.
pub fn set_up_view_transition_tree(
    cx: impl OnMainThread,
    document: &NodeCell,
    groups: &[ViewTransitionGroupEntry<'_>],
) {
    let (mut main_thread, document) = super::bindings::main_thread_and_node(cx, document);
    debug_assert!(view_transition_tree_root(document).is_none());
    let Some(host) = document_element(document) else {
        return;
    };
    let root = hooks::create_view_transition_tree_root(&mut main_thread, host);
    root.document_fragment_core()
        .expect("a shadow root is a DocumentFragment")
        .set_host(Some(host.pointer()));
    root.core().set_is_connected(host.is_connected());
    let extras = ensure_rare_extras(&mut main_thread, document)
        .ensure_rarer()
        .view_transition
        .0
        .get_or_init(|| {
            Box::new(ViewTransitionExtras {
                tree_root: NodeMember::null(),
                originating_element: NodeMember::null(),
                pseudo_element: None,
                name: None,
                natural_size: Cell::new(None),
            })
        });
    extras.tree_root.set(Some(root.pointer()));
    arrival_walk::record_view_transition_tree_connected(root);

    let mut append = |parent, pseudo_element, name, natural_size| {
        append_element(&mut main_thread, parent, host, pseudo_element, name, natural_size)
    };
    let view_transition = append(root, ViewTransitionPseudoElement::ViewTransition, None, None);
    for group_entry in groups {
        let name = Some(group_entry.name);
        let group = append(view_transition, ViewTransitionPseudoElement::Group, name, None);
        let image_pair = append(group, ViewTransitionPseudoElement::ImagePair, name, None);
        if let Some(natural_size) = group_entry.old_image_natural_size {
            append(image_pair, ViewTransitionPseudoElement::Old, name, Some(natural_size));
        }
        if group_entry.has_new {
            append(image_pair, ViewTransitionPseudoElement::New, name, None);
        }
    }
    // NB: The ::view-transition renders in the top layer, after its other elements.
    arrival_walk::record_top_layer_changed(document);
}

/// Appends a new element standing for `pseudo_element` of `originating_element`, with the view transition name `name`
/// and the natural size of the replaced content `natural_size`, to `parent`, and returns it.
fn append_element(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    originating_element: NodeRef,
    pseudo_element: ViewTransitionPseudoElement,
    name: Option<&Utf16FlyString>,
    natural_size: Option<(f64, f64)>,
) -> NodeRef {
    let element = create_html_element(main_thread, parent.document(), CreatedElementName::Div);
    let created = ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .view_transition
        .0
        .set(Box::new(ViewTransitionExtras {
            tree_root: NodeMember::null(),
            originating_element: NodeMember::new(originating_element.pointer()),
            pseudo_element: Some(pseudo_element),
            name: name.cloned(),
            natural_size: Cell::new(natural_size),
        }));
    debug_assert!(created.is_ok(), "a new element stands for no pseudo-element yet");
    if pseudo_element == ViewTransitionPseudoElement::ViewTransition {
        let core = element.element_core().expect("the element is an element");
        core.set_extra_flags(core.extra_flags() | ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER);
    }
    hooks::set_associated_shadow_host_pseudo_element(main_thread, element, pseudo_element.shadow_host_pseudo_element());
    let validity = pre_insert(main_thread, element, parent, None, &[element]);
    debug_assert!(validity == PreInsertValidity::Valid, "the tree takes the element");
    element
}

/// Removes the view transition tree of `document`, if it has one.
pub fn clear_view_transition_tree(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = super::bindings::main_thread_and_node(cx, document);
    let Some(root) = view_transition_tree_root(document) else {
        return;
    };
    remove_all_children(&mut main_thread, root, true);
    if let Some(host) = root.host() {
        arrival_walk::record_view_transition_tree_unlinking(host);
        let count = root.associated_animation_count_in_subtree().get();
        if count != 0 {
            change_associated_animation_count(host, -(count as i32));
        }
    }
    if root.is_connected() {
        departure_walk::record_view_transition_tree_disconnecting(&mut main_thread, root);
    }
    root.document_fragment_core()
        .expect("a shadow root is a DocumentFragment")
        .set_host(None);
    root.core().set_is_connected(false);
    view_transition_extras(document)
        .expect("a document with a view transition tree keeps it")
        .tree_root
        .set(None);
    arrival_walk::record_top_layer_changed(document);
}

/// The element of the view transition tree of `document` that stands for its ::view-transition, if it has one, which
/// renders in the top layer, after its other elements.
#[must_use]
pub(crate) fn view_transition_layer_element(document: NodeRef) -> Option<NodeRef> {
    view_transition_tree_root(document)?.first_child()
}

/// The natural width and height in CSS pixels of the replaced content of `element`, where it stands for a
/// ::view-transition-old() or a ::view-transition-new() that has a captured image.
#[must_use]
pub(crate) fn view_transition_image_natural_size(element: NodeRef) -> Option<(f64, f64)> {
    view_transition_extras(element)?.natural_size.get()
}

/// Sets the natural width and height in CSS pixels of the replaced content of the ::view-transition-new() of each view
/// transition name of `natural_sizes` in the view transition tree of `document`.
pub fn set_view_transition_new_natural_sizes(
    cx: impl OnMainThread,
    document: &NodeCell,
    natural_sizes: &[(Utf16FlyString, (f64, f64))],
) {
    let document = super::bindings::node(cx, document);
    let Some(view_transition) = view_transition_layer_element(document) else {
        return;
    };
    let natural_sizes: HashMap<usize, (f64, f64)> = natural_sizes
        .iter()
        .map(|(name, natural_size)| (name.raw_identity(), *natural_size))
        .collect();
    for group in core::iter::successors(view_transition.first_child(), |group| group.next_sibling()) {
        let Some(&natural_size) = view_transition_name(group).and_then(|name| natural_sizes.get(&name.raw_identity()))
        else {
            continue;
        };
        let images = core::iter::successors(group.first_child().and_then(|pair| pair.first_child()), |image| {
            image.next_sibling()
        });
        for image in images {
            let extras =
                view_transition_extras(image).expect("the element stands for a view transition pseudo-element");
            if extras.pseudo_element == Some(ViewTransitionPseudoElement::New)
                && extras.natural_size.replace(Some(natural_size)) != Some(natural_size)
            {
                arrival_walk::record_view_transition_image_natural_size_changed(image, natural_size);
            }
        }
    }
}

/// Whether an animation of an element of the view transition tree of `document` keeps the transition going: one whose
/// timeline is a document timeline associated with `document`, whose play state is paused or running, or of which
/// `document`'s pending animation event queue holds an event.
/// https://drafts.csswg.org/css-view-transitions-1/#handle-transition-frame
pub fn view_transition_tree_has_active_animations(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let document = super::bindings::node(cx, document);
    let Some(root) = view_transition_tree_root(document) else {
        return false;
    };
    let host_document = NonNull::from(document.cell()).cast::<c_void>();
    // SAFETY: The document is live, and nothing below reaches its animations again.
    let pending_events = &unsafe { document_animations(host_document) }.pending_events;
    let is_active = |animation: &AnimationHandle| {
        let record = animation.borrow();
        let is_of_a_document_timeline = record.timeline().is_some_and(|timeline| {
            timeline.document() == host_document && matches!(timeline.borrow().kind, TimelineKind::Document { .. })
        });
        is_of_a_document_timeline
            && (matches!(
                record.play_state(),
                AnimationPlayState::Paused | AnimationPlayState::Running
            ) || pending_events.has_events_of(animation))
    };
    let mut node = root.next_in_subtree(root);
    while let Some(element) = node {
        if element
            .element_animations()
            .is_some_and(|animations| animations.associated().iter().any(is_active))
        {
            return true;
        }
        node = element.next_in_subtree(root);
    }
    false
}

/// The element of the view transition tree of `originating_element` that stands for its view transition pseudo-element
/// of `kind`, a `CSS::PseudoElement`, with the view transition name whose raw identity is `name`, or null where the tree
/// has none, or where `originating_element` has no tree.
///
/// # Safety
///
/// The element must be live, `name` the raw identity of a live `AK::Utf16FlyString` or zero, and the call must be made
/// on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_view_transition_tree_element(
    originating_element: &NodeCell,
    kind: u8,
    name: usize,
) -> RawNullableNodeRef {
    // SAFETY: Guaranteed by the caller.
    let (_, originating_element) = unsafe { main_thread_and_node(originating_element) };
    let Some(pseudo_element) = view_transition_pseudo_element_of_kind(kind) else {
        return None.into();
    };
    view_transition_tree_element(originating_element, pseudo_element, name).into()
}

/// The element of the view transition tree of `originating_element` that stands for `pseudo_element` with the view
/// transition name whose raw identity is `name`.
fn view_transition_tree_element(
    originating_element: NodeRef,
    pseudo_element: ViewTransitionPseudoElement,
    name: usize,
) -> Option<NodeRef> {
    let root = view_transition_tree_root(originating_element.document())?;
    if root.host() != Some(originating_element) {
        return None;
    }
    let view_transition = root.first_child()?;
    if pseudo_element == ViewTransitionPseudoElement::ViewTransition {
        return Some(view_transition);
    }
    let group = core::iter::successors(view_transition.first_child(), |group| group.next_sibling())
        .find(|&group| view_transition_name(group).is_some_and(|group_name| group_name.raw_identity() == name))?;
    if pseudo_element == ViewTransitionPseudoElement::Group {
        return Some(group);
    }
    let image_pair = group.first_child()?;
    if pseudo_element == ViewTransitionPseudoElement::ImagePair {
        return Some(image_pair);
    }
    core::iter::successors(image_pair.first_child(), |image| image.next_sibling()).find(|&image| {
        view_transition_pseudo_element_of(image)
            .is_some_and(|(image_pseudo_element, _, _)| image_pseudo_element == pseudo_element)
    })
}

/// The element and the pseudo-element that script sees as the target of an animation effect that targets the host's
/// `DOM::Element` `element`: the originating element and the serialization of the view transition pseudo-element that
/// `element` stands for, where it is an element of a view transition tree, and none otherwise. It stands for it after
/// it has left the tree too.
pub fn view_transition_pseudo_element_target(
    cx: impl OnMainThread,
    element: NonNull<c_void>,
) -> Option<(NonNull<c_void>, ak::Utf16String)> {
    // SAFETY: The caller hands over a live element.
    let element = super::bindings::node(cx, unsafe { element.cast::<NodeCell>().as_ref() });
    let (pseudo_element, name, originating_element) = view_transition_pseudo_element_of(element)?;
    let mut serialization: Vec<u16> = "::"
        .encode_utf16()
        .chain(pseudo_element.name().encode_utf16())
        .collect();
    if let Some(name) = name {
        let name = crate::css::typed_om::serialize_an_identifier(&ak::Utf16String::from_utf16(&name.to_utf16()));
        serialization.push(u16::from(b'('));
        serialization.extend_from_slice(&name.to_utf16());
        serialization.push(u16::from(b')'));
    }
    Some((
        NonNull::from(originating_element.cell()).cast(),
        ak::Utf16String::from_utf16(&serialization),
    ))
}

/// The element of the view transition tree of the host's `DOM::Element` `originating_element` that stands for its
/// view transition pseudo-element `pseudo_element`, as a `<pseudo-element-selector>` that parsed as one names it, if
/// the tree has one.
pub fn view_transition_tree_element_for(
    cx: impl OnMainThread,
    originating_element: NonNull<c_void>,
    pseudo_element: &crate::animations::bindings_api::ParsedPseudoElement,
) -> Option<NonNull<c_void>> {
    // SAFETY: The caller hands over a live element.
    let originating_element = super::bindings::node(cx, unsafe { originating_element.cast::<NodeCell>().as_ref() });
    let name = pseudo_element.name_argument();
    let pseudo_element = view_transition_pseudo_element_of_kind(pseudo_element.kind())?;
    let name = name.map_or(0, |name| name.raw_identity());
    view_transition_tree_element(originating_element, pseudo_element, name)
        .map(|element| NonNull::from(element.cell()).cast())
}

/// The view transition pseudo-element whose `CSS::PseudoElement` is `kind`.
fn view_transition_pseudo_element_of_kind(kind: u8) -> Option<ViewTransitionPseudoElement> {
    use crate::css::selector::PseudoElementType;
    Some(match kind {
        kind if kind == PseudoElementType::ViewTransition as u8 => ViewTransitionPseudoElement::ViewTransition,
        kind if kind == PseudoElementType::ViewTransitionGroup as u8 => ViewTransitionPseudoElement::Group,
        kind if kind == PseudoElementType::ViewTransitionImagePair as u8 => ViewTransitionPseudoElement::ImagePair,
        kind if kind == PseudoElementType::ViewTransitionOld as u8 => ViewTransitionPseudoElement::Old,
        kind if kind == PseudoElementType::ViewTransitionNew as u8 => ViewTransitionPseudoElement::New,
        _ => return None,
    })
}

/// Has `visit` visit each element of the view transition tree of the document element `element`, in tree order.
pub(crate) fn for_each_view_transition_tree_element(element: NodeRef, mut visit: impl FnMut(NodeRef)) {
    let Some(root) = view_transition_tree_of(element) else {
        return;
    };
    let mut node = root.next_in_subtree(root);
    while let Some(current) = node {
        visit(current);
        node = current.next_in_subtree(root);
    }
}

/// The root of the view transition tree whose host is `element`, if it is a document element with one.
fn view_transition_tree_of(element: NodeRef) -> Option<NodeRef> {
    view_transition_tree_root(element.document()).filter(|root| root.host() == Some(element))
}

/// Hands `append` each element of `document` that has a box, in paint order: where painting first reaches one of its
/// boxes. Layout must be up to date. The element is only guaranteed to stay alive until `append` next calls into C++,
/// so it must root it before then.
/// https://drafts.csswg.org/css-view-transitions-1/#capture-old-state-algorithm
pub fn elements_in_paint_order(cx: impl OnMainThread, document: &NodeCell, mut append: impl FnMut(&NodeCell)) {
    use crate::painting::paint_read::{GeometryRead, PaintRow};
    let (mut main_thread, document) = super::bindings::main_thread_and_node(cx, document);
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    let read = host.begun_read_of_script_call(super::cssom_view::forced_read());
    crate::painting::paint_passes::prepare_paint_properties(&mut main_thread, host, read);
    let mut style_nodes = Vec::new();
    host.read_rows_from_viewport(read, |rows, viewport| {
        if !rows.paintable_row_is_populated(viewport) {
            return;
        }
        crate::painting::paint_order_plan::for_each_box_in_paint_order(rows, viewport, |slot| {
            if let Some(style_node) = rows
                .node(slot)
                .filter(|row| row.is_dom_backed())
                .and_then(PaintRow::style_node)
            {
                style_nodes.push(style_node);
            }
        });
    });
    // NB: An element with several boxes is reached at the first of them.
    let mut appended = crate::fast_hash::FastSet::default();
    for style_node in style_nodes {
        if !appended.insert(style_node) {
            continue;
        }
        if let Some(element) = crate::css::style::style_nodes::node_for_style_node(document, style_node.raw())
            .filter(|node| node.is_element())
        {
            append(element.cell());
        }
    }
}
