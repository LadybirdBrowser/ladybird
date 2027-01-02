/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The core of a DOM node: the tree state of a node, whose layout is defined here, and which C++ embeds in DOM::Node and
//! reads and writes in place.

use crate::css::style::scope_sheets::{STYLE_SCOPE_INITIAL_FLAGS, StyleScopeField};
use crate::dom::queries::hovered_element_of;
use crate::html::available_images::AvailableImagesField;
use ak::SmallGenerationCounter;
use core::cell::Cell;
use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::num::NonZeroU32;
use core::ptr::NonNull;
use libsnapshot_rust::field::AtRest;
use libsnapshot_rust::{Snapshot, SnapshotFlags, SnapshotInParts};
use libweb_html_tokenizer::parser::QuirksMode;
use std::rc::Rc;

use libgc_api::capi::GCHeap;
use libgc_api::member::store_member;
use libgc_api::{Trace, Visitor};
use libhttp_rust::cache::CacheMode;
use liburl_rust::Url;
use liburl_rust::origin::{OpaqueOriginKind, Origin};
#[cfg(test)]
use liburl_rust::url::{BasicParseOptions, basic_parse};
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;

use super::anchor_name_map::AnchorNameMapField;
use super::attributes::SharedElementDataField;
use super::direct_getters::Field;
use super::document_highlights::DocumentHighlightsField;
use super::document_shadow_roots::ShadowRootLists;
use super::element_tree_positions::ElementTreePositionsField;
use super::event_target::{EventTargetMember, EventTargetRef};
use super::id_map::IdMapField;
use super::node_ref::NodeRef;
use super::page_snapshot::saved_document::{
    DocumentEditingFlags, DocumentExtraFlags, DocumentFlags, DocumentHead, DocumentOpenFlags, DocumentStyleFlags,
    DocumentTimes,
};
use super::page_snapshot::saved_node::NodeFlags;
use super::selector_query::SelectorQueryCacheField;
use super::slots::NodeListField;
use super::strings::FlyStringField;
use super::strings::OptionalStringField;
use super::strings::StringField;
use super::subtree_insertion_scope::SubtreeInsertionScopeField;
use super::trace::WrappableMember;
use super::trace::{ForeignCellMember, InterfaceObjectMember};
use super::visual_viewport::VisualViewportState;
use super::weak_cells::WeakCoreListField;
use super::weak_node::NodeTimerField;
use crate::animations::document_animations::DocumentAnimationsField;
use crate::css::style::document_style::DocumentStyleField;
use crate::css::style::tree::StyleNodeID;
use crate::css::style::tree::TreeScopeID;
use crate::editing::document_editing::DocumentEditingField;
use crate::html::browsing_context::BrowsingContextMember;
use crate::html::browsing_context::BrowsingContextRef;
use crate::html::custom_element_registry::CustomElementRegistryMember;
use crate::html::document_accessibility::DocumentAccessibilityField;
use crate::html::hover_link::HoverLinksField;
use crate::html::navigable::WeakNavigableMember;
use crate::html::parser::HtmlParser;
use crate::html::parser::HtmlParserMember;
use crate::html::session_history_entry::SessionHistoryEntryField;
use crate::html::the_end::EndStateField;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use crate::stage::TreeChange;

super::trace::member_fields!(NodeMember, DocumentMember, ElementMember, ShadowRootMember);
super::trace::fields_without_cells!(TreeScopeField, StyleNodeField, CppNodeFlags, NodeType);
super::trace::fields_without_cells!(StyleEngineHostField);

/// A node, named by its compressed cell pointer: its offset into the GC heap region in units of the 8-byte cell
/// alignment, as a GC::Member holds it. Two node pointers are equal exactly when they name the same node.
///
/// NB: The conservative stack scan recognizes a compressed pointer, so one on the stack keeps its node alive. A
///     collection that moves cells only runs when it does not scan the stack, and so while nothing holds one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodePointer(NonZeroU32);

impl NodePointer {
    /// The compressed cell pointer, which is never 0.
    #[inline(always)]
    pub fn compressed(self) -> u32 {
        self.0.get()
    }

    /// The node `compressed` names, which is never 0.
    #[inline(always)]
    pub(super) fn from_compressed(compressed: u32) -> Self {
        Self(NonZeroU32::new(compressed).expect("a node pointer is never null"))
    }
}

/// A field of a document's core that holds a value or null, which only Rust reads.
#[repr(transparent)]
pub struct OptionalSharedField<T>(Cell<Option<Rc<T>>>);

pub type OptionalUrlField = OptionalSharedField<Url>;
pub type OptionalOriginListField = OptionalSharedField<Vec<Origin>>;
pub type OptionalBytesField = OptionalSharedField<Vec<u8>>;

const _: () = assert!(size_of::<OptionalUrlField>() == 8);

impl<T> Default for OptionalSharedField<T> {
    fn default() -> Self {
        Self(Cell::new(None))
    }
}

impl<T> OptionalSharedField<T> {
    pub(crate) fn get(&self) -> Option<Rc<T>> {
        let value = self.0.take();
        self.0.set(value.clone());
        value
    }

    pub(crate) fn set(&self, value: Option<Rc<T>>) {
        self.0.set(value);
    }
}

/// A field of a document's core that always holds a value, which only Rust reads.
#[repr(transparent)]
pub struct SharedField<T>(Cell<Option<Rc<T>>>);

pub type UrlField = SharedField<Url>;
pub type OriginField = SharedField<Origin>;
pub type BytesField = SharedField<Vec<u8>>;

const _: () = assert!(size_of::<UrlField>() == 8 && size_of::<OriginField>() == 8);

/// # Safety
///
/// The field that holds `bytes` must outlive the uses of the span, and not be set before them.
pub(crate) unsafe fn lend_until_set(bytes: &Rc<Vec<u8>>) -> ak::Span<'static, u8> {
    // SAFETY: Guaranteed by the caller.
    ak::Span::new(unsafe { ak::slice_from_raw_parts(bytes.as_ptr(), bytes.len()) })
}

impl<T> SharedField<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Cell::new(Some(Rc::new(value))))
    }

    pub(crate) fn get(&self) -> Rc<T> {
        let value = self.0.take().expect("the field always holds a value");
        self.0.set(Some(value.clone()));
        value
    }

    pub(crate) fn set(&self, value: impl Into<Rc<T>>) {
        self.0.set(Some(value.into()));
    }
}

/// A field that holds a reference to a value or null, laid out as C++'s RefPtr of the class that C++ sees the value as.
#[repr(transparent)]
pub struct RefPtrField<T>(Cell<Option<NonNull<T>>>);

const _: () = assert!(size_of::<RefPtrField<u8>>() == 8);

impl<T> RefPtrField<T> {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(None))
    }

    pub(crate) fn new(value: Rc<T>) -> Self {
        let field = Self::null();
        field.set(Some(value));
        field
    }

    pub(crate) fn get(&self) -> Option<Rc<T>> {
        self.0.get().map(|value| {
            // SAFETY: The field holds a reference to the value, which Rc::into_raw() or C++'s RefPtr put in it.
            unsafe {
                Rc::increment_strong_count(value.as_ptr());
                Rc::from_raw(value.as_ptr())
            }
        })
    }

    pub(crate) fn set(&self, value: Option<Rc<T>>) {
        let value = value.and_then(|value| NonNull::new(Rc::into_raw(value).cast_mut()));
        if let Some(old_value) = self.0.replace(value) {
            // SAFETY: The field held a reference to the value, which passes to this.
            drop(unsafe { Rc::from_raw(old_value.as_ptr()) });
        }
    }
}

impl<T> Drop for RefPtrField<T> {
    fn drop(&mut self) {
        self.set(None);
    }
}

/// A field that holds a value or none, laid out as C++'s AK::Optional<T>, which is what C++ sees it as.
#[repr(C)]
pub struct OptionalField<T> {
    value: Cell<MaybeUninit<T>>,
    has_value: Cell<bool>,
}

impl<T: Copy> OptionalField<T> {
    pub(crate) const fn none() -> Self {
        Self {
            value: Cell::new(MaybeUninit::uninit()),
            has_value: Cell::new(false),
        }
    }

    pub(crate) fn get(&self) -> Option<T> {
        // SAFETY: The field holds a value.
        self.has_value.get().then(|| unsafe { self.value.get().assume_init() })
    }

    pub(crate) fn set(&self, value: Option<T>) {
        self.has_value.set(value.is_some());
        if let Some(value) = value {
            self.value.set(MaybeUninit::new(value));
        }
    }
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_bindings_policy_container_unref(policy_container: NonNull<c_void>);
}

/// A field that holds a reference to a policy container or null, laid out as C++'s RefPtr<HTML::PolicyContainer>, which
/// is what C++ sees it as.
#[repr(transparent)]
pub struct PolicyContainerField(Cell<Option<NonNull<c_void>>>);

impl PolicyContainerField {
    fn null() -> Self {
        Self(Cell::new(None))
    }
}

impl Drop for PolicyContainerField {
    fn drop(&mut self) {
        if let Some(policy_container) = self.0.take() {
            // SAFETY: The field held a reference to the policy container.
            unsafe { web_bindings_policy_container_unref(policy_container) };
        }
    }
}

#[cfg(test)]
mod ffi_test_stubs {
    #[unsafe(no_mangle)]
    extern "C" fn web_bindings_policy_container_unref(_policy_container: core::ptr::NonNull<core::ffi::c_void>) {
        unreachable!("no document of a unit test has a policy container");
    }
}

/// A field that holds a node or null, laid out as C++'s GC::Member<DOM::Node>, which is what C++ sees it as: a compressed
/// cell pointer in 32 bits, with 0 for null. Rust and C++ both write it, and the collector rewrites it when it moves the
/// node, so it is a Cell.
#[repr(transparent)]
pub struct NodeMember(Cell<u32>);

impl NodeMember {
    #[inline(always)]
    pub(crate) const fn null() -> Self {
        Self(Cell::new(0))
    }

    /// A field that holds `node`, as GC::Member's constructor makes it, which takes no write barrier.
    #[inline(always)]
    pub(crate) fn new(node: NodePointer) -> Self {
        Self(Cell::new(node.compressed()))
    }

    #[inline(always)]
    pub fn get(&self) -> Option<NodePointer> {
        NonZeroU32::new(self.0.get()).map(NodePointer)
    }

    /// Stores `node`, or null, as GC::Member's assignment does, through the write barrier hook.
    #[inline(always)]
    pub(crate) fn set(&self, node: Option<NodePointer>) {
        let compressed = node.map_or(0, NodePointer::compressed);
        store_member(&self.0, compressed);
    }
}

impl Default for NodeMember {
    fn default() -> Self {
        Self::null()
    }
}

/// A field that holds a document, laid out as C++'s GC::Member<DOM::Document>, which is what C++ sees it as. A document is
/// a node, whose compressed pointer is the document's, so it reads as a node.
#[repr(transparent)]
pub struct DocumentMember(Cell<u32>);

impl DocumentMember {
    #[inline(always)]
    pub fn get(&self) -> Option<NodePointer> {
        NonZeroU32::new(self.0.get()).map(NodePointer)
    }

    /// Stores `document`, as GC::Member's assignment does, through the write barrier hook.
    #[inline(always)]
    pub(crate) fn set(&self, document: NodePointer) {
        let compressed = document.compressed();
        store_member(&self.0, compressed);
    }
}

/// The state of a CharacterData node beyond that of every node.
/// https://dom.spec.whatwg.org/#characterdata
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct CharacterDataCore {
    #[snapshot(made_again = "as the node is made from its head")]
    data: StringField,
}

impl CharacterDataCore {
    /// The core of a new node whose data is `data`, which passes to it.
    #[inline(always)]
    pub(super) fn new(data: ak::Utf16String) -> Self {
        Self {
            data: StringField::from_owned(data),
        }
    }

    /// https://dom.spec.whatwg.org/#concept-cd-data
    #[inline(always)]
    pub fn data(&self) -> &StringField {
        &self.data
    }

    /// The data's string, whose reference passes to the caller, as the node is destroyed.
    ///
    /// # Safety
    ///
    /// The core must be that of a node that is being destroyed, which nothing reads after this.
    #[inline(always)]
    pub(super) unsafe fn take_data(&self) -> ak::Utf16String {
        // SAFETY: Guaranteed by the caller.
        unsafe { self.data.take() }
    }
}

/// The state of a ProcessingInstruction node beyond that of every CharacterData node, which Rust lays out at the end of
/// the node and C++ embeds in DOM::ProcessingInstruction.
/// https://dom.spec.whatwg.org/#interface-processinginstruction
#[derive(Trace)]
#[repr(C)]
pub struct ProcessingInstructionCore {
    /// https://dom.spec.whatwg.org/#concept-pi-target
    target: FlyStringField,
}

impl ProcessingInstructionCore {
    /// The core of a new node whose target is `target`, which passes to it.
    #[inline(always)]
    pub(super) fn new(target: ak::Utf16FlyString) -> Self {
        Self {
            target: FlyStringField::from_owned(target),
        }
    }

    #[inline(always)]
    pub fn target(&self) -> &FlyStringField {
        &self.target
    }

    /// Drops the strings of the core, as the node is destroyed.
    ///
    /// # Safety
    ///
    /// The core must be that of a node that is being destroyed, which nothing reads after this.
    #[inline(always)]
    pub(super) unsafe fn release(&self) {
        // SAFETY: Guaranteed by the caller.
        drop(unsafe { self.target.take() });
    }
}

/// The state of a DocumentType node beyond that of every node, which Rust lays out at the end of the node and C++ embeds
/// in DOM::DocumentType.
/// https://dom.spec.whatwg.org/#interface-documenttype
#[derive(Trace)]
#[repr(C)]
pub struct DocumentTypeCore {
    /// https://dom.spec.whatwg.org/#concept-doctype-name
    name: FlyStringField,
    /// https://dom.spec.whatwg.org/#concept-doctype-publicid
    public_id: StringField,
    /// https://dom.spec.whatwg.org/#concept-doctype-systemid
    system_id: StringField,
}

impl DocumentTypeCore {
    /// The core of a new doctype with the strings given, whose references pass to it.
    #[inline(always)]
    pub(super) fn new(name: ak::Utf16FlyString, public_id: ak::Utf16String, system_id: ak::Utf16String) -> Self {
        Self {
            name: FlyStringField::from_owned(name),
            public_id: StringField::from_owned(public_id),
            system_id: StringField::from_owned(system_id),
        }
    }

    #[inline(always)]
    pub fn name(&self) -> &FlyStringField {
        &self.name
    }

    #[inline(always)]
    pub fn public_id(&self) -> &StringField {
        &self.public_id
    }

    #[inline(always)]
    pub fn system_id(&self) -> &StringField {
        &self.system_id
    }

    /// Drops the strings of the core, as the node is destroyed.
    ///
    /// # Safety
    ///
    /// The core must be that of a node that is being destroyed, which nothing reads after this.
    #[inline(always)]
    pub(super) unsafe fn release(&self) {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            drop(self.name.take());
            drop(self.public_id.take());
            drop(self.system_id.take());
        }
    }
}

/// A field that holds an element or null, laid out as C++'s GC::Member<DOM::Element>, which is what C++ sees it as. An
/// element starts with its node, so it reads as a node.
#[repr(transparent)]
pub struct ElementMember(Cell<u32>);

impl ElementMember {
    /// A field that holds `element`, or null, as GC::Member's constructor makes it, which takes no write barrier.
    #[inline(always)]
    pub(super) fn new(element: Option<NodePointer>) -> Self {
        Self(Cell::new(element.map_or(0, NodePointer::compressed)))
    }

    #[inline(always)]
    pub fn get(&self) -> Option<NodePointer> {
        NonZeroU32::new(self.0.get()).map(NodePointer)
    }

    /// Stores `element`, or null, as GC::Member's assignment does, through the write barrier hook.
    #[inline(always)]
    pub(crate) fn set(&self, element: Option<NodePointer>) {
        let compressed = element.map_or(0, NodePointer::compressed);
        store_member(&self.0, compressed);
    }
}

impl Default for ElementMember {
    fn default() -> Self {
        Self::new(None)
    }
}

/// A field that holds a Window or null, laid out as C++'s GC::Member<HTML::Window>, which is what C++ sees it as. A
/// Window starts with its event target, so it reads as one.
#[derive(Trace)]
#[repr(transparent)]
pub struct WindowMember(EventTargetMember);

impl WindowMember {
    #[inline(always)]
    pub fn as_event_target_member(&self) -> &EventTargetMember {
        &self.0
    }
}

/// The name of the type that C++ sees the field as, see build.rs.
type InterfaceCellMember = InterfaceObjectMember;

/// Laid out as C++'s GC::Member<HTML::DOMStringList>.
#[derive(Trace)]
#[repr(transparent)]
pub struct DomStringListMember(WrappableMember);

impl AtRest for DomStringListMember {
    fn is_at_rest(&self) -> bool {
        self.0.is_at_rest()
    }
}

/// Laid out as C++'s GC::Member<NavigationTiming::PerformanceNavigationTiming>.
#[derive(Trace)]
#[repr(transparent)]
pub struct PerformanceNavigationTimingMember(WrappableMember);

impl AtRest for PerformanceNavigationTimingMember {
    fn is_at_rest(&self) -> bool {
        self.0.is_at_rest()
    }
}

/// Laid out as C++'s GC::Member<GC::Cell>.
#[derive(Trace)]
#[repr(transparent)]
pub struct ParserStartMember(WrappableMember);

/// A field that owns the host of a document's render state, or null until something needs the host, laid out as the
/// pointer C++ sees it as.
#[repr(transparent)]
pub struct RenderHostField(Cell<*const DocumentHost>);

// SAFETY: Visits the cells the host keeps: the nodes its style nodes name.
unsafe impl Trace for RenderHostField {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: The field owns the host, which lives until the document is destroyed.
        if let Some(host) = unsafe { self.0.get().as_ref() } {
            host.engine_memo().trace(visitor);
        }
    }
}

/// A field that holds the host of the style engine that tracks a document's tree, or null while none tracks it, laid
/// out as the pointer C++ sees it as. Rust sets it as the engine starts tracking the tree, and the host lives as long
/// as the document.
#[repr(transparent)]
pub struct StyleEngineHostField(Cell<*const DocumentHost>);

impl StyleEngineHostField {
    #[inline(always)]
    pub(super) const fn null() -> Self {
        Self(Cell::new(core::ptr::null()))
    }
}

/// The state of a Text node beyond that of every CharacterData node. A Text node without extras has no assigned slot and
/// no maximum length.
/// https://dom.spec.whatwg.org/#text
///
/// OPTIMIZATION: Only a Text node assigned to a slot, or the text node of a text control, has any of this state, so it
///               lives in the extras of the node, see rare_extras.rs, and every Text node is a smaller cell.
#[derive(Trace, SnapshotInParts)]
pub(super) struct TextCore {
    #[snapshot(refused = "a node in a shadow host")]
    assigned_slot: ElementMember,
    /// The maximum length of the text of the form control whose value the node holds, or TEXT_NO_MAX_LENGTH for none.
    #[snapshot(refused = "the text of a text control")]
    max_length: Cell<u32>,
    // NB: Whether the node holds the value of a password input is NODE_IS_PASSWORD_INPUT_TEXT.
}

/// What a Text node's max_length holds where it has no maximum length.
const TEXT_NO_MAX_LENGTH: u32 = u32::MAX;

impl Default for TextCore {
    fn default() -> Self {
        Self {
            assigned_slot: ElementMember::new(None),
            max_length: Cell::new(TEXT_NO_MAX_LENGTH),
        }
    }
}

impl TextCore {
    /// https://dom.spec.whatwg.org/#slotable-assigned-slot
    #[inline(always)]
    pub(super) fn assigned_slot(&self) -> Option<NodePointer> {
        self.assigned_slot.get()
    }

    pub(super) fn set_assigned_slot(&self, slot: Option<NodePointer>) {
        self.assigned_slot.set(slot);
    }

    /// The maximum length of the text of the form control whose value the node holds, if it has one.
    #[inline(always)]
    pub(crate) fn max_length(&self) -> Option<u32> {
        let max_length = self.max_length.get();
        (max_length != TEXT_NO_MAX_LENGTH).then_some(max_length)
    }

    #[inline(always)]
    pub(crate) fn set_max_length(&self, max_length: Option<u32>) {
        self.max_length.set(max_length.unwrap_or(TEXT_NO_MAX_LENGTH));
    }
}

/// A field that holds a shadow root or null, laid out as C++'s GC::Member<DOM::ShadowRoot>, which is what C++ sees it
/// as. A shadow root starts with its node, so it reads as a node.
#[repr(transparent)]
pub struct ShadowRootMember(Cell<u32>);

impl ShadowRootMember {
    /// A field that holds null, as GC::Member's default constructor makes it.
    #[inline(always)]
    pub(super) fn null() -> Self {
        Self(Cell::new(0))
    }

    #[inline(always)]
    pub fn get(&self) -> Option<NodePointer> {
        NonZeroU32::new(self.0.get()).map(NodePointer)
    }

    /// Stores `shadow_root`, or null, as GC::Member's assignment does, through the write barrier hook.
    #[inline(always)]
    pub(super) fn set(&self, shadow_root: Option<NodePointer>) {
        let compressed = shadow_root.map_or(0, NodePointer::compressed);
        store_member(&self.0, compressed);
    }
}

/// The state of a DocumentFragment node beyond that of every node, which C++ embeds in DOM::DocumentFragment as its only
/// storage of it.
/// https://dom.spec.whatwg.org/#documentfragment
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct DocumentFragmentCore {
    #[snapshot(refused = "the contents of a template element, or a shadow tree")]
    host: ElementMember,
    /// The style engine's number for the tree scope of a shadow root, or the document's where C++ has numbered none for
    /// it yet. Only a shadow root has a scope of its own.
    #[snapshot(made_again = "with the document")]
    style_engine_tree_scope: TreeScopeField,
}

impl super::direct_getters::Fields {
    pub const SHADOW_ROOT_HOST: Field = super::direct_getters::member(
        core::mem::offset_of!(super::prefix::DocumentFragmentPrefix, core)
            + core::mem::offset_of!(DocumentFragmentCore, host),
    );
}

impl DocumentFragmentCore {
    /// The core of a new DocumentFragment, which has no host, and the tree scope number 0, as the constructor of
    /// DOM::DocumentFragment makes it.
    #[inline(always)]
    pub(super) fn new() -> Self {
        Self {
            host: ElementMember(Cell::new(0)),
            style_engine_tree_scope: TreeScopeField(Cell::new(0)),
        }
    }

    /// The core of a new shadow root, whose host is `host`, and whose tree scope C++ numbers as it needs one.
    #[inline(always)]
    pub(super) fn with_host(host: NodePointer) -> Self {
        Self {
            host: ElementMember(Cell::new(host.compressed())),
            style_engine_tree_scope: TreeScopeField(Cell::new(0)),
        }
    }

    /// https://dom.spec.whatwg.org/#concept-documentfragment-host
    #[inline(always)]
    pub fn host(&self) -> Option<NodePointer> {
        self.host.get()
    }

    /// Sets the host, as a shadow root is attached to its host or detached from it.
    #[inline(always)]
    pub(crate) fn set_host(&self, host: Option<NodePointer>) {
        self.host.set(host);
    }

    #[inline(always)]
    pub fn style_engine_tree_scope(&self) -> TreeScopeID {
        self.style_engine_tree_scope.get()
    }

    #[inline(always)]
    pub(crate) fn set_style_engine_tree_scope(&self, tree_scope: TreeScopeID) {
        self.style_engine_tree_scope.0.set(tree_scope.0);
    }
}

/// Whether a node in the document has ever carried a blocking wheel event listener. It is never cleared: a node that
/// stopped carrying one still has descendants whose inherited state has to be derived when they move.
pub(super) const DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER: u8 = 1 << 0;
/// Whether an observer registered in the document has ever asked for "childList" records, which mutation_observers.rs
/// sets as one does, and as the document adopts a node one is registered on. It is never cleared. The same holds for
/// the two flags below.
pub const DOCUMENT_OBSERVES_CHILD_LIST: u8 = 1 << 1;
/// Whether an observer registered in the document has ever asked for "attributes" records.
pub const DOCUMENT_OBSERVES_ATTRIBUTES: u8 = 1 << 2;
/// Whether an observer registered in the document has ever asked for "characterData" records.
pub const DOCUMENT_OBSERVES_CHARACTER_DATA: u8 = 1 << 3;
/// Whether something but the document's mutation observers hears of every mutation in it: an assistive technology,
/// the document's translator or DevTools. C++ keeps it as their state changes.
pub const DOCUMENT_HAS_MUTATION_LISTENER: u8 = 1 << 4;
/// Whether the document's type is "html" rather than "xml". C++ sets it, and keeps the type nowhere else.
/// https://dom.spec.whatwg.org/#concept-document-type
pub const DOCUMENT_IS_HTML_DOCUMENT: u8 = 1 << 5;
/// Whether the document has an editing history, which hears of every mutation in it. C++ sets it as it makes the
/// history, which lives as long as the document.
pub const DOCUMENT_HAS_EDITING_HISTORY: u8 = 1 << 6;
/// Whether replacing the data of a node in the document with the same data keeps the offsets of the document's
/// selection, which C++ sets while it dispatches the input event of an editing command.
pub const DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT: u8 = 1 << 7;

// Who hears of the mutations in a document, where DOCUMENT_HAS_MUTATION_LISTENER does not say enough, a bit each in the
// listener flags byte of its core.

/// An assistive technology consumes the accessibility tree of the document's page.
pub const DOCUMENT_LISTENER_ACCESSIBILITY: u8 = 1 << 0;
/// The document's page tells DevTools of the changes to its DOM, see devtools_changes.rs.
pub const DOCUMENT_LISTENER_DEVTOOLS: u8 = 1 << 1;

// The flags of a document's core that concern its editing state, a bit each in its editing flags byte. C++ resets the
// CSS styling flag and the default single-line container name as document.open() resets the editing state of the
// document.

/// Whether a state override or a value override of the document is set, which Rust keeps as it sets and unsets them,
/// see history.rs, so that C++ crosses into Rust for them only where there are some.
/// https://w3c.github.io/editing/docs/execCommand/#state-override
pub const DOCUMENT_EDITING_HAS_COMMAND_OVERRIDES: u8 = 1 << 0;
/// The CSS styling flag of the document, which the styleWithCSS and useCSS commands set.
/// https://w3c.github.io/editing/docs/execCommand/#css-styling-flag
pub const DOCUMENT_EDITING_CSS_STYLING_FLAG: u8 = 1 << 1;
/// Whether the default single-line container name of the document is "p" rather than "div", which the
/// defaultParagraphSeparator command sets.
/// https://w3c.github.io/editing/docs/execCommand/#default-single-line-container-name
pub const DOCUMENT_EDITING_DEFAULT_SINGLE_LINE_CONTAINER_IS_P: u8 = 1 << 2;
/// Whether execCommand() or a command that a user edit runs is running in the document, which refuses to run another
/// meanwhile, see exec_command.rs.
pub const DOCUMENT_EDITING_INSIDE_EXEC_COMMAND: u8 = 1 << 4;
/// Whether execCommand() runs the action of the copy or the cut command in the document, whose script callbacks must not
/// run another command.
pub const DOCUMENT_EDITING_INSIDE_CLIPBOARD_EXEC_COMMAND: u8 = 1 << 5;
/// Whether a script runs execCommand() in the document on its own, rather than to edit for the user, as an edit that
/// the user would not lose.
pub const DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN: u8 = 1 << 6;
/// Whether the action of an editing command is being taken in the document, during which C++ leaves the styles of its
/// selection highlight alone.
pub const DOCUMENT_EDITING_RUNNING_COMMAND_ACTION: u8 = 1 << 7;

// The other flags of a document's core, a bit each in its extra flags byte, which C++ keeps.

/// Whether the document's custom element registry is a global custom element registry, which is kept as the registry is
/// set. Whether a registry is scoped never changes, so this changes only with the registry.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#is-a-global-custom-element-registry
pub const DOCUMENT_EXTRA_CUSTOM_ELEMENT_REGISTRY_IS_GLOBAL: u8 = 1 << 0;
/// Whether the user has edited the document, see did_make_user_edit() of editing/document_editing.rs. It is never
/// cleared.
pub const DOCUMENT_EXTRA_HAD_USER_EDITS: u8 = 1 << 1;
/// Whether the areas of the image maps of the document's images need to be published again before its next hit test,
/// which Rust keeps.
pub(super) const DOCUMENT_EXTRA_IMAGE_MAP_AREAS_NEED_PUBLICATION: u8 = 1 << 2;
/// Whether a scroll-state() query asked about a container of the document, which Rust keeps.
pub const DOCUMENT_EXTRA_HAS_SCROLL_STATE_QUERY_CONTAINERS: u8 = 1 << 6;
/// Whether the document was created by the algorithm for the appropriate template contents owner document of a
/// document. It never changes.
/// https://html.spec.whatwg.org/multipage/scripting.html#appropriate-template-contents-owner-document
pub(super) const DOCUMENT_EXTRA_CREATED_FOR_APPROPRIATE_TEMPLATE_CONTENTS: u8 = 1 << 3;
/// Whether the registered properties of the @property rules of the document's sheets need to be collected again.
pub const DOCUMENT_EXTRA_NEEDS_REGISTERED_PROPERTIES_CACHE_UPDATE: u8 = 1 << 4;
/// Whether the counter style registries of the document's style scopes need to be settled again.
pub const DOCUMENT_EXTRA_COUNTER_STYLE_SCOPES_NEED_UPDATE: u8 = 1 << 5;
/// Whether a form or fieldset element has ever connected to the document. Its insertion steps set this
/// before those of the controls inside it. Disconnecting the element leaves the bit set.
pub const DOCUMENT_EXTRA_HAS_FORM_OR_FIELDSET_ELEMENT: u8 = 1 << 7;

// The flags of a document's core that concern its style updates, a bit each in its style update flags byte.

/// Whether a style update of the document has applied reactions.
pub const DOCUMENT_STYLE_UPDATE_HAS_COMPLETED: u8 = 1 << 0;
/// Whether a style update flew beside the event loop whose reactions have not been drained yet.
pub const DOCUMENT_STYLE_UPDATE_HAS_FLOWN: u8 = 1 << 1;
pub const DOCUMENT_STYLE_UPDATE_NEEDS_MEDIA_RULE_EVALUATION: u8 = 1 << 2;

// The flags of a document's core that concern document.open(), document.write(), the loads of iframes and the expect
// links that may block its rendering, its keyboard scroll state and its SVG paint resources, a bit each in its open
// flags byte.
/// Whether a nested document.write() went past the limit of nested writes, which suppresses further writes until the
/// outermost one returns.
pub const DOCUMENT_OPEN_WRITE_LIMIT_REACHED: u8 = 1 << 0;
/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#iframe-load-in-progress
pub const DOCUMENT_OPEN_IFRAME_LOAD_IN_PROGRESS: u8 = 1 << 1;
/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#mute-iframe-load
pub const DOCUMENT_OPEN_MUTE_IFRAME_LOAD: u8 = 1 << 2;
/// Whether document.open() aborted the parser that a navigation that loads the document was to create.
pub const DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED: u8 = 1 << 3;
/// Whether a link element whose node document is the document has had the expect link type, see html/link.rs.
pub const DOCUMENT_OPEN_HAS_EXPECT_LINK: u8 = 1 << 4;
/// Whether the page ever gave the compositor a keyboard scroll state made from the document, which changes of its tree
/// may have to invalidate. Only the active document of a top-level traversable has one.
pub const DOCUMENT_OPEN_HAS_HAD_KEYBOARD_SCROLL_STATE: u8 = 1 << 5;
/// Whether an SVG element that describes a paint server or a filter was ever inserted in the document. Its insertion
/// steps set this before those of the elements inside it. Removing the element leaves the bit set.
pub const DOCUMENT_OPEN_HAS_HAD_SVG_PAINT_RESOURCE: u8 = 1 << 6;

// The values of a document's visibility state, which C++ sets, laid out as Bindings::DocumentVisibilityState.
// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
pub const DOCUMENT_VISIBILITY_STATE_VISIBLE: u8 = 0;
pub const DOCUMENT_VISIBILITY_STATE_HIDDEN: u8 = 1;

// The flags of a document's core that concern its style engine, a bit each in its style flags byte, which C++ keeps but
// where noted.

/// Whether the document's style engine may have deferred a style change transaction for a geometry read, which the
/// DOM's mutations consume first, see flush_deferred_style_change_event().
pub const DOCUMENT_STYLE_MAY_HAVE_DEFERRED_STYLE_CHANGE_EVENT: u8 = 1 << 0;
/// Whether the document is in quirks mode, where its IDs and classes match without their ASCII case.
/// https://dom.spec.whatwg.org/#concept-document-quirks
pub const DOCUMENT_STYLE_IN_QUIRKS_MODE: u8 = 1 << 1;
/// Whether the document's top layer contains an element, which Rust keeps, see top_layer.rs, so that C++ reads the top
/// layer only where it has members, such as as an element is removed.
/// https://drafts.csswg.org/css-position-4/#document-top-layer
pub const DOCUMENT_STYLE_HAS_TOP_LAYER_ELEMENTS: u8 = 1 << 2;
/// Whether an element with auto directionality, such as a dir=auto or bdi element, has ever been connected in the
/// document, which C++ sets as it finds one. It is never cleared. Without one, the text that joins or leaves the
/// document decides no element's directionality.
pub const DOCUMENT_STYLE_HAS_ELEMENT_WITH_AUTO_DIRECTIONALITY: u8 = 1 << 3;
/// Whether the document's style engine has noted arrivals it has yet to take in, and no children wait to arrive in a
/// display:none subtree, which C++ keeps as the style engine's state of either changes. Under it, a node that waits to
/// arrive with its parent element needs no arrival of its own recorded.
pub const DOCUMENT_STYLE_NOTES_ARRIVALS_WITHOUT_WAITING_CHILDREN: u8 = 1 << 4;
/// Whether the boundary events of a pointer have targeted a node of the document. It is never cleared. The removal of a
/// node of the document then runs the C++ steps that move such a target to its nearest connected ancestor.
pub const DOCUMENT_STYLE_HAS_HAD_POINTER_BOUNDARY_TARGET: u8 = 1 << 5;
/// Whether a text node of the document holds spelling markers, whose ::spelling-error highlights its style then
/// computes, which Rust keeps, see editing/spelling.rs.
pub const DOCUMENT_STYLE_HAS_SPELLING_MARKERS: u8 = 1 << 6;
/// Whether the spellchecker or the writing suggestions of the document follow the caret, so that C++ tells them of a
/// selection change, which Rust keeps, see editing/document_editing.rs.
pub const DOCUMENT_STYLE_EDITING_FOLLOWS_CARET: u8 = 1 << 7;

// The flags of a document's core that say what of its highlights is stale, a bit each, see document_highlights.rs.

/// The elements whose ::selection style the selection affects are to be found again, which C++ sets as well.
pub const DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE: u16 = 1 << 0;
/// The elements whose ::search-text style the find-in-page matches affect are to be found again.
pub const DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_NEEDS_UPDATE: u16 = 1 << 1;
/// The elements whose ::spelling-error style the spelling markers affect are to be found again.
pub const DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_NEEDS_UPDATE: u16 = 1 << 2;
/// The elements whose ::highlight() style the custom highlights affect are to be found again, which C++ sets as well.
pub const DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE: u16 = 1 << 3;
pub(super) const DOCUMENT_HIGHLIGHT_ALL_STYLES_NEED_UPDATE: u16 = DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE
    | DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_NEEDS_UPDATE
    | DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_NEEDS_UPDATE
    | DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE;
/// The style engine keeps the ::selection styles of some elements.
pub(super) const DOCUMENT_HIGHLIGHT_SELECTION_STYLE_IS_OBSERVED: u16 = 1 << 4;
/// The style engine keeps the ::search-text styles of some elements.
pub(super) const DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_IS_OBSERVED: u16 = 1 << 5;
/// The style engine keeps the ::spelling-error styles of some elements.
pub(super) const DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_IS_OBSERVED: u16 = 1 << 6;
/// The style engine keeps the ::highlight() styles of some elements.
pub(super) const DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_IS_OBSERVED: u16 = 1 << 7;
/// The elements whose ::highlight() style the custom highlights affect were found from a StaticRange, which a change to
/// the character data of the document can make valid or invalid.
pub const DOCUMENT_HIGHLIGHT_CUSTOM_OBSERVERS_READ_STATIC_RANGES: u16 = 1 << 8;
/// The boxes that the selection paints through are to be found again, which C++ sets.
pub const DOCUMENT_HIGHLIGHT_SELECTION_STATES_ARE_STALE: u16 = 1 << 9;
/// The boxes that the find-in-page matches paint through are to be found again.
pub(super) const DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STATES_ARE_STALE: u16 = 1 << 10;
/// The boxes that the spelling errors paint through are to be found again.
pub(super) const DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STATES_ARE_STALE: u16 = 1 << 11;
/// The boxes that the custom highlights paint through are to be found again.
pub(super) const DOCUMENT_HIGHLIGHT_CUSTOM_STATES_ARE_STALE: u16 = 1 << 12;
/// The highlight registry of the document has a custom highlight.
pub const DOCUMENT_HIGHLIGHT_HAS_CUSTOM_HIGHLIGHTS: u16 = 1 << 13;
/// The highlight registry of the document has a custom highlight with a range.
pub(super) const DOCUMENT_HIGHLIGHT_HAS_CUSTOM_RANGES: u16 = 1 << 14;

/// The flags of a document's core that concern its loading, a bit each in its loading flags byte.
#[repr(u8)]
#[derive(Clone, Copy, SnapshotFlags)]
pub enum DocumentLoadingFlag {
    /// https://html.spec.whatwg.org/multipage/document-lifecycle.html#page-showing
    #[snapshot(made_again = "as the loaded page is complete")]
    PageShowing = 1 << 0,
    /// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#print-when-loaded
    #[snapshot(waits_for = "a page that is to be printed")]
    PrintWhenLoaded = 1 << 1,
    /// https://html.spec.whatwg.org/multipage/dom.html#is-initial-about:blank
    #[snapshot(refused = "the document that a window starts with")]
    IsInitialAboutBlank = 1 << 2,
    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#active-parser-was-aborted
    #[snapshot(refused = "a document whose parser was stopped")]
    ActiveParserWasAborted = 1 << 3,
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#scripts-may-run-for-the-newly-created-document
    #[snapshot(made_again = "by the navigation")]
    ReadyToRunScripts = 1 << 4,
    /// Whether a navigation that loads the document will create its parser, but hasn't yet.
    #[snapshot(waits_for = "a document that loads")]
    NavigationParserIsPending = 1 << 5,
    /// https://dom.spec.whatwg.org/#document-allow-declarative-shadow-roots
    #[snapshot(made_again = "by the navigation")]
    AllowDeclarativeShadowRoots = 1 << 6,
    #[snapshot(waits_for = "a parser that runs")]
    XmlParserActive = 1 << 7,
}

#[repr(u8)]
#[derive(Clone, Copy, SnapshotFlags)]
pub enum DocumentLifecycleFlag {
    /// https://html.spec.whatwg.org/multipage/document-lifecycle.html#completely-loaded
    #[snapshot(made_again = "as the loaded page is complete")]
    IsCompletelyLoaded = 1 << 0,
    /// https://html.spec.whatwg.org/multipage/document-lifecycle.html#destroy-a-document
    #[snapshot(refused = "a document that was destroyed")]
    HasBeenDestroyed = 1 << 1,
    /// Whether the salvageable state of the document is false.
    /// https://html.spec.whatwg.org/multipage/document-lifecycle.html#concept-document-salvageable
    #[snapshot(made_again = "by what makes it so")]
    IsUnsalvageable = 1 << 2,
    /// Whether the document completely loaded without a node navigable, whose steps wait for one.
    #[snapshot(waits_for = "a document that loads")]
    CompletelyLoadedIsDeferred = 1 << 3,
    /// https://html.spec.whatwg.org/multipage/semantics.html#will-declaratively-refresh
    #[snapshot(refused = "a page that is to be loaded anew after a time")]
    WillDeclarativelyRefresh = 1 << 4,
    /// https://html.spec.whatwg.org/multipage/parsing.html#parser-cannot-change-the-mode-flag
    #[snapshot(refused = "a document whose mode its parser did not choose")]
    ParserCannotChangeTheMode = 1 << 5,
    /// https://dom.spec.whatwg.org/#concept-document-limited-quirks
    #[snapshot(in_part = DocumentHead::mode)]
    InLimitedQuirksMode = 1 << 6,
}

#[repr(u8)]
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ParserStartHold {
    None,
    /// The embedder holds the parser start, which the document has not reached yet.
    Requested,
    /// Scripts may run for the document once the embedder releases it.
    Holding,
}

#[derive(Clone, Copy)]
pub enum DocumentCell {
    AncestorOriginsList,
    SessionStorageHolder,
    LocalStorageHolder,
    NavigationTimingEntry,
    IntersectionObservers,
    ResizeObservers,
    ViewTransitions,
    CssImageResources,
    SharedResourceRequests,
    SvgResourceDocuments,
    Favicons,
}

/// https://html.spec.whatwg.org/multipage/dom.html#document-load-timing-info
#[repr(C)]
#[derive(Clone, Copy, Default, Snapshot)]
pub struct DocumentLoadTimingInfo {
    /// https://html.spec.whatwg.org/multipage/dom.html#navigation-start-time
    #[snapshot("navigation start time")]
    pub navigation_start_time: f64,
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-interactive-time
    #[snapshot("DOM interactive time")]
    pub dom_interactive_time: f64,
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-content-loaded-event-start-time
    #[snapshot("DOM content loaded event start time")]
    pub dom_content_loaded_event_start_time: f64,
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-content-loaded-event-end-time
    #[snapshot("DOM content loaded event end time")]
    pub dom_content_loaded_event_end_time: f64,
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-complete-time
    #[snapshot("DOM complete time")]
    pub dom_complete_time: f64,
    /// https://html.spec.whatwg.org/multipage/dom.html#load-event-start-time
    #[snapshot("load event start time")]
    pub load_event_start_time: f64,
    /// https://html.spec.whatwg.org/multipage/dom.html#load-event-end-time
    #[snapshot("load event end time")]
    pub load_event_end_time: f64,
    /// AD-HOC: When the current document readiness first became "loading", for PerformanceTiming's domLoading.
    #[snapshot("DOM loading time")]
    pub dom_loading_time: f64,
}

/// https://html.spec.whatwg.org/multipage/dom.html#document-unload-timing-info
#[repr(C)]
#[derive(Clone, Copy, Default, Snapshot)]
pub struct DocumentUnloadTimingInfo {
    /// https://html.spec.whatwg.org/multipage/dom.html#unload-event-start-time
    #[snapshot("unload event start time")]
    pub unload_event_start_time: f64,
    /// https://html.spec.whatwg.org/multipage/dom.html#unload-event-end-time
    #[snapshot("unload event end time")]
    pub unload_event_end_time: f64,
}

/// https://html.spec.whatwg.org/multipage/dom.html#documentreadystate
/// NB: Laid out as C++'s HTML::DocumentReadyState.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentReadyState {
    Loading,
    Interactive,
    Complete,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageDarkness {
    Unknown,
    Light,
    Dark,
}

/// The state of a document that the DOM algorithms in Rust read, which C++ embeds in DOM::Document as its only storage
/// of it.
/// https://dom.spec.whatwg.org/#interface-document
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct DocumentCore {
    /// The DOCUMENT_* flags.
    #[snapshot(flags = DocumentFlags)]
    flags: Cell<u8>,
    /// The DOCUMENT_EXTRA_* flags.
    #[snapshot(flags = DocumentExtraFlags)]
    extra_flags: Cell<u8>,
    /// The DOCUMENT_STYLE_* flags, in what was padding before the Window.
    #[snapshot(flags = DocumentStyleFlags)]
    style_flags: Cell<u8>,
    /// The DOCUMENT_EDITING_* flags, which the editing algorithms keep, in what was padding before the Window.
    #[snapshot(flags = DocumentEditingFlags)]
    editing_flags: Cell<u8>,
    /// The document's Window, which is its relevant global object while it has a browsing context.
    #[snapshot(made_again = "with the document")]
    window: WindowMember,
    /// The script element that the document's currentScript returns, which C++ sets as it runs the element's script.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-currentscript
    #[snapshot(waits_for = "a script that runs")]
    current_script: ElementMember,
    /// The live ranges whose start node's node document is the document, see range.rs.
    /// https://dom.spec.whatwg.org/#concept-live-range
    #[gc(untraced = "the document holds its live ranges weakly")]
    #[snapshot(refused = "a Range or a selection")]
    live_ranges: WeakCoreListField,
    /// The NodeIterator objects whose root's node document is the document, see traversal.rs.
    /// https://dom.spec.whatwg.org/#nodeiterator
    #[gc(untraced = "the document holds its NodeIterators weakly")]
    #[snapshot(refused = "a NodeIterator")]
    node_iterators: WeakCoreListField,
    /// The stamp of the last change to the children of a node whose node document is the document, see
    /// tree_version.rs.
    #[snapshot(made_again = "tells the states of one page from each other")]
    node_tree_version: Cell<u64>,
    /// The stamp of the last change to the children of a node whose node document is the document that added or
    /// removed an element.
    #[snapshot(made_again = "tells the states of one page from each other")]
    element_tree_version: Cell<u64>,
    /// The stamps the last changes to the state of the elements whose node document is the document that the filters
    /// of collections read took, one for each CollectionAttributeType but None.
    #[snapshot(made_again = "tells the states of one page from each other")]
    collection_attribute_versions: [Cell<u64>; COLLECTION_ATTRIBUTE_TYPE_COUNT],
    /// The version counters of the trees whose root is an element whose node document is the document, see
    /// tree_version.rs.
    #[snapshot(made_again = "tells the states of one page from each other")]
    element_rooted_tree_versions: TreeVersions,
    /// The elements of the document tree by their IDs, see id_map.rs.
    #[gc(untraced = "the map holds its elements weakly")]
    #[snapshot(made_again = "as the nodes are inserted")]
    ids: IdMapField,
    /// The host of the document's render state, which holds its style and its layout. It is made when something first
    /// needs it, so a document that never styles anything, such as one DOMParser creates, never makes one.
    #[snapshot(made_again = "style and layout run again")]
    render_host: RenderHostField,
    /// The host of the style engine that tracks the document's tree, which the DOM algorithms tell of what they change.
    #[snapshot(made_again = "with the document")]
    style_engine_host: StyleEngineHostField,
    /// The address of the heap the document was allocated in, which every node whose node document it is is allocated
    /// in too, see node_objects.rs. Rust writes it as it makes the document, and it never changes.
    #[gc(untraced = "the heap is no cell")]
    #[snapshot(made_again = "with the document")]
    heap: usize,
    /// The document's editing history, spellchecker and writing suggestions, see editing/document_editing.rs.
    #[snapshot(refused = "edits, or text that is checked for its spelling")]
    editing: DocumentEditingField,
    /// What the document knows of the animations associated with its elements.
    #[snapshot(made_again = "with the document, and any animation refuses its element")]
    animations: DocumentAnimationsField,
    /// The state of the steps of "the end" that run for the document, see html/the_end.rs.
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    parser_end_state: EndStateField,
    /// The selection associated with the document, whatever its browsing context, which the bindings make as C++
    /// initializes the document, and which never changes after, see selection/core.rs.
    /// https://w3c.github.io/selection-api/#dfn-selection
    #[snapshot(made_again = "with the document, and the range of a selection is among the live ranges")]
    pub(crate) selection: InterfaceCellMember,
    /// The custom element registry of the document, in what was padding after the selection.
    /// https://dom.spec.whatwg.org/#document-custom-element-registry
    #[snapshot(made_again = "with the document, and the bindings refuse one with definitions")]
    custom_element_registry: CustomElementRegistryMember,
    /// The focused area of the document, or null where its viewport is focused, see html/focus.rs.
    /// https://html.spec.whatwg.org/multipage/interaction.html#focused-area-of-the-document
    #[snapshot(refused = "an element that has the focus")]
    focused_area: NodeMember,
    /// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-starting-point
    #[snapshot(refused = "a place where the next press of Tab starts")]
    sequential_focus_navigation_starting_point: NodeMember,
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#unload-counter
    #[snapshot(waits_for = "a document that is left")]
    unload_counter: Cell<u32>,
    /// When the cursor last restarted its blink cycle, in nanoseconds of the monotonic clock.
    #[snapshot(made_again = "the cursor starts to blink anew")]
    pub(super) cursor_blink_cycle_start_time_ns: Cell<i64>,
    /// The tree positions of the document's elements, see element_tree_positions.rs.
    #[gc(untraced = "the positions hold no cells")]
    #[snapshot(made_again = "a cache")]
    element_tree_positions: ElementTreePositionsField,
    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#throw-on-dynamic-markup-insertion-counter
    #[snapshot(waits_for = "a custom element that the parser makes")]
    throw_on_dynamic_markup_insertion_counter: Cell<u32>,
    /// https://html.spec.whatwg.org/multipage/dom.html#current-document-readiness
    #[gc(untraced = "a readiness holds no cells")]
    #[snapshot(made_again = "as the loaded page is complete")]
    readiness: Cell<DocumentReadyState>,
    /// The flags of DocumentLoadingFlag.
    #[snapshot(flags = DocumentLoadingFlag)]
    loading_flags: Cell<u8>,
    /// The flags of the style scope of the document, see css/style/scope_sheets.rs.
    #[snapshot(made_again = "as style runs again")]
    style_scope_flags: Cell<u16>,
    /// The generation of the document's parser, which changes whenever a parser is associated with the document.
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    parser_generation: Cell<u64>,
    /// The HTML parser associated with the document, or null.
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    parser: HtmlParserMember,
    /// How deeply calls of document.write() on the document nest, see Bindings/Rust/src/dom/document.rs.
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    document_write_depth: Cell<u8>,
    /// The DOCUMENT_OPEN_* flags.
    #[snapshot(flags = DocumentOpenFlags)]
    open_flags: Cell<u8>,
    /// The visibility state of the document, a DOCUMENT_VISIBILITY_STATE_* value.
    /// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
    #[snapshot(in_part = DocumentHead::is_hidden)]
    visibility_state: Cell<u8>,
    /// The DocumentLifecycleFlag bits.
    #[snapshot(flags = DocumentLifecycleFlag)]
    lifecycle_flags: Cell<u8>,
    /// https://w3c.github.io/selection-api/#dfn-has-scheduled-selectionchange-event
    #[snapshot(waits_for = "a selectionchange event")]
    pub(super) has_scheduled_selectionchange_event: Cell<bool>,
    #[snapshot(made_again = "the content blocker sets it")]
    pub(crate) observes_removals: Cell<bool>,
    /// Whether a content filter took a class or an attribute off an element of the document.
    #[snapshot(refused = "a document that a content filter changed")]
    pub(crate) changed_by_content_blocker: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#target-element
    #[snapshot(refused = "an element that the fragment of the URL leads to")]
    target_element: NodeMember,
    /// https://html.spec.whatwg.org/multipage/scripting.html#associated-inert-template-document
    #[snapshot(refused = "a template element")]
    pub(crate) associated_inert_template_document: NodeMember,
    /// The node that the mouse hovers, as the boundary events of the mouse moved to it.
    #[snapshot(refused = "an element that the mouse is over")]
    hovered_node: NodeMember,
    /// https://html.spec.whatwg.org/multipage/semantics.html#pragma-set-default-language
    #[snapshot(in_part = DocumentHead::pragma_set_default_language)]
    pub(crate) pragma_set_default_language: OptionalStringField,
    /// The language the Content-Language header of the response the document was created from gave, which C++ sets as
    /// it creates the document.
    #[snapshot(in_part = DocumentHead::http_content_language)]
    pub(crate) http_content_language: OptionalStringField,
    /// https://html.spec.whatwg.org/multipage/dom.html#the-document's-referrer
    #[snapshot(in_part = DocumentHead::referrer)]
    referrer: StringField,
    /// https://dom.spec.whatwg.org/#concept-document-content-type
    #[snapshot(in_part = DocumentHead::content_type)]
    content_type: FlyStringField,
    /// https://dom.spec.whatwg.org/#concept-document-encoding
    #[snapshot(in_part = DocumentHead::encoding)]
    encoding: OptionalStringField,
    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-navigation-id
    #[snapshot(made_again = "of the navigation to the loaded page")]
    navigation_id: OptionalStringField,
    /// In milliseconds since the epoch, where has_last_modified is set.
    #[snapshot(in_part = DocumentHead::last_modified)]
    last_modified: Cell<i64>,
    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-ancestor-origins-list
    #[snapshot(made_again = "from the documents around it")]
    ancestor_origins_list: DomStringListMember,
    /// https://html.spec.whatwg.org/multipage/webstorage.html#session-storage-holder
    #[snapshot(refused = "sessionStorage")]
    session_storage_holder: WrappableMember,
    /// https://html.spec.whatwg.org/multipage/webstorage.html#local-storage-holder
    #[snapshot(refused = "localStorage")]
    local_storage_holder: WrappableMember,
    /// https://w3c.github.io/navigation-timing/#dfn-navigation-timing-entry
    #[snapshot(made_again = "with the performance entries of the window")]
    navigation_timing_entry: PerformanceNavigationTimingMember,
    /// See Bindings/Rust/src/intersection_observer/document_intersection_observers.rs.
    #[snapshot(refused = "an IntersectionObserver")]
    intersection_observers: ForeignCellMember,
    /// https://drafts.csswg.org/resize-observer-1/#dom-document-resizeobservers-slot
    #[snapshot(refused = "a ResizeObserver")]
    resize_observers: ForeignCellMember,
    /// https://drafts.csswg.org/css-view-transitions-1/#additions-to-document
    #[snapshot(refused = "a view transition")]
    view_transitions: ForeignCellMember,
    /// See Bindings/Rust/src/css/image_resources.rs.
    #[snapshot(refused = "an image that a style sheet names")]
    css_image_resources: ForeignCellMember,
    /// See Bindings/Rust/src/html/shared_resource_request.rs.
    #[snapshot(refused = "an image")]
    shared_resource_requests: ForeignCellMember,
    /// See Bindings/Rust/src/svg/resource_document.rs.
    #[snapshot(refused = "a file with SVG resources")]
    svg_resource_documents: ForeignCellMember,
    #[snapshot(refused = "an icon")]
    favicons: ForeignCellMember,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#concept-document-bc
    #[snapshot(made_again = "of the window of the loaded page")]
    browsing_context: BrowsingContextMember,
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    deferred_parser_start: ParserStartMember,
    #[snapshot(in_part = DocumentHead::http_status)]
    pub(crate) http_status: Cell<u16>,
    /// https://html.spec.whatwg.org/multipage/dom.html#load-timing-info
    #[gc(untraced = "the times hold no cells")]
    #[snapshot(in_part = DocumentTimes::load_timing)]
    load_timing_info: Cell<DocumentLoadTimingInfo>,
    /// https://html.spec.whatwg.org/multipage/dom.html#previous-document-unload-timing
    #[gc(untraced = "the times hold no cells")]
    #[snapshot(in_part = DocumentTimes::unload_timing_of_previous_document)]
    previous_document_unload_timing: Cell<DocumentUnloadTimingInfo>,
    /// The stamp of the last change to the set of style sheets of the document or of any of its shadow roots.
    #[snapshot(made_again = "tells the states of one page from each other")]
    style_sheet_set_generation: Cell<u64>,
    /// The stamp of the last change to what the style environment of the document gives the rules of its sheets.
    #[snapshot(made_again = "tells the states of one page from each other")]
    style_environment_version: Cell<u64>,
    /// The style sheets of the document, see css/style/scope_sheets.rs.
    #[snapshot(in_parts)]
    style_scope: StyleScopeField,
    /// What the document keeps for its style, see css/style/document_style.rs.
    #[gc(untraced = "it holds no cells")]
    #[snapshot(in_parts)]
    style: DocumentStyleField,
    /// The Picture-in-Picture element of the document, which C++ sets.
    /// https://w3c.github.io/picture-in-picture/#picture-in-picture-element
    #[snapshot(refused = "a video with a window of its own")]
    picture_in_picture_element: ElementMember,
    /// The relevant global object of the document, which never changes: its own Window, that of the document whose
    /// script made it, or the global object of a worker.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-global
    #[snapshot(made_again = "with the document")]
    relevant_global: EventTargetMember,
    /// See document_load_event_delayer.rs.
    #[snapshot(waits_for = "something that the load event waits for")]
    number_of_things_delaying_the_load_event: Cell<u32>,
    #[snapshot(waits_for = "a style sheet that loads")]
    number_of_pending_style_sheet_requests: Cell<u32>,
    /// https://html.spec.whatwg.org/multipage/dom.html#render-blocking-element-set
    #[snapshot(waits_for = "an element that blocks rendering")]
    render_blocking_elements: NodeListField,
    /// The elements whose animations the next style update settles, see slots::note_assigned_slot_changed().
    #[snapshot(made_again = "style and layout run again")]
    elements_whose_assigned_slot_changed: NodeListField,
    /// Those a style update in flight knows of, which the drain of its reactions settles.
    #[snapshot(made_again = "style and layout run again")]
    elements_whose_assigned_slot_change_flew_past: NodeListField,
    /// The potentially named elements of the document, in tree order, see html/named_properties.rs.
    #[snapshot(made_again = "as the nodes are inserted")]
    potentially_named_elements: NodeListField,
    /// The selector queries made of the document, and their results, see selector_query.rs.
    #[gc(untraced = "the cached results hold their nodes weakly")]
    #[snapshot(made_again = "a cache")]
    selector_queries: SelectorQueryCacheField,
    /// The find-in-page matches and the custom highlights of the document, see document_highlights.rs.
    #[snapshot(refused = "a custom highlight, or text that find in page found")]
    highlights: DocumentHighlightsField,
    /// What the document remembers for its accessibility tree, see html/document_accessibility.rs.
    #[gc(untraced = "it holds no cells")]
    #[snapshot(made_again = "a cache")]
    accessibility: DocumentAccessibilityField,
    /// The links of the document that a hover of the render clock reports, see html/hover_link.rs.
    #[gc(untraced = "it holds no cells")]
    #[snapshot(made_again = "a cache")]
    hover_links: HoverLinksField,
    /// The DOM tree version of the document when the DOCUMENT_HIGHLIGHT_*_STYLE_NEEDS_UPDATE flags last took a change to
    /// the tree into account.
    #[snapshot(made_again = "tells the states of one page from each other")]
    highlight_styles_dom_tree_version: Cell<u64>,
    /// The DOCUMENT_HIGHLIGHT_* flags.
    #[snapshot(made_again = "with the highlights")]
    highlight_flags: Cell<u16>,
    /// Whether the next rendering update is to evaluate the media query lists of the document, which C++ sets and clears
    /// as well.
    #[snapshot(made_again = "a loaded document evaluates them")]
    needs_media_query_list_evaluation: Cell<bool>,
    /// The DOCUMENT_LISTENER_* flags, which C++ keeps, in what was padding.
    #[snapshot(made_again = "the page is told")]
    listener_flags: Cell<u8>,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#fully-active
    #[snapshot(made_again = "as the document becomes active")]
    is_fully_active: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/parsing.html#ready-for-post-load-tasks
    #[snapshot(made_again = "the document of the loaded page has loaded")]
    ready_for_post_load_tasks: Cell<bool>,
    #[snapshot(refused = "a decoded image")]
    is_decoded_svg: Cell<bool>,
    #[snapshot(in_part = DocumentHead::last_modified)]
    has_last_modified: Cell<bool>,
    /// The cell of the MediaQueryLists of the document, or none where script made none, see
    /// Bindings/Rust/src/css/document_media_query_lists.rs.
    #[snapshot(refused = "a MediaQueryList")]
    media_query_lists: WrappableMember,
    /// The observable array of the adopted style sheets of the document, or none where script did not ask for it, see
    /// Bindings/Rust/src/dom/adopted_style_sheets.rs.
    #[snapshot(refused = "adopted style sheets")]
    adopted_style_sheets: WrappableMember,
    /// https://html.spec.whatwg.org/multipage/images.html#list-of-available-images
    #[snapshot(made_again = "the image loads again")]
    available_images: AvailableImagesField,
    /// The shadow roots of the document, see document_shadow_roots.rs.
    #[gc(untraced = "the document holds its shadow roots weakly")]
    #[snapshot(made_again = "as the nodes are inserted")]
    shadow_roots: ShadowRootLists,
    /// The anchor names of the document tree, see anchor_name_map.rs.
    #[snapshot(made_again = "as the nodes are inserted")]
    anchor_names: AnchorNameMapField,
    /// The scope that serves the insertion steps running in the document, see subtree_insertion_scope.rs.
    #[gc(untraced = "the scope lives on the stack")]
    #[snapshot(waits_for = "steps that insert nodes")]
    subtree_insertion_scope: SubtreeInsertionScopeField,
    /// The visual viewport of the document, see visual_viewport.rs.
    #[snapshot(refused = "a page that is zoomed with two fingers")]
    visual_viewport: VisualViewportState,
    /// The first base element of the document with an href attribute, in tree order, see html/base.rs.
    #[snapshot(made_again = "as the nodes are inserted")]
    first_base_element_with_href: NodeMember,
    /// The first base element of the document with a target attribute, in tree order, see html/base.rs.
    #[snapshot(made_again = "as the nodes are inserted")]
    first_base_element_with_target: NodeMember,
    /// The frozen base URL of the first base element with an href attribute, see html/base.rs.
    /// https://html.spec.whatwg.org/multipage/semantics.html#frozen-base-url
    #[gc(untraced = "a URL holds no cells")]
    #[snapshot(in_part = DocumentHead::frozen_base_url)]
    pub(crate) frozen_base_url: OptionalUrlField,
    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-about-base-url
    #[gc(untraced = "a URL holds no cells")]
    #[snapshot(refused = "the base URL of a document without a URL of its own")]
    pub(crate) about_base_url: OptionalUrlField,
    /// https://dom.spec.whatwg.org/#document-base-url-override
    #[gc(untraced = "a URL holds no cells")]
    #[snapshot(refused = "the base URL of a document without a URL of its own")]
    pub(crate) base_url_override: OptionalUrlField,
    /// https://dom.spec.whatwg.org/#concept-document-url
    #[gc(untraced = "a URL holds no cells")]
    #[snapshot(in_part = DocumentHead::url)]
    pub(crate) url: UrlField,
    /// https://dom.spec.whatwg.org/#concept-document-origin
    #[gc(untraced = "an origin holds no cells")]
    #[snapshot(made_again = "the browser loads the page with the response that it had")]
    pub(crate) origin: OriginField,
    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-policy-container
    #[gc(untraced = "a policy container holds no cells")]
    #[snapshot(made_again = "by the navigation, and the bindings refuse any policy")]
    policy_container: PolicyContainerField,
    /// https://html.spec.whatwg.org/multipage/browsers.html#active-sandboxing-flag-set
    #[gc(untraced = "the flags hold no cells")]
    #[snapshot(made_again = "the browser loads the page with the response that it had")]
    active_sandboxing_flag_set: Cell<SandboxingFlagSet>,
    /// https://html.spec.whatwg.org/multipage/dom.html#was-created-via-cross-origin-redirects
    #[snapshot(made_again = "of the navigation to the loaded page")]
    was_created_via_cross_origin_redirects: Cell<bool>,
    #[gc(untraced = "a hold holds no cells")]
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    parser_start_hold: Cell<ParserStartHold>,
    #[gc(untraced = "a cache mode holds no cells")]
    #[snapshot(made_again = "of the navigation to the loaded page")]
    navigation_cache_mode: Cell<CacheMode>,
    #[snapshot(made_again = "as the document becomes active")]
    observers_consider_document_fully_active: Cell<bool>,
    #[snapshot(made_again = "the document of the loaded page has loaded")]
    has_service_worker_jobs_waiting_for_dom_content_loaded: Cell<bool>,
    #[snapshot(made_again = "the document of the loaded page has loaded")]
    opened_contents_still_loading: Cell<bool>,
    #[snapshot(made_again = "of the navigation to the loaded page")]
    created_for_a_history_traversal: Cell<bool>,
    #[snapshot(made_again = "of the navigation to the loaded page")]
    window_is_taken_over_after_unload: Cell<bool>,
    #[snapshot(made_again = "the document of the loaded page has loaded")]
    needs_to_call_page_did_load: Cell<bool>,
    /// Whether the event loop has updated the rendering of the document.
    #[snapshot(made_again = "by the next rendering update")]
    has_been_rendered: Cell<bool>,
    #[snapshot(refused = "a callback for the frames of a video")]
    video_frame_request_callback_identifier: Cell<u32>,
    /// Whether the document had a body element as the children of its html element last changed.
    #[snapshot(made_again = "as the nodes are inserted")]
    had_body_element: Cell<bool>,
    /// Whether a scroll container of the document snapped its scroll, so that there may be snap areas. Never cleared.
    #[snapshot(made_again = "style and layout run again")]
    pub(crate) may_have_scroll_snap_areas: Cell<bool>,
    /// Whether the scroll containers of the document wait to be re-snapped after its next layout update.
    #[snapshot(made_again = "style and layout run again")]
    pub(crate) needs_scroll_container_resnap: Cell<bool>,
    /// Whether a layout tree was built since the document last had none.
    #[snapshot(made_again = "style and layout run again")]
    pub(crate) has_paint_state: Cell<bool>,
    /// Whether the document reads its layout as a frame in flight left it, rather than as script wrote it since.
    #[snapshot(made_again = "style and layout run again")]
    pub(crate) reads_layout_as_it_flew: Cell<bool>,
    /// Whether an image box of the last layout update was handed an image that was already there, so that it lays out
    /// again.
    #[snapshot(made_again = "style and layout run again")]
    pub(crate) owed_image_arrived: Cell<bool>,
    /// The DOCUMENT_STYLE_UPDATE_* flags.
    #[snapshot(made_again = "as style runs again")]
    style_update_flags: Cell<u8>,
    /// The viewport axes whose readers were invalidated since the last style update, as StyleEnvironmentChange.
    #[snapshot(made_again = "style and layout run again")]
    invalidated_viewport_axes: Cell<u8>,
    /// Whether the page is dark as it is, as force dark last saw it.
    #[gc(untraced = "a darkness holds no cells")]
    #[snapshot(made_again = "style and layout run again")]
    pub(crate) page_darkness: Cell<PageDarkness>,
    /// Whether the cursor over the page may differ from the one shown, as a style update changed that of some box.
    #[snapshot(made_again = "style and layout run again")]
    pub(crate) cursor_may_be_stale: Cell<bool>,
    /// Whether a meta element has ever set the referrer policy of the document.
    #[snapshot(made_again = "from the meta elements, or else the page is refused")]
    pub(crate) a_meta_element_has_set_the_referrer_policy: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-internal-ancestor-origin-objects-list
    #[gc(untraced = "an origin holds no cells")]
    #[snapshot(made_again = "from the documents around it")]
    pub(crate) internal_ancestor_origin_objects_list: OptionalOriginListField,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#node-navigable
    #[gc(untraced = "the document holds its navigable weakly")]
    #[snapshot(made_again = "of the window of the loaded page")]
    node_navigable: WeakNavigableMember,
    #[gc(untraced = "the document holds the navigable weakly")]
    #[snapshot(made_again = "of the navigation to the loaded page")]
    navigable_awaiting_activation: WeakNavigableMember,
    #[snapshot(made_again = "of the navigation to the loaded page")]
    full_activity_epoch: Cell<u64>,
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#latest-entry
    #[gc(untraced = "a session history entry holds no cells")]
    #[snapshot(made_again = "of the navigation to the loaded page")]
    pub(crate) latest_entry: SessionHistoryEntryField,
    #[gc(untraced)]
    #[snapshot(made_again = "a cache")]
    pub(super) shared_element_data: SharedElementDataField,
    #[gc(untraced = "the timer holds the document weakly")]
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    pub(crate) parser_start_hold_cap: NodeTimerField,
    #[gc(untraced = "the timer holds the document weakly")]
    #[snapshot(refused = "a page that is to be loaded anew after a time")]
    pub(crate) active_refresh_timer: NodeTimerField,
}

/// The number of attribute types whose changes DocumentCore counts for the collections.
pub const COLLECTION_ATTRIBUTE_TYPE_COUNT: usize = 6;

// NB: The style flags take what was padding, so the core keeps its size.
const _: () = assert!(core::mem::offset_of!(DocumentCore, window) == 4);
// NB: The unload counter, the depth of document.write() calls, the open flags, the visibility state, the lifecycle flags
//     and the number of things delaying the load event take what was padding.
const _: () = assert!(size_of::<DocumentCore>() == 880);

impl DocumentCore {
    pub(super) const CURRENT_SCRIPT_OFFSET: usize = core::mem::offset_of!(DocumentCore, current_script);

    /// The core of a new document with the URL `url` allocated in `heap`, which has no flags, Window, live ranges,
    /// NodeIterators or elements with IDs, and whose tree versions rust_dom_start_tree_versions_of_document() starts, as
    /// the constructor of DOM::Document makes it.
    #[inline(always)]
    pub(super) fn new(heap: *mut GCHeap, relevant_global: EventTargetMember, url: Url) -> Self {
        Self {
            flags: Cell::new(0),
            extra_flags: Cell::new(
                DOCUMENT_EXTRA_NEEDS_REGISTERED_PROPERTIES_CACHE_UPDATE
                    | DOCUMENT_EXTRA_COUNTER_STYLE_SCOPES_NEED_UPDATE,
            ),
            style_flags: Cell::new(0),
            editing_flags: Cell::new(0),
            window: WindowMember(EventTargetMember::null()),
            current_script: ElementMember::new(None),
            live_ranges: WeakCoreListField::empty(),
            node_iterators: WeakCoreListField::empty(),
            node_tree_version: Cell::new(0),
            element_tree_version: Cell::new(0),
            collection_attribute_versions: Default::default(),
            element_rooted_tree_versions: TreeVersions::new(),
            ids: IdMapField::empty(),
            render_host: RenderHostField(Cell::new(core::ptr::null())),
            style_engine_host: StyleEngineHostField::null(),
            heap: heap.expose_provenance(),
            editing: DocumentEditingField::null(),
            animations: DocumentAnimationsField::new(),
            parser_end_state: EndStateField::null(),
            selection: InterfaceCellMember::null(),
            custom_element_registry: CustomElementRegistryMember::null(),
            focused_area: NodeMember::null(),
            sequential_focus_navigation_starting_point: NodeMember::null(),
            unload_counter: Cell::new(0),
            cursor_blink_cycle_start_time_ns: Cell::new(0),
            element_tree_positions: ElementTreePositionsField::empty(),
            throw_on_dynamic_markup_insertion_counter: Cell::new(0),
            // https://html.spec.whatwg.org/multipage/dom.html#current-document-readiness
            // Each Document has a current document readiness, a string, initially "complete".
            // Spec Note: For Document objects created via the create and initialize a Document object algorithm, this
            //            will be immediately reset to "loading" before any script can observe the value of
            //            document.readyState. This default applies to other cases such as initial about:blank Documents
            //            or Documents without a browsing context.
            readiness: Cell::new(DocumentReadyState::Complete),
            loading_flags: Cell::new(0),
            style_scope_flags: Cell::new(STYLE_SCOPE_INITIAL_FLAGS),
            parser_generation: Cell::new(0),
            parser: HtmlParserMember::null(),
            document_write_depth: Cell::new(0),
            open_flags: Cell::new(0),
            visibility_state: Cell::new(DOCUMENT_VISIBILITY_STATE_HIDDEN),
            lifecycle_flags: Cell::new(0),
            has_scheduled_selectionchange_event: Cell::new(false),
            observes_removals: Cell::new(false),
            changed_by_content_blocker: Cell::new(false),
            target_element: NodeMember::null(),
            associated_inert_template_document: NodeMember::null(),
            hovered_node: NodeMember::null(),
            pragma_set_default_language: OptionalStringField::none(),
            http_content_language: OptionalStringField::none(),
            referrer: StringField::from_owned(ak::Utf16String::default()),
            content_type: FlyStringField::from_owned(ak::Utf16FlyString::from_utf8("application/xml")),
            encoding: OptionalStringField::none(),
            navigation_id: OptionalStringField::none(),
            last_modified: Cell::new(0),
            ancestor_origins_list: DomStringListMember(WrappableMember::null()),
            session_storage_holder: WrappableMember::null(),
            local_storage_holder: WrappableMember::null(),
            navigation_timing_entry: PerformanceNavigationTimingMember(WrappableMember::null()),
            intersection_observers: ForeignCellMember::null(),
            resize_observers: ForeignCellMember::null(),
            view_transitions: ForeignCellMember::null(),
            css_image_resources: ForeignCellMember::null(),
            shared_resource_requests: ForeignCellMember::null(),
            svg_resource_documents: ForeignCellMember::null(),
            favicons: ForeignCellMember::null(),
            browsing_context: BrowsingContextMember::null(),
            deferred_parser_start: ParserStartMember(WrappableMember::null()),
            parser_start_hold_cap: NodeTimerField::default(),
            active_refresh_timer: NodeTimerField::default(),
            http_status: Cell::new(0),
            load_timing_info: Cell::default(),
            previous_document_unload_timing: Cell::default(),
            style_sheet_set_generation: Cell::new(0),
            style_environment_version: Cell::new(0),
            style_scope: StyleScopeField::new(),
            style: DocumentStyleField::null(),
            picture_in_picture_element: ElementMember::new(None),
            relevant_global,
            number_of_things_delaying_the_load_event: Cell::new(0),
            number_of_pending_style_sheet_requests: Cell::new(0),
            render_blocking_elements: NodeListField::new(),
            elements_whose_assigned_slot_changed: NodeListField::new(),
            elements_whose_assigned_slot_change_flew_past: NodeListField::new(),
            potentially_named_elements: NodeListField::new(),
            selector_queries: SelectorQueryCacheField::empty(),
            highlights: DocumentHighlightsField::null(),
            accessibility: DocumentAccessibilityField::null(),
            hover_links: HoverLinksField::null(),
            highlight_styles_dom_tree_version: Cell::new(0),
            highlight_flags: Cell::new(DOCUMENT_HIGHLIGHT_ALL_STYLES_NEED_UPDATE),
            needs_media_query_list_evaluation: Cell::new(false),
            listener_flags: Cell::new(0),
            is_fully_active: Cell::new(false),
            ready_for_post_load_tasks: Cell::new(false),
            is_decoded_svg: Cell::new(false),
            has_last_modified: Cell::new(false),
            a_meta_element_has_set_the_referrer_policy: Cell::new(false),
            media_query_lists: WrappableMember::null(),
            adopted_style_sheets: WrappableMember::null(),
            available_images: AvailableImagesField::null(),
            shadow_roots: ShadowRootLists::default(),
            anchor_names: AnchorNameMapField::empty(),
            subtree_insertion_scope: SubtreeInsertionScopeField::null(),
            visual_viewport: VisualViewportState::new(),
            first_base_element_with_href: NodeMember::null(),
            first_base_element_with_target: NodeMember::null(),
            frozen_base_url: OptionalUrlField::default(),
            about_base_url: OptionalUrlField::default(),
            base_url_override: OptionalUrlField::default(),
            url: UrlField::new(url),
            origin: OriginField::new(Origin::new_opaque(OpaqueOriginKind::Standard)),
            policy_container: PolicyContainerField::null(),
            active_sandboxing_flag_set: Cell::default(),
            was_created_via_cross_origin_redirects: Cell::new(false),
            parser_start_hold: Cell::new(ParserStartHold::None),
            navigation_cache_mode: Cell::new(CacheMode::Default),
            observers_consider_document_fully_active: Cell::new(false),
            has_service_worker_jobs_waiting_for_dom_content_loaded: Cell::new(false),
            opened_contents_still_loading: Cell::new(false),
            created_for_a_history_traversal: Cell::new(false),
            window_is_taken_over_after_unload: Cell::new(false),
            needs_to_call_page_did_load: Cell::new(false),
            has_been_rendered: Cell::new(false),
            video_frame_request_callback_identifier: Cell::new(0),
            had_body_element: Cell::new(false),
            style_update_flags: Cell::new(0),
            invalidated_viewport_axes: Cell::new(0),
            page_darkness: Cell::new(PageDarkness::Unknown),
            cursor_may_be_stale: Cell::new(false),
            may_have_scroll_snap_areas: Cell::new(false),
            needs_scroll_container_resnap: Cell::new(false),
            has_paint_state: Cell::new(false),
            reads_layout_as_it_flew: Cell::new(false),
            owed_image_arrived: Cell::new(false),
            internal_ancestor_origin_objects_list: OptionalOriginListField::default(),
            node_navigable: WeakNavigableMember::null(),
            navigable_awaiting_activation: WeakNavigableMember::null(),
            full_activity_epoch: Cell::new(0),
            latest_entry: SessionHistoryEntryField::null(),
            shared_element_data: SharedElementDataField::default(),
        }
    }

    /// Sets the pragma-set default language of the document to `language`.
    pub(crate) fn set_pragma_set_default_language(&self, language: ak::Utf16String) {
        // SAFETY: The field holds a live AK::Optional<AK::Utf16String>, whose code units nothing borrows across a write.
        drop(unsafe { self.pragma_set_default_language.replace(Some(language)) });
    }

    /// The language of a node none of whose ancestors says one: the pragma-set default language, or else the language
    /// of the higher-level protocol, if either is set.
    pub(crate) fn default_language(&self) -> Option<&StringField> {
        self.pragma_set_default_language
            .get()
            .or_else(|| self.http_content_language.get())
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#the-document's-referrer
    pub(crate) fn referrer(&self) -> &StringField {
        &self.referrer
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#the-document's-referrer
    pub(crate) fn set_referrer(&self, referrer: ak::Utf16String) {
        // SAFETY: The field holds a live AK::Utf16String, whose code units nothing borrows across a write.
        drop(unsafe { self.referrer.replace(referrer) });
    }

    pub(crate) fn set_http_content_language(&self, language: ak::Utf16String) {
        // SAFETY: The field holds a live AK::Optional<AK::Utf16String>, whose code units nothing borrows across a
        //         write.
        drop(unsafe { self.http_content_language.replace(Some(language)) });
    }

    /// https://dom.spec.whatwg.org/#concept-document-content-type
    pub(crate) fn content_type(&self) -> &FlyStringField {
        &self.content_type
    }

    /// https://dom.spec.whatwg.org/#concept-document-content-type
    pub(crate) fn set_content_type(&self, content_type: ak::Utf16FlyString) {
        // SAFETY: The field holds a live AK::Utf16FlyString, whose code units nothing borrows across a write.
        drop(unsafe { self.content_type.replace(content_type) });
    }

    /// https://dom.spec.whatwg.org/#concept-document-encoding
    pub(crate) fn encoding(&self) -> Option<&StringField> {
        self.encoding.get()
    }

    /// https://dom.spec.whatwg.org/#concept-document-encoding
    pub(crate) fn set_encoding(&self, encoding: ak::Utf16String) {
        // SAFETY: The field holds a live AK::Optional<AK::Utf16String>, whose code units nothing borrows across a write.
        drop(unsafe { self.encoding.replace(Some(encoding)) });
    }

    pub(crate) fn encoding_or_default(&self) -> ak::Utf16String {
        self.encoding
            .get()
            .map_or_else(|| ak::Utf16String::from_ascii(b"UTF-8"), StringField::to_utf16_string)
    }

    /// https://html.spec.whatwg.org/multipage/browsers.html#active-sandboxing-flag-set
    pub(crate) fn active_sandboxing_flag_set(&self) -> SandboxingFlagSet {
        self.active_sandboxing_flag_set.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsers.html#active-sandboxing-flag-set
    pub(crate) fn set_active_sandboxing_flag_set(&self, sandboxing_flag_set: SandboxingFlagSet) {
        self.active_sandboxing_flag_set.set(sandboxing_flag_set);
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#was-created-via-cross-origin-redirects
    pub(crate) fn set_was_created_via_cross_origin_redirects(&self, value: bool) {
        self.was_created_via_cross_origin_redirects.set(value);
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#was-created-via-cross-origin-redirects
    pub(crate) fn was_created_via_cross_origin_redirects(&self) -> bool {
        self.was_created_via_cross_origin_redirects.get()
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-internal-ancestor-origin-objects-list
    pub(crate) fn set_internal_ancestor_origin_objects_list(&self, list: Vec<Origin>) {
        self.internal_ancestor_origin_objects_list.set(Some(Rc::new(list)));
    }

    pub(crate) fn last_modified(&self) -> Option<i64> {
        self.has_last_modified.get().then(|| self.last_modified.get())
    }

    pub(crate) fn set_last_modified(&self, milliseconds_since_epoch: i64) {
        self.last_modified.set(milliseconds_since_epoch);
        self.has_last_modified.set(true);
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#load-timing-info
    pub(crate) fn load_timing_info(&self) -> DocumentLoadTimingInfo {
        self.load_timing_info.get()
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#load-timing-info
    pub(crate) fn set_load_timing_info(&self, load_timing_info: DocumentLoadTimingInfo) {
        self.load_timing_info.set(load_timing_info);
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#previous-document-unload-timing
    pub(crate) fn previous_document_unload_timing(&self) -> DocumentUnloadTimingInfo {
        self.previous_document_unload_timing.get()
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#previous-document-unload-timing
    pub(crate) fn set_previous_document_unload_timing(&self, unload_timing: DocumentUnloadTimingInfo) {
        self.previous_document_unload_timing.set(unload_timing);
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#ready-for-post-load-tasks
    pub(crate) fn is_ready_for_post_load_tasks(&self) -> bool {
        self.ready_for_post_load_tasks.get()
    }

    pub(crate) fn deferred_parser_start(&self) -> &WrappableMember {
        &self.deferred_parser_start.0
    }

    pub(crate) fn parser_start_hold(&self) -> &Cell<ParserStartHold> {
        &self.parser_start_hold
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#ready-for-post-load-tasks
    pub(crate) fn set_is_ready_for_post_load_tasks(&self, value: bool) {
        self.ready_for_post_load_tasks.set(value);
    }

    /// Whether the document has yet to fire its load event, including for contents written after document.open().
    pub(crate) fn load_event_still_needed(&self) -> bool {
        !self.is_ready_for_post_load_tasks() || self.opened_contents_still_loading.get()
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-navigation-id
    pub(crate) fn navigation_id(&self) -> Option<&StringField> {
        self.navigation_id.get()
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-navigation-id
    pub(crate) fn clear_navigation_id(&self) {
        // SAFETY: The field holds a live AK::Optional<AK::Utf16String>, whose code units nothing borrows across a write.
        drop(unsafe { self.navigation_id.replace(None) });
    }

    pub(crate) fn navigation_cache_mode(&self) -> &Cell<CacheMode> {
        &self.navigation_cache_mode
    }

    pub(crate) fn is_loading_for_a_history_traversal(&self) -> bool {
        self.created_for_a_history_traversal.get()
            && !self.has_lifecycle_flag(DocumentLifecycleFlag::IsCompletelyLoaded)
    }

    pub(crate) fn has_service_worker_jobs_waiting_for_dom_content_loaded(&self) -> bool {
        self.has_service_worker_jobs_waiting_for_dom_content_loaded.get()
    }

    pub(crate) fn window_is_taken_over_after_unload(&self) -> bool {
        self.window_is_taken_over_after_unload.get()
    }

    pub(crate) fn observers_consider_document_fully_active(&self) -> &Cell<bool> {
        &self.observers_consider_document_fully_active
    }

    pub(crate) fn opened_contents_still_loading(&self) -> &Cell<bool> {
        &self.opened_contents_still_loading
    }

    pub(crate) fn has_been_rendered(&self) -> bool {
        self.has_been_rendered.get()
    }

    pub(crate) fn set_has_been_rendered(&self) {
        self.has_been_rendered.set(true);
    }

    pub(crate) fn needs_to_call_page_did_load(&self) -> &Cell<bool> {
        &self.needs_to_call_page_did_load
    }

    pub(crate) fn has_completed_style_update(&self) -> bool {
        self.style_update_flags.get() & DOCUMENT_STYLE_UPDATE_HAS_COMPLETED != 0
    }

    pub(crate) fn set_has_completed_style_update(&self) {
        self.style_update_flags
            .set(self.style_update_flags.get() | DOCUMENT_STYLE_UPDATE_HAS_COMPLETED);
    }

    pub(crate) fn has_flown_style_update(&self) -> bool {
        self.style_update_flags.get() & DOCUMENT_STYLE_UPDATE_HAS_FLOWN != 0
    }

    pub(crate) fn set_has_flown_style_update(&self, value: bool) {
        let flags = self.style_update_flags.get() & !DOCUMENT_STYLE_UPDATE_HAS_FLOWN;
        self.style_update_flags.set(match value {
            true => flags | DOCUMENT_STYLE_UPDATE_HAS_FLOWN,
            false => flags,
        });
    }

    pub(crate) fn needs_media_rule_evaluation(&self) -> bool {
        self.style_update_flags.get() & DOCUMENT_STYLE_UPDATE_NEEDS_MEDIA_RULE_EVALUATION != 0
    }

    pub(crate) fn set_needs_media_rule_evaluation(&self, value: bool) {
        let flags = self.style_update_flags.get() & !DOCUMENT_STYLE_UPDATE_NEEDS_MEDIA_RULE_EVALUATION;
        self.style_update_flags.set(match value {
            true => flags | DOCUMENT_STYLE_UPDATE_NEEDS_MEDIA_RULE_EVALUATION,
            false => flags,
        });
    }

    /// Has the next rendering update evaluate the media query lists and the media rules of the document.
    pub(crate) fn set_needs_media_query_evaluation(&self) {
        self.set_needs_media_query_list_evaluation();
        self.set_needs_media_rule_evaluation(true);
    }

    pub(crate) fn needs_media_query_list_evaluation(&self) -> bool {
        self.needs_media_query_list_evaluation.get()
    }

    pub(crate) fn take_needs_media_query_list_evaluation(&self) -> bool {
        self.needs_media_query_list_evaluation.take()
    }

    pub(crate) fn invalidated_viewport_axes(&self) -> &Cell<u8> {
        &self.invalidated_viewport_axes
    }

    pub(super) fn elements_whose_assigned_slot_changed(&self) -> &NodeListField {
        &self.elements_whose_assigned_slot_changed
    }

    pub(super) fn elements_whose_assigned_slot_change_flew_past(&self) -> &NodeListField {
        &self.elements_whose_assigned_slot_change_flew_past
    }

    pub(crate) fn had_body_element(&self) -> &Cell<bool> {
        &self.had_body_element
    }

    pub(crate) fn number_of_pending_style_sheet_requests(&self) -> &Cell<u32> {
        &self.number_of_pending_style_sheet_requests
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#render-blocking-element-set
    pub(crate) fn render_blocking_elements(&self) -> &NodeListField {
        &self.render_blocking_elements
    }

    pub(crate) fn is_decoded_svg(&self) -> bool {
        self.is_decoded_svg.get()
    }

    pub(crate) fn cell(&self, which: DocumentCell) -> Option<NonNull<core::ffi::c_void>> {
        match which {
            DocumentCell::AncestorOriginsList => self.ancestor_origins_list.0.get(),
            DocumentCell::SessionStorageHolder => self.session_storage_holder.get(),
            DocumentCell::LocalStorageHolder => self.local_storage_holder.get(),
            DocumentCell::NavigationTimingEntry => self.navigation_timing_entry.0.get(),
            DocumentCell::IntersectionObservers => self.intersection_observers.get(),
            DocumentCell::ResizeObservers => self.resize_observers.get(),
            DocumentCell::ViewTransitions => self.view_transitions.get(),
            DocumentCell::CssImageResources => self.css_image_resources.get(),
            DocumentCell::SharedResourceRequests => self.shared_resource_requests.get(),
            DocumentCell::SvgResourceDocuments => self.svg_resource_documents.get(),
            DocumentCell::Favicons => self.favicons.get(),
        }
    }

    /// # Safety
    ///
    /// `cell` must be the start of a live cell of the kind that `which` names.
    pub(crate) unsafe fn set_cell(&self, which: DocumentCell, cell: NonNull<core::ffi::c_void>) {
        match which {
            DocumentCell::AncestorOriginsList => self.ancestor_origins_list.0.set(cell),
            DocumentCell::SessionStorageHolder => self.session_storage_holder.set(cell),
            DocumentCell::LocalStorageHolder => self.local_storage_holder.set(cell),
            DocumentCell::NavigationTimingEntry => self.navigation_timing_entry.0.set(cell),
            DocumentCell::IntersectionObservers => self.intersection_observers.set(cell),
            DocumentCell::ResizeObservers => self.resize_observers.set(cell),
            DocumentCell::ViewTransitions => self.view_transitions.set(cell),
            DocumentCell::CssImageResources => self.css_image_resources.set(cell),
            DocumentCell::SharedResourceRequests => self.shared_resource_requests.set(cell),
            DocumentCell::SvgResourceDocuments => self.svg_resource_documents.set(cell),
            DocumentCell::Favicons => self.favicons.set(cell),
        }
    }

    /// The heap the document was allocated in.
    #[inline(always)]
    pub(crate) fn heap(&self) -> *mut GCHeap {
        core::ptr::with_exposed_provenance_mut(self.heap)
    }

    /// Releases what the core owns outside of the heap, as LibGC destroys the document.
    ///
    /// # Safety
    ///
    /// The core must be that of a document that is being destroyed, and nothing may read the map, the live ranges or the
    /// NodeIterators after.
    pub(super) unsafe fn release(&self, main_thread: &mut MainThread<'_>) {
        self.style_scope.release();
        self.ids.release(main_thread);
        self.live_ranges.release();
        self.node_iterators.release();
        self.element_tree_positions.release();
        // SAFETY: Nothing reads the editing state of a document that is being destroyed.
        unsafe { self.editing.release() };
        // SAFETY: Nothing reads what a document that is being destroyed knows of animations. A finalizer of another
        //         dead cell can still have done so, before the collection swept the document.
        unsafe { self.animations.release() };
        self.parser_end_state.set(None);
        self.render_blocking_elements.free();
        self.elements_whose_assigned_slot_changed.free();
        self.elements_whose_assigned_slot_change_flew_past.free();
        self.potentially_named_elements.free();
        self.selector_queries.release();
        self.shared_element_data.release(main_thread);
        // SAFETY: Nothing reads the highlights of a document that is being destroyed.
        unsafe { self.highlights.release() };
        // SAFETY: As above.
        unsafe { self.available_images.release() };
        // SAFETY: As above.
        unsafe { self.accessibility.release() };
        // SAFETY: As above.
        unsafe { self.style.release() };
        // SAFETY: As above.
        unsafe { self.hover_links.release() };
        // SAFETY: Nothing reads the strings of a document that is being destroyed.
        unsafe {
            drop(self.pragma_set_default_language.replace(None));
            drop(self.http_content_language.replace(None));
            drop(self.referrer.take());
            drop(self.content_type.take());
            drop(self.encoding.replace(None));
            drop(self.navigation_id.replace(None));
        }
        self.style_engine_host.0.set(core::ptr::null());
        let render_host = self.render_host.0.replace(core::ptr::null());
        if !render_host.is_null() {
            // SAFETY: set_render_host() took the host out of its box, and nothing reaches the render state of a
            //         document that is being destroyed.
            unsafe { Box::from_raw(render_host.cast_mut()) }.destroy();
        }
    }

    #[inline(always)]
    pub(crate) fn accessibility_interested(&self) -> bool {
        self.listener_flags.get() & DOCUMENT_LISTENER_ACCESSIBILITY != 0
    }

    #[inline(always)]
    pub(crate) fn reports_changes_to_devtools(&self) -> bool {
        self.listener_flags.get() & DOCUMENT_LISTENER_DEVTOOLS != 0
    }

    pub(crate) fn accessibility(&self) -> &DocumentAccessibilityField {
        &self.accessibility
    }

    pub(crate) fn style(&self) -> &DocumentStyleField {
        &self.style
    }

    /// The field that owns the document's find-in-page matches and custom highlights.
    #[inline(always)]
    pub(super) fn highlights(&self) -> &DocumentHighlightsField {
        &self.highlights
    }

    pub(crate) fn available_images(&self) -> &AvailableImagesField {
        &self.available_images
    }

    pub(crate) fn adopted_style_sheets(&self) -> &WrappableMember {
        &self.adopted_style_sheets
    }

    /// The field of the cell of the document's MediaQueryLists.
    #[inline(always)]
    pub(super) fn media_query_lists(&self) -> &WrappableMember {
        &self.media_query_lists
    }

    /// Has the next rendering update evaluate the media query lists of the document.
    #[inline(always)]
    pub(crate) fn set_needs_media_query_list_evaluation(&self) {
        self.needs_media_query_list_evaluation.set(true);
    }

    /// The visual viewport of the document.
    #[inline(always)]
    pub(super) fn visual_viewport(&self) -> &VisualViewportState {
        &self.visual_viewport
    }

    /// The DOM tree version of the document when the highlight styles last took a change to the tree into account.
    #[inline(always)]
    pub(super) fn highlight_styles_dom_tree_version(&self) -> &Cell<u64> {
        &self.highlight_styles_dom_tree_version
    }

    /// The DOCUMENT_HIGHLIGHT_* flags.
    #[inline(always)]
    pub(crate) fn highlight_flags(&self) -> &Cell<u16> {
        &self.highlight_flags
    }

    /// Sets the DOCUMENT_HIGHLIGHT_* flags `flags`.
    #[inline(always)]
    pub(crate) fn add_highlight_flags(&self, flags: u16) {
        self.highlight_flags.set(self.highlight_flags.get() | flags);
    }

    /// The selector queries made of the document, see selector_query.rs.
    #[inline(always)]
    pub(super) fn selector_queries(&self) -> &SelectorQueryCacheField {
        &self.selector_queries
    }

    /// The potentially named elements of the document, see html/named_properties.rs.
    #[inline(always)]
    pub(crate) fn potentially_named_elements(&self) -> &NodeListField {
        &self.potentially_named_elements
    }

    #[inline(always)]
    pub(super) fn subtree_insertion_scope(&self) -> &SubtreeInsertionScopeField {
        &self.subtree_insertion_scope
    }

    /// The links of the document that a hover of the render clock reports.
    #[inline(always)]
    pub(crate) fn hover_links(&self) -> &HoverLinksField {
        &self.hover_links
    }

    /// The field that owns the document's editing history, spellchecker and writing suggestions.
    #[inline(always)]
    pub(crate) fn editing(&self) -> &DocumentEditingField {
        &self.editing
    }

    /// The field that owns what the document knows of animations.
    #[inline(always)]
    pub(crate) fn animations(&self) -> &DocumentAnimationsField {
        &self.animations
    }

    /// The state of the steps of "the end" that run for the document.
    #[inline(always)]
    pub(crate) fn parser_end_state(&self) -> &EndStateField {
        &self.parser_end_state
    }

    /// The HTML parser associated with the document.
    #[inline(always)]
    pub(crate) fn parser(&self) -> Option<NonNull<HtmlParser>> {
        self.parser.get()
    }

    #[inline(always)]
    pub(crate) fn parser_generation(&self) -> u64 {
        self.parser_generation.get()
    }

    /// Associates `parser` with the document.
    pub(crate) fn associate_parser(&self, parser: NonNull<HtmlParser>) {
        self.parser_generation.set(self.parser_generation.get() + 1);
        self.parser.set(Some(parser));
        self.set_loading_flag(DocumentLoadingFlag::NavigationParserIsPending, false);
    }

    /// Leaves the document without a parser, and its parser generation as it is.
    pub(crate) fn detach_parser(&self) {
        self.parser.set(None);
    }

    /// Sets the DOCUMENT_STYLE_* flag `flag`, which Rust keeps, where `value` holds, and clears it otherwise.
    #[inline(always)]
    pub(crate) fn set_rust_style_flag(&self, flag: u8, value: bool) {
        let flags = self.style_flags.get();
        self.style_flags.set(if value { flags | flag } else { flags & !flag });
    }

    /// Whether the DOCUMENT_STYLE_* flag `flag` is set.
    #[inline(always)]
    pub(crate) fn has_style_flag(&self, flag: u8) -> bool {
        self.style_flags.get() & flag != 0
    }

    /// The DOCUMENT_* flags.
    #[inline(always)]
    pub fn flags(&self) -> u8 {
        self.flags.get()
    }

    /// Sets the DOCUMENT_* flags `flags`.
    #[inline(always)]
    pub(crate) fn add_flags(&self, flags: u8) {
        self.flags.set(self.flags.get() | flags);
    }

    /// Clears the DOCUMENT_* flags `flags`.
    #[inline(always)]
    pub(crate) fn remove_flags(&self, flags: u8) {
        self.flags.set(self.flags.get() & !flags);
    }

    /// Whether the DOCUMENT_EDITING_* flag `flag` is set.
    #[inline(always)]
    pub(crate) fn has_editing_flag(&self, flag: u8) -> bool {
        self.editing_flags.get() & flag != 0
    }

    /// Sets the DOCUMENT_EDITING_* flag `flag` where `value` holds, and clears it otherwise.
    #[inline(always)]
    pub(crate) fn set_editing_flag(&self, flag: u8, value: bool) {
        let flags = self.editing_flags.get();
        self.editing_flags.set(if value { flags | flag } else { flags & !flag });
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#concept-document-bc
    #[inline(always)]
    pub(crate) fn browsing_context(&self) -> Option<BrowsingContextRef> {
        self.browsing_context.get()
    }

    #[inline(always)]
    pub(crate) fn has_browsing_context(&self) -> bool {
        self.browsing_context().is_some()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#concept-document-bc
    pub(crate) fn clear_browsing_context(&self) {
        self.browsing_context.clear();
    }

    /// Whether `flag` is set.
    #[inline(always)]
    pub(crate) fn has_loading_flag(&self, flag: DocumentLoadingFlag) -> bool {
        self.loading_flags.get() & flag as u8 != 0
    }

    /// Sets `flag` where `value` holds, and clears it otherwise.
    #[inline(always)]
    pub(crate) fn set_loading_flag(&self, flag: DocumentLoadingFlag, value: bool) {
        let (flags, flag) = (self.loading_flags.get(), flag as u8);
        self.loading_flags.set(if value { flags | flag } else { flags & !flag });
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#current-document-readiness
    #[inline(always)]
    pub(crate) fn readiness(&self) -> DocumentReadyState {
        self.readiness.get()
    }

    /// Sets only the value, see update_the_current_document_readiness().
    pub(crate) fn set_readiness(&self, readiness: DocumentReadyState) {
        self.readiness.set(readiness);
    }

    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#throw-on-dynamic-markup-insertion-counter
    #[inline(always)]
    pub(crate) fn throw_on_dynamic_markup_insertion_counter(&self) -> u32 {
        self.throw_on_dynamic_markup_insertion_counter.get()
    }

    /// Increments the throw-on-dynamic-markup-insertion counter of the document.
    #[inline(always)]
    pub(crate) fn increment_throw_on_dynamic_markup_insertion_counter(&self) {
        let counter = &self.throw_on_dynamic_markup_insertion_counter;
        counter.set(counter.get() + 1);
    }

    /// Decrements the throw-on-dynamic-markup-insertion counter of the document.
    #[inline(always)]
    pub(crate) fn decrement_throw_on_dynamic_markup_insertion_counter(&self) {
        let counter = &self.throw_on_dynamic_markup_insertion_counter;
        counter.set(counter.get().checked_sub(1).expect("the counter was incremented"));
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#unload-counter
    #[inline(always)]
    pub(crate) fn unload_counter(&self) -> u32 {
        self.unload_counter.get()
    }

    pub(crate) fn node_navigable(&self) -> &WeakNavigableMember {
        &self.node_navigable
    }

    pub(crate) fn navigable_awaiting_activation(&self) -> &WeakNavigableMember {
        &self.navigable_awaiting_activation
    }

    #[inline(always)]
    pub(crate) fn known_full_activity(&self, epoch: u64) -> Option<bool> {
        (self.full_activity_epoch.get() == epoch).then(|| self.is_fully_active.get())
    }

    pub(crate) fn set_known_full_activity(&self, epoch: u64, is_fully_active: bool) {
        self.is_fully_active.set(is_fully_active);
        self.full_activity_epoch.set(epoch);
    }

    pub(crate) fn increment_unload_counter(&self) {
        self.unload_counter.set(self.unload_counter.get() + 1);
    }

    pub(crate) fn decrement_unload_counter(&self) {
        self.unload_counter.set(self.unload_counter.get() - 1);
    }

    /// How deeply calls of document.write() on the document nest.
    #[inline(always)]
    pub(crate) fn document_write_depth(&self) -> &Cell<u8> {
        &self.document_write_depth
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
    pub(crate) fn visibility_state(&self) -> u8 {
        self.visibility_state.get()
    }

    /// Sets only the value, see update_the_visibility_state().
    pub(crate) fn set_visibility_state(&self, visibility_state: u8) {
        self.visibility_state.set(visibility_state);
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
    #[inline(always)]
    pub(crate) fn is_hidden(&self) -> bool {
        self.visibility_state.get() == DOCUMENT_VISIBILITY_STATE_HIDDEN
    }

    #[inline(always)]
    pub(crate) fn has_lifecycle_flag(&self, flag: DocumentLifecycleFlag) -> bool {
        self.lifecycle_flags.get() & flag as u8 != 0
    }

    pub(crate) fn set_lifecycle_flag(&self, flag: DocumentLifecycleFlag, value: bool) {
        let flag = flag as u8;
        let flags = self.lifecycle_flags.get();
        self.lifecycle_flags
            .set(if value { flags | flag } else { flags & !flag });
    }

    #[inline(always)]
    pub(crate) fn number_of_things_delaying_the_load_event(&self) -> &Cell<u32> {
        &self.number_of_things_delaying_the_load_event
    }

    /// Whether the DOCUMENT_OPEN_* flag `flag` is set.
    #[inline(always)]
    pub(crate) fn has_open_flag(&self, flag: u8) -> bool {
        self.open_flags.get() & flag != 0
    }

    /// Sets the DOCUMENT_OPEN_* flag `flag` where `value` holds, and clears it otherwise.
    #[inline(always)]
    pub(crate) fn set_open_flag(&self, flag: u8, value: bool) {
        let flags = self.open_flags.get();
        self.open_flags.set(if value { flags | flag } else { flags & !flag });
    }

    /// Notes whether a state override or a value override of the document is set.
    #[inline(always)]
    pub(crate) fn set_has_command_overrides(&self, has_command_overrides: bool) {
        self.set_editing_flag(DOCUMENT_EDITING_HAS_COMMAND_OVERRIDES, has_command_overrides);
    }

    pub(crate) fn style_sheet_set_generation(&self) -> u64 {
        self.style_sheet_set_generation.get()
    }

    pub(crate) fn note_style_sheet_set_change(&self) {
        self.style_sheet_set_generation
            .set(self.style_sheet_set_generation.get() + 1);
    }

    pub(crate) fn style_environment_version(&self) -> u64 {
        self.style_environment_version.get()
    }

    pub(crate) fn bump_style_environment_version(&self) {
        self.style_environment_version
            .set(self.style_environment_version.get() + 1);
        crate::animations::rendering_trace::note_rendering_trace_event("style environment changed");
    }

    /// Whether the document's style engine may have a deferred style change event to consume, see
    /// DOCUMENT_STYLE_MAY_HAVE_DEFERRED_STYLE_CHANGE_EVENT.
    #[inline(always)]
    pub(crate) fn may_have_deferred_style_change_event(&self) -> bool {
        self.style_flags.get() & DOCUMENT_STYLE_MAY_HAVE_DEFERRED_STYLE_CHANGE_EVENT != 0
    }

    pub(crate) fn set_may_have_deferred_style_change_event(&self, value: bool) {
        let flags = self.style_flags.get() & !DOCUMENT_STYLE_MAY_HAVE_DEFERRED_STYLE_CHANGE_EVENT;
        self.style_flags.set(if value {
            flags | DOCUMENT_STYLE_MAY_HAVE_DEFERRED_STYLE_CHANGE_EVENT
        } else {
            flags
        });
    }

    /// Whether the boundary events of a pointer have targeted a node of the document, see
    /// DOCUMENT_STYLE_HAS_HAD_POINTER_BOUNDARY_TARGET.
    #[inline(always)]
    pub(super) fn has_had_pointer_boundary_target(&self) -> bool {
        self.style_flags.get() & DOCUMENT_STYLE_HAS_HAD_POINTER_BOUNDARY_TARGET != 0
    }

    /// Notes that the boundary events of a pointer target a node of the document, see
    /// DOCUMENT_STYLE_HAS_HAD_POINTER_BOUNDARY_TARGET.
    pub(crate) fn note_pointer_boundary_target(&self) {
        self.style_flags
            .set(self.style_flags.get() | DOCUMENT_STYLE_HAS_HAD_POINTER_BOUNDARY_TARGET);
    }

    /// Whether the document's top layer contains an element.
    #[inline(always)]
    pub(super) fn has_top_layer_elements(&self) -> bool {
        self.style_flags.get() & DOCUMENT_STYLE_HAS_TOP_LAYER_ELEMENTS != 0
    }

    /// Sets whether the document's top layer contains an element, see DOCUMENT_STYLE_HAS_TOP_LAYER_ELEMENTS.
    #[inline(always)]
    pub(super) fn set_has_top_layer_elements(&self, value: bool) {
        let flags = self.style_flags.get();
        self.style_flags.set(if value {
            flags | DOCUMENT_STYLE_HAS_TOP_LAYER_ELEMENTS
        } else {
            flags & !DOCUMENT_STYLE_HAS_TOP_LAYER_ELEMENTS
        });
    }

    /// The host of the style engine that tracks the document's tree, or none while none tracks it.
    #[inline(always)]
    pub(crate) fn style_scope(&self) -> &StyleScopeField {
        &self.style_scope
    }

    pub(crate) fn style_scope_flags(&self) -> &Cell<u16> {
        &self.style_scope_flags
    }

    /// The host of the document's render state, if something needed one yet.
    #[inline(always)]
    pub(crate) fn render_host(&self) -> Option<&DocumentHost> {
        // SAFETY: The field owns the host, which lives until the document is destroyed.
        unsafe { self.render_host.0.get().as_ref() }
    }

    /// Gives the document `host`, as it has none yet.
    pub(crate) fn set_render_host(&self, host: Box<DocumentHost>) {
        let previous = self.render_host.0.replace(Box::into_raw(host));
        assert!(previous.is_null(), "a document makes the host of its render state once");
    }

    pub(crate) fn set_style_engine_host(&self, host: &'static DocumentHost) {
        self.style_engine_host.0.set(host);
    }

    pub fn style_engine_host(&self) -> Option<&DocumentHost> {
        // SAFETY: set_style_engine_host() points the field at the host of the document's style engine, which lives as
        //         long as the document.
        unsafe { self.style_engine_host.0.get().as_ref() }
    }

    /// Whether an element with auto directionality has ever been connected in the document, see
    /// DOCUMENT_STYLE_HAS_ELEMENT_WITH_AUTO_DIRECTIONALITY.
    #[inline(always)]
    pub(crate) fn has_element_with_auto_directionality(&self) -> bool {
        self.style_flags.get() & DOCUMENT_STYLE_HAS_ELEMENT_WITH_AUTO_DIRECTIONALITY != 0
    }

    /// Notes that an element with auto directionality was connected in the document.
    #[inline(always)]
    pub(crate) fn set_has_element_with_auto_directionality(&self) {
        self.style_flags
            .set(self.style_flags.get() | DOCUMENT_STYLE_HAS_ELEMENT_WITH_AUTO_DIRECTIONALITY);
    }

    /// Whether a connecting node that waits to arrive with its parent element needs no arrival of its own recorded: the
    /// document's style engine notes arrivals while no children wait in a display:none subtree, and has no deferred
    /// style change event to consume, see DOCUMENT_STYLE_NOTES_ARRIVALS_WITHOUT_WAITING_CHILDREN and
    /// DOCUMENT_STYLE_MAY_HAVE_DEFERRED_STYLE_CHANGE_EVENT.
    #[inline(always)]
    pub(super) fn arrivals_wait_with_parent_elements(&self) -> bool {
        let flags = DOCUMENT_STYLE_NOTES_ARRIVALS_WITHOUT_WAITING_CHILDREN
            | DOCUMENT_STYLE_MAY_HAVE_DEFERRED_STYLE_CHANGE_EVENT;
        (self.style_flags.get() & flags) == DOCUMENT_STYLE_NOTES_ARRIVALS_WITHOUT_WAITING_CHILDREN
    }

    /// Whether the document's type is "html".
    /// https://dom.spec.whatwg.org/#html-document
    #[inline(always)]
    pub fn is_html_document(&self) -> bool {
        self.flags() & DOCUMENT_IS_HTML_DOCUMENT != 0
    }

    /// Whether the document is in quirks mode, see DOCUMENT_STYLE_IN_QUIRKS_MODE.
    #[inline(always)]
    pub fn in_quirks_mode(&self) -> bool {
        self.style_flags.get() & DOCUMENT_STYLE_IN_QUIRKS_MODE != 0
    }

    /// https://dom.spec.whatwg.org/#concept-document-mode
    pub(crate) fn mode(&self) -> QuirksMode {
        if self.in_quirks_mode() {
            QuirksMode::Yes
        } else if self.has_lifecycle_flag(DocumentLifecycleFlag::InLimitedQuirksMode) {
            QuirksMode::Limited
        } else {
            QuirksMode::No
        }
    }

    /// Keeps `mode` as the mode of the document, see html::parser::set_document_mode().
    pub(crate) fn set_mode(&self, mode: QuirksMode) {
        self.set_rust_style_flag(DOCUMENT_STYLE_IN_QUIRKS_MODE, mode == QuirksMode::Yes);
        self.set_lifecycle_flag(DocumentLifecycleFlag::InLimitedQuirksMode, mode == QuirksMode::Limited);
    }

    /// Whether the document's custom element registry is a global custom element registry.
    #[inline(always)]
    pub(super) fn custom_element_registry_is_global(&self) -> bool {
        self.extra_flags.get() & DOCUMENT_EXTRA_CUSTOM_ELEMENT_REGISTRY_IS_GLOBAL != 0
    }

    /// Keeps whether the document's custom element registry is a global custom element registry.
    #[inline(always)]
    pub(crate) fn set_custom_element_registry_is_global(&self, is_global: bool) {
        let flags = self.extra_flags.get() & !DOCUMENT_EXTRA_CUSTOM_ELEMENT_REGISTRY_IS_GLOBAL;
        self.extra_flags.set(match is_global {
            true => flags | DOCUMENT_EXTRA_CUSTOM_ELEMENT_REGISTRY_IS_GLOBAL,
            false => flags,
        });
    }

    /// The field of the custom element registry of the document, which set_custom_element_registry_of_document() in
    /// html/custom_element_registry.rs sets.
    #[inline(always)]
    pub(crate) fn custom_element_registry(&self) -> &CustomElementRegistryMember {
        &self.custom_element_registry
    }

    /// Whether the document was created for appropriate template contents, see
    /// DOCUMENT_EXTRA_CREATED_FOR_APPROPRIATE_TEMPLATE_CONTENTS.
    #[inline(always)]
    pub(crate) fn created_for_appropriate_template_contents(&self) -> bool {
        self.extra_flags.get() & DOCUMENT_EXTRA_CREATED_FOR_APPROPRIATE_TEMPLATE_CONTENTS != 0
    }

    pub(crate) fn set_created_for_appropriate_template_contents(&self) {
        self.extra_flags
            .set(self.extra_flags.get() | DOCUMENT_EXTRA_CREATED_FOR_APPROPRIATE_TEMPLATE_CONTENTS);
    }

    /// Whether the document has recorded a user edit, see DOCUMENT_EXTRA_HAD_USER_EDITS.
    #[inline(always)]
    pub(crate) fn had_user_edits(&self) -> bool {
        self.extra_flags.get() & DOCUMENT_EXTRA_HAD_USER_EDITS != 0
    }

    pub(crate) fn set_had_user_edits(&self) {
        self.extra_flags
            .set(self.extra_flags.get() | DOCUMENT_EXTRA_HAD_USER_EDITS);
    }

    /// Makes the document publish the areas of the image maps of its images again before its next hit test.
    #[inline(always)]
    pub(crate) fn set_image_map_areas_need_publication(&self) {
        self.extra_flags
            .set(self.extra_flags.get() | DOCUMENT_EXTRA_IMAGE_MAP_AREAS_NEED_PUBLICATION);
    }

    pub(crate) fn take_needs_registered_properties_cache_update(&self) -> bool {
        let flags = self.extra_flags.get();
        self.extra_flags
            .set(flags & !DOCUMENT_EXTRA_NEEDS_REGISTERED_PROPERTIES_CACHE_UPDATE);
        flags & DOCUMENT_EXTRA_NEEDS_REGISTERED_PROPERTIES_CACHE_UPDATE != 0
    }

    pub(crate) fn set_needs_registered_properties_cache_update(&self) {
        self.extra_flags
            .set(self.extra_flags.get() | DOCUMENT_EXTRA_NEEDS_REGISTERED_PROPERTIES_CACHE_UPDATE);
    }

    pub(crate) fn has_scroll_state_query_containers(&self) -> bool {
        self.extra_flags.get() & DOCUMENT_EXTRA_HAS_SCROLL_STATE_QUERY_CONTAINERS != 0
    }

    #[inline(always)]
    pub(crate) fn set_has_scroll_state_query_containers(&self, value: bool) {
        let flags = self.extra_flags.get() & !DOCUMENT_EXTRA_HAS_SCROLL_STATE_QUERY_CONTAINERS;
        self.extra_flags.set(match value {
            true => flags | DOCUMENT_EXTRA_HAS_SCROLL_STATE_QUERY_CONTAINERS,
            false => flags,
        });
    }

    pub(crate) fn counter_style_scopes_need_update(&self) -> bool {
        self.extra_flags.get() & DOCUMENT_EXTRA_COUNTER_STYLE_SCOPES_NEED_UPDATE != 0
    }

    pub(crate) fn set_counter_style_scopes_need_update(&self, value: bool) {
        let flags = self.extra_flags.get() & !DOCUMENT_EXTRA_COUNTER_STYLE_SCOPES_NEED_UPDATE;
        self.extra_flags.set(match value {
            true => flags | DOCUMENT_EXTRA_COUNTER_STYLE_SCOPES_NEED_UPDATE,
            false => flags,
        });
    }

    pub(super) fn anchor_names(&self) -> &AnchorNameMapField {
        &self.anchor_names
    }

    pub(super) fn shadow_roots(&self) -> &ShadowRootLists {
        &self.shadow_roots
    }

    pub(crate) fn has_form_or_fieldset_element(&self) -> bool {
        self.extra_flags.get() & DOCUMENT_EXTRA_HAS_FORM_OR_FIELDSET_ELEMENT != 0
    }

    pub(crate) fn set_has_form_or_fieldset_element(&self) {
        self.extra_flags
            .set(self.extra_flags.get() | DOCUMENT_EXTRA_HAS_FORM_OR_FIELDSET_ELEMENT);
    }

    /// Whether the document is to publish the areas of the image maps of its images again, which it then no longer is.
    #[inline(always)]
    pub(crate) fn take_image_map_areas_need_publication(&self) -> bool {
        let flags = self.extra_flags.get();
        self.extra_flags
            .set(flags & !DOCUMENT_EXTRA_IMAGE_MAP_AREAS_NEED_PUBLICATION);
        flags & DOCUMENT_EXTRA_IMAGE_MAP_AREAS_NEED_PUBLICATION != 0
    }

    /// The elements of the document tree by their IDs.
    #[inline(always)]
    pub(super) fn ids(&self) -> &IdMapField {
        &self.ids
    }

    pub(crate) fn set_window(&self, window: EventTargetRef) {
        self.window.0.set(Some(window));
    }

    #[inline(always)]
    pub(super) fn relevant_global(&self) -> &EventTargetMember {
        &self.relevant_global
    }

    /// The document's Window, or none.
    #[inline(always)]
    pub fn window(&self) -> &WindowMember {
        &self.window
    }

    /// The script element that the document's currentScript returns.
    #[inline(always)]
    pub(crate) fn current_script(&self) -> Option<NodeRef> {
        // SAFETY: The document keeps its current script alive.
        self.current_script
            .get()
            .map(|element| unsafe { NodeRef::from_pointer(element) })
    }

    /// Sets the script element that the document's currentScript returns, or none.
    #[inline(always)]
    pub(crate) fn set_current_script(&self, script: Option<NodeRef>) {
        self.current_script.set(script.map(|script| script.pointer()));
    }

    /// https://w3c.github.io/picture-in-picture/#picture-in-picture-element
    #[inline(always)]
    pub(crate) fn picture_in_picture_element(&self) -> Option<NodeRef> {
        // SAFETY: The document keeps its Picture-in-Picture element alive.
        self.picture_in_picture_element
            .get()
            .map(|element| unsafe { NodeRef::from_pointer(element) })
    }

    /// Increments the video frame request callback identifier of the document by one, and answers it.
    /// https://wicg.github.io/video-rvfc/#video-frame-request-callback-identifier
    pub(crate) fn next_video_frame_request_callback_identifier(&self) -> u32 {
        let identifier = self.video_frame_request_callback_identifier.get().wrapping_add(1);
        self.video_frame_request_callback_identifier.set(identifier);
        identifier
    }

    pub(crate) fn set_picture_in_picture_element(&self, element: Option<NodeRef>) {
        self.picture_in_picture_element
            .set(element.map(|element| element.pointer()));
    }

    /// The focused area of the document, or none where its viewport is focused.
    #[inline(always)]
    pub(crate) fn focused_area(&self) -> Option<NodeRef> {
        // SAFETY: The document keeps its focused area alive.
        unsafe { NodeRef::from_member(&self.focused_area) }
    }

    /// Sets the focused area of the document, without the steps of html::focus::set_focused_area().
    #[inline(always)]
    pub(crate) fn set_focused_area(&self, focused_area: Option<NodeRef>) {
        self.focused_area.set(focused_area.map(NodeRef::pointer));
    }

    /// The first base element of the document with an href attribute.
    pub(crate) fn first_base_element_with_href(&self) -> Option<NodeRef> {
        // SAFETY: The document keeps the element alive.
        unsafe { NodeRef::from_member(&self.first_base_element_with_href) }
    }

    pub(crate) fn set_first_base_element_with_href(&self, element: Option<NodeRef>) {
        self.first_base_element_with_href.set(element.map(NodeRef::pointer));
    }

    /// The first base element of the document with a target attribute.
    pub(crate) fn first_base_element_with_target(&self) -> Option<NodeRef> {
        // SAFETY: The document keeps the element alive.
        unsafe { NodeRef::from_member(&self.first_base_element_with_target) }
    }

    pub(crate) fn set_first_base_element_with_target(&self, element: Option<NodeRef>) {
        self.first_base_element_with_target.set(element.map(NodeRef::pointer));
    }

    /// The target element of the document, if it has one.
    #[inline(always)]
    pub(crate) fn target_element(&self) -> Option<NodeRef> {
        // SAFETY: The document keeps its target element alive.
        unsafe { NodeRef::from_member(&self.target_element) }
    }

    /// Sets the target element of the document, without the steps of html::fragment_scrolling::set_target_element().
    #[inline(always)]
    pub(crate) fn set_target_element(&self, element: Option<NodeRef>) {
        self.target_element.set(element.map(NodeRef::pointer));
    }

    pub(crate) fn hovered_node(&self) -> Option<NodeRef> {
        // SAFETY: The document keeps its hovered node alive.
        unsafe { NodeRef::from_member(&self.hovered_node) }
    }

    /// The element that the mouse hovers.
    pub(crate) fn hovered_element(&self) -> Option<NodeRef> {
        self.hovered_node().and_then(hovered_element_of)
    }

    pub(crate) fn set_hovered_node(&self, node: Option<NodeRef>) {
        self.hovered_node.set(node.map(NodeRef::pointer));
    }

    pub(crate) fn reset_cursor_blink_cycle(&self) {
        self.cursor_blink_cycle_start_time_ns
            .set(ak::time::MonotonicTime::now().nanoseconds());
    }

    /// The sequential focus navigation starting point of the document, if it has one.
    #[inline(always)]
    pub(crate) fn sequential_focus_navigation_starting_point(&self) -> Option<NodeRef> {
        // SAFETY: The document keeps its starting point alive.
        unsafe { NodeRef::from_member(&self.sequential_focus_navigation_starting_point) }
    }

    #[inline(always)]
    pub(crate) fn set_sequential_focus_navigation_starting_point(&self, node: Option<NodeRef>) {
        self.sequential_focus_navigation_starting_point
            .set(node.map(NodeRef::pointer));
    }

    #[inline(always)]
    pub fn may_have_blocking_wheel_event_listener(&self) -> bool {
        self.flags.get() & DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER != 0
    }

    #[inline(always)]
    pub fn live_ranges(&self) -> &WeakCoreListField {
        &self.live_ranges
    }

    #[inline(always)]
    pub fn node_iterators(&self) -> &WeakCoreListField {
        &self.node_iterators
    }

    #[inline(always)]
    pub fn node_tree_version(&self) -> u64 {
        self.node_tree_version.get()
    }

    #[inline(always)]
    pub fn element_tree_version(&self) -> u64 {
        self.element_tree_version.get()
    }

    #[inline(always)]
    pub(super) fn set_tree_versions(&self, stamp: u64, elements_changed: bool) {
        self.node_tree_version.set(stamp);
        if elements_changed {
            self.element_tree_version.set(stamp);
        }
    }

    /// The version counters of the trees whose root is an element whose node document is the document.
    #[inline(always)]
    pub(super) fn element_rooted_tree_versions(&self) -> &TreeVersions {
        &self.element_rooted_tree_versions
    }

    #[inline(always)]
    pub fn collection_attribute_version(&self, attribute_type: usize) -> u64 {
        self.collection_attribute_versions[attribute_type].get()
    }

    #[inline(always)]
    pub(super) fn set_collection_attribute_version(&self, attribute_type: usize, stamp: u64) {
        self.collection_attribute_versions[attribute_type].set(stamp);
    }

    #[inline(always)]
    pub(super) fn element_tree_positions(&self) -> &ElementTreePositionsField {
        &self.element_tree_positions
    }
}

/// A field that holds a tree scope's number, laid out as C++'s CSS::TreeScopeID, which is what C++ sees it as, with 0 for
/// the document's.
#[repr(transparent)]
pub struct TreeScopeField(Cell<u32>);

impl TreeScopeField {
    #[inline(always)]
    pub fn get(&self) -> TreeScopeID {
        TreeScopeID(self.0.get())
    }
}

/// A field that holds a node's identity in its document's style engine, laid out as C++'s CSS::StyleNodeID, which is what
/// C++ sees it as, with 0 for none.
#[repr(transparent)]
pub struct StyleNodeField(Cell<u32>);

impl StyleNodeField {
    #[inline(always)]
    pub fn get(&self) -> Option<StyleNodeID> {
        StyleNodeID::from_raw(self.0.get())
    }
}

/// A byte of flags shared with C++, laid out as C++'s DOM::CppNodeFlags.
/// The node keeps it in its core, beside the core's own flags, so that DOM::Node does not grow.
#[derive(SnapshotInParts)]
#[repr(transparent)]
pub struct CppNodeFlags(#[snapshot(made_again = "as style and layout run again")] Cell<u8>);

impl CppNodeFlags {
    /// Whether the node has a layout box, as DOM::Node::has_layout_box() reads it: the first bit of the flags.
    #[inline(always)]
    pub(crate) fn has_layout_box(&self) -> bool {
        self.0.get() & 1 != 0
    }

    /// Record the two box flags, as DOM::Node::set_box_presence() does.
    #[inline]
    pub(crate) fn set_box_presence(&self, has_layout_box: bool, has_committed_box: bool) {
        self.0
            .set((self.0.get() & !0b11) | u8::from(has_layout_box) | (u8::from(has_committed_box) << 1));
    }

    /// Whether the element is in its document's set of elements with rendered text, the last bit of the flags.
    /// https://w3c.github.io/paint-timing/#set-of-elements-with-rendered-text
    #[inline(always)]
    pub(crate) fn is_in_set_of_elements_with_rendered_text(&self) -> bool {
        self.0.get() & 0x80 != 0
    }

    #[inline(always)]
    pub(crate) fn append_to_set_of_elements_with_rendered_text(&self) {
        self.0.set(self.0.get() | 0x80);
    }

    /// Takes the element out of the set, as it leaves the document.
    #[inline(always)]
    pub(super) fn remove_from_set_of_elements_with_rendered_text(&self) {
        self.0.set(self.0.get() & !0x80);
    }

    /// Whether the node is rendered, as DOM::Node::is_rendered() reads it: the second bit of the flags.
    #[inline(always)]
    pub(crate) fn is_rendered(&self) -> bool {
        self.0.get() & (1 << 1) != 0
    }

    /// Whether the CPP_NODE_* flag `flag` is set.
    #[inline(always)]
    pub(crate) fn has(&self, flag: u8) -> bool {
        self.0.get() & flag != 0
    }

    /// Sets the CPP_NODE_* flag `flag` where `value` holds, and clears it otherwise.
    #[inline(always)]
    pub(crate) fn set(&self, flag: u8, value: bool) {
        let flags = self.0.get();
        self.0.set(if value { flags | flag } else { flags & !flag });
    }
}

/// Whether an element or Text node holds an assigned slot, see NodeRef::set_assigned_slot().
pub(crate) const CPP_NODE_HAS_ASSIGNED_SLOT: u8 = 1 << 2;
/// Whether the node is inside a blocking wheel event handler, see blocking_wheel_handlers.rs.
pub(crate) const CPP_NODE_INSIDE_BLOCKING_WHEEL_EVENT_HANDLER: u8 = 1 << 3;
/// Whether the node and its subtree wait to arrive in the style engine, see DOM::Node::style_arrival_pending().
pub(crate) const CPP_NODE_STYLE_ARRIVAL_PENDING: u8 = 1 << 4;
/// Whether a shadow-including descendant waits to arrive, see DOM::Node::descendant_style_arrival_pending().
pub(crate) const CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING: u8 = 1 << 5;
/// Whether the children of an element in a display:none subtree wait to arrive after it, see
/// DOM::Node::child_style_arrivals_wait().
pub(crate) const CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT: u8 = 1 << 6;

// The flags of a node's core, a bit each in its flags byte, which C++ reads and writes as well.

/// Whether the node is connected.
/// https://dom.spec.whatwg.org/#connected
pub const NODE_IS_CONNECTED: u8 = 1 << 0;
/// Whether the node is in an editable subtree, see editability.rs.
pub const NODE_IN_EDITABLE_SUBTREE: u8 = 1 << 1;
/// Whether the node's registered observer list, see mutation_observers.rs, holds any registered observer,
/// transient or not.
/// https://dom.spec.whatwg.org/#registered-observer-list
pub const NODE_HAS_REGISTERED_OBSERVERS: u8 = 1 << 2;
/// Whether the node is a shadow root whose mode is "closed", which is set as the shadow root is made, and never
/// changes.
/// https://dom.spec.whatwg.org/#shadowroot-mode
pub const NODE_IS_CLOSED_SHADOW_ROOT: u8 = 1 << 3;
/// Whether the node has joined a connected tree in an insertion that has yet to run the insertion steps or the
/// post-connection steps with it, see insert.rs. A node that leaves a connected tree loses the flag.
pub const NODE_AWAITS_CONNECTION_STEPS: u8 = 1 << 4;
/// Whether the node is a Text node that holds the value of a password input.
pub const NODE_IS_PASSWORD_INPUT_TEXT: u8 = 1 << 5;
/// Whether the node is a source element that was inserted into its picture parent and hasn't been removed from it
/// since, see source.rs.
pub const NODE_IS_SOURCE_IN_PICTURE: u8 = 1 << 6;
/// Whether the node is a Text node that holds spelling markers, which Rust keeps, see editing/spelling.rs.
pub const NODE_HAS_SPELLING_MARKERS: u8 = 1 << 7;

/// The type of a node, laid out as C++'s DOM::NodeType, which is what C++ sees it as.
/// https://dom.spec.whatwg.org/#dom-node-nodetype
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct NodeType(u16);

impl NodeType {
    pub const INVALID: Self = Self(0);
    pub const ELEMENT_NODE: Self = Self(1);
    pub const ATTRIBUTE_NODE: Self = Self(2);
    pub const TEXT_NODE: Self = Self(3);
    pub const CDATA_SECTION_NODE: Self = Self(4);
    pub const ENTITY_REFERENCE_NODE: Self = Self(5);
    pub const ENTITY_NODE: Self = Self(6);
    pub const PROCESSING_INSTRUCTION_NODE: Self = Self(7);
    pub const COMMENT_NODE: Self = Self(8);
    pub const DOCUMENT_NODE: Self = Self(9);
    pub const DOCUMENT_TYPE_NODE: Self = Self(10);
    pub const DOCUMENT_FRAGMENT_NODE: Self = Self(11);
    pub const NOTATION_NODE: Self = Self(12);

    /// The nodeType attribute value.
    #[inline(always)]
    pub fn value(self) -> u16 {
        self.0
    }
}

/// The tree state of a node, which C++ embeds in DOM::Node as its only storage of it: the node's type, its node
/// document, its root, whether it is connected, its tree links, and how it stands in its document's style engine.
/// https://dom.spec.whatwg.org/#concept-tree
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct NodeCore {
    #[snapshot(made_again = "by the record of the root of its tree")]
    parent: NodeMember,
    #[snapshot(made_again = "by the record of the root of its tree")]
    first_child: NodeMember,
    #[snapshot(made_again = "by the record of the root of its tree")]
    last_child: NodeMember,
    #[snapshot(made_again = "by the record of the root of its tree")]
    next_sibling: NodeMember,
    #[snapshot(made_again = "by the record of the root of its tree")]
    previous_sibling: NodeMember,
    #[snapshot(made_again = "as the node is made, in the only document of the page")]
    document: DocumentMember,
    #[snapshot(made_again = "as the nodes are inserted")]
    root: NodeMember,
    /// The node's identity in its document's style engine. Only an element, a text node, a shadow root or a document
    /// takes one.
    #[snapshot(made_again = "as the nodes are inserted")]
    style_node_id: StyleNodeField,
    // NB: The type is set as the node is made, and never changes.
    #[snapshot(made_again = "as the node is made from its head")]
    node_type: NodeType,
    /// The NODE_* flags.
    #[snapshot(flags = NodeFlags)]
    flags: Cell<u8>,
    #[snapshot(in_parts)]
    cpp_flags: CppNodeFlags,
    /// The generation of the node's child list in which the child indices its element children remember hold. See
    /// child_index.rs.
    #[gc(untraced)]
    #[snapshot(made_again = "a cache")]
    child_index_generation: SmallGenerationCounter,
}

impl NodeCore {
    // The fields in the core that the engine reads for the direct getters of Node's attributes.
    pub(super) const NODE_TYPE_OFFSET: usize = core::mem::offset_of!(NodeCore, node_type);
    pub(super) const FLAGS_OFFSET: usize = core::mem::offset_of!(NodeCore, flags);
    pub(super) const DOCUMENT_OFFSET: usize = core::mem::offset_of!(NodeCore, document);
    pub(super) const PARENT_OFFSET: usize = core::mem::offset_of!(NodeCore, parent);
    pub(super) const FIRST_CHILD_OFFSET: usize = core::mem::offset_of!(NodeCore, first_child);
    pub(super) const LAST_CHILD_OFFSET: usize = core::mem::offset_of!(NodeCore, last_child);
    pub(super) const PREVIOUS_SIBLING_OFFSET: usize = core::mem::offset_of!(NodeCore, previous_sibling);
    pub(super) const NEXT_SIBLING_OFFSET: usize = core::mem::offset_of!(NodeCore, next_sibling);

    #[inline(always)]
    pub fn node_type(&self) -> NodeType {
        self.node_type
    }

    /// https://dom.spec.whatwg.org/#concept-node-document
    #[inline(always)]
    pub fn document(&self) -> NodePointer {
        self.document.get().expect("a node always has a node document")
    }

    /// The root of the node's tree, which links.rs keeps up to date as the node is inserted and removed.
    /// https://dom.spec.whatwg.org/#concept-tree-root
    #[inline(always)]
    pub fn root(&self) -> NodePointer {
        self.root.get().expect("a node always has a root")
    }

    #[inline(always)]
    fn has_flag(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    /// Whether the node's registered observer list holds any registered observer, see NODE_HAS_REGISTERED_OBSERVERS.
    #[inline(always)]
    pub fn has_registered_observers(&self) -> bool {
        self.has_flag(NODE_HAS_REGISTERED_OBSERVERS)
    }

    /// https://dom.spec.whatwg.org/#connected
    #[inline(always)]
    pub fn is_connected(&self) -> bool {
        self.has_flag(NODE_IS_CONNECTED)
    }

    /// Whether the node is a Text node that holds the value of a password input, see NODE_IS_PASSWORD_INPUT_TEXT.
    #[inline(always)]
    pub fn is_password_input_text(&self) -> bool {
        self.has_flag(NODE_IS_PASSWORD_INPUT_TEXT)
    }

    #[inline(always)]
    pub(super) fn set_is_password_input_text(&self, value: bool) {
        let flags = self.flags.get() & !NODE_IS_PASSWORD_INPUT_TEXT;
        self.flags.set(if value {
            flags | NODE_IS_PASSWORD_INPUT_TEXT
        } else {
            flags
        });
    }

    /// Sets or clears NODE_IS_CONNECTED, and clears NODE_AWAITS_CONNECTION_STEPS.
    #[inline(always)]
    pub(super) fn set_is_connected(&self, value: bool) {
        let flags = self.flags.get() & !(NODE_IS_CONNECTED | NODE_AWAITS_CONNECTION_STEPS);
        self.flags.set(if value { flags | NODE_IS_CONNECTED } else { flags });
    }

    /// Sets NODE_IS_CONNECTED and NODE_AWAITS_CONNECTION_STEPS, as the node joins a connected tree in an insertion.
    #[inline(always)]
    pub(super) fn set_connected_by_insertion(&self) {
        self.flags
            .set(self.flags.get() | NODE_IS_CONNECTED | NODE_AWAITS_CONNECTION_STEPS);
    }

    /// Whether the node awaits the steps of the insertion that connected it, see NODE_AWAITS_CONNECTION_STEPS.
    #[inline(always)]
    pub(super) fn awaits_connection_steps(&self) -> bool {
        self.has_flag(NODE_AWAITS_CONNECTION_STEPS)
    }

    /// Clears NODE_AWAITS_CONNECTION_STEPS, and answers whether it was set.
    #[inline(always)]
    pub(super) fn take_awaits_connection_steps(&self) -> bool {
        let flags = self.flags.get();
        self.flags.set(flags & !NODE_AWAITS_CONNECTION_STEPS);
        flags & NODE_AWAITS_CONNECTION_STEPS != 0
    }

    /// Whether the node holds spelling markers, see NODE_HAS_SPELLING_MARKERS.
    #[inline(always)]
    pub(crate) fn has_spelling_markers(&self) -> bool {
        self.has_flag(NODE_HAS_SPELLING_MARKERS)
    }

    /// Sets or clears NODE_HAS_SPELLING_MARKERS.
    #[inline(always)]
    pub(crate) fn set_has_spelling_markers(&self, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value {
            flags | NODE_HAS_SPELLING_MARKERS
        } else {
            flags & !NODE_HAS_SPELLING_MARKERS
        });
    }

    /// Sets or clears NODE_IS_SOURCE_IN_PICTURE, and answers whether it was set.
    #[inline(always)]
    pub(crate) fn replace_is_source_in_picture(&self, is_source_in_picture: bool) -> bool {
        let flags = self.flags.get();
        if is_source_in_picture {
            self.flags.set(flags | NODE_IS_SOURCE_IN_PICTURE);
        } else {
            self.flags.set(flags & !NODE_IS_SOURCE_IN_PICTURE);
        }
        flags & NODE_IS_SOURCE_IN_PICTURE != 0
    }

    #[inline(always)]
    pub fn is_closed_shadow_root(&self) -> bool {
        self.has_flag(NODE_IS_CLOSED_SHADOW_ROOT)
    }

    #[inline(always)]
    pub fn is_in_editable_subtree(&self) -> bool {
        self.has_flag(NODE_IN_EDITABLE_SUBTREE)
    }

    /// Sets or clears NODE_HAS_REGISTERED_OBSERVERS, as the node's registered observer list gains its first registered
    /// observer or loses its last, see mutation_observers.rs.
    #[inline(always)]
    pub(super) fn set_has_registered_observers(&self, value: bool) {
        let flags = self.flags.get() & !NODE_HAS_REGISTERED_OBSERVERS;
        self.flags.set(if value {
            flags | NODE_HAS_REGISTERED_OBSERVERS
        } else {
            flags
        });
    }

    #[inline(always)]
    pub(super) fn set_in_editable_subtree(&self, value: bool) {
        let flags = self.flags.get() & !NODE_IN_EDITABLE_SUBTREE;
        self.flags
            .set(if value { flags | NODE_IN_EDITABLE_SUBTREE } else { flags });
    }

    #[inline(always)]
    pub fn style_node_id(&self) -> Option<StyleNodeID> {
        self.style_node_id.get()
    }

    pub(crate) fn set_style_node_id(&self, node: Option<StyleNodeID>) {
        self.style_node_id.0.set(node.map_or(0, StyleNodeID::raw));
    }

    /// Whether the node has a layout box, as DOM::Node::has_layout_box() reads it.
    #[inline(always)]
    pub(crate) fn has_layout_box(&self) -> bool {
        self.cpp_flags.has_layout_box()
    }

    #[inline(always)]
    pub(crate) fn cpp_flags(&self) -> &CppNodeFlags {
        &self.cpp_flags
    }

    #[inline(always)]
    pub fn parent(&self) -> Option<NodePointer> {
        self.parent.get()
    }

    #[inline(always)]
    pub fn first_child(&self) -> Option<NodePointer> {
        self.first_child.get()
    }

    #[inline(always)]
    pub fn last_child(&self) -> Option<NodePointer> {
        self.last_child.get()
    }

    #[inline(always)]
    pub fn next_sibling(&self) -> Option<NodePointer> {
        self.next_sibling.get()
    }

    #[inline(always)]
    pub fn previous_sibling(&self) -> Option<NodePointer> {
        self.previous_sibling.get()
    }

    #[inline(always)]
    pub(super) fn set_parent(&self, _: &TreeChange<'_, '_>, node: Option<NodePointer>) {
        self.parent.set(node);
    }

    #[inline(always)]
    pub(super) fn set_first_child(&self, _: &TreeChange<'_, '_>, node: Option<NodePointer>) {
        self.first_child.set(node);
    }

    #[inline(always)]
    pub(super) fn set_last_child(&self, _: &TreeChange<'_, '_>, node: Option<NodePointer>) {
        self.last_child.set(node);
    }

    #[inline(always)]
    pub(super) fn set_next_sibling(&self, _: &TreeChange<'_, '_>, node: Option<NodePointer>) {
        self.next_sibling.set(node);
    }

    #[inline(always)]
    pub(super) fn set_previous_sibling(&self, _: &TreeChange<'_, '_>, node: Option<NodePointer>) {
        self.previous_sibling.set(node);
    }

    #[inline(always)]
    pub(super) fn set_root(&self, _: &TreeChange<'_, '_>, node: NodePointer) {
        self.root.set(Some(node));
    }

    #[inline(always)]
    pub(super) fn child_index_generation(&self) -> &SmallGenerationCounter {
        &self.child_index_generation
    }
}

/// The version counters of the tree a document or a DocumentFragment heads, which C++ embeds in DOM::Document and
/// DOM::DocumentFragment as their only storage of them, or of the trees whose root is an element of a document, which
/// its DocumentCore keeps. An element keeps none. See tree_version.rs.
#[derive(Trace)]
#[repr(C)]
pub struct TreeVersions {
    dom_tree_version: Cell<u64>,
    character_data_version: Cell<u64>,
}

impl TreeVersions {
    /// The counters of a new document or DocumentFragment, whose children never changed.
    #[inline(always)]
    pub(super) fn new() -> Self {
        Self {
            dom_tree_version: Cell::new(0),
            character_data_version: Cell::new(0),
        }
    }

    #[inline(always)]
    pub fn dom_tree_version(&self) -> u64 {
        self.dom_tree_version.get()
    }

    #[inline(always)]
    pub(super) fn set_dom_tree_version(&self, version: u64) {
        self.dom_tree_version.set(version);
    }

    #[inline(always)]
    pub fn character_data_version(&self) -> u64 {
        self.character_data_version.get()
    }

    #[inline(always)]
    pub(super) fn set_character_data_version(&self, version: u64) {
        self.character_data_version.set(version);
    }
}

#[cfg(test)]
impl ShadowRootMember {
    pub(crate) fn null_for_test() -> Self {
        Self(Cell::new(0))
    }

    pub(crate) fn set_for_test(&self, shadow_root: Option<NodePointer>) {
        self.0.set(shadow_root.map_or(0, NodePointer::compressed));
    }
}

#[cfg(test)]
impl CharacterDataCore {
    pub(crate) fn for_test(data: &str) -> Self {
        Self {
            data: StringField::for_test(data),
        }
    }
}

#[cfg(test)]
impl DocumentFragmentCore {
    pub(crate) fn null_for_test() -> Self {
        Self {
            host: ElementMember(Cell::new(0)),
            style_engine_tree_scope: TreeScopeField(Cell::new(0)),
        }
    }

    pub(crate) fn set_host_for_test(&self, host: Option<NodePointer>) {
        self.host.0.set(host.map_or(0, NodePointer::compressed));
    }

    pub(crate) fn set_style_engine_tree_scope_for_test(&self, tree_scope: TreeScopeID) {
        self.style_engine_tree_scope.0.set(tree_scope.0);
    }
}

#[cfg(test)]
impl DocumentCore {
    pub(crate) fn for_test() -> Self {
        let url = basic_parse("about:blank", BasicParseOptions::new()).expect("about:blank parses");
        Self::new(core::ptr::null_mut(), EventTargetMember::null(), url)
    }

    pub(crate) fn set_flags_for_test(&self, flags: u8) {
        self.flags.set(self.flags.get() | flags);
    }

    pub(crate) fn set_may_have_blocking_wheel_event_listener_for_test(&self) {
        self.flags
            .set(self.flags.get() | DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER);
    }
}

impl NodeCore {
    /// Sets the node document of the node, as adopting it does.
    #[inline(always)]
    pub(super) fn set_document(&self, _: &TreeChange<'_, '_>, document: NodePointer) {
        // A layout node belongs to its document's layout node arena, so the node let go of any before it moves.
        assert!(!self.cpp_flags.has_layout_box() && !self.cpp_flags.is_rendered());

        self.document.set(document);
    }

    /// Sets the node document of the node, an Attr node, for which that is all setting it does.
    #[inline(always)]
    pub(super) fn set_document_of_attr(&self, document: NodePointer) {
        self.document.set(document);
    }
}

#[cfg(test)]
impl NodeCore {
    pub(crate) fn set_has_registered_observers_for_test(&self) {
        self.flags.set(self.flags.get() | NODE_HAS_REGISTERED_OBSERVERS);
    }

    pub(crate) fn set_document_for_test(&self, document: NodePointer) {
        self.document.0.set(document.compressed());
    }

    pub(crate) fn set_is_connected_for_test(&self) {
        self.flags.set(self.flags.get() | NODE_IS_CONNECTED);
    }

    pub(crate) fn set_is_closed_shadow_root_for_test(&mut self) {
        self.flags.set(self.flags.get() | NODE_IS_CLOSED_SHADOW_ROOT);
    }

    /// The core of a node of `node_type`, `node`, for a test tree: the root of a tree of its own, whose node document is
    /// `document`.
    pub(crate) fn for_test(node_type: NodeType, node: NodePointer, document: NodePointer) -> Self {
        Self::new(node_type, node, document)
    }
}

impl NodeCore {
    /// The core of `node`, a new node of `node_type` that is no document: the root of a tree of its own, which is not
    /// connected, and whose node document is `document`.
    #[inline(always)]
    pub(super) fn new(node_type: NodeType, node: NodePointer, document: NodePointer) -> Self {
        let member = |node: Option<NodePointer>| NodeMember(Cell::new(node.map_or(0, NodePointer::compressed)));
        Self {
            parent: member(None),
            first_child: member(None),
            last_child: member(None),
            next_sibling: member(None),
            previous_sibling: member(None),
            document: DocumentMember(Cell::new(document.compressed())),
            root: member(Some(node)),
            style_node_id: StyleNodeField(Cell::new(0)),
            node_type,
            flags: Cell::new(0),
            cpp_flags: CppNodeFlags(Cell::new(0)),
            child_index_generation: SmallGenerationCounter::new(),
        }
    }

    /// Initialize the links of a node being constructed as the last child of `parent`.
    #[inline(always)]
    pub(super) fn initialize_as_last_child(&mut self, parent: NodeRef) {
        self.parent = NodeMember::new(parent.pointer());
        self.root = NodeMember::new(parent.core().root());
        self.previous_sibling = parent
            .core()
            .last_child()
            .map_or_else(NodeMember::null, NodeMember::new);
    }

    /// Sets the NODE_* flags `flags` of a new node, as the constructors of the classes of nodes that start out with them
    /// set them: a closed shadow root says so, and a document is connected.
    #[inline(always)]
    pub(super) fn set_initial_flags(&self, flags: u8) {
        self.flags.set(self.flags.get() | flags);
    }
}

#[cfg(test)]
impl ElementMember {
    pub(crate) fn null_for_test() -> Self {
        Self(Cell::new(0))
    }

    pub(crate) fn set_for_test(&self, element: Option<NodePointer>) {
        self.0.set(element.map_or(0, NodePointer::compressed));
    }
}

#[cfg(test)]
impl TextCore {
    pub(crate) fn set_assigned_slot_for_test(&self, slot: Option<NodePointer>) {
        self.assigned_slot.set_for_test(slot);
    }
}

#[cfg(test)]
impl TreeVersions {
    pub(crate) fn for_test() -> Self {
        Self {
            dom_tree_version: Cell::new(0),
            character_data_version: Cell::new(0),
        }
    }
}

// NB: Node.cpp asserts the same layout of the C++ types these are seen as.
const _: () = assert!(size_of::<NodeMember>() == 4 && align_of::<NodeMember>() == 4);
const _: () = assert!(size_of::<DocumentMember>() == 4 && align_of::<DocumentMember>() == 4);
const _: () = assert!(size_of::<NodeType>() == 2 && align_of::<NodeType>() == 2);
const _: () = assert!(size_of::<ElementMember>() == 4 && align_of::<ElementMember>() == 4);
const _: () = assert!(size_of::<ShadowRootMember>() == 4 && align_of::<ShadowRootMember>() == 4);
const _: () = assert!(size_of::<TreeScopeField>() == 4 && align_of::<TreeScopeField>() == 4);
const _: () = assert!(size_of::<StyleNodeField>() == 4 && align_of::<StyleNodeField>() == 4);
const _: () = assert!(size_of::<CppNodeFlags>() == 1 && align_of::<CppNodeFlags>() == 1);

#[cfg(test)]
mod tests {
    use super::*;

    fn member(compressed: u32) -> NodeMember {
        NodeMember(Cell::new(compressed))
    }

    #[test]
    fn box_presence_only_sets_the_two_box_flags() {
        let flags = CppNodeFlags(Cell::new(0xfc));
        for (layout, committed) in [(true, false), (true, true), (true, false), (false, false)] {
            flags.set_box_presence(layout, committed);
            assert_eq!(flags.has_layout_box(), layout);
            assert_eq!(flags.is_rendered(), committed);
            assert_eq!(flags.0.get() & !0b11, 0xfc);
        }
    }

    #[test]
    fn null_member_names_no_node() {
        assert_eq!(member(0).get(), None);
    }

    #[test]
    fn members_name_the_same_node_exactly_when_their_compressed_pointers_are_equal() {
        assert!(member(0x2000_0000).get().is_some());
        assert_eq!(member(0x2000_0000).get(), member(0x2000_0000).get());
        assert_ne!(member(0x2000_0000).get(), member(0x2000_0001).get());
    }
}
