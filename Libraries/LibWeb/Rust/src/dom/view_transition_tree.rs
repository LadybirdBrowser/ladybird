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

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use hashbrown::HashMap;
use libgc_api::Trace;
use libsnapshot_rust::SnapshotInParts;

use super::bindings::OnMainThread;
use super::cssom_view::{document_element, forced_read};
use super::document::request_rendering_update;
use super::element_core::ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER;
use super::element_factory::{CreatedElementName, create_html_element};
use super::entry_node::EntryNode;
use super::links::change_associated_animation_count;
use super::node::NodeCell;
use super::node_core::NodeMember;
use super::node_ref::NodeRef;
use super::pre_insert::{PreInsertValidity, pre_insert};
use super::pseudo_element::stand_for_pseudo_element;
use super::queries::containing_shadow_root;
use super::rare_extras::{ensure_rare_extras, rare_extras};
use super::remove::remove_all_children;
use super::shadow_root::create_detached_user_agent_shadow_root;
use crate::animations::animation::AnimationHandle;
use crate::animations::timeline::TimelineKind;
use crate::animations::timeline_host::document_animations;
use crate::animations::timing::AnimationPlayState;
use crate::css::selector::{PseudoElementType, view_transition_type_state_name};
use crate::css::style::dom_inputs::{record_element_custom_states_changed, record_element_state_changed};
use crate::css::style::engine_calls::with_engine;
use crate::css::style::input_types::StateFact;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style::{arrival_walk, departure_walk};
use crate::painting::replaced_paint_facts::ImagePaintFacts;
pub use crate::painting::view_transition_image::{ViewTransitionCapture, ViewTransitionImage};
use crate::stage::MainThread;
use crate::stage::MayRunScript;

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
    fn kind(self) -> PseudoElementType {
        match self {
            Self::ViewTransition => PseudoElementType::ViewTransition,
            Self::Group => PseudoElementType::ViewTransitionGroup,
            Self::ImagePair => PseudoElementType::ViewTransitionImagePair,
            Self::Old => PseudoElementType::ViewTransitionOld,
            Self::New => PseudoElementType::ViewTransitionNew,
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
    /// The custom states of the document element of a document that stand for the active types of its active view
    /// transition, while it has one.
    active_type_states: RefCell<Option<Vec<Utf16FlyString>>>,
    /// The rendering suppression for view transitions of a document.
    rendering_is_suppressed: Cell<bool>,
    /// The element whose pseudo-element an element of a view transition tree stands for.
    originating_element: NodeMember,
    pseudo_element: Option<ViewTransitionPseudoElement>,
    /// The view transition name of the named view transition pseudo-element an element stands for.
    name: Option<Utf16FlyString>,
    /// The natural width and height in CSS pixels of the replaced content of a ::view-transition-old() or a
    /// ::view-transition-new(), which is that of its captured image, once it has one.
    natural_size: Cell<Option<(f64, f64)>>,
    /// The captured image, unless the element it was captured of drew nothing.
    image: RefCell<Option<ViewTransitionImage>>,
}

/// The field of the rarer extras of a document or an element that holds its ViewTransitionExtras.
#[derive(Default, SnapshotInParts)]
pub(crate) struct ViewTransitionField(#[snapshot(waits_for = "a view transition")] OnceCell<Box<ViewTransitionExtras>>);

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

/// Whether the computed value of the tree-scoped `property` of `element`, or of its `pseudo_element`, is associated with its document, as what a
/// style sheet of the document declares is, rather than with a shadow root.
/// https://drafts.csswg.org/css-shadow-1/#tree-scoped-name
pub(super) fn tree_scoped_value_is_of_the_document(
    _: &MainThread<'_>,
    element: NodeRef,
    pseudo_element: Option<u8>,
    property: u16,
) -> bool {
    // OPTIMIZATION: Only the style sheets of shadow trees that an element is in, hosts, or is slotted into declare
    //               something else for it, or for an ancestor that it inherits from.
    if containing_shadow_root(element).is_none()
        && std::iter::successors(Some(element), |ancestor| ancestor.parent())
            .all(|ancestor| ancestor.shadow_root().is_none() && ancestor.assigned_slot().is_none())
    {
        return true;
    }
    // FIXME: Ask for the scope of the declaration that wins for the pseudo-element.
    if pseudo_element.is_some() {
        return false;
    }
    let (Some(host), Some(node)) = (element.document_core().style_engine_host(), element.style_node_id()) else {
        return false;
    };
    let read = host.begun_read_of_script_call(forced_read());
    with_engine(read, host, |engine| {
        engine.winning_declaration_is_document_scoped(node, property)
    })
}

fn ensure_document_view_transition_extras<'a>(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> &'a ViewTransitionExtras {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .view_transition
        .0
        .get_or_init(|| {
            Box::new(ViewTransitionExtras {
                tree_root: NodeMember::null(),
                active_type_states: RefCell::new(None),
                rendering_is_suppressed: Cell::new(false),
                originating_element: NodeMember::null(),
                pseudo_element: None,
                name: None,
                natural_size: Cell::new(None),
                image: RefCell::new(None),
            })
        })
}

/// Tells the document the active types of its active view transition, or that it has none, and publishes both to the
/// style engine.
/// https://drafts.csswg.org/css-view-transitions-2/#viewtransition-active-types
pub fn set_active_view_transition_types(
    cx: impl OnMainThread,
    document: &NodeCell,
    active_types: Option<&[Utf16FlyString]>,
) {
    let (mut main_thread, document) = super::bindings::main_thread_and_node(cx, document);
    let states = active_types.map(|types| {
        types
            .iter()
            .map(Utf16FlyString::to_utf16)
            .filter(|name| is_valid_view_transition_type(name))
            .map(|name| Utf16FlyString::from_utf16(&view_transition_type_state_name(&name)))
            .collect::<Vec<_>>()
    });
    let extras = ensure_document_view_transition_extras(&mut main_thread, document);
    if *extras.active_type_states.borrow() == states {
        return;
    }
    let is_active = states.is_some();
    let was_active = extras.active_type_states.replace(states).is_some();
    let Some(document_element) = document_element(document) else {
        return;
    };
    if was_active != is_active {
        record_element_state_changed(document_element, StateFact::ActiveViewTransition, is_active);
    }
    record_element_custom_states_changed(&mut main_thread, document_element);
}

// https://drafts.csswg.org/css-view-transitions-2/#typedef-view-transition-type
// any <custom-ident> other than none, and not starting with the string "-ua-"
fn is_valid_view_transition_type(name: &[u16]) -> bool {
    let is = |name: &[u16], expected: &str| {
        name.len() == expected.len()
            && name
                .iter()
                .zip(expected.bytes())
                .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
    };
    !name.is_empty() && !is(name, "none") && !name.get(..4).is_some_and(|start| is(start, "-ua-"))
}

/// Calls `callback` with the custom states of `element` that stand for the active types of the active view transition of
/// its document, or with none where the element is not the document element or there is no active view transition.
pub(crate) fn with_active_view_transition_type_states<R>(
    element: NodeRef,
    callback: impl FnOnce(Option<&[Utf16FlyString]>) -> R,
) -> R {
    // NB: Few documents have view transitions, so this comes before the search for the document element.
    match view_transition_extras(element.document()) {
        Some(extras) if document_element(element.document()) == Some(element) => {
            callback(extras.active_type_states.borrow().as_deref())
        }
        _ => callback(None),
    }
}

/// Whether `element` is the document element of a document with an active view transition.
/// https://drafts.csswg.org/css-view-transitions-2/#the-active-view-transition-pseudo
pub(crate) fn has_active_view_transition(element: NodeRef) -> bool {
    with_active_view_transition_type_states(element, |states| states.is_some())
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
    pub old_image: Option<ViewTransitionImage>,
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
    let (mut main_thread, document) = super::bindings::may_run_script_and_node(cx, document);
    flush_deferred_style_change_event(&mut main_thread, document);
    debug_assert!(view_transition_tree_root(document).is_none());
    let Some(host) = document_element(document) else {
        return;
    };
    let root = create_detached_user_agent_shadow_root(&mut main_thread, host);
    root.document_fragment_core()
        .expect("a shadow root is a DocumentFragment")
        .set_host(Some(host.pointer()));
    root.core().set_is_connected(host.is_connected());
    let extras = ensure_document_view_transition_extras(&mut main_thread, document);
    extras.tree_root.set(Some(root.pointer()));
    arrival_walk::record_view_transition_tree_connected(root);

    let mut append = |parent, pseudo_element, name, natural_size, image| {
        append_element(
            &mut main_thread,
            parent,
            host,
            pseudo_element,
            name,
            natural_size,
            image,
        )
    };
    let view_transition = append(root, ViewTransitionPseudoElement::ViewTransition, None, None, None);
    for group_entry in groups {
        let name = Some(group_entry.name);
        let group = append(view_transition, ViewTransitionPseudoElement::Group, name, None, None);
        let image_pair = append(group, ViewTransitionPseudoElement::ImagePair, name, None, None);
        if let Some(natural_size) = group_entry.old_image_natural_size {
            append(
                image_pair,
                ViewTransitionPseudoElement::Old,
                name,
                Some(natural_size),
                group_entry.old_image.clone(),
            );
        }
        if group_entry.has_new {
            append(image_pair, ViewTransitionPseudoElement::New, name, None, None);
        }
    }
    // NB: The ::view-transition renders in the top layer, after its other elements.
    arrival_walk::record_top_layer_changed(document);
}

/// Appends a new element standing for `pseudo_element` of `originating_element`, with the view transition name `name`
/// and the natural size `natural_size` and the captured image `image` of its replaced content, to `parent`, and returns it.
fn append_element(
    main_thread: &mut MayRunScript<'_>,
    parent: NodeRef,
    originating_element: NodeRef,
    pseudo_element: ViewTransitionPseudoElement,
    name: Option<&Utf16FlyString>,
    natural_size: Option<(f64, f64)>,
    image: Option<ViewTransitionImage>,
) -> NodeRef {
    let element = create_html_element(main_thread, parent.document(), CreatedElementName::Div);
    let created = ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .view_transition
        .0
        .set(Box::new(ViewTransitionExtras {
            tree_root: NodeMember::null(),
            active_type_states: RefCell::new(None),
            rendering_is_suppressed: Cell::new(false),
            originating_element: NodeMember::new(originating_element.pointer()),
            pseudo_element: Some(pseudo_element),
            name: name.cloned(),
            natural_size: Cell::new(natural_size),
            image: RefCell::new(image),
        }));
    debug_assert!(created.is_ok(), "a new element stands for no pseudo-element yet");
    if pseudo_element == ViewTransitionPseudoElement::ViewTransition {
        let core = element.element_core().expect("the element is an element");
        core.set_extra_flags(core.extra_flags() | ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER);
    }
    stand_for_pseudo_element(main_thread, element, pseudo_element.kind());
    let validity = pre_insert(main_thread, element, parent, None, &[element]);
    debug_assert!(validity == PreInsertValidity::Valid, "the tree takes the element");
    element
}

/// Removes the view transition tree of `document`, if it has one.
pub fn clear_view_transition_tree(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = super::bindings::may_run_script_and_node(cx, document);
    flush_deferred_style_change_event(&mut main_thread, document);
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

/// Whether `element` stands for a ::view-transition-old() or a ::view-transition-new().
#[must_use]
pub(crate) fn shows_captured_image(element: NodeRef) -> bool {
    view_transition_extras(element).is_some_and(|extras| {
        matches!(
            extras.pseudo_element,
            Some(ViewTransitionPseudoElement::Old | ViewTransitionPseudoElement::New)
        )
    })
}

/// https://drafts.csswg.org/css-view-transitions-1/#document-rendering-suppression-for-view-transitions
pub fn set_rendering_suppression_for_view_transitions(cx: impl OnMainThread, document: &NodeCell, is_suppressed: bool) {
    let (mut main_thread, document) = super::bindings::main_thread_and_node(cx, document);
    let was_suppressed = ensure_document_view_transition_extras(&mut main_thread, document)
        .rendering_is_suppressed
        .replace(is_suppressed);
    if was_suppressed && !is_suppressed {
        request_rendering_update(document);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_rendering_is_suppressed_for_view_transitions(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    rendering_is_suppressed_for_view_transitions(document)
}

/// https://drafts.csswg.org/css-view-transitions-1/#document-rendering-suppression-for-view-transitions
#[must_use]
pub(crate) fn rendering_is_suppressed_for_view_transitions(document: NodeRef) -> bool {
    view_transition_extras(document).is_some_and(|extras| extras.rendering_is_suppressed.get())
}

/// The natural width and height in CSS pixels of the replaced content of `element`, where it stands for a
/// ::view-transition-old() or a ::view-transition-new() that has a captured image.
#[must_use]
pub(crate) fn view_transition_image_natural_size(element: NodeRef) -> Option<(f64, f64)> {
    view_transition_extras(element)?.natural_size.get()
}

/// What the box of `element` paints, where it stands for a ::view-transition-old() or a ::view-transition-new() that has
/// a captured image.
#[must_use]
pub(crate) fn view_transition_image_paint_facts(element: NodeRef) -> Option<ImagePaintFacts> {
    let extras = view_transition_extras(element)?;
    let natural_size = extras.natural_size.get()?;
    Some(extras.image.borrow().as_ref()?.paint_facts(natural_size))
}

/// The captured image of the new element of a view transition name.
pub struct ViewTransitionNewImage {
    pub name: Utf16FlyString,
    /// The natural width and height in CSS pixels.
    pub natural_size: (f64, f64),
    /// None for an element that draws nothing.
    pub image: Option<ViewTransitionImage>,
}

/// Sets the replaced content of the ::view-transition-new() of each view transition name of `new_images` in the view
/// transition tree of `document`.
pub fn set_view_transition_new_images(
    cx: impl OnMainThread,
    document: &NodeCell,
    new_images: Vec<ViewTransitionNewImage>,
) {
    let document = super::bindings::node(cx, document);
    let Some(view_transition) = view_transition_layer_element(document) else {
        return;
    };
    let mut new_images: HashMap<usize, ViewTransitionNewImage> = new_images
        .into_iter()
        .map(|new_image| (new_image.name.raw_identity(), new_image))
        .collect();
    for group in core::iter::successors(view_transition.first_child(), |group| group.next_sibling()) {
        let images = core::iter::successors(group.first_child().and_then(|pair| pair.first_child()), |image| {
            image.next_sibling()
        });
        for element in images {
            let extras =
                view_transition_extras(element).expect("the element stands for a view transition pseudo-element");
            if extras.pseudo_element != Some(ViewTransitionPseudoElement::New) {
                continue;
            }
            let Some(new_image) = extras
                .name
                .as_ref()
                .and_then(|name| new_images.remove(&name.raw_identity()))
            else {
                continue;
            };
            let natural_size = new_image.natural_size;
            if extras.natural_size.get() == Some(natural_size) && *extras.image.borrow() == new_image.image {
                continue;
            }
            extras.image.replace(new_image.image);
            if extras.natural_size.replace(Some(natural_size)) != Some(natural_size) {
                arrival_walk::record_view_transition_image_natural_size_changed(element, natural_size);
            }
            if let (Some(host), Some(style_node)) =
                (element.document_core().style_engine_host(), element.style_node_id())
            {
                let facts = view_transition_image_paint_facts(element).unwrap_or_default();
                crate::painting::paint_changes::set_element_image_paint_facts(host, style_node, facts);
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
/// of `kind`, a `CSS::PseudoElement`, with the view transition name `name`. None where the tree has none, or where
/// `originating_element` has no tree.
pub(crate) fn view_transition_tree_element_of_kind(
    originating_element: NodeRef,
    kind: u8,
    name: Option<&Utf16FlyString>,
) -> Option<NodeRef> {
    let pseudo_element = view_transition_pseudo_element_of_kind(kind)?;
    view_transition_tree_element(originating_element, pseudo_element, name)
}

/// The element of the view transition tree of `originating_element` that stands for `pseudo_element` with the view
/// transition name `name`.
fn view_transition_tree_element(
    originating_element: NodeRef,
    pseudo_element: ViewTransitionPseudoElement,
    name: Option<&Utf16FlyString>,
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
        .find(|&group| view_transition_name(group) == name)?;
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
    view_transition_tree_element(originating_element, pseudo_element, name)
        .map(|element| NonNull::from(element.cell()).cast())
}

/// The view transition pseudo-element whose `CSS::PseudoElement` is `kind`.
fn view_transition_pseudo_element_of_kind(kind: u8) -> Option<ViewTransitionPseudoElement> {
    [
        ViewTransitionPseudoElement::ViewTransition,
        ViewTransitionPseudoElement::Group,
        ViewTransitionPseudoElement::ImagePair,
        ViewTransitionPseudoElement::Old,
        ViewTransitionPseudoElement::New,
    ]
    .into_iter()
    .find(|pseudo_element| pseudo_element.kind() as u8 == kind)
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

/// Hands `append` each element of `document` and each ::before, ::after and ::backdrop, as its element and the
/// [`PseudoElementType`](crate::css::selector::PseudoElementType) of it, that has a box, in paint order: where painting first reaches one of its
/// boxes. Layout must be up to date. The element is only guaranteed to stay alive until `append` next calls into C++,
/// so it must root it before then.
/// https://drafts.csswg.org/css-view-transitions-1/#capture-old-state-algorithm
pub fn elements_in_paint_order(
    cx: impl OnMainThread,
    document: &NodeCell,
    mut append: impl FnMut(&NodeCell, Option<u8>),
) {
    use crate::layout::node_data::{GENERATED_FOR_AFTER, GENERATED_FOR_BACKDROP, GENERATED_FOR_BEFORE};
    use crate::painting::paint_read::{GeometryRead, PaintRow};
    let (mut main_thread, document) = super::bindings::main_thread_and_node(cx, document);
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    let read = host.begun_read_of_script_call(super::cssom_view::forced_read());
    crate::painting::paint_passes::prepare_paint_properties(&mut main_thread, host, read);
    let mut style_nodes = Vec::new();
    host.read_rows_from_viewport(read, |identities, rows, viewport| {
        if !rows.paintable_row_is_populated(viewport) {
            return;
        }
        crate::painting::paint_order_plan::for_each_box_in_paint_order(rows, viewport, |slot| {
            let Some(row) = rows.node(slot) else {
                return;
            };
            let Some(style_node) = identities.style_node(slot) else {
                return;
            };
            let generated_for = row.generated_for();
            if row.is_dom_backed() {
                style_nodes.push((style_node, None));
            } else if matches!(
                generated_for,
                GENERATED_FOR_BEFORE | GENERATED_FOR_AFTER | GENERATED_FOR_BACKDROP
            ) && identities.bound_pseudo_element_row(style_node, generated_for) == Some(slot)
            {
                style_nodes.push((style_node, Some(generated_for - 1)));
            }
        });
    });
    // NB: An element with several boxes is reached at the first of them.
    let mut appended = crate::fast_hash::FastSet::default();
    for (style_node, pseudo_element) in style_nodes {
        if !appended.insert((style_node, pseudo_element)) {
            continue;
        }
        if let Some(element) = crate::css::style::style_nodes::node_for_style_node(document, style_node.raw())
            .filter(|node| node.is_element())
        {
            append(element.cell(), pseudo_element);
        }
    }
}
