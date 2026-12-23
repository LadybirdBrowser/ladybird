/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document remembers for its accessibility tree: which elements its ARIA attributes refer to, and, while an
//! assistive technology consumes the tree, what each node's data holds, from one build of the tree to the next, until a
//! change could alter it. The document's core allocates a DocumentAccessibility once something asks for one, which most
//! documents never see.

use core::cell::Cell;
use core::cell::RefCell;
use core::ffi::c_void;
use std::collections::HashMap;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use ak::Utf16FlyString;
use ak::Utf16String;
use libwebcommon_rust::infra::strings::split_on_ascii_whitespace;

use crate::dom::element::as_element;
use crate::dom::element::is_custom;
use crate::dom::hooks;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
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
use crate::dom::tree_version::dom_tree_version;
use crate::html::accessibility_changes::ChangeTracker;
use crate::html::accessibility_data::KeptNodeData;
use crate::html::accessibility_data::PackedTextGeometry;
use crate::html::accessibility_data::TextStyle;
use crate::html::accessibility_testing::TrackedTree;
use crate::html::attr_associated::ReflectedElementsAttribute;
use crate::html::attr_associated::ReflectedTarget;
use crate::html::attr_associated::with_explicitly_set_attr_elements;
use crate::html::label::is_labelable;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::attribute;
use crate::layout::inline_content::InlineContent;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The elements that the aria-labelledby and aria-describedby attributes of one tree refer to, as of a version of the
/// tree.
struct ElementsReferencedFromAria {
    dom_tree_version: u64,
    ids: HashSet<Utf16FlyString>,
    /// The unique ids of the elements set through ariaLabelledByElements and ariaDescribedByElements.
    explicitly_set_elements: HashSet<i64>,
}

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

struct Record {
    data: KeptNodeData,
    version: u64,
    text_geometry: Option<Box<KeptTextGeometry>>,
}

/// What is kept of the nodes of the tree from one build to the next, by their unique IDs. Every record and geometry
/// kept gets a new version, so the same version means the same data.
#[derive(Default)]
struct KeptData {
    texts: HashMap<i64, AccessibleText>,
    // The elements whose kept text can depend on nodes other than their inclusive ancestors and descendants: on label
    // elements, on the elements whose IDs `ids_referenced_by_texts` holds, or on any node.
    texts_depending_on_labels: HashSet<i64>,
    texts_depending_on_referenced_ids: HashSet<i64>,
    texts_depending_on_any_node: HashSet<i64>,
    ids_referenced_by_texts: HashSet<Utf16FlyString>,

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
    /// By the unique id of the root of the tree.
    elements_referenced_from_aria: RefCell<HashMap<i64, ElementsReferencedFromAria>>,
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

fn elements_referenced_from_aria(main_thread: &mut MainThread<'_>, root: NodeRef) -> ElementsReferencedFromAria {
    let document = root.document();
    let mut entry = ElementsReferencedFromAria {
        dom_tree_version: dom_tree_version(root),
        ids: HashSet::new(),
        explicitly_set_elements: HashSet::new(),
    };
    let mut next = Some(root);
    while let Some(node) = next {
        next = node.next_in_subtree(root);
        if !node.is_element() {
            continue;
        }
        for reference in [
            ReflectedElementsAttribute::AriaLabelledBy,
            ReflectedElementsAttribute::AriaDescribedBy,
        ] {
            let ids = attribute(as_element(main_thread, node), reference.local_name().raw_identity());
            if let Some(ids) = ids {
                for id in split_on_ascii_whitespace(ids.units()) {
                    let referenced = get_an_element_by_id(document, id);
                    if let Some(id) = referenced.and_then(|element| as_element(main_thread, element).id()) {
                        entry.ids.insert(id.to_fly_string());
                    }
                }
            }
            // NB: Elements set through ariaLabelledByElements and ariaDescribedByElements are referenced too.
            with_explicitly_set_attr_elements(node, ReflectedTarget::Element, reference, |elements| {
                for element in elements {
                    entry.explicitly_set_elements.insert(unique_id(main_thread, element));
                }
            });
        }
    }
    entry
}

/// Whether an aria-labelledby or aria-describedby in the tree of `element` refers to it.
pub(crate) fn is_referenced_from_aria(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let document = element.document();
    let root = element.root();
    let root_id = unique_id(main_thread, root);
    let entries = &document
        .document_core()
        .accessibility()
        .ensure()
        .elements_referenced_from_aria;
    // OPTIMIZATION: A document finds the elements that the attributes of a tree refer to once per change to the tree.
    let is_current = entries
        .borrow()
        .get(&root_id)
        .is_some_and(|entry| entry.dom_tree_version == dom_tree_version(root));
    if !is_current {
        let entry = elements_referenced_from_aria(main_thread, root);
        let mut entries = entries.borrow_mut();
        // NB: The entries of trees that are gone go when the map would grow, so that finding them stays amortized.
        if entries.len() == entries.capacity() {
            entries.retain(|&id, _| node_from_unique_id(main_thread, id).is_some());
        }
        entries.insert(root_id, entry);
    }
    let entries = entries.borrow();
    let entry = &entries[&root_id];
    unique_id_if_named(main_thread, element).is_some_and(|id| entry.explicitly_set_elements.contains(&id))
        || as_element(main_thread, element)
            .id()
            .is_some_and(|id| entry.ids.contains(&id.to_fly_string()))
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

    fn drop_text_and_record(&mut self, id: i64) {
        self.texts.remove(&id);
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
    fn drop_dependents(&mut self, main_thread: &mut MainThread<'_>, ids: HashSet<i64>) {
        for id in ids {
            self.drop_text_and_record(id);
            if let Some(dependent) = node_from_unique_id(main_thread, id) {
                self.drop_records_of_subtree(main_thread, dependent);
            }
        }
    }

    fn references_id_of(&self, main_thread: &MainThread<'_>, element: NodeRef) -> bool {
        !self.ids_referenced_by_texts.is_empty()
            && as_element(main_thread, element)
                .id()
                .is_some_and(|id| self.ids_referenced_by_texts.contains(&id.to_fly_string()))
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
        self.kept.borrow().texts.get(&id).cloned()
    }

    /// The unique ID of each element whose name and description are kept, with them.
    pub(crate) fn texts(&self) -> Vec<(i64, AccessibleText)> {
        let kept = self.kept.borrow();
        kept.texts.iter().map(|(&id, text)| (id, text.clone())).collect()
    }

    pub(crate) fn keep_text(&self, main_thread: &mut MainThread<'_>, element: NodeRef, text: AccessibleText) {
        let id = unique_id(main_thread, element);
        let kept = &mut *self.kept.borrow_mut();
        kept.texts.insert(id, text);

        // NB: An element's name and description can come from nodes other than its inclusive ancestors and descendants.
        //     A labelable element's come from its label elements.
        if is_labelable(element) {
            kept.texts_depending_on_labels.insert(id);
        }

        // NB: An element's come from the elements it references by ID with aria-labelledby or aria-describedby. And the
        //     elements set through element reflection or ElementInternals can be anywhere, so the text goes on any
        //     change at all.
        let mut depends_on_any_node = is_custom(element);
        for reference in [
            ReflectedElementsAttribute::AriaLabelledBy,
            ReflectedElementsAttribute::AriaDescribedBy,
        ] {
            let ids = attribute(as_element(main_thread, element), reference.local_name().raw_identity());
            for id_reference in ids.iter().flat_map(|ids| split_on_ascii_whitespace(ids.units())) {
                kept.ids_referenced_by_texts
                    .insert(Utf16FlyString::from_utf16(&code_units(id_reference)));
                kept.texts_depending_on_referenced_ids.insert(id);
            }
            depends_on_any_node |=
                with_explicitly_set_attr_elements(element, ReflectedTarget::Element, reference, |_| ()).is_some();
        }
        if depends_on_any_node {
            kept.texts_depending_on_any_node.insert(id);
        }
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
    labels: bool,
    referenced_ids: bool,
    table_structure: bool,
    base_url: bool,
    legend: bool,
}

impl Touched {
    /// Notes an element that is inserted or removed.
    fn note_element(&mut self, main_thread: &MainThread<'_>, kept: &KeptData, element: NodeRef) {
        self.labels |= is_labelable(element);
        self.referenced_ids |= kept.references_id_of(main_thread, element);
        match element.class_id() {
            NodeClassId::HTMLLabelElement => self.labels = true,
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
            touched.labels |= ancestor.class_id() == NodeClassId::HTMLLabelElement;
            touched.referenced_ids |= kept.references_id_of(main_thread, ancestor);
        }
        next = flat_tree_parent(ancestor).or_else(|| ancestor.parent_or_shadow_host());
    }

    if attribute_name != 0 {
        let is_any_of = |names: &[usize]| names.contains(&attribute_name);
        // NB: Changing an ID or a label's for attribute can change which element a label or a reference goes to.
        if is_any_of(&[ak::fly_string_raw!("id"), ak::fly_string_raw!("for")]) {
            touched.labels = true;
            touched.referenced_ids = true;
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

    // NB: And so can inserting or removing a label, a labelable element, or an element with a referenced ID.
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
            kept.texts_depending_on_labels.remove(&id);
            kept.texts_depending_on_referenced_ids.remove(&id);
            kept.texts_depending_on_any_node.remove(&id);
        }
        if descendant.is_element() {
            touched.note_element(main_thread, kept, descendant);
        }
    }

    if touched.labels {
        let dependents = core::mem::take(&mut kept.texts_depending_on_labels);
        kept.drop_dependents(main_thread, dependents);
    }
    if touched.referenced_ids {
        let dependents = core::mem::take(&mut kept.texts_depending_on_referenced_ids);
        kept.drop_dependents(main_thread, dependents);
        kept.ids_referenced_by_texts.clear();
    }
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

/// Drops what is kept for the accessibility tree that a change to `node` could alter, for a document whose tree an
/// assistive technology consumes.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_invalidate(node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, node) = unsafe { main_thread_and_node(node) };
    invalidate_node(&mut main_thread, node);
}

/// Drops the records of every node of `document`, for a change that could alter any of them.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_forget_records(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    if let Some(state) = document.document_core().accessibility().get() {
        state.kept.borrow_mut().forget_records();
    }
}

/// Drops the records that a new style of `element` could alter, for a document whose tree an assistive technology
/// consumes.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_invalidate_after_style_change(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    let main_thread = &mut main_thread;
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
