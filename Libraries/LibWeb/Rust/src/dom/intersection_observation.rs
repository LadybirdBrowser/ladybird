/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What IntersectionObserver reads from the boxes of its roots and its targets: the root intersection rectangle and the
//! geometry of each target, for the update intersection observations steps, and whether a compositor animation of a
//! transform may move a target of an observer.
//! https://w3c.github.io/IntersectionObserver/

use core::cell::RefCell;
use core::ptr::NonNull;

use crate::bindings_hooks::bindings_hooks;
use crate::css::css_pixels::{CssPixelFraction, CssPixelRect, CssPixels};
use crate::css::parser::value_parser::IntersectionObserverMargin;
use crate::dom::cssom_view::{forced_read, host_of, layout_node, principal_box};
use crate::dom::element::is_intersection_observation_target;
use crate::dom::element_core::ELEMENT_STYLE_IS_INTERSECTION_OBSERVER_ROOT;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::{self, IntersectionObservationFacts};
use crate::dom::node::NodeCell;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::tree::shadow_including_inclusive_descendants;
use crate::fast_hash::{FastMap, FastSet};
use crate::layout::is_in_skipped_contents;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::node_facts;
use crate::painting::client_rects;
use crate::painting::paint_read::{GeometryRead as _, PaintRead};
use crate::painting::style_queries;
use crate::painting::viewport_mapping::{
    LiveViewportMapping, ResolvedViewportMapping, resolved_viewport_mapping_sampled_at,
};
use crate::render_state::DocumentHost;
use crate::stage::{MainThread, OnMainThread};

/// What the geometry of an observer's root and targets is computed from.
#[derive(Clone, Copy)]
pub struct ObserverView<'a> {
    /// The Element or Document of [[root]], or none for an implicit root observer.
    pub root: Option<&'a NodeCell>,
    /// The document that the observer is registered with, or none if it is gone.
    pub document: Option<&'a NodeCell>,
    pub root_margin: [IntersectionObserverMargin; 4],
    pub scroll_margin: [IntersectionObserverMargin; 4],
    pub track_visibility: bool,
}

/// An observer as the computations below hold it.
#[derive(Clone, Copy)]
struct Observer {
    root: Option<NodeRef>,
    document: Option<NodeRef>,
    root_margin: [IntersectionObserverMargin; 4],
    scroll_margin: [IntersectionObserverMargin; 4],
    track_visibility: bool,
}

impl Observer {
    fn of(view: &ObserverView<'_>, main_thread: &MainThread<'_>) -> Self {
        let node = |cell: &NodeCell| NodeRef::from_cell(cell, main_thread);
        Self {
            root: view.root.map(node),
            document: view.document.map(node),
            root_margin: view.root_margin,
            scroll_margin: view.scroll_margin,
            track_visibility: view.track_visibility,
        }
    }
}

/// The facts C++ answers of a document, see [`hooks::intersection_observation_facts`], with the active document of the
/// local root of its navigable.
#[derive(Clone, Copy)]
struct DocumentFacts {
    document: NodeRef,
    observer_document: Option<NodeRef>,
    facts: IntersectionObservationFacts,
    local_root_document: Option<NodeRef>,
}

/// The facts of the documents that the observations of one update read, which C++ answers once per document.
#[derive(Default)]
pub struct ObservationFacts {
    entries: Vec<DocumentFacts>,
}

impl ObservationFacts {
    fn of(
        &mut self,
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        observer_document: Option<NodeRef>,
    ) -> DocumentFacts {
        if let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.document == document && entry.observer_document == observer_document)
        {
            return *entry;
        }
        let (facts, local_root_document) =
            hooks::intersection_observation_facts(main_thread, document, observer_document);
        let entry = DocumentFacts {
            document,
            observer_document,
            facts,
            local_root_document,
        };
        self.entries.push(entry);
        entry
    }

    /// Forgets the facts of every document but `document`, which the caller keeps alive, as the documents of the
    /// targets of an observer whose geometry was computed may be gone once script can run.
    pub fn forget_all_but(&mut self, cx: impl OnMainThread, document: &NodeCell) {
        let document = crate::dom::bindings::node(cx, document);
        self.entries
            .retain(|entry| entry.document == document && entry.observer_document == Some(document));
    }
}

/// The length a margin of [[rootMargin]] or [[scrollMargin]] gives against `reference`, as CSS::LengthPercentage::to_px()
/// resolves a pixel length or a percentage.
fn margin_to_px(margin: IntersectionObserverMargin, reference: CssPixels) -> CssPixels {
    if margin.is_percentage {
        return CssPixels::truncated_value_for(reference.to_double() * (margin.value * 0.01));
    }
    CssPixels::nearest_value_for(margin.value)
}

/// Inflates the clip rect of a scroll container by `scroll_margin`, an observer's [[scrollMargin]].
fn apply_observer_scroll_margin(
    scroll_margin: &[IntersectionObserverMargin; 4],
    clip_rect: CssPixelRect,
) -> CssPixelRect {
    clip_rect.inflated(
        margin_to_px(scroll_margin[0], clip_rect.height),
        margin_to_px(scroll_margin[1], clip_rect.width),
        margin_to_px(scroll_margin[2], clip_rect.height),
        margin_to_px(scroll_margin[3], clip_rect.width),
    )
}

/// The mapping of the viewport of the document that `facts` are of, with the compositor's animations sampled at
/// `visual_animation_sample_time_ns` where it is some.
fn viewport_mapping(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    facts: &IntersectionObservationFacts,
    visual_animation_sample_time_ns: Option<i64>,
) -> ResolvedViewportMapping {
    if !facts.is_rendered {
        return ResolvedViewportMapping::unmapped();
    }
    resolved_viewport_mapping_sampled_at(
        main_thread,
        host,
        host.begun_read_of_script_call(forced_read()),
        visual_animation_sample_time_ns,
        facts.device_pixels_per_css_pixel as f32,
    )
}

/// The row of the layout node of `node`: the viewport of a document, or the row an element is bound to.
fn layout_node_of(main_thread: &MainThread<'_>, host: &DocumentHost, node: NodeRef) -> Option<NodeSlotId> {
    if node.is_document() {
        return host.row_identities(forced_read()).bound_viewport_row();
    }
    layout_node(main_thread, host, node)
}

/// The bounding box of `element`, which reads layout as it is, with the compositor's animations sampled at
/// `visual_animation_sample_time_ns` where it is some.
fn bounding_client_rect(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    facts: &IntersectionObservationFacts,
    visual_animation_sample_time_ns: Option<i64>,
) -> CssPixelRect {
    // NB: The box of an element outside a navigable is read only where the compositor's animations are sampled.
    if visual_animation_sample_time_ns.is_none() && !facts.has_navigable {
        return CssPixelRect::default();
    }
    let Some(host) = host_of(main_thread, element) else {
        return CssPixelRect::default();
    };
    let viewport_mapping = viewport_mapping(main_thread, host, facts, visual_animation_sample_time_ns);
    let Some(slot) = layout_node(main_thread, host, element) else {
        return CssPixelRect::default();
    };
    host.read_rows(forced_read(), false, |rows| {
        client_rects::bounding_client_rect(rows, principal_box(rows, slot), &viewport_mapping.mapping())
    })
}

/// The active document of the local root of the navigable of `document`, or `document` where it has no navigable.
pub fn implicit_root_document(cx: impl OnMainThread, document: &NodeCell) -> NonNull<NodeCell> {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let (facts, local_root_document) = hooks::intersection_observation_facts(&mut main_thread, document, None);
    if !facts.has_navigable {
        return NonNull::from(document.cell());
    }
    NonNull::from(
        local_root_document
            .expect("the local root of a navigable has an active document")
            .cell(),
    )
}

// https://www.w3.org/TR/intersection-observer/#intersectionobserver-intersection-root
// None if the document of an implicit root observer is gone.
fn intersection_root_node(
    main_thread: &mut MainThread<'_>,
    facts: &mut ObservationFacts,
    observer: &Observer,
) -> Option<NodeRef> {
    if let Some(root) = observer.root {
        return Some(root);
    }

    // The implicit root is the top-level browsing context’s document node.
    // FIXME: Where another process hosts that document, the document rooting this process's part of the tree stands
    //        in, so intersections are not clipped by the viewports of the ancestors hosted there.
    // A document that has lost its navigable stands in for itself.
    let document = observer.document?;
    let document_facts = facts.of(main_thread, document, observer.document);
    if !document_facts.facts.has_navigable {
        return Some(document);
    }
    document_facts.local_root_document
}

// https://www.w3.org/TR/intersection-observer/#intersectionobserver-root-intersection-rectangle
// An element root's box is mapped with the compositor's animations sampled at the time, where one is given.
fn root_intersection_rectangle(
    main_thread: &mut MainThread<'_>,
    facts: &mut ObservationFacts,
    observer: &Observer,
    intersection_root: NodeRef,
    visual_animation_sample_time_ns: Option<i64>,
) -> Option<CssPixelRect> {
    let root_facts = facts
        .of(main_thread, intersection_root.document(), observer.document)
        .facts;

    // If the IntersectionObserver is an implicit root observer,
    //    it’s treated as if the root were the top-level browsing context’s document, according to the following rule for document.
    let mut rect;
    let mut intersection_root_is_scrollable = false;

    // If the intersection root is a document,
    //    it’s the size of the document's viewport (note that this processing step can only be reached if the document is fully active).
    if intersection_root.is_document() {
        // Since the spec says that this is only reach if the document is fully active, that means it must have a navigable.
        assert!(root_facts.has_navigable, "a fully active document has a navigable");

        // NOTE: This rect is in the same layout viewport coordinate space as
        //       Element::getBoundingClientRect().
        rect = CssPixelRect::new(
            CssPixels::from_raw(0),
            CssPixels::from_raw(0),
            CssPixels::from_raw(root_facts.viewport_width),
            CssPixels::from_raw(root_facts.viewport_height),
        );

        // A local root another process embeds is the top-level viewport only where its embedder shows it, and a
        // margin cannot bring back what it shows none of.
        if let Some(intersection) = root_facts.viewport_intersection() {
            if intersection.is_empty() {
                return None;
            }
            rect = intersection;
        }
        intersection_root_is_scrollable = true;
    } else {
        // FIXME: Otherwise, if the intersection root has a content clip,
        //          it’s the element’s content area.

        // Otherwise,
        //    it’s the result of getting the bounding box for the intersection root.
        rect = bounding_client_rect(
            main_thread,
            intersection_root,
            &root_facts,
            visual_animation_sample_time_ns,
        );
        if let Some(host) = host_of(main_thread, intersection_root)
            && let Some(slot) = layout_node(main_thread, host, intersection_root)
        {
            intersection_root_is_scrollable = host.read_rows(forced_read(), false, |rows| {
                rows.paintable_row_is_populated(slot) && style_queries::is_scroll_container(rows, slot)
            });
        }
    }

    // When calculating the root intersection rectangle for a same-origin-domain target, the rectangle is then
    // expanded according to the offsets in the IntersectionObserver’s [[rootMargin]] slot in a manner similar
    // to CSS’s margin property, with the four values indicating the amount the top, right, bottom, and left
    // edges, respectively, are offset by, with positive lengths indicating an outward offset. Percentages
    // are resolved relative to the width of the undilated rectangle.
    if root_facts.is_same_origin_with_observer_document {
        let undilated_width = rect.width;
        let mut top = margin_to_px(observer.root_margin[0], rect.height);
        let mut right = margin_to_px(observer.root_margin[1], undilated_width);
        let mut bottom = margin_to_px(observer.root_margin[2], rect.height);
        let mut left = margin_to_px(observer.root_margin[3], undilated_width);

        // https://w3c.github.io/IntersectionObserver/#scrollmargin
        // NOTE: scrollMargin affects the clipping of target by all scrollable ancestors up to and including the
        //       intersection root. Both the scrollMargin and the rootMargin are applied to a scrollable intersection
        //       root's rectangle.
        if intersection_root_is_scrollable {
            top += margin_to_px(observer.scroll_margin[0], undilated_width);
            right += margin_to_px(observer.scroll_margin[1], undilated_width);
            bottom += margin_to_px(observer.scroll_margin[2], undilated_width);
            left += margin_to_px(observer.scroll_margin[3], undilated_width);
        }

        rect.inflate(top, right, bottom, left);
    }

    Some(rect)
}

/// The geometry of a target, steps 2 to 10 of the update intersection observations steps.
#[derive(Clone, Copy, Debug, Default)]
pub struct TargetGeometry {
    pub target_rect: CssPixelRect,
    pub intersection_rect: CssPixelRect,
    pub intersection_ratio: f64,
    /// Whether the target's document has no paint state, which skips the target.
    pub skipped: bool,
    /// Whether steps 4 to 10 ran, which they do not when steps 2 and 3 skip to step 11.
    pub computed: bool,
    /// Whether what is left of the target after the clips of its ancestors intersects rootBounds.
    pub intersects: bool,
}

/// What the update intersection observations steps read of an observer's root, step 1, once for its targets.
pub struct ObserverGeometry {
    observer: Observer,
    root_document: NodeRef,
    root_bounds: CssPixelRect,
    root_layout_box: Option<NodeSlotId>,
    is_implicit_root: bool,
    root_is_element: bool,
    root_is_hidden: bool,
    visual_animation_sample_time_ns: i64,
}

impl ObserverGeometry {
    // https://www.w3.org/TR/intersection-observer/#run-the-update-intersection-observations-steps
    /// Step 1 for the observer, with every document mapped with the compositor's animations sampled at
    /// `visual_animation_sample_time_ns`. None if the observer has no intersection root, or the document of its
    /// intersection root has no paint state, which skips the observer.
    pub fn of(
        cx: impl OnMainThread,
        facts: &mut ObservationFacts,
        view: &ObserverView<'_>,
        visual_animation_sample_time_ns: i64,
    ) -> Option<Self> {
        let mut main_thread = crate::dom::bindings::main_thread(cx);
        let observer = Observer::of(view, &main_thread);
        let root_node = intersection_root_node(&mut main_thread, facts, &observer)?;
        // NB: The root and the targets may each be in another document than this one, and their boxes are reads of
        //     the render state of their own documents.
        let root_document = root_node.document();

        // 1. Let rootBounds be observer’s root intersection rectangle.
        if !facts
            .of(&mut main_thread, root_document, observer.document)
            .facts
            .has_paint_state
        {
            return None;
        }
        let maybe_root_bounds = root_intersection_rectangle(
            &mut main_thread,
            facts,
            &observer,
            root_node,
            Some(visual_animation_sample_time_ns),
        );

        // Pre-compute per-observer values to avoid repeated work in the per-target loop.
        // An inline element root has a committed box but no layout box. No containing block chain passes
        // through it, so it stops no walk.
        let root_layout_box = host_of(&main_thread, root_node).and_then(|host| {
            let slot = layout_node_of(&main_thread, host, root_node)?;
            host.read_rows(forced_read(), false, |rows| {
                (rows.paintable_row_is_populated(slot)
                    && node_facts::kind_is_box(rows.node_kind_if_live(slot).unwrap_or(NodeKind::Unset)))
                .then_some(slot)
            })
        });
        let is_implicit_root = observer.root.is_none();

        Some(Self {
            observer,
            root_document,
            root_bounds: maybe_root_bounds.unwrap_or_default(),
            root_layout_box,
            is_implicit_root,
            root_is_element: root_node.is_element(),
            // The top-level viewport shows none of an implicit root whose embedder shows none of it. A root that its
            // root margin collapses is not hidden, and still counts the targets edge-adjacent to it.
            root_is_hidden: is_implicit_root && maybe_root_bounds.is_none(),
            visual_animation_sample_time_ns,
        })
    }

    pub fn root_bounds(&self) -> CssPixelRect {
        self.root_bounds
    }

    /// Steps 2 to 10 for `target`.
    pub fn target_geometry(
        &self,
        cx: impl OnMainThread,
        facts: &mut ObservationFacts,
        target: &NodeCell,
    ) -> TargetGeometry {
        let (mut main_thread, target) = crate::dom::bindings::main_thread_and_node(cx, target);
        let mut geometry = TargetGeometry::default();
        let target_document = target.document();
        let target_facts = facts
            .of(&mut main_thread, target_document, self.observer.document)
            .facts;

        // 2. If the intersection root is not the implicit root, and target is not in the same document as the intersection root, skip to step 11.
        // 3. If the intersection root is an Element, and target is not a descendant of the intersection root in the containing block chain, skip to step 11.
        // NOTE: Check if target has a layout node is not in the spec but required to match other browsers.
        // AD-HOC: A target whose document was excluded from this rendering update has stale layout; treat it as
        //         not intersecting like other engines instead of reading its geometry.
        let target_host = host_of(&main_thread, target);
        let target_layout_node = if target_facts.layout_is_up_to_date {
            // https://drafts.csswg.org/css-contain-2/#skips-its-contents
            // From the perspective of an IntersectionObserver, elements in skipped contents are never intersecting the
            // intersection root.
            target_host.and_then(|host| {
                layout_node(&main_thread, host, target)
                    .filter(|&slot| !is_in_skipped_contents(host, host.begun_read_of_script_call(forced_read()), slot))
                    .map(|slot| (host, slot))
            })
        } else {
            None
        };
        let mut root_contains_target = !self.root_is_element;
        if self.root_is_element
            && let Some(root_layout_box) = self.root_layout_box
            && let Some((host, slot)) = target_layout_node
            && target_document == self.root_document
        {
            let identities = host.row_identities(forced_read());
            root_contains_target = host.read_rows(forced_read(), false, |rows| {
                let containing_block_of = |slot| {
                    rows.node_containing_block_if_live(slot)
                        .filter(|&containing_block| identities.row_facts(containing_block).is_some())
                };
                let mut containing_block = containing_block_of(slot);
                while let Some(block) = containing_block {
                    if block == root_layout_box {
                        return true;
                    }
                    containing_block = containing_block_of(block);
                }
                false
            });
        }
        let Some((host, slot)) = target_layout_node else {
            return geometry;
        };
        if self.root_is_hidden
            || (!self.is_implicit_root && target_document != self.root_document)
            || !root_contains_target
        {
            return geometry;
        }

        if !target_facts.has_paint_state {
            geometry.skipped = true;
            return geometry;
        }
        geometry.computed = true;

        // 4. Set targetRect to the DOMRectReadOnly obtained by getting the bounding box for target.
        // NB: The mapping is made before the box is read, as making it brings the visual contexts up to date. The
        //     intersection below is mapped through the same mapping.
        let viewport_mapping = viewport_mapping(
            &main_thread,
            host,
            &target_facts,
            Some(self.visual_animation_sample_time_ns),
        );
        let (target_rect, maybe_intersection_rect) = host.read_rows(forced_read(), false, |rows| {
            let target_rect =
                client_rects::bounding_client_rect(rows, principal_box(rows, slot), &viewport_mapping.mapping());

            // 5. Let intersectionRect be the result of running the compute the intersection algorithm on target and
            //    observer’s intersection root.
            let intersection_rect = crate::painting::intersection_observer::intersection_rect(
                rows,
                slot,
                target_rect,
                self.root_layout_box.unwrap_or(NodeSlotId::INVALID),
                self.root_bounds,
                &viewport_mapping.mapping(),
                |clip_rect| apply_observer_scroll_margin(&self.observer.scroll_margin, clip_rect),
            );
            (target_rect, intersection_rect)
        });
        geometry.target_rect = target_rect;
        let intersection_rect = maybe_intersection_rect.unwrap_or_default();
        geometry.intersection_rect = intersection_rect;

        // 6. Let targetArea be targetRect’s area.
        let target_area = target_rect.width * target_rect.height;

        // 7. Let intersectionArea be intersectionRect’s area.
        let intersection_area = intersection_rect.width * intersection_rect.height;

        // 8. Let isIntersecting be true if targetRect and rootBounds intersect or are edge-adjacent, even if the
        //    intersection has zero area (because rootBounds or targetRect have zero area).
        // AD-HOC: By that step, a target that its ancestors clip away entirely is intersecting while it lies
        //         within rootBounds. Check what is left of it after the clips instead, edge-inclusively.
        geometry.intersects = maybe_intersection_rect.is_some();

        // 9. If targetArea is non-zero, let intersectionRatio be intersectionArea divided by targetArea.
        //    Otherwise, let intersectionRatio be 1 if isIntersecting is true, or 0 if isIntersecting is false.
        geometry.intersection_ratio = if target_area != CssPixels::from_raw(0) {
            CssPixelFraction::ratio_of(intersection_area, target_area).to_double()
        } else if geometry.intersects {
            1.0
        } else {
            0.0
        };
        geometry
    }
}

/// An observer with observation targets that a compositor animation update found the intersection root of.
struct CollectedObserver {
    observer: Observer,
    /// The index of the intersection root in the rooted list, which the observer's targets follow.
    root: usize,
    target_count: usize,
}

/// What the bindings fill in with the intersection observers of a document that have observation targets, and their
/// live targets, for a compositor animation update.
pub struct IntersectionObserverCollector<'a, 'm, 'l> {
    main_thread: &'a mut MainThread<'m>,
    nodes: &'a mut RootedNodes<'l>,
    observers: Vec<CollectedObserver>,
    facts: ObservationFacts,
    is_collecting_observer: bool,
}

impl IntersectionObserverCollector<'_, '_, '_> {
    /// An observer that has observation targets, which the targets pushed next belong to.
    pub fn push_observer(&mut self, view: &ObserverView<'_>) {
        let observer = Observer::of(view, self.main_thread);
        let root = intersection_root_node(self.main_thread, &mut self.facts, &observer);
        self.is_collecting_observer = root.is_some();
        let Some(root) = root else {
            return;
        };
        self.observers.push(CollectedObserver {
            observer,
            root: self.nodes.len(),
            target_count: 0,
        });
        self.nodes.push(root);
    }

    /// A live observation target of the observer pushed last.
    pub fn push_target(&mut self, target: &NodeCell) {
        if !self.is_collecting_observer {
            return;
        }
        self.nodes.push(NodeRef::from_cell(target, self.main_thread));
        self.observers.last_mut().expect("an observer was pushed").target_count += 1;
    }
}

/// Something about the transform animation whose effect on the observations a compositor animation update asks about.
pub(crate) trait TransformObservationQuery {
    fn only_translates_horizontally(&self) -> bool;
    /// Whether another in-effect transform animation targets an element between `animated_target` and
    /// `observation_target`, both included.
    fn observation_has_another_transform_animation(
        &self,
        animated_target: NodeRef,
        observation_target: NodeRef,
    ) -> bool;
    /// Whether a transform or a transform animation of a box around the box of `animated_target`, up to the box of
    /// `observation_root`, can turn horizontal motion into vertical motion.
    fn ancestor_transform_can_map_horizontal_motion_to_vertical(
        &self,
        animated_target: NodeRef,
        observation_root: NodeRef,
    ) -> bool;
}

/// The intersection observers of a document and what a compositor animation update asks of them: whether a transform
/// animation of an element may change an observation, and whether an observer tracks the visibility of an element.
pub(crate) struct CompositorObservations<'l> {
    nodes: &'l RootedNodes<'l>,
    observers: Vec<CollectedObserver>,
    facts: ObservationFacts,
    elements_with_intersection_observation_descendants: FastSet<NodePointer>,
    elements_with_visibility_observation_descendants: FastSet<NodePointer>,
    observation_target_rect_cache: FastMap<NodePointer, CssPixelRect>,
}

fn index_shadow_including_element_ancestors(node: NodeRef, index: &mut FastSet<NodePointer>) {
    let mut ancestor = Some(node);
    while let Some(node) = ancestor {
        if node.is_element() {
            index.insert(node.pointer());
        }
        ancestor = node.parent_or_shadow_host();
    }
}

fn is_shadow_including_inclusive_ancestor_of(ancestor: NodeRef, node: NodeRef) -> bool {
    is_shadow_including_inclusive_descendant_of(node, ancestor)
}

impl<'l> CompositorObservations<'l> {
    /// The observations of `document`, with the nodes they read kept alive in `nodes`.
    pub(crate) fn collect(main_thread: &mut MainThread<'_>, nodes: &'l mut RootedNodes<'_>, document: NodeRef) -> Self {
        let collect_observers = intersection_observer_hooks(main_thread).collect_observers;
        let mut collector = IntersectionObserverCollector {
            main_thread,
            nodes: &mut *nodes,
            observers: Vec::new(),
            facts: ObservationFacts::default(),
            is_collecting_observer: false,
        };
        collect_observers(document.cell(), &mut collector);
        let IntersectionObserverCollector { observers, facts, .. } = collector;

        let mut observations = Self {
            nodes,
            observers,
            facts,
            elements_with_intersection_observation_descendants: FastSet::default(),
            elements_with_visibility_observation_descendants: FastSet::default(),
            observation_target_rect_cache: FastMap::default(),
        };
        for observer in &observations.observers {
            let root = observations.nodes.get(observer.root);
            if root.is_element() {
                index_shadow_including_element_ancestors(
                    root,
                    &mut observations.elements_with_intersection_observation_descendants,
                );
            }
            for index in observer.root + 1..observer.root + 1 + observer.target_count {
                let target = observations.nodes.get(index);
                index_shadow_including_element_ancestors(
                    target,
                    &mut observations.elements_with_intersection_observation_descendants,
                );
                if observer.observer.track_visibility {
                    index_shadow_including_element_ancestors(
                        target,
                        &mut observations.elements_with_visibility_observation_descendants,
                    );
                }
            }
        }
        observations
    }

    /// Whether an observer tracks the visibility of `element` or of something in it.
    pub(crate) fn visibility_is_observed(&self, element: NodeRef) -> bool {
        self.elements_with_visibility_observation_descendants
            .contains(&element.pointer())
    }

    /// Whether the clips of the ancestors of the box of `animated_target`, up to `intersection_root`, keep its subtree
    /// outside `root_bounds` however its transform moves it, the clips of scroll containers inflated by
    /// `scroll_margin` where there is one.
    pub(crate) fn transform_subtree_is_clipped_outside(
        main_thread: &MainThread<'_>,
        viewport_mapping: &LiveViewportMapping<'_>,
        animated_target: NodeRef,
        root_bounds: CssPixelRect,
        scroll_margin: Option<&[IntersectionObserverMargin; 4]>,
        intersection_root: Option<NodeSlotId>,
    ) -> bool {
        let Some(host) = host_of(main_thread, animated_target) else {
            return false;
        };
        let Some(slot) = layout_node(main_thread, host, animated_target) else {
            return false;
        };
        let viewport_mapping = viewport_mapping.resolve();
        host.read_rows(forced_read(), false, |rows| {
            crate::painting::intersection_observer::transform_subtree_is_clipped_outside(
                rows,
                slot,
                intersection_root.unwrap_or(NodeSlotId::INVALID),
                root_bounds,
                &viewport_mapping.mapping(),
                scroll_margin.map(|scroll_margin| {
                    move |clip_rect: CssPixelRect| apply_observer_scroll_margin(scroll_margin, clip_rect)
                }),
            )
        })
    }

    /// Whether the transform animation of `animated_target` that `query` is about may change an intersection
    /// observation, setting `requires_main_thread_sampling` where only sampling it on the main thread tells.
    pub(crate) fn transform_affects_intersection_observation(
        &mut self,
        main_thread: &RefCell<MainThread<'_>>,
        viewport_mapping: &LiveViewportMapping<'_>,
        animated_target: NodeRef,
        query: &impl TransformObservationQuery,
        requires_main_thread_sampling: &mut bool,
    ) -> bool {
        if !self
            .elements_with_intersection_observation_descendants
            .contains(&animated_target.pointer())
        {
            return false;
        }

        for observer_index in 0..self.observers.len() {
            let CollectedObserver {
                observer,
                root: root_index,
                target_count,
            } = self.observers[observer_index];
            let root = self.nodes.get(root_index);
            if root.is_element() && is_shadow_including_inclusive_ancestor_of(animated_target, root) {
                return true;
            }
            let is_implicit_root = observer.root.is_none();
            let (root_rect, subtree_is_clipped_outside_root) = {
                let mut main_thread = main_thread.borrow_mut();
                let root_layout_node = if !is_implicit_root && root.document() == animated_target.document() {
                    host_of(&main_thread, root).and_then(|host| layout_node_of(&main_thread, host, root))
                } else {
                    None
                };
                // NB: The root intersection rectangle is read once for the observer, for its clips and its targets.
                let root_rect = root_intersection_rectangle(&mut main_thread, &mut self.facts, &observer, root, None)
                    .unwrap_or_default();
                let subtree_is_clipped_outside_root = Self::transform_subtree_is_clipped_outside(
                    &main_thread,
                    viewport_mapping,
                    animated_target,
                    root_rect,
                    Some(&observer.scroll_margin),
                    root_layout_node,
                );
                (root_rect, subtree_is_clipped_outside_root)
            };
            for target_index in root_index + 1..root_index + 1 + target_count {
                let target = self.nodes.get(target_index);
                if !is_shadow_including_inclusive_ancestor_of(animated_target, target)
                    || subtree_is_clipped_outside_root
                {
                    continue;
                }
                if query.only_translates_horizontally()
                    && query.ancestor_transform_can_map_horizontal_motion_to_vertical(animated_target, root)
                {
                    *requires_main_thread_sampling = true;
                    return true;
                }
                if query.only_translates_horizontally()
                    && !query.observation_has_another_transform_animation(animated_target, target)
                {
                    let target_rect = match self.observation_target_rect_cache.get(&target.pointer()) {
                        Some(rect) => *rect,
                        None => {
                            let mut main_thread = main_thread.borrow_mut();
                            let target_facts = self
                                .facts
                                .of(&mut main_thread, target.document(), observer.document)
                                .facts;
                            let rect = bounding_client_rect(&main_thread, target, &target_facts, None);
                            self.observation_target_rect_cache.insert(target.pointer(), rect);
                            rect
                        }
                    };
                    let vertical_bands_are_disjoint =
                        target_rect.bottom() < root_rect.top() || target_rect.top() > root_rect.bottom();
                    if vertical_bands_are_disjoint {
                        continue;
                    }
                }
                return true;
            }
        }
        false
    }
}

/// Whether `predicate` holds for any of some nodes that the intersection observers of `document` observe with.
type AnyNodeObservedWith = fn(document: &NodeCell, predicate: &dyn Fn(&NodeCell) -> bool) -> bool;

/// What the bindings do with the IntersectionObserver objects that a document creates for itself. Runs no script.
pub struct IntersectionObserverHooks {
    /// Start intersection-observing a lazy loading element.
    pub observe_a_lazy_loading_element: fn(document: &NodeCell, element: &NodeCell),
    /// Stop intersection-observing a lazy loading element. The document must have observed one.
    pub unobserve_a_lazy_loading_element: fn(document: &NodeCell, element: &NodeCell),
    /// Has the document observe whether the video is in or near the viewport.
    pub observe_a_video: fn(document: &NodeCell, video: &NodeCell),
    pub unobserve_a_video: fn(document: &NodeCell, video: &NodeCell),
    /// Whether the video is in or near the viewport, or none if no rendering update has observed it yet.
    pub video_is_near_the_viewport: fn(document: &NodeCell, video: &NodeCell) -> Option<bool>,
    /// Whether an intersection observer observes the element.
    pub is_intersection_observation_target: fn(element: &NodeCell) -> bool,
    /// Whether an intersection observer of the document has targets.
    pub has_observation_targets: fn(document: &NodeCell) -> bool,
    pub has_observers: fn(document: &NodeCell) -> bool,
    /// Whether the predicate holds for a target of an intersection observer of the document.
    pub any_target: AnyNodeObservedWith,
    /// Whether the predicate holds for the root of an intersection observer of the document that has targets.
    pub any_root_of_targets: AnyNodeObservedWith,
    /// Hands each observer of the document that has observation targets, and then each of its live targets, to the
    /// collector. Runs no script.
    pub collect_observers: fn(document: &NodeCell, collector: &mut IntersectionObserverCollector<'_, '_, '_>),
}

pub(crate) fn intersection_observer_hooks(_: &mut MainThread<'_>) -> &'static IntersectionObserverHooks {
    &bindings_hooks().intersection_observers
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_has_intersection_observers(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    (intersection_observer_hooks(&mut main_thread).has_observers)(document.cell())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_has_intersection_observation_targets(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    (intersection_observer_hooks(&mut main_thread).has_observation_targets)(document.cell())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_observes_intersections_in_other_documents(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    (intersection_observer_hooks(&mut main_thread).any_target)(document.cell(), &|target| {
        NodeRef::from_cell(target, &main_thread).document() != document
    })
}

/// Whether a target or a root of an intersection observation of the document of `node` is in the subtree of `node`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_observes_intersections_within(node: EntryNode<'_>) -> bool {
    let (mut main_thread, node) = node.enter();
    if !(intersection_observer_hooks(&mut main_thread).has_observers)(node.document().cell()) {
        return false;
    }
    // NB: Script may remove many nodes in a row, so this looks for targets and roots in what it removes, not through
    //     all of them.
    let mut has_root = false;
    for descendant in shadow_including_inclusive_descendants(node) {
        let Some(core) = descendant.element_core() else {
            continue;
        };
        if is_intersection_observation_target(descendant) {
            return true;
        }
        has_root |= core.style_flags() & ELEMENT_STYLE_IS_INTERSECTION_OBSERVER_ROOT != 0;
    }
    has_root
        && (intersection_observer_hooks(&mut main_thread).any_root_of_targets)(node.document().cell(), &|root| {
            is_shadow_including_inclusive_descendant_of(NodeRef::from_cell(root, &main_thread), node)
        })
}
