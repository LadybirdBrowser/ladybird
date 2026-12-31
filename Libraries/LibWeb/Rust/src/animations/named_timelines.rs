/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scroll progress timelines and view progress timelines that elements of a document declare by name with the
//! 'scroll-timeline' and 'view-timeline' properties, and the animations that look them up by name.
//! https://drafts.csswg.org/scroll-animations-1/#timeline-scoping

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;
use std::rc::Rc;

use super::animation::OwningElement;
use super::ffi::{SCROLLER_NEAREST, retained_view_inset};
use super::host_effects::AnimationRoots;
use super::timeline::{
    SCROLL_AXIS_BLOCK, ScrollTimelineSource, ScrollTimelineState, TimelineHandle, TimelineKind, ViewTimelineInset,
    ViewTimelineState,
};
use super::timeline_host::{create_timeline, document_animations, update_current_time_from_layout};
use crate::css::property_metadata::property_id;
use crate::css::retained_fly_string::RetainedUtf16FlyString;
use crate::css::style_compute::{TimelineScope, timeline_declarations, timeline_scope};
use crate::dom::cssom_view::document_element;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::slots::{assigned_node, assigned_node_count};
use crate::dom::tree_scoped_names::{is_tree_within, root_of_declaring_tree};
use crate::dom::tree_version::dom_tree_version;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

crate::stage::main_thread_ffi_entries!(without_host);

struct Declaration {
    name: RetainedUtf16FlyString,
    /// The root of the tree that the style sheet which declares the timeline is in.
    tree_root: NodeRef,
    is_view: bool,
    axis: u8,
    view_inset: ViewTimelineInset,
}

struct DeclaringElement {
    element: NodeRef,
    declarations: Vec<Declaration>,
    scopes_all_names: bool,
    scoped_names: Vec<RetainedUtf16FlyString>,
    /// The root of the tree that the style sheet which scopes the names is in.
    tree_root_of_scope: NodeRef,
}

/// A reference to a timeline by name from a style sheet.
/// https://drafts.csswg.org/css-shadow-1/#css-tree-scoped-reference
#[derive(Clone, Copy)]
struct TimelineReference {
    name: usize,
    /// The root of the tree that the style sheet is in.
    tree_root: NodeRef,
}

impl DeclaringElement {
    /// The timeline the element defines that `reference` matches, which is one of its name from the tree that the
    /// reference is in, or a tree around that.
    fn declaration_for(&self, reference: TimelineReference) -> Option<&Declaration> {
        // NB: Of the declarations that share a name, the last one is the one the element defines.
        self.declarations.iter().rev().find(|declaration| {
            declaration.name.raw() == reference.name && is_tree_within(reference.tree_root, declaration.tree_root)
        })
    }

    /// Whether the element defines a timeline by `name` from the tree whose root has the compressed address `tree_root`.
    fn declares_in_tree(&self, name: usize, tree_root: u32) -> bool {
        self.declarations.iter().any(|declaration| {
            declaration.name.raw() == name && declaration.tree_root.pointer().compressed() == tree_root
        })
    }

    fn declares(&self, reference: TimelineReference) -> bool {
        self.declaration_for(reference).is_some()
    }

    fn scopes_name(&self, name: usize) -> bool {
        self.scopes_all_names || self.scoped_names.iter().any(|scoped| scoped.raw() == name)
    }

    fn scopes(&self, reference: TimelineReference) -> bool {
        self.scopes_name(reference.name) && is_tree_within(reference.tree_root, self.tree_root_of_scope)
    }
}

/// What a document knows of the timelines its elements declare by name, which it keeps once an animation looked one up.
#[derive(Default)]
pub(crate) struct NamedTimelines {
    /// The elements that declare timelines or scope timeline names, in flat tree order.
    declaring_elements: Vec<DeclaringElement>,
    declaring_element_indices: HashMap<u32, usize>,
    collected_dom_tree_version: Option<u64>,
    collected_declarations_generation: Option<u64>,
    timelines: HashMap<(u32, usize, u32), (RetainedUtf16FlyString, TimelineHandle)>,
    /// The inactive timelines of names that elements scope with no timeline of that name among their descendants.
    inactive_timelines: HashMap<(u32, usize), (RetainedUtf16FlyString, TimelineHandle)>,
    tracked_animations_need_update: bool,
}

impl NamedTimelines {
    pub(crate) fn for_each_element(&self, mut visit: impl FnMut(NonNull<c_void>)) {
        for declaring_element in &self.declaring_elements {
            visit(NonNull::from(declaring_element.element.cell()).cast());
        }
    }

    fn declaring_element(&self, element: NodeRef) -> Option<&DeclaringElement> {
        let index = self.declaring_element_indices.get(&element.pointer().compressed())?;
        Some(&self.declaring_elements[*index])
    }

    /// Collects the declarations of the document again, when its tree or the timeline declarations of its elements have
    /// changed since they were last collected.
    fn refresh_declarations(&mut self, main_thread: &MainThread<'_>, document: NodeRef, declarations_generation: u64) {
        // NB: An element that comes to declare timelines changes its style, which moves the declarations generation. A
        //     change to the tree can only take declarations away, which matters where any were collected.
        let tree_version = dom_tree_version(document);
        let tree_changed = self.collected_dom_tree_version != Some(tree_version) && !self.declaring_elements.is_empty();
        if self.collected_declarations_generation == Some(declarations_generation) && !tree_changed {
            return;
        }
        self.collected_dom_tree_version = Some(tree_version);
        self.collected_declarations_generation = Some(declarations_generation);
        self.tracked_animations_need_update = true;
        self.declaring_elements.clear();
        self.declaring_element_indices.clear();

        // NB: The declarations are collected in flat tree order, which the lookup of the last defined timeline uses.
        for_each_flat_tree_inclusive_descendant(document, &mut |node| {
            let Some(style) = node
                .read(main_thread)
                .as_element()
                .and_then(|element| element.installed_style())
            else {
                return;
            };
            let values = style.computed_values().animation();
            if !crate::css::style_compute::declare_timelines(values) {
                return;
            }
            let mut declaring_element = DeclaringElement {
                element: node,
                declarations: Vec::new(),
                scopes_all_names: false,
                scoped_names: Vec::new(),
                tree_root_of_scope: root_of_declaring_tree(main_thread, None, node, property_id::TIMELINE_SCOPE),
            };
            let root_of = |property| root_of_declaring_tree(main_thread, None, node, property);
            let tree_root_of_scroll_timelines = root_of(property_id::SCROLL_TIMELINE_NAME);
            let tree_root_of_view_timelines = root_of(property_id::VIEW_TIMELINE_NAME);
            timeline_declarations(values, |declaration| {
                declaring_element.declarations.push(Declaration {
                    name: declaration.name.to_fly_string(),
                    tree_root: if declaration.is_view {
                        tree_root_of_view_timelines
                    } else {
                        tree_root_of_scroll_timelines
                    },
                    is_view: declaration.is_view,
                    axis: declaration.axis,
                    // SAFETY: The calculations of the inset are live style values the style holds.
                    view_inset: unsafe { retained_view_inset(&declaration.view_inset) },
                });
            });
            let scope = timeline_scope(values, |name| declaring_element.scoped_names.push(name.to_fly_string()));
            declaring_element.scopes_all_names = scope == TimelineScope::All;
            self.declaring_element_indices
                .insert(node.pointer().compressed(), self.declaring_elements.len());
            self.declaring_elements.push(declaring_element);
        });

        // NB: A timeline whose element no longer declares it is dropped. The animations that follow it look their
        //     timeline up again.
        let indices = &self.declaring_element_indices;
        let elements = &self.declaring_elements;
        self.timelines.retain(|&(element, name, tree_root), _| {
            indices
                .get(&element)
                .is_some_and(|&index| elements[index].declares_in_tree(name, tree_root))
        });
        self.inactive_timelines.retain(|&(element, name), _| {
            indices
                .get(&element)
                .is_some_and(|&index| elements[index].scopes_name(name))
        });
    }

    // https://drafts.csswg.org/scroll-animations-1/#target-timeline
    fn target_timeline_declaration(
        &self,
        owner: OwningElement,
        document: NodeRef,
        reference: TimelineReference,
    ) -> TargetTimeline {
        // Whether |descendant| is a flat tree descendant of |ancestor| that a timeline name it defines is in scope for:
        // no element between them limits the scope of |name| to its own descendants.
        // INTEROP: The spec looks at all flat tree descendants, but like other browsers, a timeline inside an element
        //          that scopes its name, including the element itself, is only found by lookups within that element.
        let is_in_scope_of = |descendant: NodeRef, ancestor: NodeRef| {
            let mut element = Some(descendant);
            while let Some(current) = element {
                if current == ancestor {
                    return current != descendant;
                }
                if self
                    .declaring_element(current)
                    .is_some_and(|declaring| declaring.scopes(reference))
                {
                    return false;
                }
                element = flat_tree_parent_element(current);
            }
            false
        };

        // SAFETY: The owner of an animation is a live element.
        let mut current = unsafe { NodeRef::from_cell_unchecked(owner.element.cast()) };
        let mut is_pseudo_element = owner.pseudo_element.is_some();
        // The target timeline for a given element element referencing a timeline name name is:
        loop {
            let declaring_element = (!is_pseudo_element).then(|| self.declaring_element(current)).flatten();

            // If element defines a timeline matching name,
            if declaring_element.is_some_and(|declaring| declaring.declares(reference)) {
                // That timeline.
                return TargetTimeline::DeclaredBy(current, reference);
            }

            // Otherwise, if name is scoped by element, or if element is the document element,
            let is_scoped_by_element = declaring_element.is_some_and(|declaring| declaring.scopes(reference));
            if is_scoped_by_element || (!is_pseudo_element && document_element(document) == Some(current)) {
                // The last defined timeline matching name among element's flat tree descendants in flat tree order, or,
                // if no such timeline exists, an inactive timeline.
                // INTEROP: Like other browsers, a name nothing scopes or defines leaves the animation without a
                //          timeline rather than with an inactive one.
                let declared_by = self
                    .declaring_elements
                    .iter()
                    .rev()
                    .find(|candidate| candidate.declares(reference) && is_in_scope_of(candidate.element, current));
                return match declared_by {
                    Some(candidate) => TargetTimeline::DeclaredBy(candidate.element, reference),
                    None if is_scoped_by_element => TargetTimeline::InactiveScopedBy(current),
                    None => TargetTimeline::None,
                };
            }

            // Otherwise, the target timeline for element's flat tree parent referencing name.
            let Some(parent) = (if is_pseudo_element {
                Some(current)
            } else {
                flat_tree_parent_element(current)
            }) else {
                return TargetTimeline::None;
            };
            current = parent;
            is_pseudo_element = false;
        }
    }
}

/// What the target timeline lookup found for a timeline name.
enum TargetTimeline {
    /// The timeline that the element declares.
    DeclaredBy(NodeRef, TimelineReference),
    /// An inactive timeline, as the element scopes the name with no timeline of that name among its descendants.
    InactiveScopedBy(NodeRef),
    None,
}

/// The inactive timeline for the timeline name `name` that `element` scopes with no timeline of that name among its
/// descendants. It keeps its identity while the element scopes the name.
fn inactive_timeline_for(
    state: &RefCell<NamedTimelines>,
    document: NonNull<c_void>,
    element: NodeRef,
    name: &RetainedUtf16FlyString,
) -> TimelineHandle {
    let key = (element.pointer().compressed(), name.raw());
    if let Some((_, timeline)) = state.borrow().inactive_timelines.get(&key) {
        return timeline.clone();
    }
    // NB: A scroll timeline without a source is inactive.
    let timeline = create_timeline(
        document,
        TimelineKind::Scroll(Box::new(ScrollTimelineState {
            source: ScrollTimelineSource::Element(None),
            axis: SCROLL_AXIS_BLOCK,
            last_max_scroll_offset: None,
            followed_scroller: None,
            view: None,
        })),
    );
    // INTEROP: Like other browsers, the timeline of such an animation is null to script until a timeline attaches.
    timeline.set_exposed_to_script(false);
    state
        .borrow_mut()
        .inactive_timelines
        .insert(key, (name.clone(), timeline.clone()));
    timeline
}

// https://drafts.csswg.org/css-scoping-1/#flat-tree
// NB: Visits |node| and its flat tree descendants in flat tree order: a shadow host's shadow tree takes the place of
//     its children, and a slot's assigned nodes take the place of its children when it has any.
fn for_each_flat_tree_inclusive_descendant(node: NodeRef, callback: &mut impl FnMut(NodeRef)) {
    callback(node);
    if let Some(shadow_root) = node.shadow_root() {
        for child in shadow_root.children() {
            for_each_flat_tree_inclusive_descendant(child, callback);
        }
        return;
    }
    if node.class_id().is_a(NodeClassId::HTMLSlotElement) && assigned_node_count(node) != 0 {
        for index in 0..assigned_node_count(node) {
            for_each_flat_tree_inclusive_descendant(assigned_node(node, index), callback);
        }
        return;
    }
    for child in node.children() {
        for_each_flat_tree_inclusive_descendant(child, callback);
    }
}

/// The timeline `element` defines that `reference` matches, which keeps its identity while its axis and inset change.
fn timeline_for(
    main_thread: &mut MayRunScript<'_>,
    state: &RefCell<NamedTimelines>,
    document: NonNull<c_void>,
    element: NodeRef,
    reference: TimelineReference,
    roots: AnimationRoots<'_>,
) -> TimelineHandle {
    let (key, existing, axis, is_view, view_inset, name) = {
        let state = state.borrow();
        let declaration = state
            .declaring_element(element)
            .and_then(|declaring| declaring.declaration_for(reference))
            .expect("the element declares the timeline");
        let key = (
            element.pointer().compressed(),
            reference.name,
            declaration.tree_root.pointer().compressed(),
        );
        let existing = state.timelines.get(&key).map(|(_, timeline)| timeline.clone());
        (
            key,
            existing,
            declaration.axis,
            declaration.is_view,
            declaration.view_inset.clone(),
            declaration.name.clone(),
        )
    };
    if let Some(timeline) = existing
        && timeline.borrow().scroll().is_some_and(|scroll| scroll.view.is_some()) == is_view
    {
        // An element may only define one timeline per name, which keeps its identity while its axis and inset change.
        if timeline.set_axis_and_inset(axis, is_view.then_some(view_inset)) {
            update_current_time_from_layout(main_thread, &timeline, false, roots);
        }
        return timeline;
    }
    let element_pointer = NonNull::from(element.cell()).cast();
    let (source, view) = match is_view {
        true => (
            ScrollTimelineSource::Anonymous {
                scroller: SCROLLER_NEAREST,
                target: element_pointer,
                pseudo_element: None,
            },
            Some(ViewTimelineState {
                inset: view_inset,
                last_metrics: None,
                subject_style_node: None,
            }),
        ),
        false => (ScrollTimelineSource::Element(Some(element_pointer)), None),
    };
    let timeline = create_timeline(
        document,
        TimelineKind::Scroll(Box::new(ScrollTimelineState {
            source,
            axis,
            last_max_scroll_offset: None,
            followed_scroller: None,
            view,
        })),
    );
    state.borrow_mut().timelines.insert(key, (name, timeline.clone()));
    timeline
}

/// What the document of `owner` knows of its named timelines, collected again as `declarations_generation` says, and
/// whether that collected them again. With `create`, the document starts to keep them.
fn refreshed_state(
    main_thread: &MainThread<'_>,
    document: NonNull<c_void>,
    declarations_generation: u64,
    create: bool,
) -> Option<Rc<RefCell<NamedTimelines>>> {
    // SAFETY: The document is live, and the borrow ends here.
    let animations = unsafe { document_animations(document) };
    let state = match create {
        true => animations.named_timelines.get_or_insert_with(Default::default).clone(),
        false => animations.named_timelines.clone()?,
    };
    // SAFETY: The document is a live node.
    let document_node = unsafe { NodeRef::from_cell_unchecked(document.cast()) };
    state
        .borrow_mut()
        .refresh_declarations(main_thread, document_node, declarations_generation);
    Some(state)
}

/// https://drafts.csswg.org/scroll-animations-1/#target-timeline
/// The target timeline of `owner` for the timeline name `name`, where the timeline declarations of its document are at
/// `declarations_generation`, updating a timeline whose axis or inset changed.
///
/// # Safety
/// Must be called on the main thread, with a live owner.
pub(crate) unsafe fn target_timeline(
    main_thread: &mut MayRunScript<'_>,
    owner: OwningElement,
    name: &RetainedUtf16FlyString,
    declarations_generation: u64,
    roots: AnimationRoots<'_>,
) -> Option<TimelineHandle> {
    if name.raw() == 0 {
        return None;
    }
    let document = super::ffi::element_node_document(owner.element);
    let state = refreshed_state(main_thread, document, declarations_generation, true)?;
    // SAFETY: The document is a live node.
    let document_node = unsafe { NodeRef::from_cell_unchecked(document.cast()) };
    // SAFETY: The owner of an animation is a live element.
    let owning_element = unsafe { NodeRef::from_cell_unchecked(owner.element.cast()) };
    let target_in_scope_of = |tree_root| {
        let reference = TimelineReference {
            name: name.raw(),
            tree_root,
        };
        state
            .borrow()
            .target_timeline_declaration(owner, document_node, reference)
    };
    // FIXME: The animation-timeline of a pseudo-element is also in the tree scope that it was declared in. Until then, one
    //        of a shadow host that names nothing in the tree of the host is in the tree that it hosts, as with
    //        :host::before.
    let target = if owner.pseudo_element.is_some() {
        match (target_in_scope_of(owning_element.root()), owning_element.shadow_root()) {
            (TargetTimeline::None, Some(shadow_root)) => target_in_scope_of(shadow_root),
            (target, _) => target,
        }
    } else {
        let property = property_id::ANIMATION_TIMELINE;
        target_in_scope_of(root_of_declaring_tree(main_thread, None, owning_element, property))
    };
    match target {
        TargetTimeline::DeclaredBy(element, reference) => {
            Some(timeline_for(main_thread, &state, document, element, reference, roots))
        }
        TargetTimeline::InactiveScopedBy(element) => Some(inactive_timeline_for(&state, document, element, name)),
        TargetTimeline::None => None,
    }
}

/// Whether the named timelines of `document`, collected again as `declarations_generation` says, changed since the
/// tracked animations last looked their timelines up.
///
/// # Safety
/// Must be called on the main thread, with a live document.
pub(crate) unsafe fn tracked_animations_need_update(document: NonNull<c_void>, declarations_generation: u64) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    refreshed_state(&main_thread, document, declarations_generation, false)
        .is_some_and(|state| core::mem::take(&mut state.borrow_mut().tracked_animations_need_update))
}
