/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Collections, HTMLCollection and NodeList objects: their state, the walks that find the nodes that live ones
//! represent, and their filters.
//! https://dom.spec.whatwg.org/#concept-collection
//!
//! A collection represents the nodes under its root that its filter matches, in tree order. It remembers the last node
//! it reached by index, its cursor, and the number of nodes it represents once it has counted them, and walks from the
//! cursor, the start or the end to the node it is asked for. Asking for the nodes in turn so costs one step of the walk
//! each. Once it is asked for a node more than a step from the cursor, the first node and the last node, it also
//! remembers the list of its nodes, so that asking for them in any order costs no walk at all. The childNodes
//! and children collections also remember the list for repeated full walks.
//!
//! What a collection remembers holds while the versions it was found at are the current ones, see CollectionValidity.
//! The collection holds the nodes it remembers weakly, and reads none of them once the versions changed or the heap
//! has collected garbage since it last found the versions current. Nothing frees a node between two garbage
//! collections, so the nodes it does read are alive whatever the versions say.
//!
//! A static collection represents the nodes it was made with, which it keeps alive, and has no root.
//!
//! The collections themselves are cells of the Rust bindings, which the caller keeps alive.

pub mod page_snapshot;

use core::cell::Cell;
use core::cell::RefCell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::hash::Hash;
use core::marker::PhantomData;
use core::marker::PhantomPinned;
use core::mem::offset_of;
use core::ops::{ControlFlow, Range};
use core::ptr::NonNull;

use std::collections::HashMap;

use ak::Utf16FlyString;
use ak::Utf16StringUnits;
use indexmap::IndexMap;
use libgc_api::Trace;
use libgc_api::Visitor;
use libgc_api::WeakImpl;
use libgc_api::member::store_member;
use libgc_api::visitor::EdgeStores;
use libsnapshot_rust::Snapshot;
use libwebcommon_rust::infra::strings::split_on_ascii_whitespace;

use super::child_index::element_children_stamp;
use super::element::{Element, as_element};
use super::node::NodeCell;
use super::node::heap_region_base;
use super::node_class::NodeClassId;
use super::node_core::COLLECTION_ATTRIBUTE_TYPE_COUNT;
use super::node_core::NodeMember;
use super::node_object_hooks;
use super::node_ref::NodeRef;
use super::rare_extras::ensure_rare_extras;
use super::rare_extras::rare_extras;
use super::strings::FlyStringField;
use super::strings::equals_ignoring_ascii_case;
use super::strings::units_equal;
use super::tree_version::dom_tree_version;
use super::tree_version::last_garbage_collection_stamp;
use super::tree_version::last_stamp;
use super::tree_version::take_next_stamp;
use crate::css::thin_slice::ThinSlice;
use crate::html::all_collection;
use crate::html::all_collection::non_empty_id;
use crate::html::all_collection::non_empty_name;
use crate::html::form;
use crate::html::form_owner::associated_elements;
use crate::html::form_owner::is_listed;
use crate::html::label;
use crate::html::named_properties;
use crate::html::option;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::table;
use crate::stage::MainThread;

super::trace::fields_without_cells!(
    ChildWalk,
    CollectionAttributeType,
    CollectionFilter,
    CollectionScope,
    CollectionValidity
);

crate::stage::main_thread_ffi_entries!(without_host);

/// Where the cells of HTMLCollection, NodeList and the interfaces that inherit from them hold their Collection, in bytes
/// from their start, which html_collection.rs and node_list.rs in the Rust bindings assert.
pub const COLLECTION_OFFSET: usize = 24;

/// The length of a collection that has not counted its nodes since they last changed.
pub const COLLECTION_LENGTH_UNKNOWN: u32 = u32::MAX;

/// The collection represents nodes of any type that its filter matches, as a live NodeList does, rather than only
/// elements, as an HTMLCollection does.
pub const COLLECTION_OF_NODES: u8 = 1 << 0;
/// The ClassNames filter compares classes without their ASCII case, for a document in quirks mode.
pub const COLLECTION_IN_QUIRKS_MODE: u8 = 1 << 1;
/// The collection represents the nodes of its list, which never change.
pub const COLLECTION_IS_STATIC: u8 = 1 << 2;

/// Which nodes a collection's filter matches, of those its scope and type allow.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Snapshot)]
pub enum CollectionFilter {
    /// All of them.
    All,
    /// The elements whose qualified name is the name.
    QualifiedName,
    /// The elements in the HTML namespace whose qualified name is the other name, which is the name in ASCII lowercase,
    /// and the other elements whose qualified name is the name.
    QualifiedNameInHtmlDocument,
    /// The elements whose local name is the name.
    LocalName,
    /// The elements whose namespace is the name, or the null namespace where there is no name.
    Namespace,
    /// The elements whose namespace is the name, or the null namespace where there is no name, and whose local name is
    /// the other name.
    NamespaceAndLocalName,
    /// The elements that have every class of the class names, of which there is at least one.
    ClassNames,
    /// The area elements, which the areas attribute of a map element matches.
    /// https://html.spec.whatwg.org/multipage/image-maps.html#dom-map-areas
    AreaElements,
    /// The option elements, which the options attribute of a datalist element matches.
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-datalist-options
    OptionElements,
    /// The tr elements, which the rows attribute of a table section matches among its children.
    /// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-rows
    RowElements,
    /// The td and th elements, which the cells attribute of a tr element matches among its children.
    /// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-cells
    CellElements,
    /// The elements whose local name is "tbody", which the tBodies attribute of a table matches among its children.
    /// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tbodies
    TBodyElements,
    /// The rows of a table, in the order of its rows collection rather than in tree order, see html/table.rs.
    /// https://html.spec.whatwg.org/multipage/tables.html#dom-table-rows
    TableRows,
    /// The listed elements, which the elements attribute of a fieldset element matches.
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-fieldset-elements
    ListedElements,
    /// The option elements whose cached nearest ancestor select element is the root, which the options attribute of a
    /// select element matches.
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-options
    SelectOptions,
    /// The option elements whose cached nearest ancestor select element is the root and whose selectedness is true,
    /// which the selectedOptions attribute of a select element matches.
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedoptions
    SelectedOptions,
    /// No element, which the applets attribute of a document matches.
    /// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-applets
    NoElements,
    /// The a elements with name attributes, which the anchors attribute of a document matches.
    /// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-anchors
    NamedAnchorElements,
    /// The img elements, which the images attribute of a document matches.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-images
    ImageElements,
    /// The embed elements, which the embeds and plugins attributes of a document match.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-embeds
    EmbedElements,
    /// The a elements and area elements with href attributes, which the links attribute of a document matches.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-links
    LinkElements,
    /// The form elements, which the forms attribute of a document matches.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-forms
    FormElements,
    /// The script elements, which the scripts attribute of a document matches.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-scripts
    ScriptElements,
    /// The label elements.
    LabelElements,
    /// The label elements in the tree of the root whose labeled control is the root, which the labels attribute of a
    /// labelable element matches.
    /// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels
    LabelsOfElement,
    /// The form controls of the root, which the elements attribute of a form element matches.
    /// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
    FormControls,
    /// The form controls of the root, a form element, whose id or name attribute is the name.
    /// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
    NamedFormControls,
    /// The img elements whose form owner is the root and whose id or name attribute is the name.
    /// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
    NamedFormImages,
    /// The HTML elements whose name attribute is the name, which the getElementsByName() method of a document matches.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-getelementsbyname
    ElementsByName,
    /// The "all"-named elements whose name attribute is the name, and the elements whose ID is the name.
    /// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-named
    AllNamedElements,
    /// The named elements of a document with the name.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem-filter
    NamedElementsOfDocument,
    /// The elements among the named objects of a window with the name.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-nameditem-filter
    NamedElementsOfWindow,
}

impl CollectionFilter {
    /// The scope of the collection with this filter that its root keeps, see CachedCollections.
    pub const fn scope_of_cached_collection(self) -> CollectionScope {
        match self {
            Self::RowElements | Self::CellElements | Self::TBodyElements => CollectionScope::Children,
            _ => CollectionScope::Descendants,
        }
    }

    /// Whether a collection with the filter finds its nodes other than by walking its scope, and so keeps their list.
    #[inline(always)]
    const fn finds_nodes_in_own_order(self) -> bool {
        matches!(
            self,
            Self::TableRows
                | Self::LabelsOfElement
                | Self::FormControls
                | Self::NamedFormControls
                | Self::NamedFormImages
        )
    }

    /// The state other than the tree that the filter reads.
    const fn attribute_type(self) -> CollectionAttributeType {
        match self {
            Self::ClassNames => CollectionAttributeType::Class,
            Self::NamedAnchorElements => CollectionAttributeType::Name,
            Self::AllNamedElements | Self::NamedElementsOfDocument | Self::NamedElementsOfWindow => {
                CollectionAttributeType::IdOrName
            }
            Self::LinkElements => CollectionAttributeType::Href,
            Self::ListedElements
            | Self::LabelsOfElement
            | Self::FormControls
            | Self::NamedFormControls
            | Self::NamedFormImages => CollectionAttributeType::FormControls,
            Self::SelectedOptions => CollectionAttributeType::OptionSelectedness,
            _ => CollectionAttributeType::None,
        }
    }
}

/// https://dom.spec.whatwg.org/#concept-collection
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionScope {
    /// The children of the root.
    Children,
    /// The descendants of the root.
    Descendants,
}

/// Which changes make a collection find its nodes again.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionValidity {
    /// A change to the children of any node of the root's node document that adds or removes an element, or a change
    /// to an attribute that the collection's attribute type counts.
    ElementTree,
    /// A change to the children of the root that adds or removes an element, as child_index::element_children_stamp()
    /// tells them, or a change to an attribute that the collection's attribute type counts, for a collection of
    /// elements whose scope is the root's children.
    ElementChildren,
    /// A change to the children of any node of the root's node document.
    NodeTree,
    /// Any change to the tree the root is in, as its DOM tree version counts them, or to the children of any node of the
    /// root's node document.
    DomTree,
}

/// The state other than the tree that a collection's filter reads. DocumentCore keeps the stamp of the last change to
/// each but None.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionAttributeType {
    None,
    Class,
    Name,
    IdOrName,
    Href,
    /// The type attributes, the form owners, and which elements are form-associated custom elements.
    FormControls,
    /// The selectedness of the option elements.
    OptionSelectedness,
}

impl CollectionAttributeType {
    /// The index of the stamp in DocumentCore, for any type but None.
    const fn index(self) -> usize {
        self as usize - 1
    }
}

// NB: Compiled code reads the list as a pointer to its nodes, or null.
const _: () = assert!(size_of::<Cell<Option<ThinSlice<NodeMember>>>>() == size_of::<*const NodeMember>());

const _: () = assert!(CollectionAttributeType::OptionSelectedness.index() + 1 == COLLECTION_ATTRIBUTE_TYPE_COUNT);

/// How childNodes or children was last indexed.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildWalk {
    None,
    /// The cursor has advanced in order from the first child.
    Sequential,
    /// The children changed after a full walk. Remember them if another walk starts.
    Repeat,
}

/// What a collection represents, and what it remembers of that.
#[repr(C)]
pub struct CollectionCore {
    /// https://dom.spec.whatwg.org/#concept-collection
    root: NodeMember,
    /// The last node the collection reached by index, or null for none. The collection holds it weakly, see the module.
    cursor: NodeMember,
    /// The index of the cursor.
    cursor_index: Cell<u32>,
    /// The number of nodes the collection represents, or COLLECTION_LENGTH_UNKNOWN.
    length: Cell<u32>,
    /// The tree version the cursor and the length were found at, or for CollectionValidity::ElementChildren the stamp
    /// of the root's element children, see CollectionValidity.
    tree_version: Cell<u64>,
    /// The version of the collection's attribute type the cursor and the length were found at, or for
    /// CollectionValidity::DomTree the later of it and the node tree version.
    attribute_version: Cell<u64>,
    /// The last stamp handed out when the versions were last found current, which tells that they still are while no
    /// version has taken a stamp since.
    stamp: Cell<u64>,
    filter: CollectionFilter,
    scope: CollectionScope,
    validity: CollectionValidity,
    attribute_type: CollectionAttributeType,
    /// The COLLECTION_* flags.
    flags: u8,
    child_walk: Cell<ChildWalk>,
    /// The nodes the collection represents, or null where it remembers no list of them or represents none. The list
    /// knows how many nodes it has, whatever `length` says. The collection holds its nodes weakly unless it is static,
    /// see the module.
    list: Cell<Option<ThinSlice<NodeMember>>>,
}

// SAFETY: Visits the root in place, and the nodes of a static collection in the list that it owns, which never changes.
unsafe impl Trace for CollectionCore {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.root.trace(visitor);
        if self.is_static()
            && let Some(list) = self.list()
        {
            for node in list {
                // SAFETY: See above.
                unsafe { visitor.visit_owned_member(node) };
            }
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: new_static() fills the list of a static collection before it is in a cell. Other collections do not
        //         keep the nodes of theirs alive.
        let list = unsafe { EdgeStores::assume_immutable() };
        EdgeStores::of_parts([EdgeStores::of_field(|core: &Self| &core.root), list])
    }
}

/// The names a filter compares with.
#[derive(Default)]
pub struct CollectionNames {
    /// The name the filter compares with, see CollectionFilter.
    pub name: Option<Utf16FlyString>,
    /// The other name the filter compares with, see CollectionFilter.
    pub other_name: Option<Utf16FlyString>,
    /// The classes the ClassNames filter looks for.
    pub class_names: Box<[Utf16FlyString]>,
}

/// The first element with each of the supported property names of a collection, in the order of the names. The elements
/// are in the list of the collection or in its tree, see the module, while the versions are current, and alive until
/// the next garbage collection.
/// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
struct NamedElements {
    elements: IndexMap<Utf16FlyString, NodeMember>,
    tree_version: u64,
    attribute_version: u64,
    /// The stamp of the last change to an id or name attribute in the document.
    id_or_name_version: u64,
    /// The stamp of the last garbage collection before the elements were found.
    garbage_collection_stamp: u64,
}

/// The HTMLCollection or NodeList that a cell holds.
#[derive(Trace)]
#[repr(C)]
pub struct Collection {
    core: CollectionCore,
    #[gc(untraced)]
    names: CollectionNames,
    /// NB: A Cell rather than a RefCell, which would add a borrow flag to every collection: with_named_elements() takes
    ///     the box out while it uses it.
    #[gc(untraced = "the collection holds its elements weakly")]
    named_elements: Cell<Option<Box<NamedElements>>>,
}

impl Collection {
    /// A collection rooted at `root`.
    ///
    /// # Safety
    ///
    /// The root must be live, and the call must be made on the main thread.
    pub unsafe fn new(
        root: &NodeCell,
        scope: CollectionScope,
        filter: CollectionFilter,
        flags: u8,
        names: CollectionNames,
    ) -> Self {
        // SAFETY: Guaranteed by the caller.
        let (_, root) = unsafe { main_thread_and_node(root) };
        Self {
            core: CollectionCore::new(Some(root), scope, filter, flags),
            names,
            named_elements: Cell::new(None),
        }
    }

    /// A static collection of `nodes`.
    ///
    /// # Safety
    ///
    /// The nodes must be live, the call must be made on the main thread, and nothing may collect garbage before the
    /// collection is in the cell that keeps it alive.
    pub unsafe fn new_static<'a>(nodes: impl ExactSizeIterator<Item = &'a NodeCell>) -> Self {
        // SAFETY: Guaranteed by the caller.
        let main_thread = unsafe { main_thread() };
        let core = CollectionCore::new(
            None,
            CollectionScope::Children,
            CollectionFilter::All,
            COLLECTION_OF_NODES | COLLECTION_IS_STATIC,
        );
        core.set_list(
            nodes
                .map(|node| NodeMember::new(NodeRef::from_cell(node, &main_thread).pointer()))
                .collect(),
        );
        Self {
            core,
            names: CollectionNames::default(),
            named_elements: Cell::new(None),
        }
    }

    /// How much memory the list of a static collection takes. A live collection forgets its list as the tree changes.
    pub fn external_memory_size(&self) -> usize {
        match self.core.is_static() {
            true => self.core.stored_list().map_or(0, ThinSlice::heap_bytes),
            false => 0,
        }
    }

    /// https://dom.spec.whatwg.org/#concept-collection
    #[inline(always)]
    pub(crate) fn root(&self) -> NodeRef {
        self.core.root()
    }

    /// None for a static list, which is of no node.
    pub fn root_unless_static(&self) -> Option<NodeRef> {
        (!self.core.is_static()).then(|| self.root())
    }
}

impl CollectionCore {
    // The fields the direct indexed getters use, relative to the collection's cell.
    pub const LENGTH_OFFSET: usize = COLLECTION_OFFSET + offset_of!(Self, length);
    pub const ITEMS_OFFSET: usize = COLLECTION_OFFSET + offset_of!(Self, list);
    pub const ITEMS_LENGTH_OFFSET: i32 = ThinSlice::<NodeMember>::LENGTH_OFFSET_FROM_ELEMENTS;
    pub const CURSOR_OFFSET: usize = COLLECTION_OFFSET + offset_of!(Self, cursor);
    pub const CURSOR_INDEX_OFFSET: usize = COLLECTION_OFFSET + offset_of!(Self, cursor_index);
    pub const STAMP_OFFSET: usize = COLLECTION_OFFSET + offset_of!(Self, stamp);
    pub const FLAGS_OFFSET: usize = COLLECTION_OFFSET + offset_of!(Self, flags);

    fn new(root: Option<NodeRef>, scope: CollectionScope, filter: CollectionFilter, flags: u8) -> Self {
        let is_of_nodes = flags & COLLECTION_OF_NODES != 0;
        let validity = match (is_of_nodes, scope, filter) {
            (true, CollectionScope::Children, CollectionFilter::All) => CollectionValidity::NodeTree,
            (true, ..) => CollectionValidity::DomTree,
            (false, CollectionScope::Children, _) => CollectionValidity::ElementChildren,
            (false, CollectionScope::Descendants, _) => CollectionValidity::ElementTree,
        };
        Self {
            root: root.map_or(NodeMember::null(), |root| NodeMember::new(root.pointer())),
            cursor: NodeMember::null(),
            cursor_index: Cell::new(0),
            length: Cell::new(COLLECTION_LENGTH_UNKNOWN),
            tree_version: Cell::new(0),
            attribute_version: Cell::new(0),
            stamp: Cell::new(0),
            filter,
            scope,
            validity,
            attribute_type: filter.attribute_type(),
            flags,
            child_walk: Cell::new(ChildWalk::None),
            list: Cell::new(None),
        }
    }

    #[inline(always)]
    fn is_static(&self) -> bool {
        self.flags & COLLECTION_IS_STATIC != 0
    }

    /// The childNodes or children collection.
    fn is_child_collection(&self) -> bool {
        self.filter == CollectionFilter::All && self.scope == CollectionScope::Children
    }

    #[inline(always)]
    fn root(&self) -> NodeRef {
        // SAFETY: A collection keeps its root alive.
        unsafe { NodeRef::from_member(&self.root) }.expect("a live collection has a root")
    }

    #[inline(always)]
    fn cursor(&self) -> Option<(NodeRef, u32)> {
        // SAFETY: The cursor is only read once the versions are found current, and no garbage has been collected since
        //         the collection last found them so, so it is alive, see the module.
        let cursor = unsafe { NodeRef::from_member(&self.cursor) }?;
        Some((cursor, self.cursor_index.get()))
    }

    #[inline(always)]
    fn set_cursor(&self, node: NodeRef, index: u32) {
        self.cursor.set(Some(node.pointer()));
        self.cursor_index.set(index);
    }

    /// The list the collection keeps, if it keeps one, which it never does for no nodes.
    #[inline(always)]
    fn stored_list(&self) -> Option<&ThinSlice<NodeMember>> {
        // SAFETY: Only set_list() and free_list() write the list, and no caller holds on to it across either.
        unsafe { &*self.list.as_ptr() }.as_ref()
    }

    /// The nodes the collection represents, where it remembers the list of them.
    #[inline(always)]
    fn list(&self) -> Option<&[NodeMember]> {
        match self.stored_list() {
            Some(list) => Some(list),
            None if self.length.get() == 0 => Some(&[]),
            None => None,
        }
    }

    /// Remembers `nodes` as the list of the nodes the collection represents, and their number as its length.
    fn set_list(&self, nodes: Vec<NodeMember>) {
        self.child_walk.set(ChildWalk::None);
        let length = u32::try_from(nodes.len())
            .ok()
            .filter(|&length| length != COLLECTION_LENGTH_UNKNOWN)
            .expect("a collection represents fewer nodes than COLLECTION_LENGTH_UNKNOWN");
        self.length.set(length);
        // NB: Compiled code finds the length of the list next to its nodes, which a list of none does not have.
        self.list.set((length != 0).then(|| nodes.into_iter().collect()));
    }

    /// Forgets the cursor, the length and the list, which no longer hold.
    #[inline(always)]
    fn forget_nodes(&self) {
        let had_list = self.free_list();
        // Check only the old indices, as the nodes they described may already be gone.
        let length = self.length.get();
        let walked = self.is_child_collection()
            && length > 1
            && length != COLLECTION_LENGTH_UNKNOWN
            && (had_list || (self.child_walk.get() == ChildWalk::Sequential && self.cursor_index.get() == length - 1));
        self.child_walk
            .set(if walked { ChildWalk::Repeat } else { ChildWalk::None });
        self.cursor.set(None);
        self.cursor_index.set(0);
        self.length.set(COLLECTION_LENGTH_UNKNOWN);
    }

    /// Remembers `length` as the number of nodes a walk past the last one counted. A list of another length does not
    /// hold, so the collection forgets it.
    #[inline(always)]
    fn set_counted_length(&self, length: u32) {
        if self.length.get() != length {
            self.free_list();
        }
        self.length.set(length);
    }

    /// Frees the list of nodes, and answers whether there was one.
    #[inline(always)]
    fn free_list(&self) -> bool {
        self.list.take().is_some()
    }

    /// The versions a collection's nodes would be found at now, see CollectionValidity.
    #[inline(always)]
    fn current_versions(&self) -> (u64, u64) {
        let root = self.root();
        match self.validity {
            CollectionValidity::ElementTree => (
                root.document_core().element_tree_version(),
                self.attribute_version_now(root),
            ),
            CollectionValidity::ElementChildren => (element_children_stamp(root), self.attribute_version_now(root)),
            CollectionValidity::NodeTree => (root.document_core().node_tree_version(), 0),
            CollectionValidity::DomTree => (
                dom_tree_version(root),
                root.document_core()
                    .node_tree_version()
                    .max(self.attribute_version_now(root)),
            ),
        }
    }

    /// The version of the attributes of the collection's attribute type in the node document of `root`, or 0 where its
    /// filter reads none.
    #[inline(always)]
    fn attribute_version_now(&self, root: NodeRef) -> u64 {
        match self.attribute_type {
            CollectionAttributeType::None => 0,
            attribute_type => root
                .document_core()
                .collection_attribute_version(attribute_type.index()),
        }
    }

    /// Whether the versions the cursor and the length were found at are the current ones, see CollectionValidity.
    #[inline(always)]
    fn versions_are_current(&self, main_thread: &MainThread<'_>) -> bool {
        let last_stamp = last_stamp(main_thread);
        if self.stamp.get() == last_stamp {
            return true;
        }
        if !self.versions_were_found_current(main_thread) {
            return false;
        }
        self.stamp.set(last_stamp);
        true
    }

    #[inline(never)]
    fn versions_were_found_current(&self, main_thread: &MainThread<'_>) -> bool {
        if self.is_static() {
            return true;
        }
        // NB: The collection does not keep its cursor or the nodes of its list alive, so it forgets them once garbage
        //     has been collected, see the module.
        if self.stamp.get() < last_garbage_collection_stamp(main_thread) {
            return false;
        }
        self.versions_match()
    }

    /// Whether the versions of a live collection are the current ones, whenever it last found them so.
    fn versions_match(&self) -> bool {
        let root = self.root();
        let document = root.document_core();
        match self.validity {
            CollectionValidity::ElementTree => {
                self.tree_version.get() == document.element_tree_version()
                    && self.attribute_version.get() == self.attribute_version_now(root)
            }
            CollectionValidity::ElementChildren => {
                self.tree_version.get() == element_children_stamp(root)
                    && self.attribute_version.get() == self.attribute_version_now(root)
            }
            CollectionValidity::NodeTree => self.tree_version.get() == document.node_tree_version(),
            CollectionValidity::DomTree => {
                self.tree_version.get() == dom_tree_version(root)
                    && self.attribute_version.get()
                        == document.node_tree_version().max(self.attribute_version_now(root))
            }
        }
    }

    /// Brings the versions up to date, and forgets the cursor and the length if they changed. Answers whether the
    /// nodes the collection found still hold.
    #[inline(always)]
    fn validate(&self, main_thread: &MainThread<'_>) -> bool {
        if self.versions_are_current(main_thread) {
            return true;
        }
        self.reset_for_current_versions(main_thread);
        false
    }

    #[inline(never)]
    fn reset_for_current_versions(&self, main_thread: &MainThread<'_>) {
        let (tree_version, attribute_version) = self.current_versions();
        self.tree_version.set(tree_version);
        self.attribute_version.set(attribute_version);
        self.stamp.set(last_stamp(main_thread));
        self.forget_nodes();
    }
}

/// The start of the cell of an HTMLCollection or a NodeList, or of an object of an interface that inherits from one.
#[repr(C)]
pub struct CollectionCell {
    // NB: The cell's state changes behind shared references to it.
    _opaque: UnsafeCell<[u8; 0]>,
    _not_send_sync_or_unpin: PhantomData<(*mut u8, PhantomPinned)>,
}

impl CollectionCell {
    #[inline(always)]
    pub(crate) fn collection(&self) -> &Collection {
        // SAFETY: Every such cell holds its collection there, see COLLECTION_OFFSET.
        unsafe {
            &*core::ptr::from_ref(self)
                .byte_add(COLLECTION_OFFSET)
                .cast::<Collection>()
        }
    }
}

/// Whether `element` has the class `class_name`, compared without its ASCII case where `ignoring_ascii_case` says so.
#[inline(always)]
fn has_class(element: Element<'_>, class_name: &Utf16FlyString, ignoring_ascii_case: bool) -> bool {
    if ignoring_ascii_case {
        return has_class_ignoring_ascii_case(element, class_name);
    }
    let class_name = class_name.raw_identity();
    for class in element.classes() {
        if class.raw_identity() == class_name {
            return true;
        }
    }
    false
}

#[inline(never)]
fn has_class_ignoring_ascii_case(element: Element<'_>, class_name: &Utf16FlyString) -> bool {
    element
        .classes()
        .iter()
        .any(|class| equals_ignoring_ascii_case(class.units(), class_name.as_units()))
}

/// Whether `namespace` is the name of the filter of a collection, or both are null.
#[inline(always)]
fn is_namespace(namespace: Option<&FlyStringField>, name: Option<&Utf16FlyString>) -> bool {
    namespace.map(FlyStringField::raw_identity) == name.map(Utf16FlyString::raw_identity)
}

/// Whether `collection`, which finds its nodes by walking its scope, represents `node`, which is in its scope.
#[inline(always)]
fn matches(main_thread: &MainThread<'_>, collection: &Collection, node: NodeRef) -> bool {
    let core = &collection.core;
    if core.flags & COLLECTION_OF_NODES == 0 && !node.is_element() {
        return false;
    }
    let element = || as_element(main_thread, node);
    let names = &collection.names;
    let name = || names.name.as_ref().expect("the filter has a name");
    let other_name = || names.other_name.as_ref().expect("the filter has another name");
    let qualified_name = || element().core().qualified_name().as_string().raw_identity();
    match core.filter {
        CollectionFilter::All => true,
        CollectionFilter::QualifiedName => qualified_name() == name().raw_identity(),
        CollectionFilter::QualifiedNameInHtmlDocument => {
            // NB: An element is in the HTML namespace exactly when it is an HTMLElement.
            let is_html = node.class_id().is_a(NodeClassId::HTMLElement);
            qualified_name() == if is_html { other_name() } else { name() }.raw_identity()
        }
        CollectionFilter::LocalName => element().local_name().raw_identity() == name().raw_identity(),
        CollectionFilter::Namespace => is_namespace(element().namespace(), names.name.as_ref()),
        CollectionFilter::NamespaceAndLocalName => {
            is_namespace(element().namespace(), names.name.as_ref())
                && element().local_name().raw_identity() == other_name().raw_identity()
        }
        CollectionFilter::ClassNames => {
            let class_names = &names.class_names;
            let ignoring_ascii_case = core.flags & COLLECTION_IN_QUIRKS_MODE != 0;
            if class_names.is_empty() {
                return false;
            }
            for class_name in class_names {
                if !has_class(element(), class_name, ignoring_ascii_case) {
                    return false;
                }
            }
            true
        }
        CollectionFilter::AreaElements => node.class_id() == NodeClassId::HTMLAreaElement,
        CollectionFilter::OptionElements => node.class_id() == NodeClassId::HTMLOptionElement,
        CollectionFilter::RowElements => node.class_id() == NodeClassId::HTMLTableRowElement,
        CollectionFilter::CellElements => node.class_id() == NodeClassId::HTMLTableCellElement,
        CollectionFilter::TBodyElements => element().local_name().raw_identity() == ak::fly_string_raw!("tbody"),
        CollectionFilter::ListedElements => is_listed(node),
        CollectionFilter::SelectOptions => is_option_of_select(node, core.root()),
        CollectionFilter::SelectedOptions => is_option_of_select(node, core.root()) && option::selectedness(node),
        CollectionFilter::NoElements => false,
        CollectionFilter::NamedAnchorElements => {
            node.class_id().is_a(NodeClassId::HTMLAnchorElement) && non_empty_name(main_thread, node).is_some()
        }
        CollectionFilter::ImageElements => node.class_id().is_a(NodeClassId::HTMLImageElement),
        CollectionFilter::EmbedElements => node.class_id().is_a(NodeClassId::HTMLEmbedElement),
        CollectionFilter::LinkElements => {
            (node.class_id().is_a(NodeClassId::HTMLAnchorElement) || node.class_id().is_a(NodeClassId::HTMLAreaElement))
                && has_attribute(element(), ak::fly_string_raw!("href"))
        }
        CollectionFilter::FormElements => node.class_id().is_a(NodeClassId::HTMLFormElement),
        CollectionFilter::ScriptElements => node.class_id().is_a(NodeClassId::HTMLScriptElement),
        CollectionFilter::LabelElements => node.class_id() == NodeClassId::HTMLLabelElement,
        CollectionFilter::ElementsByName => {
            node.class_id().is_a(NodeClassId::HTMLElement)
                && attribute_in_no_namespace(element(), ak::fly_string_raw!("name"))
                    .is_some_and(|value| units_equal(value.units(), name().as_units()))
        }
        CollectionFilter::AllNamedElements => all_collection::matches_name(main_thread, node, name().as_units()),
        CollectionFilter::NamedElementsOfDocument => {
            named_properties::is_named_element_with_name(main_thread, node, name().as_units())
        }
        CollectionFilter::NamedElementsOfWindow => {
            named_properties::is_named_object_of_window(main_thread, node, name())
        }
        CollectionFilter::TableRows
        | CollectionFilter::LabelsOfElement
        | CollectionFilter::FormControls
        | CollectionFilter::NamedFormControls
        | CollectionFilter::NamedFormImages => unreachable!("the collection finds its nodes in an order of its own"),
    }
}

/// Whether `node` is an option element whose cached nearest ancestor select element is `select`.
#[inline(always)]
fn is_option_of_select(node: NodeRef, select: NodeRef) -> bool {
    node.class_id() == NodeClassId::HTMLOptionElement && option::cached_nearest_ancestor_select(node) == Some(select)
}

/// The node after `node` in tree order that is in the scope of `core`, or none after the last.
#[inline(always)]
fn next_in_scope(core: &CollectionCore, node: NodeRef) -> Option<NodeRef> {
    if core.scope == CollectionScope::Children {
        return node.next_sibling();
    }
    node.next_in_subtree(core.root())
}

/// The node before `node` in tree order that is in the scope of `core`, or none before the first.
#[inline(always)]
fn previous_in_scope(core: &CollectionCore, node: NodeRef) -> Option<NodeRef> {
    if core.scope == CollectionScope::Children {
        return node.previous_sibling();
    }
    let Some(mut previous) = node.previous_sibling() else {
        let parent = node.parent().expect("a descendant of the root has a parent");
        return (parent != core.root()).then_some(parent);
    };
    while let Some(last_child) = previous.last_child() {
        previous = last_child;
    }
    Some(previous)
}

/// The first node in the scope of `core`, or none if there is none.
#[inline(always)]
fn first_in_scope(core: &CollectionCore) -> Option<NodeRef> {
    core.root().first_child()
}

/// The first node `collection` represents from `start` on in tree order, or none.
#[inline(always)]
fn find_forward(main_thread: &mut MainThread<'_>, collection: &Collection, start: Option<NodeRef>) -> Option<NodeRef> {
    let core = &collection.core;
    let mut candidate = start;
    while let Some(node) = candidate {
        if matches(main_thread, collection, node) {
            return Some(node);
        }
        candidate = next_in_scope(core, node);
    }
    None
}

/// The last node `collection` represents from `start` back in tree order, or none.
#[inline(always)]
fn find_backward(main_thread: &mut MainThread<'_>, collection: &Collection, start: Option<NodeRef>) -> Option<NodeRef> {
    let core = &collection.core;
    let mut candidate = start;
    while let Some(node) = candidate {
        if matches(main_thread, collection, node) {
            return Some(node);
        }
        candidate = previous_in_scope(core, node);
    }
    None
}

/// The number of nodes `collection` represents.
/// https://dom.spec.whatwg.org/#dom-htmlcollection-length
/// https://dom.spec.whatwg.org/#dom-nodelist-length
#[inline(always)]
pub(crate) fn length(main_thread: &mut MainThread<'_>, collection: &Collection) -> u32 {
    let core = &collection.core;
    if core.validate(main_thread) && core.length.get() != COLLECTION_LENGTH_UNKNOWN {
        return core.length.get();
    }
    count(main_thread, collection)
}

/// Counts the nodes `collection` represents. The caller has validated the collection and found no cached length.
#[inline(never)]
fn count(main_thread: &mut MainThread<'_>, collection: &Collection) -> u32 {
    let core = &collection.core;
    if core.filter.finds_nodes_in_own_order() {
        remember_nodes_in_own_order(main_thread, collection);
        return core.length.get();
    }
    // NB: The nodes up to the cursor are counted already.
    let (mut length, mut node) = match core.cursor() {
        Some((cursor, index)) => (
            index + 1,
            find_forward(main_thread, collection, next_in_scope(core, cursor)),
        ),
        None => {
            let first = find_forward(main_thread, collection, first_in_scope(core));
            // NB: Counting the nodes is mostly followed by asking for them in turn.
            if let Some(first) = first {
                core.set_cursor(first, 0);
            }
            (0, first)
        }
    };
    while let Some(current) = node {
        length += 1;
        node = find_forward(main_thread, collection, next_in_scope(core, current));
    }
    core.set_counted_length(length);
    length
}

/// The node at `index` among the nodes `collection` represents, or none if there are no more nodes than that.
/// https://dom.spec.whatwg.org/#dom-htmlcollection-item
/// https://dom.spec.whatwg.org/#dom-nodelist-item
#[inline(always)]
pub(crate) fn item(main_thread: &mut MainThread<'_>, collection: &Collection, index: u32) -> Option<NodeRef> {
    let core = &collection.core;
    // NB: Asking for the nodes in turn asks for the cursor's node or the one after it.
    if core.validate(main_thread)
        && let Some((cursor, cursor_index)) = core.cursor()
    {
        if cursor_index == index {
            return Some(cursor);
        }
        if cursor_index.wrapping_add(1) == index {
            match core.filter {
                CollectionFilter::All => {
                    let Some(next) = next_of_type(core, cursor) else {
                        // The cursor is at the last node, so we now know the length.
                        core.set_counted_length(index);
                        return None;
                    };
                    // Counting also sets the cursor to the first child. Wait for an indexed
                    // read of the second before rebuilding a list discarded by a mutation.
                    if index == 1
                        && core.scope == CollectionScope::Children
                        && core.child_walk.replace(ChildWalk::Sequential) == ChildWalk::Repeat
                    {
                        remember_nodes(main_thread, collection);
                    }
                    core.set_cursor(next, index);
                    return Some(next);
                }
                _ if core.filter.finds_nodes_in_own_order() => {}
                _ => return next_matching(main_thread, collection, cursor, index),
            }
        }
    }
    walk_to_item(main_thread, collection, index)
}

/// The first of the indices at which the collection has `node`, if there is one.
pub(crate) fn index_of(
    main_thread: &mut MainThread<'_>,
    collection: &Collection,
    node: NodeRef,
    indices: Range<u32>,
) -> Option<u32> {
    let core = &collection.core;
    if core.validate(main_thread)
        && let Some(list) = core.list()
    {
        let (start, end) = (indices.start as usize, list.len().min(indices.end as usize));
        let offset = list
            .get(start..end)?
            .iter()
            .position(|member| member.get() == Some(node.pointer()))?;
        return Some(indices.start + offset as u32);
    }
    indices
        .into_iter()
        .find(|index| item(main_thread, collection, *index) == Some(node))
}

/// The first node after `node` in the scope of `core` of the type of node the collection represents, or none.
#[inline(always)]
fn next_of_type(core: &CollectionCore, node: NodeRef) -> Option<NodeRef> {
    let mut next = next_in_scope(core, node)?;
    if core.flags & COLLECTION_OF_NODES == 0 {
        while !next.is_element() {
            next = next_in_scope(core, next)?;
        }
    }
    Some(next)
}

/// The node at `index` among the nodes `collection` represents, which is the one after its cursor at `cursor`.
#[inline(never)]
fn next_matching(
    main_thread: &mut MainThread<'_>,
    collection: &Collection,
    cursor: NodeRef,
    index: u32,
) -> Option<NodeRef> {
    let core = &collection.core;
    let mut candidate = next_in_scope(core, cursor);
    while let Some(next) = candidate {
        if matches(main_thread, collection, next) {
            core.set_cursor(next, index);
            return Some(next);
        }
        candidate = next_in_scope(core, next);
    }
    // NB: The walk went past the last node, so it counted them all.
    core.set_counted_length(index);
    None
}

/// Walks from the nearest known node to the one at `index`. The caller has validated the collection.
#[inline(never)]
fn walk_to_item(main_thread: &mut MainThread<'_>, collection: &Collection, index: u32) -> Option<NodeRef> {
    let core = &collection.core;
    let length = core.length.get();
    if length != COLLECTION_LENGTH_UNKNOWN && index >= length {
        return None;
    }

    if core.list().is_none() {
        if core.filter.finds_nodes_in_own_order() {
            remember_nodes_in_own_order(main_thread, collection);
        } else if let Some((cursor, cursor_index)) = core.cursor() {
            // Remember the nodes for random access, or when a second walk of the children starts.
            let steps_from_last = match length {
                COLLECTION_LENGTH_UNKNOWN => u32::MAX,
                length => length - 1 - index,
            };
            let random = cursor_index.abs_diff(index).min(index).min(steps_from_last) > 1;
            let restart = index == 0
                && core.child_walk.get() == ChildWalk::Sequential
                && match length {
                    COLLECTION_LENGTH_UNKNOWN => next_of_type(core, cursor).is_none(),
                    length => cursor_index == length - 1,
                };
            if random || restart {
                remember_nodes(main_thread, collection);
            }
        }
    }
    if let Some(list) = core.list() {
        let member = list.get(index as usize)?;
        // SAFETY: The versions are current, and were so found since the last garbage collection, so the
        //         nodes of the list are alive, see the module.
        let node = unsafe { NodeRef::from_member(member) }.expect("a list holds no null");
        // NB: The node after the cursor of a static collection is not the one after it in the tree.
        if !core.is_static() {
            core.set_cursor(node, index);
        }
        return Some(node);
    }

    // Walk from the nearest of the cursor, the first node and, once the length is known, the last node.
    let (mut node, mut node_index) = match core.cursor() {
        Some((cursor, cursor_index)) if cursor_index == index => return Some(cursor),
        Some((cursor, cursor_index)) if cursor_index < index || cursor_index - index < index => (cursor, cursor_index),
        _ => {
            let first = find_forward(main_thread, collection, first_in_scope(core));
            let Some(first) = first else {
                core.set_counted_length(0);
                return None;
            };
            (first, 0)
        }
    };
    if length != COLLECTION_LENGTH_UNKNOWN && index > node_index && length - 1 - index < index - node_index {
        let last = core.root().last_child();
        let last = match core.scope {
            CollectionScope::Children => last,
            CollectionScope::Descendants => last.map(|mut last| {
                while let Some(last_child) = last.last_child() {
                    last = last_child;
                }
                last
            }),
        };
        node = find_backward(main_thread, collection, last).expect("a collection with a length has a last node");
        node_index = length - 1;
    }

    while node_index < index {
        let Some(next) = find_forward(main_thread, collection, next_in_scope(core, node)) else {
            // NB: The walk went past the last node, so it counted them all.
            core.set_counted_length(node_index + 1);
            core.set_cursor(node, node_index);
            return None;
        };
        node = next;
        node_index += 1;
    }
    while node_index > index {
        node = find_backward(main_thread, collection, previous_in_scope(core, node))
            .expect("a node before the cursor is represented");
        node_index -= 1;
    }
    // Reaching a later item by seeking instead of advancing the cursor breaks a walk.
    if index != 0 {
        core.child_walk.set(ChildWalk::None);
    }
    core.set_cursor(node, node_index);
    Some(node)
}

/// Remembers the list of the nodes of `collection`, which finds them in an order of its own, and has no list.
#[inline(never)]
fn remember_nodes_in_own_order(main_thread: &mut MainThread<'_>, collection: &Collection) {
    let core = &collection.core;
    let mut nodes = Vec::new();
    let mut push = |node: NodeRef| nodes.push(NodeMember::new(node.pointer()));
    match core.filter {
        CollectionFilter::TableRows => {
            table::for_each_row(main_thread, core.root(), |row| {
                push(row);
                ControlFlow::<()>::Continue(())
            });
        }
        // OPTIMIZATION: A form keeps its associated elements in tree order, so its collections are filtered from those
        //               rather than from a walk of the whole tree the form is in.
        CollectionFilter::FormControls | CollectionFilter::NamedFormControls | CollectionFilter::NamedFormImages => {
            let form = core.root();
            let name = collection.names.name.as_ref().map(Utf16FlyString::as_units);
            if let Some(elements) = associated_elements(form) {
                for index in 0..elements.len() {
                    let element = elements.get(index);
                    let matches = match name {
                        None => form::is_form_control(form, element),
                        Some(name) => {
                            let images = core.filter == CollectionFilter::NamedFormImages;
                            form::is_named_item_candidate(main_thread, form, element, name, images)
                        }
                    };
                    if matches {
                        push(element);
                    }
                }
            }
        }
        CollectionFilter::LabelsOfElement => for_each_label(main_thread, core.root(), push),
        _ => unreachable!("the collection walks its scope"),
    }
    core.set_list(nodes);
}

/// Calls `push` with the labels of the labelable element `element`, in tree order.
/// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels
pub(crate) fn for_each_label(main_thread: &mut MainThread<'_>, element: NodeRef, mut push: impl FnMut(NodeRef)) {
    let is_label_of_element = |main_thread: &MainThread<'_>, node: NodeRef| {
        node.class_id() == NodeClassId::HTMLLabelElement && label::control(main_thread, node) == Some(element)
    };
    let tree_root = element.root();
    if tree_root.is_document() {
        // OPTIMIZATION: Every labelable element's labels list looks for the labels in its tree, and a document
        //               can have thousands of labelable elements but only a handful of labels. So the document
        //               finds its labels once per change to its tree, rather than each list walking the whole
        //               tree for them.
        let labels = cached_collection(main_thread, tree_root, CollectionFilter::LabelElements);
        // SAFETY: The document keeps the collection.
        let labels = unsafe { labels.as_ref() }.collection();
        labels.core.validate(main_thread);
        if labels.core.list().is_none() {
            remember_nodes(main_thread, labels);
        }
        let mut index = 0;
        // NB: This reads the list anew for each label, so that nothing borrows it while is_label_of_element() runs.
        while let Some(label) = labels.core.list().and_then(|list| list.get(index)) {
            // SAFETY: The versions are current, and were so found since the last garbage collection, so
            //         the nodes of the list are alive, see the module.
            let label = unsafe { NodeRef::from_member(label) }.expect("a list holds no null");
            index += 1;
            if is_label_of_element(main_thread, label) {
                push(label);
            }
        }
    } else {
        let mut current = Some(tree_root);
        while let Some(node) = current {
            if is_label_of_element(main_thread, node) {
                push(node);
            }
            current = node.next_in_subtree(tree_root);
        }
    }
}

/// Make the list of nodes represented by a collection with no list.
#[inline(never)]
fn remember_nodes(main_thread: &mut MainThread<'_>, collection: &Collection) {
    let core = &collection.core;
    let mut nodes = match core.length.get() {
        COLLECTION_LENGTH_UNKNOWN => Vec::new(),
        length => Vec::with_capacity(length as usize),
    };
    let mut node = find_forward(main_thread, collection, first_in_scope(core));
    while let Some(current) = node {
        nodes.push(NodeMember::new(current.pointer()));
        node = find_forward(main_thread, collection, next_in_scope(core, current));
    }
    core.set_list(nodes);
}

/// Calls `callback` with the elements that `collection` represents by their supported property names.
fn with_named_elements<T>(
    main_thread: &mut MainThread<'_>,
    collection: &Collection,
    callback: impl FnOnce(&IndexMap<Utf16FlyString, NodeMember>) -> T,
) -> T {
    let length = length(main_thread, collection);
    let core = &collection.core;
    let id_or_name_version = core
        .root()
        .document_core()
        .collection_attribute_version(CollectionAttributeType::IdOrName.index());
    let garbage_collection_stamp = last_garbage_collection_stamp(main_thread);
    let mut named_elements = collection.named_elements.take();
    let is_current = named_elements.as_ref().is_some_and(|named_elements| {
        named_elements.tree_version == core.tree_version.get()
            && named_elements.attribute_version == core.attribute_version.get()
            && named_elements.id_or_name_version == id_or_name_version
            && named_elements.garbage_collection_stamp == garbage_collection_stamp
    });
    if !is_current {
        named_elements = Some(Box::new(NamedElements {
            elements: find_named_elements(main_thread, collection, length),
            tree_version: core.tree_version.get(),
            attribute_version: core.attribute_version.get(),
            id_or_name_version,
            garbage_collection_stamp,
        }));
    }
    let result = callback(&named_elements.as_ref().expect("the named elements were found").elements);
    collection.named_elements.set(named_elements);
    result
}

/// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
fn find_named_elements(
    main_thread: &mut MainThread<'_>,
    collection: &Collection,
    length: u32,
) -> IndexMap<Utf16FlyString, NodeMember> {
    // 1. Let result be an empty list.
    let mut result = IndexMap::new();

    // 2. For each element represented by the collection, in tree order:
    for index in 0..length {
        let node = item(main_thread, collection, index).expect("the index is less than the length");

        // 1. If element has an ID which is not in result, append element’s ID to result.
        if let Some(id) = non_empty_id(main_thread, node) {
            result
                .entry(id.to_fly_string())
                .or_insert_with(|| NodeMember::new(node.pointer()));
        }

        // 2. If element is in the HTML namespace and has a name attribute whose value is neither the empty string nor
        //    is in result, append element’s name attribute value to result.
        if node.class_id().is_a(NodeClassId::HTMLElement)
            && let Some(name) = non_empty_name(main_thread, node)
        {
            result
                .entry(name.to_fly_string())
                .or_insert_with(|| NodeMember::new(node.pointer()));
        }
    }

    // 3. Return result.
    result
}

/// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
pub(crate) fn supported_property_names(
    main_thread: &mut MainThread<'_>,
    collection: &Collection,
) -> Vec<Utf16FlyString> {
    with_named_elements(main_thread, collection, |elements| elements.keys().cloned().collect())
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-nameditem-key
pub(crate) fn named_item(
    main_thread: &mut MainThread<'_>,
    collection: &Collection,
    key: &ak::Utf16String,
) -> Option<NodeRef> {
    // 1. If key is the empty string, return null.
    if key.is_empty() {
        return None;
    }

    // 2. Return the first element in the collection for which at least one of the following is true:
    //    - it has an ID which is key;
    //    - it is in the HTML namespace and has a name attribute whose value is key;
    //    or null if there is no such element.
    let key = Utf16FlyString::from_utf16_string(key);
    with_named_elements(main_thread, collection, |elements| {
        // SAFETY: The elements were found since the last garbage collection, so they are alive, see the module.
        elements
            .get(&key)
            .and_then(|element| unsafe { NodeRef::from_member(element) })
    })
}

/// Whether `collection` remembers nodes or their number at the current versions, for tests.
pub fn has_valid_cache(on_main_thread: impl crate::stage::OnMainThread, collection: &Collection) -> bool {
    let main_thread = MainThread::of(on_main_thread);
    let core = &collection.core;
    // NB: This leaves out garbage collections, which also have the collection forget its nodes, so that the answer
    //     does not depend on when the heap collects.
    (core.is_static() || core.stamp.get() == last_stamp(&main_thread) || core.versions_match())
        && (core.length.get() != COLLECTION_LENGTH_UNKNOWN || core.cursor.get().is_some())
}

/// A field that holds an HTMLCollection, laid out as C++'s GC::Member<DOM::HTMLCollection>.
#[repr(transparent)]
struct CollectionMember(Cell<u32>);

super::trace::member_fields!(CollectionMember);

/// A collection a node keeps, and the filter it was made with, which tells it from the others the node keeps.
#[repr(C)]
pub struct CachedCollection {
    collection: CollectionMember,
    filter: CollectionFilter,
}

/// The collections a node keeps, which it returns again whenever it is asked for one with the same filter, as attributes
/// that return the same object each time do, in a buffer Rust allocates: the entries, followed by one whose collection
/// is null, which ends them. Each filter is the root's own, so the node keeps one collection with each. The list lives
/// in the extras of the node's rare data, see rare_extras.rs, which free the buffer with it. The node keeps its
/// collections alive, and they keep it alive in turn.
// NB: Other engines keep a map of the collections of a node by their type in its rare data, as WebKit's NodeListsNodeData
//     and Blink's NodeListsNodeData do, so that the nodes that have none spend no memory on them.
pub(crate) struct CachedCollections {
    entries: Cell<*mut CachedCollection>,
}

const _: () = assert!(size_of::<CachedCollection>() == 8);

impl Default for CachedCollections {
    fn default() -> Self {
        Self {
            entries: Cell::new(core::ptr::null_mut()),
        }
    }
}

impl Drop for CachedCollections {
    fn drop(&mut self) {
        let count = self.entries().len();
        let entries = self.entries.replace(core::ptr::null_mut());
        if !entries.is_null() {
            // SAFETY: The buffer is a boxed slice of `count` entries and the one that ends them.
            drop(unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(entries, count + 1)) });
        }
    }
}

// SAFETY: Visits the collection of every entry in place, in the buffer that the node owns, which only finding a
//         collection that the node does not keep yet reallocates, never a finalizer or sweep callback.
unsafe impl Trace for CachedCollections {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        for entry in self.entries() {
            // SAFETY: See above.
            unsafe { visitor.visit_owned_member(&entry.collection) };
        }
    }
}

impl CachedCollections {
    /// The entries of the list, without the one that ends them.
    #[inline(always)]
    fn entries(&self) -> &[CachedCollection] {
        let entries = self.entries.get();
        if entries.is_null() {
            return &[];
        }
        let mut count = 0;
        // SAFETY: The buffer holds the entries, followed by one whose collection is null, which only Rust writes.
        while unsafe { (*entries.add(count)).collection.0.get() } != 0 {
            count += 1;
        }
        // SAFETY: See above.
        unsafe { ak::slice_from_raw_parts(entries, count) }
    }

    /// The cells of the collections.
    pub(super) fn cells(&self) -> impl Iterator<Item = NonNull<c_void>> {
        let members = self.entries().iter().map(|entry| &entry.collection);
        members.filter_map(|member| super::trace::member_cell_address(member.0.get()))
    }

    /// The collection with the filter `filter`, if the node keeps one.
    #[inline(always)]
    fn find(&self, filter: CollectionFilter) -> Option<NonNull<CollectionCell>> {
        let mut entry = self.entries.get();
        if entry.is_null() {
            return None;
        }
        loop {
            // SAFETY: The buffer holds the entries, followed by one whose collection is null.
            let CachedCollection {
                collection,
                filter: entry_filter,
            } = unsafe { &*entry };
            let collection = collection.0.get();
            if collection == 0 {
                return None;
            }
            if *entry_filter == filter {
                return super::trace::member_cell_address(collection).map(NonNull::cast);
            }
            // SAFETY: The entry is not the one that ends the buffer.
            entry = unsafe { entry.add(1) };
        }
    }

    /// Keeps `collection`, made with the filter `filter`, which the node keeps none with yet.
    #[cold]
    fn push(&self, filter: CollectionFilter, collection: NonNull<CollectionCell>) {
        debug_assert!(self.find(filter).is_none());
        let old_entries = self.entries();
        let count = old_entries.len();
        let mut entries: Vec<CachedCollection> = Vec::with_capacity(count + 2);
        for entry in old_entries {
            entries.push(CachedCollection {
                collection: CollectionMember(Cell::new(entry.collection.0.get())),
                filter: entry.filter,
            });
        }
        for _ in 0..2 {
            entries.push(CachedCollection {
                collection: CollectionMember(Cell::new(0)),
                filter,
            });
        }
        let compressed = libgc_api::member::compress(heap_region_base(), collection.as_ptr().addr());
        let entries = Box::into_raw(entries.into_boxed_slice()).cast::<CachedCollection>();
        // NB: The new buffer replaces the old one before the barrier, so that the collector finds the node's
        //     collections in the one it traces.
        let old = self.entries.replace(entries);
        if !old.is_null() {
            // SAFETY: The old buffer is a boxed slice of `count` entries and the one that ends them, which nothing
            //         reads anymore.
            drop(unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(old, count + 1)) });
        }
        // SAFETY: The buffer holds `count + 2` entries.
        let slot = unsafe { &(*entries.add(count)).collection };
        store_member(&slot.0, compressed);
    }
}

/// The collection rooted at `root` with the filter `filter`, one that the root keeps, which it makes the first time it
/// is asked for it, with the scope that the filter has for such a collection.
pub(crate) fn cached_collection(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    filter: CollectionFilter,
) -> NonNull<CollectionCell> {
    cached_collection_made_by(main_thread, root, filter, || {
        create_collection(
            root,
            CollectionRecipe {
                scope: filter.scope_of_cached_collection(),
                filter,
                flags: if filter == CollectionFilter::LabelsOfElement {
                    COLLECTION_OF_NODES
                } else {
                    0
                },
                names: CollectionNames::default(),
            },
        )
    })
}

/// The collection rooted at `root` with the filter `filter`, one that the root keeps, which `make` makes the first time
/// it is asked for it.
#[inline(always)]
pub(crate) fn cached_collection_made_by(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    filter: CollectionFilter,
    make: impl FnOnce() -> NonNull<CollectionCell>,
) -> NonNull<CollectionCell> {
    if let Some(collection) = rare_extras(root).and_then(|extras| extras.collections.find(filter)) {
        return collection;
    }
    make_cached_collection(main_thread, root, filter, make)
}

#[cold]
#[inline(never)]
fn make_cached_collection(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    filter: CollectionFilter,
    make: impl FnOnce() -> NonNull<CollectionCell>,
) -> NonNull<CollectionCell> {
    let collection = make();
    ensure_rare_extras(main_thread, root)
        .collections
        .push(filter, collection);
    collection
}

/// A new collection that is rooted at `root`, which the bindings make. Allocates.
fn create_collection(root: NodeRef, recipe: CollectionRecipe) -> NonNull<CollectionCell> {
    (node_object_hooks::hooks().create_collection)(root.cell(), recipe)
}

/// What a new collection is made with, which the Rust bindings, which make the collection objects, are given.
pub struct CollectionRecipe {
    pub scope: CollectionScope,
    pub filter: CollectionFilter,
    pub flags: u8,
    pub names: CollectionNames,
}

impl CollectionNames {
    fn named(name: Option<Utf16FlyString>, other_name: Option<Utf16FlyString>) -> Self {
        Self {
            name,
            other_name,
            class_names: Box::default(),
        }
    }
}

impl CollectionRecipe {
    fn of_descendants(filter: CollectionFilter, names: CollectionNames) -> Self {
        Self {
            scope: CollectionScope::Descendants,
            filter,
            flags: 0,
            names,
        }
    }
}

/// The collections that the rare data of a node keeps for the childNodes and children attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildCollection {
    ChildNodes,
    Children,
}

/// The collection `which` of `node`, which its rare data keeps, and which this makes the first time.
pub(crate) fn child_collection(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    which: ChildCollection,
) -> NonNull<CollectionCell> {
    let rare_data = node.rare_data().ensure(main_thread);
    let (member, flags) = match which {
        ChildCollection::ChildNodes => (&rare_data.child_nodes, COLLECTION_OF_NODES),
        ChildCollection::Children => (&rare_data.children, 0),
    };
    if let Some(collection) = member.get() {
        return collection.cast();
    }
    let recipe = CollectionRecipe {
        scope: CollectionScope::Children,
        filter: CollectionFilter::All,
        flags,
        names: CollectionNames::default(),
    };
    let collection = create_collection(node, recipe);
    member.set(collection.cast());
    collection
}

/// Collections that a node may return again when it is asked for the same key. The node keeps them weakly.
pub(crate) struct WeakCollections<K> {
    map: RefCell<HashMap<K, WeakImpl>>,
    /// The size the map grows to before the entries of collected collections are swept from it.
    sweep_size: Cell<usize>,
}

impl<K> Default for WeakCollections<K> {
    fn default() -> Self {
        Self {
            map: RefCell::default(),
            sweep_size: Cell::default(),
        }
    }
}

impl<K: Eq + Hash> WeakCollections<K> {
    fn get(&self, key: &K) -> Option<NonNull<CollectionCell>> {
        self.map.borrow().get(key)?.cell().map(NonNull::cast)
    }

    fn insert(&self, key: K, collection: NonNull<CollectionCell>) {
        // Forget the collections that were collected, so that ever new keys do not grow the map. The sweep waits for
        // the map to double in size, so that it costs each call a constant amount of work.
        let mut map = self.map.borrow_mut();
        if map.len() >= self.sweep_size.get() {
            map.retain(|_, cached| cached.cell().is_some());
            self.sweep_size.set(map.len().saturating_mul(2).max(8));
        }
        // SAFETY: The collection is the start of a live cell, and this runs on the main thread.
        map.insert(key, unsafe { WeakImpl::for_cell(collection.cast()) });
    }
}

/// The collections getElementsByTagName() returned, by its argument and whether the root's node document was an HTML
/// document.
pub(crate) type CollectionsByTagName = WeakCollections<(Utf16FlyString, bool)>;

/// The collections that the named properties of a document and of its window are, by the filter and the name.
pub(crate) type CollectionsOfNamedElements = WeakCollections<(CollectionFilter, Utf16FlyString)>;

/// https://dom.spec.whatwg.org/#dom-document-getelementsbytagname
/// https://dom.spec.whatwg.org/#dom-element-getelementsbytagname
pub(crate) fn elements_by_tag_name(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    qualified_name: Utf16FlyString,
) -> NonNull<CollectionCell> {
    // https://dom.spec.whatwg.org/#concept-getelementsbytagname
    // When invoked with the same argument, and as long as root’s node document’s type has not changed, the same
    // HTMLCollection object may be returned as returned by an earlier call.
    let for_html_document = root.document_core().is_html_document();
    let key = (qualified_name, for_html_document);
    if let Some(collections) = rare_extras(root).and_then(|extras| extras.collections_by_tag_name.get())
        && let Some(collection) = collections.get(&key)
    {
        return collection;
    }
    let collection = create_collection(root, elements_by_tag_name_recipe(&key.0, for_html_document));
    ensure_rare_extras(main_thread, root)
        .collections_by_tag_name
        .get_or_init(Box::default)
        .insert(key, collection);
    collection
}

/// The collection rooted at `document` whose filter is `filter`, which matches the named elements of the document or of
/// its window with the name `name`.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object
pub(crate) fn named_elements(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    filter: CollectionFilter,
    name: &Utf16FlyString,
) -> NonNull<CollectionCell> {
    // INTEROP: The specification makes a new collection each time. Other engines return the same one again.
    let key = (filter, name.clone());
    let collections = ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .collections_of_named_elements
        .get_or_init(Box::default);
    if let Some(collection) = collections.get(&key) {
        return collection;
    }
    let collection = create_collection(
        document,
        CollectionRecipe::of_descendants(filter, CollectionNames::named(Some(name.clone()), None)),
    );
    collections.insert(key, collection);
    collection
}

/// https://dom.spec.whatwg.org/#concept-getelementsbytagname
fn elements_by_tag_name_recipe(qualified_name: &Utf16FlyString, in_html_document: bool) -> CollectionRecipe {
    // 1. If qualifiedName is "*" (U+002A), return a HTMLCollection rooted at root, whose filter matches only descendant elements.
    if qualified_name.raw_identity() == ak::fly_string_raw!("*") {
        return CollectionRecipe::of_descendants(CollectionFilter::All, CollectionNames::default());
    }

    // 2. Otherwise, if root’s node document is an HTML document, return a HTMLCollection rooted at root, whose filter matches the following descendant elements:
    //    - Whose namespace is the HTML namespace and whose qualified name is qualifiedName, in ASCII lowercase.
    //    - Whose namespace is not the HTML namespace and whose qualified name is qualifiedName.
    if in_html_document {
        let lowercase = ak::Utf16String::from(qualified_name).to_ascii_lowercase();
        return CollectionRecipe::of_descendants(
            CollectionFilter::QualifiedNameInHtmlDocument,
            CollectionNames::named(
                Some(qualified_name.clone()),
                Some(Utf16FlyString::from_utf16_string(&lowercase)),
            ),
        );
    }

    // 3. Otherwise, return a HTMLCollection rooted at root, whose filter matches descendant elements whose qualified name is qualifiedName.
    CollectionRecipe::of_descendants(
        CollectionFilter::QualifiedName,
        CollectionNames::named(Some(qualified_name.clone()), None),
    )
}

/// https://dom.spec.whatwg.org/#concept-getelementsbytagnamens
pub fn elements_by_tag_name_ns_recipe(
    namespace: Option<Utf16FlyString>,
    local_name: Utf16FlyString,
) -> CollectionRecipe {
    // 1. If namespace is the empty string, set it to null.
    let namespace = namespace.filter(|namespace| namespace.length_in_code_units() != 0);
    let is_star = |name: &Utf16FlyString| name.raw_identity() == ak::fly_string_raw!("*");
    let namespace_is_star = namespace.as_ref().is_some_and(is_star);

    // 2. If both namespace and localName are "*" (U+002A), return a HTMLCollection rooted at root, whose filter matches descendant elements.
    if namespace_is_star && is_star(&local_name) {
        return CollectionRecipe::of_descendants(CollectionFilter::All, CollectionNames::default());
    }

    // 3. Otherwise, if namespace is "*" (U+002A), return a HTMLCollection rooted at root, whose filter matches descendant elements whose local name is localName.
    if namespace_is_star {
        return CollectionRecipe::of_descendants(
            CollectionFilter::LocalName,
            CollectionNames::named(Some(local_name), None),
        );
    }

    // 4. Otherwise, if localName is "*" (U+002A), return a HTMLCollection rooted at root, whose filter matches descendant elements whose namespace is namespace.
    if is_star(&local_name) {
        return CollectionRecipe::of_descendants(CollectionFilter::Namespace, CollectionNames::named(namespace, None));
    }

    // 5. Otherwise, return a HTMLCollection rooted at root, whose filter matches descendant elements whose namespace is namespace and local name is localName.
    CollectionRecipe::of_descendants(
        CollectionFilter::NamespaceAndLocalName,
        CollectionNames::named(namespace, Some(local_name)),
    )
}

/// https://dom.spec.whatwg.org/#dom-document-getelementsbyclassname
pub(crate) fn elements_by_class_name_recipe(root: NodeRef, class_names: Utf16StringUnits<'_>) -> CollectionRecipe {
    let mut list_of_class_names: Vec<Utf16FlyString> = Vec::new();
    for class_name in split_on_ascii_whitespace(class_names) {
        let name = Utf16FlyString::from_utf16_string(&ak::Utf16String::from(ak::Utf16View::from(class_name)));
        if !list_of_class_names.contains(&name) {
            list_of_class_names.push(name);
        }
    }

    let mut recipe = CollectionRecipe::of_descendants(
        CollectionFilter::ClassNames,
        CollectionNames {
            class_names: list_of_class_names.into_boxed_slice(),
            ..CollectionNames::default()
        },
    );
    if root.document().document_core().in_quirks_mode() {
        recipe.flags = COLLECTION_IN_QUIRKS_MODE;
    }
    recipe
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-getelementsbyname
pub fn elements_by_name_recipe(element_name: Utf16FlyString) -> CollectionRecipe {
    // The getElementsByName(elementName) method steps are to return a live NodeList containing all the HTML elements in
    // that document that have a name attribute whose value is identical to the elementName argument, in tree order.
    CollectionRecipe {
        flags: COLLECTION_OF_NODES,
        ..CollectionRecipe::of_descendants(
            CollectionFilter::ElementsByName,
            CollectionNames::named(Some(element_name), None),
        )
    }
}

/// Records that the state of type `attribute_type` of an element whose node document is that of `element` changed.
pub(crate) fn collection_state_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute_type: CollectionAttributeType,
) {
    collection_attributes_changed(main_thread, element, 1 << attribute_type.index());
}

/// Records that the attributes of an element whose node document is `document` changed, which the filters of the
/// collections whose attribute types are in `attribute_types` read, as a mask of the bits of their indices into
/// DocumentCore's attribute versions.
pub(super) fn collection_attributes_changed(main_thread: &mut MainThread<'_>, document: NodeRef, attribute_types: u8) {
    let stamp = take_next_stamp(main_thread);
    let document = document.document_core();
    for attribute_type in 0..COLLECTION_ATTRIBUTE_TYPE_COUNT {
        if attribute_types & (1 << attribute_type) != 0 {
            document.set_collection_attribute_version(attribute_type, stamp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::element_core::ElementCore;
    use super::super::links::insert_child;
    use super::super::links::remove_child;
    use super::super::node_core::NodeType;
    use super::super::qualified_name::QualifiedNameField;
    use super::super::test_tree;
    use super::*;
    use crate::stage::MayRunScript;

    /// A collection of `filter` under `root`, which the test leaks.
    fn collection(
        root: NodeRef,
        scope: CollectionScope,
        filter: CollectionFilter,
        flags: u8,
        name: Option<&str>,
        class_names: &[&str],
    ) -> &'static Collection {
        collection_with_validity(
            root,
            scope,
            filter,
            flags,
            name,
            class_names,
            CollectionValidity::NodeTree,
        )
    }

    fn collection_with_validity(
        root: NodeRef,
        scope: CollectionScope,
        filter: CollectionFilter,
        flags: u8,
        name: Option<&str>,
        class_names: &[&str],
        validity: CollectionValidity,
    ) -> &'static Collection {
        let mut core = CollectionCore::new(Some(root), scope, filter, flags);
        core.validity = validity;
        Box::leak(Box::new(Collection {
            core,
            names: CollectionNames {
                name: name.map(Utf16FlyString::from_utf8),
                other_name: None,
                class_names: class_names.iter().map(|name| Utf16FlyString::from_utf8(name)).collect(),
            },
            named_elements: Cell::new(None),
        }))
    }

    fn element(main_thread: &MainThread<'_>, local_name: &str, classes: &[&str]) -> NodeRef {
        let mut core = ElementCore::for_test(QualifiedNameField::for_test(local_name, None));
        core.set_classes_for_test(classes);
        NodeRef::from(test_tree::element(main_thread, core).node())
    }

    fn items(main_thread: &mut MainThread<'_>, collection: &Collection, indices: &[u32]) -> Vec<Option<NodeRef>> {
        indices
            .iter()
            .map(|&index| item(main_thread, collection, index))
            .collect()
    }

    #[test]
    fn a_collection_walks_to_the_nodes_it_represents() {
        let mut main_thread = MayRunScript::for_test();
        let document = NodeRef::from(test_tree::node(&main_thread, NodeType::DOCUMENT_NODE));
        let root = element(&main_thread, "div", &[]);
        let [a, b, c] = [
            element(&main_thread, "p", &["x"]),
            element(&main_thread, "span", &["x", "y"]),
            element(&main_thread, "p", &["y"]),
        ];
        let text = NodeRef::from(test_tree::node(&main_thread, NodeType::TEXT_NODE));
        for node in [root, a, b, c, text] {
            test_tree::set_document(node.read(&main_thread), document.read(&main_thread));
        }
        main_thread.change_tree(|tree| insert_child(tree, root, a, None));
        main_thread.change_tree(|tree| insert_child(tree, a, b, None));
        main_thread.change_tree(|tree| insert_child(tree, root, text, None));
        main_thread.change_tree(|tree| insert_child(tree, root, c, None));

        let all = collection(root, CollectionScope::Descendants, CollectionFilter::All, 0, None, &[]);
        assert_eq!(length(&mut main_thread, all), 3);
        assert_eq!(
            items(&mut main_thread, all, &[0, 1, 2, 3]),
            [Some(a), Some(b), Some(c), None]
        );
        assert_eq!(items(&mut main_thread, all, &[2, 1, 0]), [Some(c), Some(b), Some(a)]);

        let children = collection(
            root,
            CollectionScope::Children,
            CollectionFilter::All,
            COLLECTION_OF_NODES,
            None,
            &[],
        );
        assert_eq!(
            items(&mut main_thread, children, &[0, 1, 2, 3]),
            [Some(a), Some(text), Some(c), None]
        );
        assert_eq!(length(&mut main_thread, children), 3);

        let by_name = collection(
            root,
            CollectionScope::Descendants,
            CollectionFilter::LocalName,
            0,
            Some("p"),
            &[],
        );
        assert_eq!(items(&mut main_thread, by_name, &[1, 0, 2]), [Some(c), Some(a), None]);

        let by_classes = collection(
            root,
            CollectionScope::Descendants,
            CollectionFilter::ClassNames,
            0,
            None,
            &["y", "x"],
        );
        assert_eq!(length(&mut main_thread, by_classes), 1);
        assert_eq!(item(&mut main_thread, by_classes, 0), Some(b));
        let quirky = collection(
            root,
            CollectionScope::Descendants,
            CollectionFilter::ClassNames,
            COLLECTION_IN_QUIRKS_MODE,
            None,
            &["Y"],
        );
        assert_eq!(items(&mut main_thread, quirky, &[0, 1, 2]), [Some(b), Some(c), None]);
        let none = collection(
            root,
            CollectionScope::Descendants,
            CollectionFilter::ClassNames,
            0,
            None,
            &[],
        );
        assert_eq!(length(&mut main_thread, none), 0);
    }

    #[test]
    fn a_collection_finds_its_nodes_again_after_the_tree_changes() {
        let mut main_thread = MayRunScript::for_test();
        let document = NodeRef::from(test_tree::node(&main_thread, NodeType::DOCUMENT_NODE));
        let root = element(&main_thread, "ul", &[]);
        let [a, b, c] = core::array::from_fn(|_| element(&main_thread, "li", &[]));
        for node in [root, a, b, c] {
            test_tree::set_document(node.read(&main_thread), document.read(&main_thread));
        }
        main_thread.change_tree(|tree| insert_child(tree, root, a, None));
        main_thread.change_tree(|tree| insert_child(tree, root, c, None));

        let children = collection(root, CollectionScope::Children, CollectionFilter::All, 0, None, &[]);
        assert_eq!(items(&mut main_thread, children, &[0, 1]), [Some(a), Some(c)]);
        assert_eq!(length(&mut main_thread, children), 2);

        main_thread.change_tree(|tree| insert_child(tree, root, b, Some(c)));
        assert_eq!(length(&mut main_thread, children), 3);
        assert_eq!(
            items(&mut main_thread, children, &[2, 1, 0]),
            [Some(c), Some(b), Some(a)]
        );

        main_thread.change_tree(|tree| remove_child(tree, root, a));
        assert_eq!(items(&mut main_thread, children, &[0, 1, 2]), [Some(b), Some(c), None]);
        assert_eq!(length(&mut main_thread, children), 2);
    }

    #[test]
    fn a_collection_of_children_keeps_what_it_found_until_its_element_children_change() {
        let mut main_thread = MayRunScript::for_test();
        let document = NodeRef::from(test_tree::node(&main_thread, NodeType::DOCUMENT_NODE));
        let root = element(&main_thread, "ul", &[]);
        let [a, b, c, nested] = core::array::from_fn(|_| element(&main_thread, "li", &[]));
        let text = NodeRef::from(test_tree::node(&main_thread, NodeType::TEXT_NODE));
        for node in [root, a, b, c, nested, text] {
            test_tree::set_document(node.read(&main_thread), document.read(&main_thread));
        }
        main_thread.change_tree(|tree| insert_child(tree, root, a, None));
        main_thread.change_tree(|tree| insert_child(tree, root, b, None));

        let children = collection_with_validity(
            root,
            CollectionScope::Children,
            CollectionFilter::All,
            0,
            None,
            &[],
            CollectionValidity::ElementChildren,
        );
        // NB: Whether the collection still holds the nodes it found, which it forgets otherwise.
        let still_holds = |main_thread: &MainThread<'_>| children.core.validate(main_thread);
        assert_eq!(length(&mut main_thread, children), 2);

        main_thread.change_tree(|tree| insert_child(tree, a, nested, None));
        main_thread.change_tree(|tree| insert_child(tree, root, text, None));
        assert!(still_holds(&main_thread));

        main_thread.change_tree(|tree| insert_child(tree, root, c, None));
        assert!(!still_holds(&main_thread));
        assert_eq!(
            items(&mut main_thread, children, &[0, 1, 2]),
            [Some(a), Some(b), Some(c)]
        );
        assert_eq!(length(&mut main_thread, children), 3);

        main_thread.change_tree(|tree| remove_child(tree, a, nested));
        assert!(still_holds(&main_thread));
        // NB: Removing and appending elements at the end ends up with the last element child the collection saw.
        main_thread.change_tree(|tree| remove_child(tree, root, c));
        main_thread.change_tree(|tree| remove_child(tree, root, b));
        main_thread.change_tree(|tree| insert_child(tree, root, nested, None));
        main_thread.change_tree(|tree| insert_child(tree, root, c, None));
        assert!(!still_holds(&main_thread));
        assert_eq!(
            items(&mut main_thread, children, &[0, 1, 2]),
            [Some(a), Some(nested), Some(c)]
        );
    }

    #[test]
    fn a_collection_of_children_finds_its_nodes_again_after_the_generations_start_over() {
        let mut main_thread = MayRunScript::for_test();
        let document = NodeRef::from(test_tree::node(&main_thread, NodeType::DOCUMENT_NODE));
        let root = element(&main_thread, "ul", &[]);
        let [a, b, c] = core::array::from_fn(|_| element(&main_thread, "li", &[]));
        for node in [root, a, b, c] {
            test_tree::set_document(node.read(&main_thread), document.read(&main_thread));
        }
        main_thread.change_tree(|tree| insert_child(tree, root, a, None));
        main_thread.change_tree(|tree| insert_child(tree, root, b, None));

        let children = collection_with_validity(
            root,
            CollectionScope::Children,
            CollectionFilter::All,
            0,
            None,
            &[],
            CollectionValidity::ElementChildren,
        );
        assert_eq!(length(&mut main_thread, children), 2);

        // NB: The child list ends up in the generation that the collection saw, with the same last element child.
        let generation = root.core().child_index_generation().current();
        root.core().child_index_generation().skip_to_last_for_test();
        main_thread.change_tree(|tree| insert_child(tree, root, c, Some(b)));
        assert_eq!(root.core().child_index_generation().current(), generation);
        assert_eq!(length(&mut main_thread, children), 3);
        assert_eq!(
            items(&mut main_thread, children, &[0, 1, 2]),
            [Some(a), Some(c), Some(b)]
        );
    }

    #[test]
    fn child_collections_remember_repeated_walks_and_rebuild_after_mutation() {
        let mut main_thread = MayRunScript::for_test();
        let document = NodeRef::from(test_tree::node(&main_thread, NodeType::DOCUMENT_NODE));
        let root = element(&main_thread, "div", &[]);
        let a = element(&main_thread, "a", &[]);
        let b = element(&main_thread, "b", &[]);
        let text = NodeRef::from(test_tree::node(&main_thread, NodeType::TEXT_NODE));
        test_tree::set_document(root.read(&main_thread), document.read(&main_thread));
        for node in [a, b, text] {
            test_tree::set_document(node.read(&main_thread), document.read(&main_thread));
            main_thread.change_tree(|tree| insert_child(tree, root, node, None));
        }

        let children = collection(root, CollectionScope::Children, CollectionFilter::All, 0, None, &[]);
        let nodes = collection(
            root,
            CollectionScope::Children,
            CollectionFilter::All,
            COLLECTION_OF_NODES,
            None,
            &[],
        );
        // A single walk keeps just a cursor. Only one loop asks for the length.
        assert_eq!(length(&mut main_thread, nodes), 3);
        assert_eq!(items(&mut main_thread, children, &[0, 1]), [Some(a), Some(b)]);
        assert_eq!(
            items(&mut main_thread, nodes, &[0, 1, 2]),
            [Some(a), Some(b), Some(text)]
        );
        for collection in [children, nodes] {
            assert!(collection.core.list().is_none());
            assert_eq!(item(&mut main_thread, collection, 0), Some(a));
            assert!(collection.core.list().is_some());
        }

        main_thread.change_tree(|tree| remove_child(tree, root, a));
        assert_eq!(length(&mut main_thread, children), 1);
        assert_eq!(items(&mut main_thread, children, &[0, 1]), [Some(b), None]);
        assert_eq!(items(&mut main_thread, nodes, &[0, 1, 2]), [Some(b), Some(text), None]);
    }

    #[test]
    fn counting_and_reading_the_ends_of_children_do_not_allocate_a_list() {
        let mut main_thread = MayRunScript::for_test();
        let document = NodeRef::from(test_tree::node(&main_thread, NodeType::DOCUMENT_NODE));
        let root = element(&main_thread, "ul", &[]);
        let [a, b, c, d] = core::array::from_fn(|_| element(&main_thread, "li", &[]));
        test_tree::set_document(root.read(&main_thread), document.read(&main_thread));
        for node in [a, b, c, d] {
            test_tree::set_document(node.read(&main_thread), document.read(&main_thread));
            main_thread.change_tree(|tree| insert_child(tree, root, node, None));
        }

        let children = collection(root, CollectionScope::Children, CollectionFilter::All, 0, None, &[]);
        assert_eq!(length(&mut main_thread, children), 4);
        // A jump to the last item followed by a read of the first is not a second walk.
        assert_eq!(
            items(&mut main_thread, children, &[3, 0, 3]),
            [Some(d), Some(a), Some(d)]
        );
        assert!(children.core.list().is_none());
        main_thread.change_tree(|tree| remove_child(tree, root, a));
        assert_eq!(length(&mut main_thread, children), 3);
        assert!(children.core.list().is_none());

        // A walk followed by a mutation can still speed up a second walk.
        assert_eq!(
            items(&mut main_thread, children, &[0, 1, 2]),
            [Some(b), Some(c), Some(d)]
        );
        main_thread.change_tree(|tree| insert_child(tree, root, a, None));
        assert_eq!(length(&mut main_thread, children), 4);
        assert!(children.core.list().is_none());
        assert_eq!(
            items(&mut main_thread, children, &[0, 1, 2, 3]),
            [Some(b), Some(c), Some(d), Some(a)]
        );
        assert!(children.core.list().is_some());

        // Once the caller stops indexing, further mutations and recounts need no array.
        for (node, count) in [(b, 3), (c, 2)] {
            main_thread.change_tree(|tree| remove_child(tree, root, node));
            assert_eq!(length(&mut main_thread, children), count);
            assert!(children.core.list().is_none());
        }
        assert_eq!(items(&mut main_thread, children, &[0, 1]), [Some(d), Some(a)]);
        assert!(children.core.list().is_none());
    }

    #[test]
    fn a_collection_asked_for_its_nodes_out_of_turn_remembers_the_list_of_them() {
        let mut main_thread = MayRunScript::for_test();
        let document = NodeRef::from(test_tree::node(&main_thread, NodeType::DOCUMENT_NODE));
        let root = element(&main_thread, "ul", &[]);
        let nodes: [NodeRef; 6] = core::array::from_fn(|_| element(&main_thread, "li", &[]));
        test_tree::set_document(root.read(&main_thread), document.read(&main_thread));
        for node in nodes {
            test_tree::set_document(node.read(&main_thread), document.read(&main_thread));
            main_thread.change_tree(|tree| insert_child(tree, root, node, None));
        }

        let children = collection(root, CollectionScope::Children, CollectionFilter::All, 0, None, &[]);
        assert_eq!(
            items(&mut main_thread, children, &[0, 1]),
            [Some(nodes[0]), Some(nodes[1])]
        );
        assert!(children.core.list().is_none());
        assert_eq!(
            items(&mut main_thread, children, &[4, 2, 5, 6, 0]),
            [Some(nodes[4]), Some(nodes[2]), Some(nodes[5]), None, Some(nodes[0])]
        );
        assert_eq!(children.core.list().map(<[NodeMember]>::len), Some(6));

        main_thread.change_tree(|tree| remove_child(tree, root, nodes[3]));
        assert_eq!(items(&mut main_thread, children, &[3]), [Some(nodes[4])]);
        assert!(children.core.list().is_none());
        assert_eq!(length(&mut main_thread, children), 5);
    }
}
