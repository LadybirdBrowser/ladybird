/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document remembers for its accessibility tree while an assistive technology consumes the tree: what each
//! node's data holds, from one build of the tree to the next, until a change could alter it. The document's core
//! allocates a DocumentAccessibility once something asks for one, which most documents never see.

use core::cell::Cell;
use core::cell::RefCell;
use core::ffi::c_void;
use core::hash::Hash;
use std::collections::HashMap;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use ak::Utf16FlyString;
use ak::Utf16String;

use crate::dom::element::as_element;
use crate::dom::hooks;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_directory::node_from_unique_id;
use crate::dom::node_directory::unique_id;
use crate::dom::node_directory::unique_id_if_named;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::slots::assigned_node;
use crate::dom::slots::assigned_node_count;
use crate::dom::tree::shadow_including_inclusive_descendants;
use crate::html::accessibility_changes::ChangeTracker;
use crate::html::accessibility_data::KeptNodeData;
use crate::html::accessibility_data::PackedTextGeometry;
use crate::html::accessibility_data::TextStyle;
use crate::html::accessibility_testing::TrackedTree;
use crate::html::accessible_name::TextSources;
use crate::html::label;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::attribute;
use crate::layout::inline_content::InlineContent;
use crate::stage::MainThread;

/// The name and description that the accessibility tree reports for an element.
#[derive(Clone, PartialEq)]
pub(crate) struct AccessibleText {
    pub(crate) name: Utf16String,
    pub(crate) description: Utf16String,
}

/// What layout computes the character geometry of a text node from: the line content of each containing block of the
/// text, and the raw document-absolute position of that block.
pub(crate) struct GeometrySources(pub(crate) Vec<(Arc<InlineContent>, i32, i32)>);

impl PartialEq for GeometrySources {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|((content, x, y), (other, other_x, other_y))| {
                    Arc::ptr_eq(content, other) && x == other_x && y == other_y
                })
    }
}

/// The character geometry of a text node, kept with its record along with what layout computed it from: the same line
/// content at the same positions gives the same geometry, so it's computed again only when one of them changes.
struct KeptTextGeometry {
    sources: GeometrySources,
    version: u64,
    geometry: Rc<PackedTextGeometry>,
}

struct KeptText {
    text: AccessibleText,
    sources: TextSources,
}

struct Record {
    data: KeptNodeData,
    version: u64,
    text_geometry: Option<Box<KeptTextGeometry>>,
}

/// What is kept of the nodes of the tree from one build to the next, by their unique IDs. Every record and geometry
/// kept gets a new version, so the same version means the same data.
#[derive(Default)]
struct KeptData {
    texts: HashMap<i64, KeptText>,
    // The elements whose kept text can depend on nodes other than their inclusive ancestors and descendants: on which
    // labels a control has, on the content of a label, on the element with an ID, or on any node.
    texts_by_labeled_control: HashMap<i64, HashSet<i64>>,
    texts_by_label: HashMap<i64, HashSet<i64>>,
    texts_by_referenced_id: HashMap<Utf16FlyString, HashSet<i64>>,
    texts_depending_on_any_node: HashSet<i64>,

    records: HashMap<i64, Record>,
    last_version: u64,

    /// One style for all the text leaves that have the same. It holds the styles of the records and of the trees handed
    /// over, and lets go of the ones nothing else holds whenever it has grown to twice the size it last had after that.
    text_styles: HashSet<Rc<TextStyle>>,
    text_styles_size_after_trim: usize,

    /// OPTIMIZATION: Dropping the records of a whole subtree is put off until the records are next read, so that a
    ///               subtree that's asked to drop its records many times between two reads is walked only once. The
    ///               parser inserting a table's rows and cells one at a time drops the whole table's records each time.
    subtrees_to_drop: HashSet<i64>,
}

#[derive(Default)]
pub(crate) struct DocumentAccessibility {
    kept: RefCell<KeptData>,
    /// What the page's client was last handed of the tree.
    pub(crate) change_tracker: RefCell<ChangeTracker>,
    /// What a test was last handed of the tree, see accessibility_testing.rs.
    pub(crate) tracked_tree_for_tests: RefCell<Option<Box<TrackedTree>>>,
}

/// The field of a document's core that owns its DocumentAccessibility, allocated the first time it is needed.
#[repr(transparent)]
pub struct DocumentAccessibilityField(Cell<*mut c_void>);

impl DocumentAccessibilityField {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(core::ptr::null_mut()))
    }

    pub(crate) fn get(&self) -> Option<&DocumentAccessibility> {
        // SAFETY: The field points at a state that only this module allocates, and that lives as long as the document
        //         whose core holds the field.
        unsafe { self.0.get().cast::<DocumentAccessibility>().as_ref() }
    }

    pub(crate) fn ensure(&self) -> &DocumentAccessibility {
        if self.0.get().is_null() {
            self.0
                .set(Box::into_raw(Box::<DocumentAccessibility>::default()).cast());
        }
        self.get().expect("the state was allocated")
    }

    /// Frees the state, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the state after this.
    pub(crate) unsafe fn release(&self) {
        let state = self.0.replace(core::ptr::null_mut());
        if !state.is_null() {
            // SAFETY: The state was allocated as a Box, and nothing reads it anymore.
            drop(unsafe { Box::from_raw(state.cast::<DocumentAccessibility>()) });
        }
    }
}

/// Takes `text` out of the texts that depend on `source`.
fn remove_dependent<Source: Eq + Hash>(texts: &mut HashMap<Source, HashSet<i64>>, source: &Source, text: i64) {
    if let Some(dependents) = texts.get_mut(source) {
        dependents.remove(&text);
        if dependents.is_empty() {
            texts.remove(source);
        }
    }
}

impl KeptData {
    fn next_version(&mut self) -> u64 {
        self.last_version += 1;
        self.last_version
    }

    fn forget_records(&mut self) {
        self.records.clear();
        self.subtrees_to_drop.clear();
        self.text_styles.clear();
        self.text_styles_size_after_trim = 0;
    }

    fn drop_text(&mut self, id: i64) {
        let Some(KeptText { sources, .. }) = self.texts.remove(&id) else {
            return;
        };
        for control in &sources.labeled_controls {
            remove_dependent(&mut self.texts_by_labeled_control, control, id);
        }
        for label in &sources.labels {
            remove_dependent(&mut self.texts_by_label, label, id);
        }
        for referenced_id in &sources.ids {
            remove_dependent(&mut self.texts_by_referenced_id, referenced_id, id);
        }
        if sources.any_node {
            self.texts_depending_on_any_node.remove(&id);
        }
    }

    fn drop_text_and_record(&mut self, id: i64) {
        self.drop_text(id);
        self.records.remove(&id);
    }

    fn drop_records_of_subtree(&mut self, main_thread: &mut MainThread<'_>, root: NodeRef) {
        if !self.records.is_empty() {
            self.subtrees_to_drop.insert(unique_id(main_thread, root));
        }
    }

    fn drop_subtrees_to_drop(&mut self, main_thread: &mut MainThread<'_>) {
        for id in core::mem::take(&mut self.subtrees_to_drop) {
            if let Some(root) = node_from_unique_id(main_thread, id) {
                self.drop_records_of_flat_tree_subtree(main_thread, root);
            }
        }
    }

    /// The records of a subtree go with those of the content slotted into it, whose roles can take their context from
    /// the elements around its slot.
    fn drop_records_of_flat_tree_subtree(&mut self, main_thread: &mut MainThread<'_>, root: NodeRef) {
        for descendant in shadow_including_inclusive_descendants(root) {
            if let Some(id) = unique_id_if_named(main_thread, descendant) {
                self.records.remove(&id);
            }
            if descendant.class_id() != NodeClassId::HTMLSlotElement {
                continue;
            }
            for index in 0..assigned_node_count(descendant) {
                let assigned = assigned_node(descendant, index);
                if !is_shadow_including_inclusive_descendant_of(assigned, root) {
                    self.drop_records_of_flat_tree_subtree(main_thread, assigned);
                }
            }
        }
    }

    /// The names and descriptions that `ids` lists go, along with the records of their elements' subtrees: a dependent
    /// element's name can decide its role (a region needs one), and its descendants' roles can follow its role (a
    /// header inside a region isn't a banner).
    fn drop_dependents(&mut self, main_thread: &mut MainThread<'_>, ids: impl IntoIterator<Item = i64>) {
        for id in ids {
            self.drop_text_and_record(id);
            if let Some(dependent) = node_from_unique_id(main_thread, id) {
                self.drop_records_of_subtree(main_thread, dependent);
            }
        }
    }

    /// The ID of `element`, where a kept text refers to it.
    fn referenced_id_of(&self, main_thread: &MainThread<'_>, element: NodeRef) -> Option<Utf16FlyString> {
        if self.texts_by_referenced_id.is_empty() {
            return None;
        }
        let id = as_element(main_thread, element).id()?.to_fly_string();
        self.texts_by_referenced_id.contains_key(&id).then_some(id)
    }

    /// Drops the names and descriptions that the content of `root` can supply, for a change to whether `root` hides it.
    fn drop_texts_from_subtree(&mut self, main_thread: &mut MainThread<'_>, root: NodeRef) {
        if self.texts.is_empty() {
            return;
        }
        let mut touched = Touched::default();
        for descendant in shadow_including_inclusive_descendants(root).filter(|node| node.is_element()) {
            if let Some(id) = unique_id_if_named(main_thread, descendant) {
                self.drop_text_and_record(id);
            }
            touched.note_text_source(main_thread, self, descendant);
        }
        self.drop_touched_dependents(main_thread, &mut touched);
    }

    /// Drops the names and descriptions that come from the labels and the referenced elements that a change touches.
    fn drop_touched_dependents(&mut self, main_thread: &mut MainThread<'_>, touched: &mut Touched) {
        for control in touched.labeled_controls.drain(..) {
            if let Some(dependents) = self.texts_by_labeled_control.remove(&control) {
                self.drop_dependents(main_thread, dependents);
            }
        }
        for label in touched.labels.drain(..) {
            if let Some(dependents) = self.texts_by_label.remove(&label) {
                self.drop_dependents(main_thread, dependents);
            }
        }
        for id in touched.referenced_ids.drain(..) {
            if let Some(dependents) = self.texts_by_referenced_id.remove(&id) {
                self.drop_dependents(main_thread, dependents);
            }
        }
    }

    /// The nearest inclusive ancestor of `node` in its tree with the class `class` drops the records of its subtree.
    fn drop_records_of_closest(&mut self, main_thread: &mut MainThread<'_>, node: NodeRef, class: NodeClassId) {
        let closest = core::iter::successors(Some(node), |node| node.parent()).find(|node| node.class_id() == class);
        if let Some(closest) = closest {
            self.drop_records_of_subtree(main_thread, closest);
        }
    }
}

impl DocumentAccessibility {
    /// The name and description kept for `element`.
    pub(crate) fn text(&self, main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<AccessibleText> {
        let id = unique_id_if_named(main_thread, element)?;
        self.kept.borrow().texts.get(&id).map(|kept| kept.text.clone())
    }

    /// The unique ID of each element whose name and description are kept, with them.
    pub(crate) fn texts(&self) -> Vec<(i64, AccessibleText)> {
        let kept = self.kept.borrow();
        kept.texts.iter().map(|(&id, kept)| (id, kept.text.clone())).collect()
    }

    /// Keeps `text` as the name and description of `element`, which depend on `sources`.
    pub(crate) fn keep_text(
        &self,
        main_thread: &mut MainThread<'_>,
        element: NodeRef,
        text: AccessibleText,
        sources: TextSources,
    ) {
        let id = unique_id(main_thread, element);
        let kept = &mut *self.kept.borrow_mut();
        kept.drop_text(id);
        for &control in &sources.labeled_controls {
            kept.texts_by_labeled_control.entry(control).or_default().insert(id);
        }
        for &label in &sources.labels {
            kept.texts_by_label.entry(label).or_default().insert(id);
        }
        for referenced_id in &sources.ids {
            kept.texts_by_referenced_id
                .entry(referenced_id.clone())
                .or_default()
                .insert(id);
        }
        if sources.any_node {
            kept.texts_depending_on_any_node.insert(id);
        }
        kept.texts.insert(id, KeptText { text, sources });
    }

    /// The data that the record of `node` keeps, and the version of the record.
    pub(crate) fn record(&self, main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<(KeptNodeData, u64)> {
        let kept = &mut *self.kept.borrow_mut();
        kept.drop_subtrees_to_drop(main_thread);
        let record = kept.records.get(&unique_id_if_named(main_thread, node)?)?;
        Some((record.data.clone(), record.version))
    }

    /// Keeps `data` as the record of `node`, and answers the version of the record.
    pub(crate) fn keep_record(&self, main_thread: &mut MainThread<'_>, node: NodeRef, data: KeptNodeData) -> u64 {
        let id = unique_id(main_thread, node);
        let kept = &mut *self.kept.borrow_mut();
        kept.drop_subtrees_to_drop(main_thread);
        let version = kept.next_version();
        kept.records.insert(
            id,
            Record {
                data,
                version,
                text_geometry: None,
            },
        );
        version
    }

    /// The text style to share for `style`: the one kept for every other text leaf with the same.
    pub(crate) fn shared_text_style(&self, style: TextStyle) -> Rc<TextStyle> {
        const MINIMUM_SIZE_TO_TRIM: usize = 256;
        let kept = &mut *self.kept.borrow_mut();
        if let Some(style) = kept.text_styles.get(&style) {
            return style.clone();
        }
        if kept.text_styles.len() >= (kept.text_styles_size_after_trim * 2).max(MINIMUM_SIZE_TO_TRIM) {
            kept.text_styles.retain(|style| Rc::strong_count(style) > 1);
            kept.text_styles_size_after_trim = kept.text_styles.len();
        }
        let style = Rc::new(style);
        kept.text_styles.insert(style.clone());
        style
    }

    /// The character geometry kept with the record of `node`, where it came from the same `sources`, and its version.
    pub(crate) fn text_geometry(
        &self,
        main_thread: &mut MainThread<'_>,
        node: NodeRef,
        sources: &GeometrySources,
    ) -> Option<(Rc<PackedTextGeometry>, u64)> {
        let kept = &mut *self.kept.borrow_mut();
        kept.drop_subtrees_to_drop(main_thread);
        let record = kept.records.get(&unique_id_if_named(main_thread, node)?)?;
        let geometry = record
            .text_geometry
            .as_ref()
            .filter(|geometry| geometry.sources == *sources)?;
        Some((geometry.geometry.clone(), geometry.version))
    }

    /// Keeps the character geometry of `node` with its record, so that whatever drops the record drops the geometry too,
    /// and answers its version, or none where the node has no record.
    pub(crate) fn keep_text_geometry(
        &self,
        main_thread: &mut MainThread<'_>,
        node: NodeRef,
        sources: GeometrySources,
        geometry: Rc<PackedTextGeometry>,
    ) -> Option<u64> {
        let id = unique_id_if_named(main_thread, node)?;
        let kept = &mut *self.kept.borrow_mut();
        kept.drop_subtrees_to_drop(main_thread);
        let version = kept.last_version + 1;
        kept.records.get_mut(&id)?.text_geometry = Some(Box::new(KeptTextGeometry {
            sources,
            version,
            geometry,
        }));
        kept.last_version = version;
        Some(version)
    }
}

/// Whether an assistive technology consumes the accessibility tree of the document of `node`.
#[inline]
pub(crate) fn is_consumed(node: NodeRef) -> bool {
    node.document_core().accessibility_interested()
}

/// Drops what is kept for the accessibility tree that a change to `node` could alter: one of the attribute named
/// `attribute_name`, a raw fly string, where it is not 0, and one of its children, where `added_nodes` and
/// `removed_nodes` list them.
#[inline]
pub(crate) fn invalidate(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    attribute_name: usize,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
) {
    if is_consumed(node) {
        invalidate_kept_data(main_thread, node, attribute_name, added_nodes, removed_nodes);
    }
}

/// Drops what is kept for the accessibility tree that a change to the state of `node` could alter.
#[inline]
pub(crate) fn invalidate_node(main_thread: &mut MainThread<'_>, node: NodeRef) {
    invalidate(main_thread, node, 0, &[], &[]);
}

pub(crate) fn click_listener_changed(main_thread: &mut MainThread<'_>, node: NodeRef) {
    if is_consumed(node) {
        invalidate_kept_data(main_thread, node, 0, &[], &[]);
        hooks::accessibility_tree_changed(main_thread, node);
    }
}

/// Has the accessibility tree follow a change of the slot that `slottable` is assigned to from `old_slot`.
pub(crate) fn assigned_slot_changed(main_thread: &mut MainThread<'_>, slottable: NodeRef, old_slot: Option<NodeRef>) {
    // NB: The roles in the slottable's subtree can take their context from the elements around its slot, so they go as
    //     they would for a role change on it. And so do the names of the elements around the slot it left.
    invalidate(main_thread, slottable, ak::fly_string_raw!("role"), &[], &[]);
    if let Some(old_slot) = old_slot {
        invalidate_node(main_thread, old_slot);
    }
}

/// Has the accessibility tree follow a change to the default ARIA state and property semantics of `element`.
pub(crate) fn default_semantics_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if !is_consumed(element) {
        return;
    }
    // NB: Default ARIA semantics can change the element's role, and so its descendants' roles, as its role attribute
    //     can.
    invalidate_kept_data(main_thread, element, ak::fly_string_raw!("role"), &[], &[]);
    hooks::accessibility_tree_changed(main_thread, element);
}

/// Which parts of what other nodes report a change touches.
#[derive(Default)]
struct Touched {
    // The unique IDs of labels, and of the controls they have after the change.
    labels: Vec<i64>,
    labeled_controls: Vec<i64>,
    referenced_ids: Vec<Utf16FlyString>,
    table_structure: bool,
    base_url: bool,
    legend: bool,
}

impl Touched {
    /// Notes an element that others can take text from: one that's inserted or removed, that a change is in, or that's
    /// hidden or shown.
    fn note_text_source(&mut self, main_thread: &mut MainThread<'_>, kept: &KeptData, element: NodeRef) {
        if element.class_id() == NodeClassId::HTMLLabelElement {
            self.labels.extend(unique_id_if_named(main_thread, element));
            if let Some(control) = label::control(main_thread, element) {
                self.labeled_controls.extend(unique_id_if_named(main_thread, control));
            }
        }
        self.referenced_ids.extend(kept.referenced_id_of(main_thread, element));
    }

    /// Notes an element that is inserted or removed.
    fn note_element(&mut self, main_thread: &mut MainThread<'_>, kept: &KeptData, element: NodeRef) {
        self.note_text_source(main_thread, kept, element);
        match element.class_id() {
            NodeClassId::HTMLTableElement
            | NodeClassId::HTMLTableSectionElement
            | NodeClassId::HTMLTableRowElement
            | NodeClassId::HTMLTableCellElement
            | NodeClassId::HTMLTableCaptionElement
            | NodeClassId::HTMLTableColElement => self.table_structure = true,
            NodeClassId::HTMLBaseElement => self.base_url = true,
            NodeClassId::HTMLLegendElement => self.legend = true,
            _ => {}
        }
    }
}

#[inline(never)]
fn invalidate_kept_data(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    attribute_name: usize,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
) {
    let Some(state) = node.document_core().accessibility().get() else {
        return;
    };
    let kept = &mut *state.kept.borrow_mut();
    if kept.texts.is_empty() && kept.records.is_empty() {
        return;
    }
    let mut touched = Touched::default();

    // NB: An element's name can come from its content, so a change to a node can change the name of every element that
    //     contains it, across shadow roots too. And so can the names that come from the label elements and the elements
    //     referenced by ID that contain it. Content comes from the flat tree, so the walk goes up the flat tree, and up
    //     the DOM from a node that isn't in it (an unassigned light child, e.g.).
    let mut next = Some(node);
    while let Some(ancestor) = next {
        if let Some(id) = unique_id_if_named(main_thread, ancestor) {
            kept.drop_text_and_record(id);
        }
        if ancestor.is_element() {
            touched.note_text_source(main_thread, kept, ancestor);
        }
        next = flat_tree_parent(ancestor).or_else(|| ancestor.parent_or_shadow_host());
    }

    if attribute_name != 0 {
        let is_any_of = |names: &[usize]| names.contains(&attribute_name);
        // NB: Changing an ID can change which element a label or a reference goes to. The element still has its former ID
        //     here, which the walk above noted.
        if is_any_of(&[ak::fly_string_raw!("id")])
            && let Some(id) = attribute(as_element(main_thread, node), attribute_name)
        {
            touched
                .referenced_ids
                .push(Utf16FlyString::from_utf16(&code_units(id.units())));
        }
        // NB: Some of an element's attributes can change the data of its descendants too: their roles (which can follow
        //     the element's role, and its name), whether they're disabled, whether they're editable, and a details
        //     element's summary's expanded state.
        if is_any_of(&[
            ak::fly_string_raw!("role"),
            ak::fly_string_raw!("disabled"),
            ak::fly_string_raw!("contenteditable"),
            ak::fly_string_raw!("aria-label"),
            ak::fly_string_raw!("aria-labelledby"),
            ak::fly_string_raw!("title"),
            ak::fly_string_raw!("open"),
            ak::fly_string_raw!("inert"),
        ]) {
            kept.drop_records_of_subtree(main_thread, node);
        }
        if is_any_of(&[ak::fly_string_raw!("aria-hidden")]) {
            kept.drop_texts_from_subtree(main_thread, node);
        }
        if is_any_of(&[
            ak::fly_string_raw!("colspan"),
            ak::fly_string_raw!("rowspan"),
            ak::fly_string_raw!("headers"),
            ak::fly_string_raw!("scope"),
            ak::fly_string_raw!("span"),
        ]) {
            touched.table_structure = true;
        }
        if node.class_id() == NodeClassId::HTMLBaseElement && is_any_of(&[ak::fly_string_raw!("href")]) {
            touched.base_url = true;
        }
    }

    // NB: Names can come from an inserted or removed label or element with a referenced ID too.
    for descendant in added_nodes
        .iter()
        .flat_map(|&added| shadow_including_inclusive_descendants(added))
    {
        if descendant.is_element() {
            touched.note_element(main_thread, kept, descendant);
        }
    }
    for descendant in removed_nodes
        .iter()
        .flat_map(|&removed| shadow_including_inclusive_descendants(removed))
    {
        // NB: The data of a removed node is never asked for again (until it's inserted somewhere, as if new), so drop it.
        if let Some(id) = unique_id_if_named(main_thread, descendant) {
            kept.drop_text_and_record(id);
        }
        if descendant.is_element() {
            touched.note_element(main_thread, kept, descendant);
        }
    }

    kept.drop_touched_dependents(main_thread, &mut touched);
    let dependents = core::mem::take(&mut kept.texts_depending_on_any_node);
    kept.drop_dependents(main_thread, dependents);

    // NB: A cell's place in its table, and the headers it reports, come from the rows and cells around it.
    if touched.table_structure {
        kept.drop_records_of_closest(main_thread, node, NodeClassId::HTMLTableElement);
    }
    // NB: Whether a fieldset disables a control can depend on which of its legends is first.
    if touched.legend {
        kept.drop_records_of_closest(main_thread, node, NodeClassId::HTMLFieldSetElement);
    }
    // NB: Link URLs resolve against the document's base URL.
    if touched.base_url {
        kept.forget_records();
    }
}

/// Drops the names and descriptions that the content of `element` can supply, for a new style that hides or shows it,
/// in a document whose tree an assistive technology consumes.
pub(crate) fn invalidate_names_from_subtree(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if let Some(state) = element.document_core().accessibility().get() {
        state.kept.borrow_mut().drop_texts_from_subtree(main_thread, element);
    }
}

/// Drops the records of every node of `document`, for a change that could alter any of them.
pub(crate) fn forget_records(document: NodeRef) {
    if let Some(state) = document.document_core().accessibility().get() {
        state.kept.borrow_mut().forget_records();
    }
}

/// Drops the records that a new style of `element` could alter, for a document whose tree an assistive technology
/// consumes.
pub(crate) fn invalidate_after_style_change(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let Some(state) = element.document_core().accessibility().get() else {
        return;
    };
    let records = &mut state.kept.borrow_mut().records;
    if records.is_empty() {
        return;
    }
    let mut drop_record = |node: NodeRef| {
        if let Some(id) = unique_id_if_named(main_thread, node) {
            records.remove(&id);
        }
    };

    // NB: A style change can change the states an element reports (the ones its style follows through pseudo-classes,
    //     like :checked), and the formatting its text reports.
    drop_record(element);
    for child in element
        .children()
        .filter(|child| child.class_id().is_a(NodeClassId::Text))
    {
        drop_record(child);
    }

    // NB: And an element in a shadow tree can be part of how its host presents its value (a range input's slider,
    //     e.g.).
    let host_of = |node: NodeRef| Some(node.root()).filter(|root| root.is_shadow_root())?.host();
    for host in core::iter::successors(host_of(element), |&host| host_of(host)) {
        drop_record(host);
    }
}
