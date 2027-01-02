/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The start of each DOM object, as Rust lays it out: one `#[repr(C)]` struct per level of the class hierarchy, which
//! starts with the struct of the level above it, and holds the level's own fields after that. Rust reaches the state
//! of an object as typed fields of the prefix of its class, read in place from the start of its cell, and C++ asserts
//! that each of its classes starts with the prefix of the same name.
//!
//! The fields of a level that C++ owns, and which Rust never reads, sit in its prefix as opaque slots, each the size
//! and alignment of the C++ member it stands for. They are what keeps C++ inside the region Rust lays out, and the
//! list below is meant to shrink. A level whose class has no subclass with a prefix of its own ends with its
//! last Rust field, and the C++ members of the class follow it.
//!
//! For the classes whose objects Rust defines whole (see node_objects.rs and element_objects.rs), Rust writes each slot
//! of a new node as the C++ constructors would, and traces, finalizes and destroys the node itself.
//!
//! | Prefix | Slot | What C++ keeps there | What would let Rust own it |
//! |---|---|---|---|
//! | WrappablePrefix | vtable | GC::Cell's vtable pointer | Rust defining the object, with C++ as a payload |
//! | WrappablePrefix | cell_header | GC::Cell's identity hash state, State and CellKind | the GC API crate |
//! | WrappablePrefix | preservation_flags | GC::Cell's embedder flags, which Bindings::Wrappable keeps its wrapper preservation flags in, and DOM::EventTarget whether it is an event target that is no node | wrapper preservation in Rust |
//! | WrappablePrefix | main_world_wrapper | Bindings::Wrappable::m_main_world_wrapper, a GC::Weak<JS::HostObject> | the GC API crate's weak references |
//! | ElementPrefix | animations | DOM::Element::m_animations, a pointer to the element's animations in Rust | the animations kept in a typed field |
//!
//! Each level starts after all of the level above it, padding included, which is where #[repr(C)] places a nested
//! struct's successor, and where every C++ ABI places the members of a derived class. The Itanium ABI could also place
//! them in the padding at the end of the base class, which the MSVC ABI never does, so the C++ classes assert that none
//! of the fields a prefix describes is there. GC::Cell is no level of its own: WrappablePrefix covers the cell's
//! header, whose last bytes GC::Cell keeps for the embedder, which keeps the wrapper preservation flags and the class
//! id there.

use core::cell::Cell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::mem::offset_of;
use core::ptr::NonNull;

use libgc_api::Trace;
use libgc_api::capi::GCHeap;
use libgc_api::cell::{CELL_KIND_OTHER, CELL_STATE_LIVE};
use libgc_api::layout::CELL_IDENTITY_HASH_STATE_OFFSET;
use libgc_api::visitor::EdgeStores;
use libsnapshot_rust::SnapshotInParts;
use liburl_rust::Url;

use super::element_core::ElementCore;
use super::element_core::ElementRareCore;
use super::event_target::EventTargetData;
use super::event_target::EventTargetDataField;
use super::event_target::WRAPPABLE_IS_EVENT_TARGET_THAT_IS_NO_NODE;
use super::event_target::WRAPPABLE_MAIN_WORLD_WRAPPER_IS_PRESERVED;
use super::event_target::{EventTargetCore, EventTargetMember};
use super::node_class::NodeClassId;
use super::node_core::CharacterDataCore;
use super::node_core::DocumentCore;
use super::node_core::DocumentFragmentCore;
use super::node_core::NodeCore;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_core::TreeVersions;
use super::rare_data::RareDataField;
use super::slots::ShadowRootCore;
use crate::animations::element_animations::ElementAnimationsField;
use crate::css::style::pipeline::Record;

/// The prefix `P` of the object whose cell starts at `cell`, read for `'a`.
///
/// # Safety
///
/// `cell` must be the start of a live object whose class starts with `P`, which lives for `'a`, and whose fields outside
/// of cells C++ does not change for `'a`.
#[inline(always)]
pub(super) unsafe fn prefix_of<'a, P, T>(cell: *const T) -> &'a P {
    // SAFETY: Guaranteed by the caller.
    unsafe { &*cell.cast::<P>() }
}

/// A C++ member inside a prefix, as `N` units of `T`, which give it the member's size and alignment. C++ changes it
/// behind shared references to the prefix.
#[repr(transparent)]
pub struct OpaqueCxx<T, const N: usize>(UnsafeCell<MaybeUninit<[T; N]>>);

// SAFETY: What owns the slot visits the cells it can hold.
unsafe impl<T, const N: usize> Trace for OpaqueCxx<T, N> {
    #[inline(always)]
    fn trace(&self, _: &mut libgc_api::Visitor<'_>) {}

    fn edge_stores() -> EdgeStores {
        // SAFETY: Two slots can reach cells. The wrapper records its stores in set_main_world_wrapper() and
        //         set_preservation_flag(), and the inline style is a GC::Member.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl<T, const N: usize> OpaqueCxx<T, N> {
    /// A slot that holds `units`, which is how the C++ member it stands for starts out in an object Rust makes.
    #[inline(always)]
    pub(super) const fn new(units: [T; N]) -> Self {
        Self(UnsafeCell::new(MaybeUninit::new(units)))
    }
}

impl<T: Copy, const N: usize> OpaqueCxx<T, N> {
    /// What the slot holds, as C++ left it.
    ///
    /// # Safety
    ///
    /// The slot must be one of a live object, whose C++ constructor initialized it, and which C++ does not change during
    /// the call.
    #[inline(always)]
    pub(super) unsafe fn read(&self) -> [T; N] {
        // SAFETY: Guaranteed by the caller. Every member these slots stand for is plain data in every bit pattern C++
        //         leaves in it.
        unsafe { (*self.0.get()).assume_init_read() }
    }

    /// Makes the slot hold `units`, for a member that Rust owns once the object exists.
    ///
    /// # Safety
    ///
    /// As for read(), and nothing may hold a reference into the slot during the call.
    #[inline(always)]
    pub(super) unsafe fn write(&self, units: [T; N]) {
        // SAFETY: Guaranteed by the caller.
        unsafe { *self.0.get() = MaybeUninit::new(units) };
    }
}

#[cfg(test)]
impl<T, const N: usize> OpaqueCxx<T, N> {
    pub(crate) const fn zeroed_for_test() -> Self {
        Self(UnsafeCell::new(MaybeUninit::zeroed()))
    }
}

/// The start of every Bindings::Wrappable: the header of its GC::Cell, with the wrapper preservation flags and the
/// class id in the embedder's bytes of it, and the fields of Wrappable.
#[repr(C)]
#[derive(SnapshotInParts)]
pub struct WrappablePrefix {
    #[snapshot(made_again = "as the cell is made")]
    vtable: OpaqueCxx<u64, 1>,
    #[snapshot(made_again = "as the cell is made")]
    cell_header: OpaqueCxx<u8, 3>,
    #[snapshot(made_again = "by its wrapper, which its record refers to")]
    preservation_flags: OpaqueCxx<u8, 1>,
    /// The class of the node this is, which Rust writes as it makes the prefix of the node, or NodeClassId::NotANode,
    /// which C++ writes as it constructs an event target that is no node.
    #[snapshot(made_again = "as the cell is made")]
    class_id: NodeClassId,
    /// Bindings::Wrappable::m_main_world_wrapper, a GC::Weak, which C++ only constructs and destroys, and which the Rust
    /// bindings read and write in place: the weak reference to the wrapper of the wrappable in the main world.
    #[snapshot(made_again = "by its wrapper, which its record refers to")]
    main_world_wrapper: OpaqueCxx<u64, 1>,
}

// SAFETY: Visits the wrapper in the main world while the wrappable preserves it. It otherwise only refers to it weakly.
unsafe impl Trace for WrappablePrefix {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: The wrappable is live, and so is a wrapper that it preserves.
        unsafe {
            if self.has_preservation_flag(WRAPPABLE_MAIN_WORLD_WRAPPER_IS_PRESERVED) {
                let wrapper = self.main_world_wrapper().expect("a preserved wrapper is alive");
                visitor.visit_foreign_cell(wrapper);
            }
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: set_main_world_wrapper() and set_preservation_flag() dirty the wrappable.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl WrappablePrefix {
    pub(super) const CLASS_ID_OFFSET: usize = offset_of!(WrappablePrefix, class_id);

    /// The offset of Bindings::Wrappable::m_main_world_wrapper in a wrappable.
    pub(super) const MAIN_WORLD_WRAPPER_OFFSET: usize = offset_of!(WrappablePrefix, main_world_wrapper);

    #[inline(always)]
    pub fn class_id(&self) -> NodeClassId {
        self.class_id
    }

    /// Whether the wrappable is an event target that is no node, which DOM::EventTarget says in the embedder flags of
    /// its cell as it constructs the target. A node says that it is one with its class id.
    ///
    /// # Safety
    ///
    /// The prefix must be one of a live wrappable that C++ constructed, or whose prefix Rust made.
    #[inline(always)]
    pub(crate) unsafe fn is_event_target_that_is_no_node(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        unsafe { self.preservation_flags.read()[0] & WRAPPABLE_IS_EVENT_TARGET_THAT_IS_NO_NODE != 0 }
    }

    /// The start of the wrapper that Bindings::Wrappable::m_main_world_wrapper, a GC::Weak<JS::HostObject>, holds, or
    /// none while it holds none.
    ///
    /// # Safety
    ///
    /// The prefix must be one of a live wrappable that C++ constructed, or whose prefix Rust made.
    #[inline(always)]
    pub(crate) unsafe fn main_world_wrapper(&self) -> Option<NonNull<c_void>> {
        // SAFETY: Guaranteed by the caller: the member is a GC::Weak, which holds the address of a live GC::WeakImpl,
        //         the shared null impl while it holds no wrapper.
        unsafe {
            let weak_impl = (*self.main_world_wrapper.0.get()).assume_init_read()[0];
            let weak_impl = core::ptr::with_exposed_provenance_mut(weak_impl as usize);
            libgc_api::WeakImpl::cell_of_raw(NonNull::new_unchecked(weak_impl))
        }
    }

    /// Makes Bindings::Wrappable::m_main_world_wrapper hold a weak reference to `wrapper`, or to none.
    ///
    /// # Safety
    ///
    /// The prefix must be one of a live wrappable that C++ constructed, or whose prefix Rust made, `wrapper` the start of
    /// a live cell, and the call made on the thread that owns the wrappable's heap.
    #[inline]
    pub(crate) unsafe fn set_main_world_wrapper(&self, wrapper: Option<NonNull<c_void>>) {
        let weak_impl = match wrapper {
            // SAFETY: Guaranteed by the caller.
            Some(wrapper) => unsafe { libgc_api::WeakImpl::for_cell(wrapper) },
            None => libgc_api::WeakImpl::null(),
        };
        let new_weak_impl = weak_impl.into_raw().as_ptr().expose_provenance() as u64;
        // SAFETY: Guaranteed by the caller: the member is a GC::Weak, which owns a reference to the GC::WeakImpl at
        //         its address, which this hands to a WeakImpl to drop once the member holds the new one.
        unsafe {
            let old_weak_impl = self.main_world_wrapper.read()[0];
            // NB: A preserved wrapper is an edge of the wrappable, unlike one it only holds weakly.
            if self.preservation_flags.read()[0] & WRAPPABLE_MAIN_WORLD_WRAPPER_IS_PRESERVED != 0 {
                libgc_api::member::remember(self);
            }
            self.main_world_wrapper.write([new_weak_impl]);
            drop(libgc_api::WeakImpl::from_raw(NonNull::new_unchecked(
                core::ptr::with_exposed_provenance_mut(old_weak_impl as usize),
            )));
        }
    }

    /// Releases the reference Bindings::Wrappable::m_main_world_wrapper holds to its GC::WeakImpl, as the destructor of
    /// the GC::Weak does, and makes it hold `null_weak_impl`, the shared null impl, whose references the destructor of
    /// the GC::Weak then releases without counting them.
    ///
    /// # Safety
    ///
    /// The prefix must be one of a wrappable that LibGC is destroying, on the thread that owns its heap.
    #[inline(always)]
    pub(super) unsafe fn release_main_world_wrapper(&self, null_weak_impl: u64) {
        // SAFETY: Guaranteed by the caller: the member is a GC::Weak, which owns a reference to the GC::WeakImpl at its
        //         address, which this hands to a WeakImpl to drop once the member holds the null impl. The null impl
        //         counts no references, so the member holds it without taking one, as a null GC::Weak does.
        unsafe {
            let [old_weak_impl] = self.main_world_wrapper.read();
            if old_weak_impl == null_weak_impl {
                return;
            }
            self.main_world_wrapper.write([null_weak_impl]);
            drop(libgc_api::WeakImpl::from_raw(NonNull::new_unchecked(
                core::ptr::with_exposed_provenance_mut(old_weak_impl as usize),
            )));
        }
    }

    /// Whether the wrapper preservation flag `flag` of the wrappable is set, see WRAPPABLE_MAIN_WORLD_WRAPPER_IS_PRESERVED.
    ///
    /// # Safety
    ///
    /// As for main_world_wrapper().
    #[inline(always)]
    pub(crate) unsafe fn has_preservation_flag(&self, flag: u8) -> bool {
        // SAFETY: Guaranteed by the caller.
        unsafe { self.preservation_flags.read()[0] & flag != 0 }
    }

    /// Sets the wrapper preservation flag `flag` of the wrappable, which C++ reads as an embedder flag of the cell.
    ///
    /// # Safety
    ///
    /// As for main_world_wrapper(), and the wrappable must be a Bindings::Wrappable.
    #[inline(always)]
    pub(crate) unsafe fn set_preservation_flag(&self, flag: u8) {
        // SAFETY: Guaranteed by the caller. The embedder flags of a cell are plain bits that only its thread touches.
        unsafe {
            let flags = self.preservation_flags.read()[0];
            // NB: The wrappable visits its wrapper from now on, which may be younger than it is.
            libgc_api::member::remember(self);
            self.preservation_flags.write([flags | flag]);
        }
    }
}

/// The start of every DOM::EventTarget.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct EventTargetPrefix {
    #[snapshot(in_parts)]
    pub(super) wrappable: WrappablePrefix,
    #[snapshot(in_parts)]
    pub(super) core: EventTargetCore,
    /// The target's EventTargetData, which Rust allocates as the target first needs it, and frees as the target is
    /// destroyed.
    #[snapshot(in_parts)]
    pub(super) data: EventTargetDataField,
}

impl EventTargetPrefix {
    /// # Safety
    ///
    /// `target` must be the start of a live DOM::EventTarget, which the caller keeps alive for `'a`.
    pub unsafe fn of<'a>(target: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller.
        unsafe { target.cast().as_ref() }
    }
}

/// The start of every DOM::Node.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct NodePrefix {
    #[snapshot(in_parts)]
    pub(super) event_target: EventTargetPrefix,
    #[snapshot(in_parts)]
    pub(super) core: NodeCore,
    /// The number of animations associated with the elements of the node's shadow-including inclusive subtree, which
    /// C++ reads as DOM::Node::m_associated_animation_count_in_subtree, and which only Rust writes, see links.rs.
    #[snapshot(refused = "an animation")]
    pub(super) associated_animation_count_in_subtree: Cell<u32>,
    /// DOM::Node::m_node_directory_slot, the node's slot in the node directory, or 0 where it has none, which only Rust
    /// reads and writes, see node_directory.rs.
    #[snapshot(made_again = "for the developer tools")]
    pub(super) node_directory_slot: Cell<u32>,
    /// The state that few nodes have, see rare_data.rs.
    #[snapshot(in_parts)]
    pub(super) rare_data: RareDataField,
}

/// The start of every DOM::ParentNode: an element, a document or a DocumentFragment. DOM::ParentNode has no fields of
/// its own.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct ParentNodePrefix {
    #[snapshot(in_parts)]
    pub(super) node: NodePrefix,
}

/// The start of every DOM::CharacterData node.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct CharacterDataPrefix {
    #[snapshot(in_parts)]
    pub(super) node: NodePrefix,
    #[snapshot(in_parts)]
    pub(super) core: CharacterDataCore,
}

/// The start of every DOM::Text node, which keeps the rest of its state in its extras, see rare_extras.rs.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct TextPrefix {
    #[snapshot(in_parts)]
    pub(super) character_data: CharacterDataPrefix,
}

/// The start of every DOM::DocumentFragment.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct DocumentFragmentPrefix {
    #[snapshot(in_parts)]
    pub(super) parent_node: ParentNodePrefix,
    /// The version counters of the tree the fragment heads, see tree_version.rs.
    #[snapshot(made_again = "as the nodes are inserted")]
    pub(super) tree_versions: TreeVersions,
    #[snapshot(in_parts)]
    pub(super) core: DocumentFragmentCore,
}

/// The start of every DOM::ShadowRoot.
#[derive(Trace)]
#[repr(C)]
pub struct ShadowRootPrefix {
    pub(super) document_fragment: DocumentFragmentPrefix,
    pub(super) core: ShadowRootCore,
}

/// The start of every DOM::Document.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct DocumentPrefix {
    #[snapshot(in_parts)]
    pub(super) parent_node: ParentNodePrefix,
    /// The version counters of the document's tree, see tree_version.rs.
    #[snapshot(made_again = "as the nodes are inserted")]
    pub(super) tree_versions: TreeVersions,
    #[snapshot(in_parts)]
    pub(super) core: DocumentCore,
}

/// The start of every DOM::Element. HTMLElementPrefix starts with it, so it covers all of DOM::Element's fields.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct ElementPrefix {
    #[snapshot(in_parts)]
    pub(super) parent_node: ParentNodePrefix,
    #[snapshot(refused = "an animation")]
    pub(super) animations: ElementAnimationsField,
    #[snapshot(in_parts)]
    pub(super) core: ElementCore,
}

/// The start of every HTML::HTMLElement.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct HTMLElementPrefix {
    #[snapshot(in_parts)]
    pub(super) element: ElementPrefix,
}

/// The bits of ElementCore::html_element_state. The content editable state is a CONTENT_EDITABLE_STATE_* number in the
/// low bits.
pub const HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK: u8 = 0b11;
pub const HTML_ELEMENT_STATE_CLICK_IN_PROGRESS: u8 = 1 << 2;
pub const HTML_ELEMENT_STATE_POPOVER_SHOWING: u8 = 1 << 3;
pub const HTML_ELEMENT_STATE_POPOVER_SHOWING_OR_HIDING: u8 = 1 << 4;
/// The state of a new element: the inherit content editable state, and no flag.
pub const HTML_ELEMENT_STATE_OF_NEW_ELEMENT: u8 = 3;
const _: () = assert!(HTML_ELEMENT_STATE_OF_NEW_ELEMENT == CONTENT_EDITABLE_STATE_INHERIT);

/// The start of every MathML::MathMLElement.
#[derive(Trace)]
#[repr(C)]
pub struct MathMLElementPrefix {
    pub(super) element: ElementPrefix,
}

/// What C++ writes into a node it constructs that Rust has to write into a node it makes: the vtable pointers of the
/// node's class, and the pointer to the shared null GC::WeakImpl that every null GC::Weak holds.
#[derive(Clone, Copy)]
pub(super) struct CxxWords {
    pub(super) vtable: u64,
    pub(super) null_weak_impl: u64,
}

impl NodePrefix {
    /// Whether the node has listeners, or anything else that few nodes have.
    pub(super) fn has_data_of_few_nodes(&self) -> bool {
        self.event_target.data.get().is_some() || !self.rare_data.is_null()
    }

    /// The prefix of `node`, a new node of the class `class_id` and of `node_type`, that is no document, and whose node
    /// document is `document`, as the constructors of DOM::Node and the classes it derives from make it.
    #[inline(always)]
    pub(super) fn new(
        words: CxxWords,
        class_id: NodeClassId,
        node_type: NodeType,
        node: NodePointer,
        document: NodePointer,
    ) -> Self {
        Self {
            event_target: EventTargetPrefix {
                wrappable: WrappablePrefix {
                    vtable: OpaqueCxx::new([words.vtable]),
                    // NB: A cell whose identity was never hashed, which is live and of GC::CellKind::Other.
                    cell_header: OpaqueCxx::new([0, CELL_STATE_LIVE, CELL_KIND_OTHER]),
                    preservation_flags: OpaqueCxx::new([0]),
                    class_id,
                    // NB: A GC::Weak that is null.
                    main_world_wrapper: OpaqueCxx::new([words.null_weak_impl]),
                },
                core: EventTargetCore::for_new_node(),
                data: EventTargetDataField::default(),
            },
            core: NodeCore::new(node_type, node, document),
            associated_animation_count_in_subtree: Cell::new(0),
            node_directory_slot: Cell::new(0),
            rare_data: RareDataField::default(),
        }
    }

    /// The size of the memory outside the heap that the event target data and the rare data of the node hold.
    pub(super) fn external_memory_size(&self) -> usize {
        let data_size = self
            .event_target
            .data
            .get()
            .map_or(0, EventTargetData::external_memory_size);
        data_size.saturating_add(self.rare_data.external_memory_size())
    }
}

impl ParentNodePrefix {
    /// The prefix of a new ParentNode that starts with `node`.
    #[inline(always)]
    pub(super) fn new(node: NodePrefix) -> Self {
        Self { node }
    }
}

/// The custom element state that C++ gives a new element, CustomElementState::Undefined.
pub(super) const CUSTOM_ELEMENT_STATE_UNDEFINED: u8 = 0;
/// CustomElementState::Failed.
pub(super) const CUSTOM_ELEMENT_STATE_FAILED: u8 = 1;
/// CustomElementState::Uncustomized.
pub(super) const CUSTOM_ELEMENT_STATE_UNCUSTOMIZED: u8 = 2;
/// CustomElementState::Precustomized.
pub(super) const CUSTOM_ELEMENT_STATE_PRECUSTOMIZED: u8 = 3;
/// CustomElementState::Custom.
pub(super) const CUSTOM_ELEMENT_STATE_CUSTOM: u8 = 4;
/// The states of the contenteditable attribute, as HTML::ContentEditableState numbers them.
pub(crate) const CONTENT_EDITABLE_STATE_TRUE: u8 = 0;
pub(crate) const CONTENT_EDITABLE_STATE_FALSE: u8 = 1;
pub(crate) const CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY: u8 = 2;
pub(crate) const CONTENT_EDITABLE_STATE_INHERIT: u8 = 3;

impl ElementPrefix {
    /// The prefix of a new element that starts with `parent_node` and has the core `core`, as the constructor of
    /// DOM::Element makes it.
    #[inline(always)]
    pub(super) fn new(parent_node: ParentNodePrefix, core: ElementCore) -> Self {
        Self {
            parent_node,
            animations: ElementAnimationsField::null(),
            core,
        }
    }

    /// The state that few elements have, or none where the element has no rare data.
    #[inline(always)]
    pub(super) fn rare_core(&self) -> Option<&ElementRareCore> {
        self.parent_node.node.rare_data.get().map(|data| &data.element)
    }

    /// The record of the style the element installed, or none while it holds no style.
    ///
    /// # Safety
    ///
    /// The prefix must be that of a live element C++ constructed, or whose prefix Rust made, on which C++ installs no
    /// style during the borrow.
    pub(super) unsafe fn installed_style(&self) -> Option<&Record> {
        // SAFETY: Guaranteed by the caller.
        unsafe { self.core.installed_style().get() }
    }

    #[inline(always)]
    pub(super) fn has_animations(&self) -> bool {
        !self.animations.is_null()
    }

    #[inline(always)]
    pub(super) fn has_rare_data(&self) -> bool {
        !self.parent_node.node.rare_data.is_null()
    }
}

impl HTMLElementPrefix {
    /// The prefix of a new HTML element that starts with `element`, as the constructor of HTML::HTMLElement makes it.
    #[inline(always)]
    pub(super) fn new(element: ElementPrefix) -> Self {
        Self { element }
    }

    #[inline(always)]
    fn has_state(&self, mask: u8) -> bool {
        self.element.core.html_element_state() & mask != 0
    }

    #[inline(always)]
    fn set_state(&self, mask: u8, value: bool) {
        let state = self.element.core.html_element_state();
        self.element
            .core
            .set_html_element_state(if value { state | mask } else { state & !mask });
    }

    /// The state of the contenteditable attribute, a CONTENT_EDITABLE_STATE_* number.
    /// https://html.spec.whatwg.org/multipage/interaction.html#attr-contenteditable
    #[inline(always)]
    pub(crate) fn content_editable_state(&self) -> u8 {
        self.element.core.html_element_state() & HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK
    }

    pub(crate) fn set_content_editable_state(&self, content_editable_state: u8) {
        let state = self.element.core.html_element_state() & !HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK;
        self.element.core.set_html_element_state(state | content_editable_state);
    }

    /// The click in progress flag, which only Rust reads and writes.
    /// https://html.spec.whatwg.org/multipage/interaction.html#click-in-progress-flag
    pub(crate) fn click_in_progress(&self) -> bool {
        self.has_state(HTML_ELEMENT_STATE_CLICK_IN_PROGRESS)
    }

    pub(crate) fn set_click_in_progress(&self, value: bool) {
        self.set_state(HTML_ELEMENT_STATE_CLICK_IN_PROGRESS, value);
    }

    /// Whether the popover visibility state is showing, which Rust writes and the style engine reads in C++, see
    /// html/popover.rs.
    /// https://html.spec.whatwg.org/multipage/popover.html#popover-visibility-state
    pub(crate) fn popover_is_showing(&self) -> bool {
        self.has_state(HTML_ELEMENT_STATE_POPOVER_SHOWING)
    }

    pub(crate) fn set_popover_is_showing(&self, value: bool) {
        self.set_state(HTML_ELEMENT_STATE_POPOVER_SHOWING, value);
    }

    /// The popover showing or hiding flag, which only Rust reads and writes.
    /// https://html.spec.whatwg.org/multipage/popover.html#popover-showing-or-hiding
    pub(crate) fn popover_showing_or_hiding(&self) -> bool {
        self.has_state(HTML_ELEMENT_STATE_POPOVER_SHOWING_OR_HIDING)
    }

    pub(crate) fn set_popover_showing_or_hiding(&self, value: bool) {
        self.set_state(HTML_ELEMENT_STATE_POPOVER_SHOWING_OR_HIDING, value);
    }
}

impl MathMLElementPrefix {
    /// The prefix of a new MathML element that starts with `element`, as the constructor of MathML::MathMLElement makes
    /// it.
    #[inline(always)]
    pub(super) fn new(element: ElementPrefix) -> Self {
        Self { element }
    }
}

impl DocumentPrefix {
    /// The prefix of a new document with the URL `url` allocated in `heap` that starts with `parent_node`, as the
    /// constructor of DOM::Document makes it.
    #[inline(always)]
    pub(super) fn new(
        parent_node: ParentNodePrefix,
        heap: *mut GCHeap,
        relevant_global: EventTargetMember,
        url: Url,
    ) -> Self {
        Self {
            parent_node,
            tree_versions: TreeVersions::new(),
            core: DocumentCore::new(heap, relevant_global, url),
        }
    }
}

impl TextPrefix {
    /// The prefix of a new Text node, which has no rare data, so no assigned slot and no maximum length.
    #[inline(always)]
    pub(super) fn new(character_data: CharacterDataPrefix) -> Self {
        Self { character_data }
    }
}

#[cfg(test)]
impl WrappablePrefix {
    pub(crate) const fn for_test(class_id: NodeClassId) -> Self {
        Self {
            vtable: OpaqueCxx::zeroed_for_test(),
            cell_header: OpaqueCxx::zeroed_for_test(),
            preservation_flags: OpaqueCxx::zeroed_for_test(),
            class_id,
            main_world_wrapper: OpaqueCxx::zeroed_for_test(),
        }
    }
}

#[cfg(test)]
impl EventTargetPrefix {
    pub(crate) fn for_test(class_id: NodeClassId) -> Self {
        Self {
            wrappable: WrappablePrefix::for_test(class_id),
            core: EventTargetCore::for_new_node(),
            data: EventTargetDataField::default(),
        }
    }
}

#[cfg(test)]
impl NodePrefix {
    pub(crate) fn for_test(class_id: NodeClassId, core: NodeCore) -> Self {
        Self {
            event_target: EventTargetPrefix::for_test(class_id),
            core,
            associated_animation_count_in_subtree: Cell::new(0),
            node_directory_slot: Cell::new(0),
            rare_data: RareDataField::default(),
        }
    }
}

#[cfg(test)]
impl DocumentPrefix {
    pub(crate) fn for_test(parent_node: ParentNodePrefix, core: DocumentCore) -> Self {
        Self {
            parent_node,
            tree_versions: TreeVersions::for_test(),
            core,
        }
    }
}

#[cfg(test)]
impl ElementPrefix {
    pub(crate) fn for_test(parent_node: ParentNodePrefix, core: ElementCore) -> Self {
        Self {
            parent_node,
            animations: ElementAnimationsField::null(),
            core,
        }
    }
}

// NB: The C++ classes assert that they start with the prefixes of the same names.
const _: () = assert!(
    size_of::<WrappablePrefix>() == 24
        && offset_of!(WrappablePrefix, cell_header) == CELL_IDENTITY_HASH_STATE_OFFSET
        && offset_of!(WrappablePrefix, preservation_flags) == 11
        && offset_of!(WrappablePrefix, class_id) == 12
        && offset_of!(WrappablePrefix, main_world_wrapper) == 16
);
const _: () = assert!(
    size_of::<EventTargetPrefix>() == 40
        && offset_of!(EventTargetPrefix, core) == 24
        && offset_of!(EventTargetPrefix, data) == 32
);
const _: () = assert!(
    size_of::<NodePrefix>() == 96
        && offset_of!(NodePrefix, core) == 40
        && offset_of!(NodePrefix, associated_animation_count_in_subtree) == 80
        && offset_of!(NodePrefix, node_directory_slot) == 84
        && offset_of!(NodePrefix, rare_data) == 88
);
const _: () = assert!(size_of::<ParentNodePrefix>() == 96);
const _: () = assert!(size_of::<CharacterDataPrefix>() == 104 && offset_of!(CharacterDataPrefix, core) == 96);
const _: () = assert!(size_of::<TextPrefix>() == 104);
const _: () = assert!(
    size_of::<DocumentFragmentPrefix>() == 120
        && offset_of!(DocumentFragmentPrefix, tree_versions) == 96
        && offset_of!(DocumentFragmentPrefix, core) == 112
);
const _: () = assert!(size_of::<ShadowRootPrefix>() == 216 && offset_of!(ShadowRootPrefix, core) == 120);
const _: () = assert!(
    size_of::<DocumentPrefix>() == 992
        && offset_of!(DocumentPrefix, tree_versions) == 96
        && offset_of!(DocumentPrefix, core) == 112
);
const _: () = assert!(
    size_of::<ElementPrefix>() == 184
        && offset_of!(ElementPrefix, animations) == 96
        && offset_of!(ElementPrefix, core) == 104
);
const _: () = assert!(size_of::<HTMLElementPrefix>() == 184);
const _: () = assert!(size_of::<MathMLElementPrefix>() == 184);
