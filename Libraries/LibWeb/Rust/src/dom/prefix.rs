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
//! list below is meant to shrink. A field that C++ owns but Rust reads, like the pointer to an event target's data, is
//! typed as what C++ keeps there instead. A level whose class has no subclass with a prefix of its own ends with its
//! last Rust field, and the C++ members of the class follow it.
//!
//! For the classes whose objects Rust defines whole (see node_objects.rs and element_objects.rs), Rust writes each slot
//! of a new node as the C++ constructors would, and C++ visits, finalizes and destroys what the slots hold through
//! hooks. For an element, and as it finalizes or destroys any other node Rust defines whole, Rust compares the slots
//! with what they start out as, so that it only calls a hook when C++ has something to do.
//!
//! | Prefix | Slot | What C++ keeps there | What would let Rust own it |
//! |---|---|---|---|
//! | WrappablePrefix | vtable | GC::Cell's vtable pointer | Rust defining the object, with C++ as a payload |
//! | WrappablePrefix | cell_header | GC::Cell's identity hash state, State and CellKind | the GC API crate |
//! | WrappablePrefix | preservation_flags | GC::Cell's embedder flags, which Bindings::GCAllocatedWrappable keeps its wrapper preservation flags in, and DOM::EventTarget whether it is an event target that is no node | wrapper preservation in Rust |
//! | WrappablePrefix | main_world_wrapper | Bindings::Wrappable::m_main_world_wrapper, a GC::Weak<JS::HostObject> | the GC API crate's weak references |
//! | ElementPrefix | animations | Animations::Animatable::m_animations, a pointer to the element's animations in Rust | the animations kept in a typed field |
//! | ElementPrefix | installed_style | DOM::Element::m_installed_style, a CSS::InstalledStyle | the style engine reaching the element's record |
//! | ElementPrefix | animation_subtree_style_generation | DOM::Element::m_animation_subtree_style_generation, a u64 | the animation bookkeeping in Rust |
//! | ElementPrefix | style_flags | DOM::Element's one-bit flags, from m_style_uses_attr_css_function to m_style_uses_tree_counting_function | flags Rust reads, in the core |
//! | ElementPrefix | inline_style | DOM::Element::m_inline_style, a GC::Member<CSS::CSSStyleProperties> | the GC API crate |
//!
//! Each level starts after all of the level above it, padding included, which is where #[repr(C)] places a nested
//! struct's successor, and where every C++ ABI places the members of a derived class. The Itanium ABI could also place
//! them in the padding at the end of the base class, which the MSVC ABI never does, so the C++ classes assert that none
//! of the fields a prefix describes is there. GC::Cell, JS::Cell and Bindings::GCAllocatedWrappable are no levels of
//! their own: WrappablePrefix covers the cell's header, whose last bytes GC::Cell keeps for the embedder, which keeps
//! the wrapper preservation flags and the class id there, and GCAllocatedWrappable has no fields.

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

use super::element_core::ElementCore;
use super::event_target::EventTargetCore;
use super::event_target::EventTargetDataField;
use super::event_target::WRAPPABLE_IS_EVENT_TARGET_THAT_IS_NO_NODE;
use super::event_target::WRAPPABLE_MAIN_WORLD_WRAPPER_IS_PRESERVED;
use super::mutation_observers::RareDataField;
use super::node_class::NodeClassId;
use super::node_core::CharacterDataCore;
use super::node_core::DocumentCore;
use super::node_core::DocumentFragmentCore;
use super::node_core::NodeCore;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_core::TreeVersions;
use super::slots::ShadowRootCore;
use super::strings::OptionalStringField;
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

/// A C++ member inside a prefix, as `N` units of `T`, which give it the member's size and alignment. Rust never writes it
/// once the object exists, and only reads it to compare it with what it starts out as. C++ changes it behind shared
/// references to the prefix.
#[repr(transparent)]
pub struct OpaqueCxx<T, const N: usize>(UnsafeCell<MaybeUninit<[T; N]>>);

// SAFETY: C++ owns what the slot holds, and visits the cells it can hold in its visit_edges().
unsafe impl<T, const N: usize> Trace for OpaqueCxx<T, N> {
    #[inline(always)]
    fn trace(&self, _: &mut libgc_api::Visitor<'_>) {}

    fn edge_stores() -> EdgeStores {
        // SAFETY: Three slots can reach cells. The wrapper records its stores in set_main_world_wrapper() and
        //         set_preservation_flag(), the inline style is a GC::Member, and an element with animations stays
        //         remembered, see trace_cxx_members() in element_objects.rs.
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

impl<T: Copy + PartialEq, const N: usize> OpaqueCxx<T, N> {
    /// Whether the slot holds `units`, which is what the C++ member it stands for starts out as, as C++ left it.
    ///
    /// # Safety
    ///
    /// The slot must be one of a live object, whose C++ constructor initialized it, and which C++ does not change during
    /// the call.
    #[inline(always)]
    pub(super) unsafe fn holds(&self, units: [T; N]) -> bool {
        // SAFETY: Guaranteed by the caller. Every member these slots stand for is plain data in every bit pattern C++
        //         leaves in it.
        unsafe { (*self.0.get()).assume_init_read() == units }
    }

    /// What the slot holds, as C++ left it.
    ///
    /// # Safety
    ///
    /// As for holds().
    #[inline(always)]
    pub(super) unsafe fn read(&self) -> [T; N] {
        // SAFETY: As in holds().
        unsafe { (*self.0.get()).assume_init_read() }
    }

    /// Makes the slot hold `units`, for a member that Rust owns once the object exists.
    ///
    /// # Safety
    ///
    /// As for holds(), and nothing may hold a reference into the slot during the call.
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
#[derive(Trace)]
#[repr(C)]
pub struct WrappablePrefix {
    vtable: OpaqueCxx<u64, 1>,
    cell_header: OpaqueCxx<u8, 3>,
    preservation_flags: OpaqueCxx<u8, 1>,
    /// The class of the node this is, which Rust writes as it makes the prefix of the node, or NodeClassId::NotANode,
    /// which C++ writes as it constructs an event target that is no node.
    class_id: NodeClassId,
    /// Bindings::Wrappable::m_main_world_wrapper, a GC::Weak, which C++ only constructs and destroys, and which the Rust
    /// bindings read and write in place: the weak reference to the wrapper of the wrappable in the main world.
    main_world_wrapper: OpaqueCxx<u64, 1>,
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
    /// As for main_world_wrapper(), and the wrappable must be a Bindings::GCAllocatedWrappable.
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
#[derive(Trace)]
#[repr(C)]
pub struct EventTargetPrefix {
    pub(super) wrappable: WrappablePrefix,
    pub(super) core: EventTargetCore,
    /// The target's EventTargetData, which Rust allocates as the target first needs it, and frees as C++ destroys the
    /// target.
    pub(super) data: EventTargetDataField,
}

/// The start of every DOM::Node.
#[derive(Trace)]
#[repr(C)]
pub struct NodePrefix {
    pub(super) event_target: EventTargetPrefix,
    pub(super) core: NodeCore,
    /// The number of animations associated with the elements of the node's shadow-including inclusive subtree, which
    /// C++ reads as DOM::Node::m_associated_animation_count_in_subtree, and which only Rust writes, see links.rs.
    pub(super) associated_animation_count_in_subtree: Cell<u32>,
    /// DOM::Node::m_node_directory_slot, the node's slot in the node directory, or 0 where it has none, which only Rust
    /// reads and writes, see node_directory.rs.
    pub(super) node_directory_slot: Cell<u32>,
    /// DOM::Node::m_rare_data, which C++ allocates and frees, and which keeps the node's registered observer list, see
    /// mutation_observers.rs.
    pub(super) rare_data: RareDataField,
}

/// The start of every DOM::ParentNode: an element, a document or a DocumentFragment. DOM::ParentNode has no fields of
/// its own.
#[derive(Trace)]
#[repr(C)]
pub struct ParentNodePrefix {
    pub(super) node: NodePrefix,
}

/// The start of every DOM::CharacterData node.
#[derive(Trace)]
#[repr(C)]
pub struct CharacterDataPrefix {
    pub(super) node: NodePrefix,
    pub(super) core: CharacterDataCore,
}

/// The start of every DOM::Text node, which keeps the rest of its state in its extras, see rare_extras.rs.
#[derive(Trace)]
#[repr(C)]
pub struct TextPrefix {
    pub(super) character_data: CharacterDataPrefix,
}

/// The start of every DOM::DocumentFragment.
#[derive(Trace)]
#[repr(C)]
pub struct DocumentFragmentPrefix {
    pub(super) parent_node: ParentNodePrefix,
    /// The version counters of the tree the fragment heads, see tree_version.rs.
    pub(super) tree_versions: TreeVersions,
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
#[derive(Trace)]
#[repr(C)]
pub struct DocumentPrefix {
    pub(super) parent_node: ParentNodePrefix,
    /// The version counters of the document's tree, see tree_version.rs.
    pub(super) tree_versions: TreeVersions,
    pub(super) core: DocumentCore,
}

/// The start of every DOM::Element. HTMLElementPrefix starts with it, so it covers all of DOM::Element's fields.
#[derive(Trace)]
#[repr(C)]
pub struct ElementPrefix {
    pub(super) parent_node: ParentNodePrefix,
    /// Animations::Animatable::m_animations, the element's lists of its animations, or null.
    pub(super) animations: OpaqueCxx<u64, 1>,
    pub(super) core: ElementCore,
    installed_style: OpaqueCxx<u64, 1>,
    animation_subtree_style_generation: OpaqueCxx<u64, 1>,
    style_flags: OpaqueCxx<u8, 2>,
    /// DOM::Element::m_custom_element_state, a CustomElementState, which Rust writes, see element.rs, and C++ reads.
    /// https://dom.spec.whatwg.org/#concept-element-custom-element-state
    pub(super) custom_element_state: Cell<u8>,
    /// DOM::Element::m_html_element_state, the state of an HTML::HTMLElement that fits in bits, see the
    /// HTML_ELEMENT_STATE_* masks, which only an HTML element reads or writes, and ELEMENT_IS_CONTENT_BLOCKED, which any
    /// element can have.
    pub(super) html_element_state: Cell<u8>,
    inline_style: OpaqueCxx<u32, 1>,
    /// DOM::Element::m_lang_value, the cached language of the element, which C++ destroys, and only Rust reads and
    /// writes, see language.rs.
    lang_value: OpaqueCxx<u64, 1>,
}

/// The start of every HTML::HTMLElement.
#[derive(Trace)]
#[repr(C)]
pub struct HTMLElementPrefix {
    pub(super) element: ElementPrefix,
}

/// The bits of ElementPrefix::html_element_state, which DOM::Element::HTMLElementState mirrors. The content editable
/// state is a CONTENT_EDITABLE_STATE_* number in the low bits.
pub const HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK: u8 = 0b11;
pub const HTML_ELEMENT_STATE_CLICK_IN_PROGRESS: u8 = 1 << 2;
pub const HTML_ELEMENT_STATE_POPOVER_SHOWING: u8 = 1 << 3;
pub const HTML_ELEMENT_STATE_POPOVER_SHOWING_OR_HIDING: u8 = 1 << 4;
/// Whether a text filter of the content blocker hides the element, see text_filters.rs.
const ELEMENT_IS_CONTENT_BLOCKED: u8 = 1 << 5;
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
                data: EventTargetDataField::null(),
            },
            core: NodeCore::new(node_type, node, document),
            associated_animation_count_in_subtree: Cell::new(0),
            node_directory_slot: Cell::new(0),
            // NB: A null OwnPtr.
            rare_data: RareDataField::null(),
        }
    }

    /// Whether a C++ member in the slots of the finalized node holds anything the destructor of DOM::Node has to
    /// release: its event target data or its rare data. The caller releases the weak reference to its wrapper first,
    /// see WrappablePrefix::release_main_world_wrapper().
    ///
    /// NB: The other members that destructor and those of the classes it derives from destroy have nothing to release:
    ///     the cores of DOM::Node and DOM::EventTarget are trivially destructible fields in unions, the counters of
    ///     DOM::Node are u32s, the header of GC::Cell is plain data, and the GC::Weak then holds the null impl, which
    ///     counts no references.
    ///
    /// # Safety
    ///
    /// The prefix must be that of a node LibGC is destroying, which C++ does not change during the call.
    #[inline(always)]
    pub(super) unsafe fn needs_cxx_destroy(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        unsafe { !self.event_target.data.is_null() || !self.rare_data.is_null() }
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
            // NB: Null pointers, an empty CSS::InstalledStyle, generations of 0, clear flags, a null GC::Member and an
            //     empty Optional, as DOM::Element's default member initializers make them, which
            //     holds_new_slots() checks against an element C++ constructs.
            animations: OpaqueCxx::new([0]),
            core,
            installed_style: OpaqueCxx::new([0]),
            animation_subtree_style_generation: OpaqueCxx::new([0]),
            style_flags: OpaqueCxx::new([0; 2]),
            custom_element_state: Cell::new(CUSTOM_ELEMENT_STATE_UNDEFINED),
            html_element_state: Cell::new(HTML_ELEMENT_STATE_OF_NEW_ELEMENT),
            inline_style: OpaqueCxx::new([0]),
            lang_value: OpaqueCxx::new([0]),
        }
    }

    /// Whether the slots of DOM::Element in the prefix hold what new() writes into them, for C++ to check that new()
    /// makes an element as its constructor does.
    ///
    /// # Safety
    ///
    /// The prefix must be that of an element C++ constructed, which it does not change during the call.
    pub(super) unsafe fn holds_new_slots(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            self.animations.holds([0])
                && self.installed_style.holds([0])
                && self.animation_subtree_style_generation.holds([0])
                && self.style_flags.holds([0; 2])
                && self.custom_element_state.get() == CUSTOM_ELEMENT_STATE_UNDEFINED
                && self.html_element_state.get() == HTML_ELEMENT_STATE_OF_NEW_ELEMENT
                && self.inline_style.holds([0])
                && self.lang_value.holds([0])
        }
    }

    #[inline(always)]
    pub(super) fn is_content_blocked(&self) -> bool {
        self.html_element_state.get() & ELEMENT_IS_CONTENT_BLOCKED != 0
    }

    pub(super) fn set_content_blocked(&self, value: bool) {
        let state = self.html_element_state.get() & !ELEMENT_IS_CONTENT_BLOCKED;
        self.html_element_state
            .set(state | if value { ELEMENT_IS_CONTENT_BLOCKED } else { 0 });
    }

    /// The cached language of the element.
    #[inline(always)]
    pub(super) fn lang_value(&self) -> &OptionalStringField {
        // SAFETY: The slot holds an AK::Optional<AK::Utf16String>, whose layout an OptionalStringField has.
        unsafe { &*core::ptr::from_ref(&self.lang_value).cast::<OptionalStringField>() }
    }

    /// The record DOM::Element::m_installed_style, a CSS::InstalledStyle, holds a reference to, or none while it holds
    /// no style.
    ///
    /// # Safety
    ///
    /// The prefix must be that of a live element C++ constructed, or whose prefix Rust made, on which C++ installs no
    /// style during the borrow.
    pub(super) unsafe fn installed_style(&self) -> Option<&Record> {
        // SAFETY: Guaranteed by the caller: the member is a pointer to a record the element keeps alive, or null.
        unsafe {
            let [record] = self.installed_style.read();
            core::ptr::with_exposed_provenance::<Record>(record as usize).as_ref()
        }
    }

    /// Whether C++ keeps cells in the slots of the element, which only it can visit: a preserved wrapper, its rare data,
    /// its animations or the CSSOM object of its style attribute.
    ///
    /// # Safety
    ///
    /// The prefix must be that of a live element, which C++ does not change during the call.
    #[inline(always)]
    pub(super) unsafe fn has_cxx_edges(&self) -> bool {
        let node = &self.parent_node.node;
        let event_target = &node.event_target;
        // SAFETY: Guaranteed by the caller.
        unsafe {
            !event_target.wrappable.preservation_flags.holds([0])
                || !node.rare_data.is_null()
                || !self.animations.holds([0])
                || !self.inline_style.holds([0])
        }
    }

    /// Whether the element holds memory outside the heap that only C++ measures, on the main thread: its event target
    /// data, its rare data, or the declarations of its style attribute, which its data keeps, and whose block only the
    /// main thread may read.
    ///
    /// # Safety
    ///
    /// As for has_cxx_edges().
    #[inline(always)]
    pub(super) unsafe fn has_cxx_external_memory(&self) -> bool {
        let node = &self.parent_node.node;
        // SAFETY: Guaranteed by the caller.
        let has_event_target_data = unsafe { !node.event_target.data.is_null() };
        has_event_target_data || !node.rare_data.is_null() || self.core.data().inline_declarations().is_some()
    }

    /// Whether DOM::Element::finalize() has anything to do for the dead element: a node directory slot to free, or its
    /// animations to destroy. NB: Those are all it does. DOM::Node::finalize() frees the slot, and the classes it
    ///     derives from, DOM::EventTarget, Bindings::GCAllocatedWrappable, Bindings::Wrappable and JS::Cell, keep the
    ///     empty GC::Cell::finalize(). A preserved wrapper is only visited, so it needs no finalize, and a class whose
    ///     payload overrides finalize() says so with NODE_OBJECT_PAYLOAD_NEEDS_FINALIZE, which the caller tests.
    ///
    /// # Safety
    ///
    /// As for has_cxx_edges().
    #[inline(always)]
    pub(super) unsafe fn needs_cxx_finalize(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        self.parent_node.node.node_directory_slot.get() != 0 || unsafe { !self.animations.holds([0]) }
    }

    /// Whether a C++ member in the slots of the finalized element holds anything its destructor has to release: its
    /// event target data, its rare data, its animations, its installed style or its lang value. The caller releases the
    /// weak reference to its wrapper first, see WrappablePrefix::release_main_world_wrapper(), after which that member
    /// holds the null impl, whose destructor does nothing.
    ///
    /// # Safety
    ///
    /// As for has_cxx_edges().
    #[inline(always)]
    pub(super) unsafe fn needs_cxx_destroy(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            self.parent_node.node.needs_cxx_destroy()
                || !self.animations.holds([0])
                || !self.installed_style.holds([0])
                || !self.lang_value.holds([0])
        }
    }

    /// Whether the element has animations, which C++ keeps as DOM::Element::element_animations_if_created().
    ///
    /// # Safety
    ///
    /// As for has_cxx_edges().
    #[inline(always)]
    pub(super) unsafe fn has_animations(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        unsafe { !self.animations.holds([0]) }
    }

    /// Whether the element has rare data, which C++ keeps.
    ///
    /// # Safety
    ///
    /// As for has_cxx_edges().
    #[inline(always)]
    pub(super) unsafe fn has_rare_data(&self) -> bool {
        !self.parent_node.node.rare_data.is_null()
    }

    /// Whether the element has a CSSOM object of the declarations of its style attribute, which C++ keeps.
    ///
    /// # Safety
    ///
    /// As for has_cxx_edges().
    #[inline(always)]
    pub(super) unsafe fn has_inline_style_object(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        unsafe { !self.inline_style.holds([0]) }
    }

    /// Whether the element's style attribute has declarations, which its data keeps, or a CSSOM object of them, which
    /// C++ keeps.
    ///
    /// # Safety
    ///
    /// As for has_cxx_edges().
    #[inline(always)]
    pub(super) unsafe fn has_inline_style(&self) -> bool {
        // SAFETY: Guaranteed by the caller.
        self.core.data().inline_declarations().is_some() || unsafe { self.has_inline_style_object() }
    }
}

impl HTMLElementPrefix {
    /// The prefix of a new HTML element that starts with `element`, as the constructor of HTML::HTMLElement makes it.
    #[inline(always)]
    pub(super) fn new(element: ElementPrefix) -> Self {
        Self { element }
    }

    /// Whether the state of HTML::HTMLElement in the prefix holds what a new element has, see
    /// ElementPrefix::holds_new_slots().
    pub(super) fn holds_new_slots(&self) -> bool {
        self.element.html_element_state.get() == HTML_ELEMENT_STATE_OF_NEW_ELEMENT
    }

    #[inline(always)]
    fn has_state(&self, mask: u8) -> bool {
        self.element.html_element_state.get() & mask != 0
    }

    #[inline(always)]
    fn set_state(&self, mask: u8, value: bool) {
        let state = self.element.html_element_state.get();
        self.element
            .html_element_state
            .set(if value { state | mask } else { state & !mask });
    }

    /// The state of the contenteditable attribute, a CONTENT_EDITABLE_STATE_* number.
    /// https://html.spec.whatwg.org/multipage/interaction.html#attr-contenteditable
    #[inline(always)]
    pub(crate) fn content_editable_state(&self) -> u8 {
        self.element.html_element_state.get() & HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK
    }

    pub(crate) fn set_content_editable_state(&self, content_editable_state: u8) {
        let state = self.element.html_element_state.get() & !HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK;
        self.element.html_element_state.set(state | content_editable_state);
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
    /// The prefix of a new document allocated in `heap` that starts with `parent_node`, as the constructor of
    /// DOM::Document makes it.
    #[inline(always)]
    pub(super) fn new(parent_node: ParentNodePrefix, heap: *mut GCHeap) -> Self {
        Self {
            parent_node,
            tree_versions: TreeVersions::new(),
            core: DocumentCore::new(heap),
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
            data: EventTargetDataField::null(),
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
            rare_data: RareDataField::null(),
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
            animations: OpaqueCxx::zeroed_for_test(),
            core,
            installed_style: OpaqueCxx::zeroed_for_test(),
            animation_subtree_style_generation: OpaqueCxx::zeroed_for_test(),
            style_flags: OpaqueCxx::zeroed_for_test(),
            custom_element_state: Cell::new(0),
            html_element_state: Cell::new(HTML_ELEMENT_STATE_OF_NEW_ELEMENT),
            inline_style: OpaqueCxx::zeroed_for_test(),
            lang_value: OpaqueCxx::zeroed_for_test(),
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
    size_of::<DocumentPrefix>() == 552
        && offset_of!(DocumentPrefix, tree_versions) == 96
        && offset_of!(DocumentPrefix, core) == 112
);
const _: () = assert!(
    size_of::<ElementPrefix>() == 184
        && offset_of!(ElementPrefix, animations) == 96
        && offset_of!(ElementPrefix, core) == 104
        && offset_of!(ElementPrefix, installed_style) == 152
        && offset_of!(ElementPrefix, animation_subtree_style_generation) == 160
        && offset_of!(ElementPrefix, style_flags) == 168
        && offset_of!(ElementPrefix, custom_element_state) == 170
        && offset_of!(ElementPrefix, html_element_state) == 171
        && offset_of!(ElementPrefix, inline_style) == 172
        && offset_of!(ElementPrefix, lang_value) == 176
);
const _: () = assert!(size_of::<HTMLElementPrefix>() == 184);
const _: () = assert!(size_of::<MathMLElementPrefix>() == 184);
