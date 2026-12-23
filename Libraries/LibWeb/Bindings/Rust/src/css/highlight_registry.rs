/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HighlightRegistry, https://drafts.csswg.org/css-highlight-api-1/#highlightregistry

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, GcRefCell, Map, MarkedVec, Trace, Value, Vm};
use libweb_rust::dom::bindings::{OnMainThreadByContract, RangeCell};
use libweb_rust::dom::cssom_view::range_client_rects_contain_point;
use libweb_rust::dom::document_highlights::{self, CustomHighlight, HighlightRegistryFunctions};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::range::{AbstractRangeRef, range_is_invalid_static_range};
use libweb_rust::html::mouse_selection::point_is_in_viewport_outside_other_shadow_trees;
use smallvec::SmallVec;

use super::highlight::Highlight;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, ToJs};
use crate::bindings::cpp_cell::{CppCell, vm_of_cell};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi, implementation_of, wrap};
use crate::bindings::maplike::with_context_of_map;
use crate::bindings::maplike::{Maplike, WritableMaplike};
use crate::bindings::setlike::WorldEntries;
use crate::bindings::world::BrandedCallContext;
use crate::dom::abstract_range::AnyAbstractRange;

/// The dictionary HighlightsFromPointOptions of CSS/HighlightRegistry.idl.
pub(crate) struct HighlightsFromPointOptions<'vm> {
    pub(crate) shadow_roots: MarkedVec<'vm, CppInterface>,
}

/// The dictionary HighlightHitResult of CSS/HighlightRegistry.idl.
#[derive(Clone, Trace)]
pub(crate) struct HighlightHitResult {
    pub(crate) highlight: Option<Ref<Highlight>>,
    pub(crate) ranges: Option<Vec<AnyAbstractRange>>,
}

#[derive(Clone, Trace)]
pub(crate) struct RegisteredHighlight {
    #[gc(untraced)]
    pub(crate) name: Utf16String,
    pub(crate) highlight: Ref<Highlight>,
    /// When the name was last set, which orders custom highlights of the same priority.
    #[gc(untraced)]
    registration_sequence: u64,
}

// https://drafts.csswg.org/css-highlight-api-1/#highlightregistry
#[derive(Trace)]
pub(crate) struct HighlightRegistry {
    document: CppCell,
    this: Cell<Option<Ref<HighlightRegistry>>>,
    /// The map entries of this maplike object, in insertion order.
    highlights: GcRefCell<Vec<RegisteredHighlight>>,
    map_entries: WorldEntries<Map>,
    #[gc(untraced)]
    next_registration_sequence: Cell<u64>,
}

impl Wrappable for HighlightRegistry {}

/// How the highlights of a document read its registry.
const REGISTRY_FUNCTIONS: HighlightRegistryFunctions = HighlightRegistryFunctions {
    contains_range,
    for_each_highlight_in_stacking_order,
};

/// # Safety
///
/// `registry` must be a live HighlightRegistry.
unsafe fn contains_range(registry: NonNull<c_void>, range: NonNull<RangeCell>) -> bool {
    // SAFETY: Guaranteed by the caller.
    let registry: Ref<HighlightRegistry> = unsafe { cell_from_abi(registry.as_ptr()) };
    registry.contains_range(range.as_ptr().cast())
}

/// # Safety
///
/// `registry` must be a live HighlightRegistry.
unsafe fn for_each_highlight_in_stacking_order(
    registry: NonNull<c_void>,
    callback: &mut dyn FnMut(CustomHighlight<'_>),
) {
    // SAFETY: Guaranteed by the caller.
    let (vm, registry): (_, Ref<HighlightRegistry>) =
        unsafe { (vm_of_cell(registry.as_ptr()), cell_from_abi(registry.as_ptr())) };
    for entry in registry.highlights_in_stacking_order(vm).values().iter() {
        let ranges = entry.highlight.ranges(vm);
        let lent_ranges: SmallVec<[AbstractRangeRef; 4]> = ranges
            .values()
            .iter()
            .map(|range| {
                let range = NonNull::new(range.as_ptr().cast()).expect("a range has a cell");
                // SAFETY: The marked list keeps the range alive until the callback has returned.
                unsafe { AbstractRangeRef::new(range) }
            })
            .collect();
        callback(CustomHighlight {
            name: &entry.name,
            ranges: &lent_ranges,
        });
    }
}

fn set_map_entry(cx: &BrandedCallContext<'_>, map: Gc<Map>, name: &Utf16String, highlight: Ref<Highlight>) {
    let key = name.clone().to_js(cx).expect("a string converts to a JS value");
    map.map_set(cx.vm(), key, Value::from_object(wrap(cx, highlight)));
}

impl HighlightRegistry {
    fn registered_highlights<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, RegisteredHighlight> {
        let highlights = MarkedVec::new(vm);
        highlights.extend_from_slice(&self.highlights.borrow());
        highlights
    }

    /// The registry of `document`, which is made the first time it is asked for.
    pub(crate) fn of_document(cx: &BrandedCallContext<'_>, document: CppCell) -> Ref<Self> {
        // SAFETY: The document is live.
        let node = unsafe { document.as_ptr().cast::<NodeCell>().as_ref() }.expect("a document is not null");
        if let Some(registry) = document_highlights::highlight_registry(cx, node) {
            // SAFETY: The document holds a HighlightRegistry only, which it keeps alive.
            return unsafe { cell_from_abi(registry.as_ptr()) };
        }
        let registry = Self::create(cx.vm(), document);
        let cell = NonNull::new(registry.as_ptr().cast()).expect("a registry has a cell");
        document_highlights::set_highlight_registry(cx, node, cell, &REGISTRY_FUNCTIONS);
        registry
    }

    fn create(vm: &Vm, document: CppCell) -> Ref<Self> {
        let registry = allocate(vm, |_| Self {
            document,
            this: Cell::new(None),
            highlights: GcRefCell::new(Vec::new()),
            map_entries: WorldEntries::default(),
            next_registration_sequence: Cell::new(0),
        });
        registry.this.set(Some(registry));
        registry
    }

    fn this(&self) -> Ref<Self> {
        self.this
            .get()
            .expect("a HighlightRegistry knows itself once it is created")
    }

    /// Whether a registered custom highlight has a range.
    fn has_ranges(&self) -> bool {
        self.highlights
            .borrow()
            .iter()
            .any(|entry| entry.highlight.has_ranges())
    }

    /// Whether a registered custom highlight has the range whose cell is `range`.
    fn contains_range(&self, range: *mut c_void) -> bool {
        self.highlights
            .borrow()
            .iter()
            .any(|entry| entry.highlight.contains_range(range))
    }

    /// The registered custom highlights, from the bottom of the stacking order to the top.
    fn highlights_in_stacking_order<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, RegisteredHighlight> {
        let highlights = self.registered_highlights(vm);
        // https://drafts.csswg.org/css-highlight-api-1/#priorities
        // A higher priority results in being above in the stacking order. [...] When two or more custom highlights
        // have the same numerical priority, the one most recently registered has the higher effective priority.
        highlights
            .values_mut()
            .sort_by_key(|entry| (entry.highlight.current_priority(), entry.registration_sequence));
        highlights
    }

    fn document(&self) -> &NodeCell {
        // SAFETY: The registry keeps its document alive.
        unsafe { &*self.document.as_ptr().cast::<NodeCell>() }
    }

    /// Tells the document that what the custom highlights paint changed.
    pub(crate) fn invalidate_custom_highlights(&self) {
        document_highlights::registered_custom_highlights_changed(
            // SAFETY: The registry is only reached on the main thread.
            unsafe { OnMainThreadByContract::new() },
            self.document(),
            !self.highlights.borrow().is_empty(),
            self.has_ranges(),
        );
    }

    // https://drafts.csswg.org/css-highlight-api-1/#dom-highlightregistry-highlightsfrompoint
    pub(crate) fn highlights_from_point<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
        x: f32,
        y: f32,
        options: HighlightsFromPointOptions<'_>,
    ) -> WebIdlResult<MarkedVec<'vm, HighlightHitResult>> {
        let vm = cx.vm();
        let results = MarkedVec::new(vm);

        // 1. If any of the following are true, return the empty sequence:
        //    * x is negative
        //    * y is negative
        //    * x is greater than the viewport width excluding the size of a rendered scroll bar (if any)
        //    * y is greater than the viewport height excluding the size of a rendered scroll bar (if any)
        //    * The topmost box in the viewport in paint order that would be a target for hit testing at coordinates x,y
        //      when applying the transforms that apply to the descendants of the viewport, has an element associated to
        //      it that's in a shadow tree whose shadow root is not contained by options.shadowRoots.
        let (x, y) = (f64::from(x), f64::from(y));
        let is_in_shadow_roots = |shadow_root: &NodeCell| {
            let shadow_root = core::ptr::from_ref(shadow_root).cast::<c_void>();
            let allowed_shadow_roots = options.shadow_roots.values();
            allowed_shadow_roots
                .iter()
                .any(|allowed_shadow_root| allowed_shadow_root.cell_ptr().as_ptr().cast_const() == shadow_root)
        };
        if !point_is_in_viewport_outside_other_shadow_trees(cx, self.document(), x, y, is_in_shadow_roots) {
            return Ok(results);
        }

        // 2. Otherwise, let results be an empty sequence.
        // NB: The results stay in insertion order in a MarkedVec, as they hold new wrappers, with the sort keys next to
        //     them.
        let unsorted_results = MarkedVec::new(vm);
        let mut sort_keys: Vec<(i32, u64)> = Vec::new();

        // 3. For each Highlight highlight in this HighlightRegistry:
        for entry in self.registered_highlights(vm).values().iter() {
            let highlight = entry.highlight;

            // 1. Let result be a new HighlightHitResult with highlight set to highlight.
            let ranges = MarkedVec::new(vm);

            // 2. For each AbstractRange abstractRange in highlight:
            for abstract_range in highlight.ranges(vm).values().iter() {
                // 1. If abstractRange is an invalid StaticRange, then continue.
                // 2. Let range be a new Range whose start node and end node are set to abstractRange’s start node and
                //    end node respectively, and start offset and end offset are set to abstractRange’s start offset
                //    and end offset respectively.
                // OPTIMIZATION: The rects of a range only read its boundary points, so those of abstractRange are read
                //               instead of making a new live Range that every DOM mutation would have to update until it
                //               is collected.
                // 3. If the coordinates x,y fall inside at least one of the DOMRects returned by calling
                //    getClientRects() on range, then append abstractRange to result.ranges.
                // SAFETY: The highlight keeps the range alive.
                let range = unsafe { &*abstract_range.as_ptr().cast::<RangeCell>() };
                if !range_is_invalid_static_range(cx, range) && range_client_rects_contain_point(cx, range, x, y) {
                    ranges.push(*abstract_range);
                }
            }

            // 3. If result.ranges is not empty, append result to results.
            if !ranges.is_empty() {
                sort_keys.push((highlight.current_priority(), entry.registration_sequence));
                unsorted_results.push(HighlightHitResult {
                    highlight: Some(highlight),
                    ranges: Some(ranges.to_vec()),
                });
            }
        }

        // 4. Sort results by descending order of priority of its HighlightHitResults' highlight attributes.
        // NB: When two or more custom highlights have the same numerical priority, the one most recently registered has
        //     the higher effective priority.
        let mut order: Vec<usize> = (0..sort_keys.len()).collect();
        order.sort_by_key(|index| {
            let (priority, registration_sequence) = sort_keys[*index];
            (core::cmp::Reverse(priority), core::cmp::Reverse(registration_sequence))
        });

        // 5. Return results.
        for index in order {
            results.push(unsorted_results.get(index).expect("the index is in the results"));
        }
        Ok(results)
    }
}

impl Maplike for HighlightRegistry {
    fn map_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Map> {
        self.map_entries.get_or_create(cx, || {
            let map = Map::create(cx.vm(), cx.realm());
            for entry in self.registered_highlights(cx.vm()).values().iter() {
                set_map_entry(cx, map, &entry.name, entry.highlight);
            }
            map
        })
    }
}

impl WritableMaplike for HighlightRegistry {
    fn map_set(&self, cx: &BrandedCallContext<'_>, key: Utf16String, value: Value) {
        let highlight = implementation_of::<Highlight>(value.as_object());
        // NB: Setting a name again registers it again, though the maplike entry keeps its place in iteration order.
        let registration_sequence = self.next_registration_sequence.get() + 1;
        self.next_registration_sequence.set(registration_sequence);
        let previous = {
            let mut highlights = self.highlights.borrow_mut(cx.vm());
            match highlights.iter_mut().find(|entry| entry.name == key) {
                Some(entry) => {
                    entry.registration_sequence = registration_sequence;
                    Some(core::mem::replace(&mut entry.highlight, highlight))
                }
                None => {
                    highlights.push(RegisteredHighlight {
                        name: key.clone(),
                        highlight,
                        registration_sequence,
                    });
                    None
                }
            }
        };
        if let Some(previous) = previous {
            previous.did_unregister(self.this());
        }
        highlight.did_register(cx.vm(), self.this());
        self.map_entries.for_each_live(cx.vm(), |map| {
            with_context_of_map(cx, map, |cx| set_map_entry(cx, map, &key, highlight));
        });
        self.invalidate_custom_highlights();
    }

    fn map_remove(&self, cx: &BrandedCallContext<'_>, key: &Utf16String) -> bool {
        let position = self.highlights.borrow().iter().position(|entry| entry.name == *key);
        let Some(position) = position else {
            return false;
        };
        let removed = self.highlights.borrow_mut(cx.vm()).remove(position);
        removed.highlight.did_unregister(self.this());
        self.map_entries.for_each_live(cx.vm(), |map| {
            let key = key.clone().to_js(cx).expect("a string converts to a JS value");
            map.map_remove(cx.vm(), key);
        });
        self.invalidate_custom_highlights();
        true
    }

    fn map_clear(&self, cx: &BrandedCallContext<'_>) {
        let removed = self.registered_highlights(cx.vm());
        self.highlights.borrow_mut(cx.vm()).clear();
        for entry in removed.values().iter() {
            entry.highlight.did_unregister(self.this());
        }
        self.map_entries.for_each_live(cx.vm(), |map| {
            map.map_clear(cx.vm());
        });
        if !removed.is_empty() {
            self.invalidate_custom_highlights();
        }
    }
}
