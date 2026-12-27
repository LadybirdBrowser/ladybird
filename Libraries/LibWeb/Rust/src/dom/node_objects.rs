/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The classes of nodes whose objects Rust defines whole: Text, CDATASection, Comment, ProcessingInstruction,
//! DocumentType, Attr and DocumentFragment. Rust lays
//! out each object as a struct of its own, allocates it from LibGC's heap with a type info of its own, traces it,
//! finalizes it and destroys it. C++ keeps the class as a shell over the object, through which C++ code and the
//! bindings reach the node as before. The shell has no member of its own beyond the core C++ reads at its end, and
//! no allocator, so C++ can neither allocate one nor construct one but as the probe below, and its destructor is
//! private and never runs.
//!
//! What C++ still owns of such a node is what the prefixes keep in opaque slots (see prefix.rs). Rust writes them as the
//! constructors of the C++ classes would: the vtable pointer, which C++ reads once from a probe of each class that it
//! constructs as it registers the hooks below, the cell header, and the null wrapper, data and rare data. LibGC
//! dispatches through the type info Rust gives each class, whose functions trace, finalize, measure and destroy the
//! fields Rust defines, and have C++ do the same for the members in the slots through the hooks.
//!
//! The objects are allocated with the size and alignment of their structs, in blocks of their own for each
//! class, and traced on the main thread only, as C++ cells are, since what C++ visits of them is not all their own.

use crate::dom::entry_node::EntryNode;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::ptr::NonNull;

use libgc_api::capi::{self, CellTypeInfo, GCVisitor};
use libgc_api::cell::{self, Allocator, RustCell};
use libgc_api::visitor::EdgeStores;
use libgc_api::{Trace, Visitor};
use liburl_rust::{RustUrl, Url};

use super::attr::AttrCore;
use super::attr::attr_value;
use super::attributes;
use super::event_target::EventTargetCell;
use super::node::NodeCell;
use super::node::compress;
use super::node_class::NODE_OBJECT_HAS_PAYLOAD;
use super::node_class::NODE_OBJECT_PAYLOAD_HAS_EDGES;
use super::node_class::NodeClassId;
use super::node_core::CharacterDataCore;
use super::node_core::DocumentCore;
use super::node_core::DocumentFragmentCore;
use super::node_core::DocumentTypeCore;
use super::node_core::NODE_IS_CLOSED_SHADOW_ROOT;
use super::node_core::NODE_IS_CONNECTED;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_core::ProcessingInstructionCore;
use super::node_core::TreeVersions;
use super::node_ref::NodeRef;
use super::prefix::CharacterDataPrefix;
use super::prefix::CxxWords;
use super::prefix::DocumentFragmentPrefix;
use super::prefix::DocumentPrefix;
use super::prefix::NodePrefix;
use super::prefix::ParentNodePrefix;
use super::prefix::ShadowRootPrefix;
use super::prefix::TextPrefix;
use super::prefix::prefix_of;
use super::qualified_name::QualifiedNameImpl;
use super::shadow_root;
use super::slots::ShadowRootCore;
use super::trace::configure_write_barriers;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// What C++ registers for the nodes whose objects Rust defines: the vtable pointer it writes into an object of each
/// class as it constructs one, and the callbacks through which it visits, finalizes, measures and destroys what it
/// keeps in the opaque slots of a node's prefixes.
#[repr(C)]
pub struct NodeObjectHooks {
    pub text_vtable: *const c_void,
    pub cdata_section_vtable: *const c_void,
    pub comment_vtable: *const c_void,
    pub processing_instruction_vtable: *const c_void,
    pub document_type_vtable: *const c_void,
    pub attr_vtable: *const c_void,
    pub document_fragment_vtable: *const c_void,
    pub shadow_root_vtable: *const c_void,
    /// Visits the cells the members in the opaque slots of `node` hold. Runs on the main thread, while the collector
    /// marks or gathers a graph of the heap.
    pub visit_slot_edges: unsafe extern "C" fn(node: &NodeCell, visitor: *mut GCVisitor),
    /// Runs DOM::Node::finalize() on `node`, which the collector found dead, and which finalizes the members in the
    /// opaque slots.
    pub finalize: unsafe extern "C" fn(node: &NodeCell),
    /// The size of the memory outside the heap that `node` holds, as the C++ class of the node measures it.
    pub external_memory_size: unsafe extern "C" fn(node: &NodeCell) -> usize,
    /// Destroys the members in the opaque slots of `node`, which the collector found dead and finalized, and whose
    /// cell it is about to free.
    pub destroy_slots: unsafe extern "C" fn(node: &NodeCell),
    /// Visits the cells that `node`, a node of a class with a payload with cells, holds through the visit_edges() of
    /// its class, which visits those of the opaque slots as well. Runs on the main thread, while the collector marks or
    /// gathers a graph of the heap.
    pub visit_edges: unsafe extern "C" fn(node: &NodeCell, visitor: *mut GCVisitor),
    /// Runs the destructor of the class of `node`, a node of a class with a payload, which the collector found dead and
    /// finalized, once Rust has released what the cores of its prefix hold.
    pub destroy: unsafe extern "C" fn(node: &NodeCell),
}

/// The hooks C++ registers, and an allocator for each class, which live for the rest of the process.
struct NodeObjects {
    gc_layout: capi::GCLayout,
    hooks: &'static NodeObjectHooks,
    null_weak_impl: u64,
    text: Allocator,
    cdata_section: Allocator,
    comment: Allocator,
    processing_instruction: Allocator,
    document_type: Allocator,
    attr: Allocator,
    document_fragment: Allocator,
    shadow_root: Allocator,
    document: Allocator,
    html_document: Allocator,
    xml_document: Allocator,
}

impl NodeObjects {
    #[inline(always)]
    fn words(&self, vtable: *const c_void) -> CxxWords {
        CxxWords {
            vtable: vtable.addr() as u64,
            null_weak_impl: self.null_weak_impl,
        }
    }
}

/// The registered state, which C++ sets once, before any node exists, and never changes after that.
#[repr(transparent)]
struct RegisteredNodeObjects(UnsafeCell<Option<NodeObjects>>);

// SAFETY: The state is set once, before any node exists, and only the main thread, which makes, traces and destroys
//         every node, reads it.
unsafe impl Sync for RegisteredNodeObjects {}

static NODE_OBJECTS: RegisteredNodeObjects = RegisteredNodeObjects(UnsafeCell::new(None));

#[inline(always)]
fn node_objects() -> &'static NodeObjects {
    // SAFETY: Nothing writes the state after the first node exists, see RegisteredNodeObjects.
    unsafe { (*NODE_OBJECTS.0.get()).as_ref() }.expect("the node object hooks are registered before any node exists")
}

/// An allocator of the objects of `T`, which LibGC traces on the main thread only.
///
/// NB: No allocator of nodes is movable, see gc_allocator_set_movable(), so collections never move a node: C++
///     constructs the payload of a node in place and keeps pointers into it, and the live collections and the
///     C++ tables keyed by node hold nodes by address without visiting them.
///
/// # Safety
///
/// Only rust_dom_register_node_objects() may call it, once for each type.
unsafe fn allocator_of<T: NodeObject>() -> Allocator {
    // SAFETY: The allocator lives for the rest of the process, as the heaps it allocates from may, and the address of
    //         the type info, which lives as long, is unique to the type.
    unsafe {
        let allocator = Allocator::new(T::TYPE_INFO, T::NAME, core::ptr::from_ref(T::TYPE_INFO).cast());
        capi::gc_allocator_set_traced_on_owner_thread_only(allocator.as_raw());
        // NB: The fields of a node dirty it as the memory they hold outside the heap changes.
        configure_write_barriers(&allocator, T::edge_stores());
        allocator
    }
}

/// Registers the hooks of the nodes whose objects Rust defines, and makes their allocators.
///
/// # Safety
///
/// No node may exist yet, and the call must be made on the main thread, before any other thread starts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_register_node_objects(hooks: &'static NodeObjectHooks) {
    // NB: The null impl counts no references, so every null GC::Weak can hold it without taking one.
    let null_weak_impl = capi::gc_weak_impl_null().addr() as u64;
    // SAFETY: Guaranteed by the caller.
    unsafe {
        *NODE_OBJECTS.0.get() = Some(NodeObjects {
            gc_layout: libgc_api::layout::check_layout(),
            hooks,
            null_weak_impl,
            text: allocator_of::<TextObject>(),
            cdata_section: allocator_of::<CDATASectionObject>(),
            comment: allocator_of::<CommentObject>(),
            processing_instruction: allocator_of::<ProcessingInstructionObject>(),
            document_type: allocator_of::<DocumentTypeObject>(),
            attr: allocator_of::<AttrObject>(),
            document_fragment: allocator_of::<DocumentFragmentObject>(),
            shadow_root: allocator_of::<ShadowRootObject>(),
            document: payload_allocator_of::<DocumentObject>(0),
            html_document: payload_allocator_of::<DocumentObject>(1),
            xml_document: payload_allocator_of::<DocumentObject>(2),
        });
    }
}

/// The classes of nodes whose objects Rust lays out as the prefix of the class followed by a payload, which C++
/// constructs over the prefix Rust made (see DOM::RustMadePrefix), destroys, and visits, finalizes and measures through
/// the functions of the class: documents. Each has a type info of its own, with the cell size C++ gives
/// the class.
const PAYLOAD_CLASSES: [(NodeClassId, &str); 3] = [
    (NodeClassId::Document, "Document"),
    (NodeClassId::HTMLDocument, "HTMLDocument"),
    (NodeClassId::XMLDocument, "XMLDocument"),
];

/// The type info of each class of PAYLOAD_CLASSES, by its index there, which rust_dom_register_node_objects() writes
/// before any node exists, and which never changes after that.
#[repr(transparent)]
struct PayloadTypeInfos(UnsafeCell<[MaybeUninit<CellTypeInfo>; PAYLOAD_CLASSES.len()]>);

// SAFETY: The type infos are written once, before any node exists, and only read after that.
unsafe impl Sync for PayloadTypeInfos {}

static PAYLOAD_TYPE_INFOS: PayloadTypeInfos = PayloadTypeInfos(UnsafeCell::new(
    [const { MaybeUninit::uninit() }; PAYLOAD_CLASSES.len()],
));

/// An allocator of the nodes of the class at `index` in PAYLOAD_CLASSES, whose objects start with `T`, which LibGC
/// traces on the main thread only, as the payload of every such class holds cells that only C++ visits.
///
/// # Safety
///
/// Only rust_dom_register_node_objects() may call it, once for each class.
unsafe fn payload_allocator_of<T: PayloadObject>(index: usize) -> Allocator {
    let (class_id, name) = PAYLOAD_CLASSES[index];
    let facts = class_id.facts();
    assert!(
        facts.flags & NODE_OBJECT_HAS_PAYLOAD != 0
            && facts.cell_size as usize >= size_of::<T>()
            && facts.cell_size.is_multiple_of(align_of::<T>() as u32),
        "a node of class {name} is its prefix and a payload"
    );
    let type_info = CellTypeInfo {
        cell_size: facts.cell_size,
        external_memory_size: Some(external_memory_size),
        ..cell::type_info_of::<T>(Some(finalize))
    };
    // SAFETY: Guaranteed by the caller; nothing reads the type info before this writes it, and it lives for the rest of
    //         the process, at an address unique to the class.
    unsafe {
        let type_info: &'static CellTypeInfo = (*PAYLOAD_TYPE_INFOS.0.get())[index].write(type_info);
        let allocator = Allocator::new(type_info, name, core::ptr::from_ref(type_info).cast());
        capi::gc_allocator_set_traced_on_owner_thread_only(allocator.as_raw());
        allocator
    }
}

/// The object of a class of PAYLOAD_CLASSES, which is the prefix of the class: the payload that follows it in the cell
/// is C++'s.
///
/// # Safety
///
/// The type must be #[repr(C)], and start with the prefix of the class, which the C++ class asserts it starts with.
pub(super) unsafe trait PayloadObject: RustCell {
    #[inline(always)]
    fn node(&self) -> &NodeCell {
        // SAFETY: The object starts with its NodePrefix, so it is a node.
        unsafe { &*core::ptr::from_ref(self).cast::<NodeCell>() }
    }
}

/// Has C++ visit the cells the payload of `node`, a node of a class of PAYLOAD_CLASSES, holds, and those in the opaque
/// slots of its prefixes, through the visit_edges() of its class where its payload holds cells, which T's Trace calls
/// after tracing its fields.
#[inline(always)]
fn visit_payload_edges(node: &NodeCell, visitor: &mut Visitor<'_>) {
    let Some(raw) = visitor.as_raw() else {
        return;
    };
    let hooks = node_objects().hooks;
    // SAFETY: LibGC traces live nodes on the main thread, with a visitor that outlives the call.
    unsafe {
        if NodeClassId::of_cell(node).facts().flags & NODE_OBJECT_PAYLOAD_HAS_EDGES != 0 {
            (hooks.visit_edges)(node, raw.as_ptr());
        } else {
            (hooks.visit_slot_edges)(node, raw.as_ptr());
        }
    }
}

/// Runs the destructor of the class of `object`, a node of a class of PAYLOAD_CLASSES, which destroys its payload and
/// the members in its opaque slots, as its Drop does once it has released what its cores hold.
///
/// # Safety
///
/// LibGC must be destroying the object, which nothing reads after this.
#[inline(always)]
unsafe fn destroy_payload<T: PayloadObject>(object: &T) {
    // SAFETY: Guaranteed by the caller.
    unsafe { (node_objects().hooks.destroy)(object.node()) }
}

/// A DOM::Document, or a document of a class that derives from it: the prefix of the class, which Rust makes, traces
/// and releases, followed by the payload of the class.
/// https://dom.spec.whatwg.org/#interface-document
#[repr(C)]
pub struct DocumentObject {
    document: DocumentPrefix,
}

// SAFETY: Traces every field, and has C++ visit the members of the payload and of the opaque slots.
unsafe impl Trace for DocumentObject {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.document.trace(visitor);
        visit_payload_edges(self.node(), visitor);
    }
}

// SAFETY: The object is #[repr(C)], starts with the header of its cell, which its WrappablePrefix lays out, and is the
//         size and alignment of the prefix of DOM::Document, which fits a cell.
unsafe impl RustCell for DocumentObject {
    const NAME: &'static str = "Document";
}

// SAFETY: The object is the prefix of DOM::Document, which Document.cpp asserts the class starts with, and which
//         DOM::HTMLDocument and DOM::XMLDocument derive from.
unsafe impl PayloadObject for DocumentObject {}

impl DocumentObject {
    pub(super) fn core(&self) -> &DocumentCore {
        &self.document.core
    }
}

impl Drop for DocumentObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, on the main thread, and nothing reads it after this. The destructor
        //         of DOM::Document takes the core as release() leaves it.
        unsafe {
            self.document.core.release(&mut main_thread());
            destroy_payload(self);
        }
    }
}

/// An object whose class Rust defines, which starts with the NodePrefix of every node.
///
/// # Safety
///
/// The type must be #[repr(C)], start with a NodePrefix, and be no smaller and no less aligned than the C++ class it
/// defines, which C++ asserts.
unsafe trait NodeObject: RustCell {
    /// The type info of the class, which the allocator of the class allocates with.
    const TYPE_INFO: &'static CellTypeInfo;

    #[inline(always)]
    fn node(&self) -> &NodeCell {
        // SAFETY: The object starts with its NodePrefix, so it is a node.
        unsafe { &*core::ptr::from_ref(self).cast::<NodeCell>() }
    }
}

/// The type info of the objects of `T`: LibGC traces them with T's Trace, which includes the members in the opaque
/// slots, has C++ finalize and measure them, and destroys them by dropping them in place.
const fn type_info_of<T: NodeObject>() -> CellTypeInfo {
    CellTypeInfo {
        external_memory_size: Some(external_memory_size),
        ..cell::type_info_of::<T>(Some(finalize_node_object))
    }
}

/// The type info of the objects of `T`, a class of CharacterData nodes, as [`type_info_of`] makes it, whose size
/// includes that of their data.
const fn character_data_type_info_of<T: NodeObject>() -> CellTypeInfo {
    /// # Safety
    ///
    /// Only LibGC calls it, with a live CharacterData node.
    unsafe extern "C" fn external_memory_size_with_data(cell: *const c_void) -> usize {
        // SAFETY: Guaranteed by the caller. Every CharacterData node starts with a CharacterDataPrefix.
        unsafe {
            let data_size = prefix_of::<CharacterDataPrefix, _>(cell)
                .core
                .data()
                .external_memory_size();
            external_memory_size(cell).saturating_add(data_size)
        }
    }
    CellTypeInfo {
        external_memory_size: Some(external_memory_size_with_data),
        ..type_info_of::<T>()
    }
}

/// Finalizes a node of a class whose objects Rust defines whole, which runs DOM::Node::finalize() where it has anything
/// to do.
///
/// # Safety
///
/// Only LibGC calls it, with a dead node of a class whose objects Rust defines whole.
unsafe extern "C" fn finalize_node_object(cell: *mut c_void) {
    // OPTIMIZATION: DOM::Node::finalize() only frees the node's node directory slot, and none of these classes, nor
    //               the classes DOM::Node derives from, override finalize() with anything else, which NodeObjects.cpp
    //               asserts. A node without a slot needs no call.
    // SAFETY: Guaranteed by the caller. Every such node starts with a NodePrefix.
    unsafe {
        if prefix_of::<NodePrefix, _>(cell.cast_const()).node_directory_slot.get() != 0 {
            (node_objects().hooks.finalize)(&*cell.cast::<NodeCell>());
        }
    }
}

/// Visits the cells the members in the opaque slots of `node` hold, which T's Trace calls after tracing its fields.
#[inline(always)]
fn visit_slot_edges(node: &NodeCell, visitor: &mut Visitor<'_>) {
    let Some(raw) = visitor.as_raw() else {
        return;
    };
    // SAFETY: LibGC traces live nodes on the main thread, with a visitor that outlives the call.
    unsafe { (node_objects().hooks.visit_slot_edges)(node, raw.as_ptr()) }
}

/// # Safety
///
/// Only LibGC calls it, with a dead node of a class whose objects Rust defines.
unsafe extern "C" fn finalize(cell: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { (node_objects().hooks.finalize)(&*cell.cast::<NodeCell>()) }
}

/// # Safety
///
/// Only LibGC calls it, with a live node of a class whose objects Rust defines.
unsafe extern "C" fn external_memory_size(cell: *const c_void) -> usize {
    // SAFETY: Guaranteed by the caller.
    unsafe { (node_objects().hooks.external_memory_size)(&*cell.cast::<NodeCell>()) }
}

/// Destroys the members in the opaque slots of `object`, as its Drop does before it drops its own fields.
///
/// # Safety
///
/// LibGC must be destroying the object, which nothing reads after this but its Drop.
#[inline(always)]
unsafe fn destroy_slots<T: NodeObject>(object: &T) {
    let objects = node_objects();
    // SAFETY: Guaranteed by the caller. The object starts with its NodePrefix.
    unsafe {
        let node = prefix_of::<NodePrefix, _>(core::ptr::from_ref(object));
        // OPTIMIZATION: Releasing the reference to the GC::WeakImpl of the node's wrapper here, as the destructor of
        //               the GC::Weak would, leaves the member holding the null impl, whose destructor does nothing. The
        //               C++ destructor runs only where another member in the slots holds something to release, see
        //               NodePrefix::needs_cxx_destroy(). The class of the node is a shell with no members of its own,
        //               and destroy_slots runs DOM::Node::~Node(), not the destructor of the class.
        node.event_target
            .wrappable
            .release_main_world_wrapper(objects.null_weak_impl);
        if node.needs_cxx_destroy() {
            (objects.hooks.destroy_slots)(object.node());
        }
    }
}

/// Allocates a node of `T` in the heap of `context`, whose value `make` makes from its node pointer, with `allocator`,
/// which must be one of objects of `T`. Can collect garbage, which `make` cannot.
#[inline(always)]
pub(super) fn allocate<T: RustCell>(
    _main_thread: &mut MainThread<'_>,
    context: NodeRef,
    allocator: &Allocator,
    make: impl FnOnce(NodePointer) -> T,
) -> NodeRef {
    // OPTIMIZATION: The document keeps the address of its heap, so that making a node asks LibGC for it no more.
    // NB: The heap of the document is that of the main thread, whose token the caller holds.
    let heap = context.document_core().heap();
    // SAFETY: The allocator is one of objects of T. The caller holds the context node on the stack, keeping
    //         its document alive across any collection the allocation runs. `make` neither allocates nor reads
    //         the cell.
    let object = unsafe {
        cell::allocate_with(heap, allocator, |cell: NonNull<T>| {
            // SAFETY: A NodeCell has no size, so the uninitialized storage is one.
            make(compress(cell.cast::<NodeCell>().as_ref()))
        })
    };
    // SAFETY: The new node is live, and the caller holds it on the stack.
    unsafe { NodeRef::from_cell_unchecked(object.cast()) }
}

/// Implements what every object type has alike: its Trace, which traces its fields and then has C++ visit the slots,
/// and its RustCell.
macro_rules! node_object {
    ($object:ident, $name:literal, $($field:ident),+) => {
        // SAFETY: Traces every field, and has C++ visit the members of the opaque slots.
        unsafe impl Trace for $object {
            #[inline(always)]
            fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
                $(self.$field.trace(visitor);)+
                visit_slot_edges(self.node(), visitor);
            }

            fn edge_stores() -> EdgeStores {
                EdgeStores::of_parts([$(EdgeStores::of_field(|object: &Self| &object.$field)),+])
            }
        }

        // SAFETY: The object is #[repr(C)], starts with the header of its cell, which its WrappablePrefix lays out, and
        //         is the size and alignment of the C++ class, which fits a cell.
        unsafe impl RustCell for $object {
            const NAME: &'static str = $name;
        }
    };
}

/// A whole DOM::Text.
/// https://dom.spec.whatwg.org/#interface-text
#[repr(C)]
pub struct TextObject {
    text: TextPrefix,
}

node_object!(TextObject, "Text", text);

static TEXT_TYPE_INFO: CellTypeInfo = character_data_type_info_of::<TextObject>();

// SAFETY: The object starts with its NodePrefix, and NodeObjects.cpp asserts the size of its class.
unsafe impl NodeObject for TextObject {
    const TYPE_INFO: &'static CellTypeInfo = &TEXT_TYPE_INFO;
}

impl Drop for TextObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, and nothing reads it after this.
        unsafe {
            destroy_slots(self);
            drop(self.text.character_data.core.take_data());
        }
    }
}

/// A whole DOM::CDATASection, which is a Text node with a class of its own.
/// https://dom.spec.whatwg.org/#interface-cdatasection
#[repr(C)]
pub struct CDATASectionObject {
    text: TextPrefix,
}

node_object!(CDATASectionObject, "CDATASection", text);

static CDATA_SECTION_TYPE_INFO: CellTypeInfo = character_data_type_info_of::<CDATASectionObject>();

// SAFETY: The object starts with its NodePrefix, and NodeObjects.cpp asserts the size of its class.
unsafe impl NodeObject for CDATASectionObject {
    const TYPE_INFO: &'static CellTypeInfo = &CDATA_SECTION_TYPE_INFO;
}

impl Drop for CDATASectionObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, and nothing reads it after this.
        unsafe {
            destroy_slots(self);
            drop(self.text.character_data.core.take_data());
        }
    }
}

/// A whole DOM::Comment.
/// https://dom.spec.whatwg.org/#interface-comment
#[repr(C)]
pub struct CommentObject {
    character_data: CharacterDataPrefix,
}

node_object!(CommentObject, "Comment", character_data);

static COMMENT_TYPE_INFO: CellTypeInfo = character_data_type_info_of::<CommentObject>();

// SAFETY: The object starts with its NodePrefix, and NodeObjects.cpp asserts the size of its class.
unsafe impl NodeObject for CommentObject {
    const TYPE_INFO: &'static CellTypeInfo = &COMMENT_TYPE_INFO;
}

impl Drop for CommentObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, and nothing reads it after this.
        unsafe {
            destroy_slots(self);
            drop(self.character_data.core.take_data());
        }
    }
}

/// A whole DOM::ProcessingInstruction.
/// https://dom.spec.whatwg.org/#interface-processinginstruction
#[repr(C)]
pub struct ProcessingInstructionObject {
    character_data: CharacterDataPrefix,
    pub(super) core: ProcessingInstructionCore,
}

node_object!(
    ProcessingInstructionObject,
    "ProcessingInstruction",
    character_data,
    core
);

static PROCESSING_INSTRUCTION_TYPE_INFO: CellTypeInfo = character_data_type_info_of::<ProcessingInstructionObject>();

// SAFETY: The object starts with its NodePrefix, and NodeObjects.cpp asserts the size of its class.
unsafe impl NodeObject for ProcessingInstructionObject {
    const TYPE_INFO: &'static CellTypeInfo = &PROCESSING_INSTRUCTION_TYPE_INFO;
}

impl Drop for ProcessingInstructionObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, and nothing reads it after this.
        unsafe {
            destroy_slots(self);
            drop(self.character_data.core.take_data());
            self.core.release();
        }
    }
}

/// A whole DOM::DocumentType.
/// https://dom.spec.whatwg.org/#interface-documenttype
#[repr(C)]
pub struct DocumentTypeObject {
    node: NodePrefix,
    pub(super) core: DocumentTypeCore,
}

node_object!(DocumentTypeObject, "DocumentType", node, core);

static DOCUMENT_TYPE_TYPE_INFO: CellTypeInfo = type_info_of::<DocumentTypeObject>();

// SAFETY: The object starts with its NodePrefix, and NodeObjects.cpp asserts the size of its class.
unsafe impl NodeObject for DocumentTypeObject {
    const TYPE_INFO: &'static CellTypeInfo = &DOCUMENT_TYPE_TYPE_INFO;
}

impl Drop for DocumentTypeObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, and nothing reads it after this.
        unsafe {
            destroy_slots(self);
            self.core.release();
        }
    }
}

/// A whole DOM::Attr.
/// https://dom.spec.whatwg.org/#interface-attr
#[repr(C)]
pub struct AttrObject {
    node: NodePrefix,
    pub(super) core: AttrCore,
}

node_object!(AttrObject, "Attr", node, core);

static ATTR_TYPE_INFO: CellTypeInfo = type_info_of::<AttrObject>();

// SAFETY: The object starts with its NodePrefix, and NodeObjects.cpp asserts the size of its class.
unsafe impl NodeObject for AttrObject {
    const TYPE_INFO: &'static CellTypeInfo = &ATTR_TYPE_INFO;
}

impl Drop for AttrObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, on the main thread, and nothing reads it after this.
        unsafe {
            destroy_slots(self);
            self.core.release(&mut main_thread());
        }
    }
}

/// A whole DOM::DocumentFragment.
/// https://dom.spec.whatwg.org/#interface-documentfragment
#[repr(C)]
pub struct DocumentFragmentObject {
    document_fragment: DocumentFragmentPrefix,
}

node_object!(DocumentFragmentObject, "DocumentFragment", document_fragment);

static DOCUMENT_FRAGMENT_TYPE_INFO: CellTypeInfo = type_info_of::<DocumentFragmentObject>();

// SAFETY: The object starts with its NodePrefix, and NodeObjects.cpp asserts the size of its class.
unsafe impl NodeObject for DocumentFragmentObject {
    const TYPE_INFO: &'static CellTypeInfo = &DOCUMENT_FRAGMENT_TYPE_INFO;
}

impl Drop for DocumentFragmentObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, and nothing reads it after this. The fields Rust defines of a fragment
        //         hold nothing to release.
        unsafe { destroy_slots(self) }
    }
}

/// A whole DOM::ShadowRoot.
/// https://dom.spec.whatwg.org/#interface-shadowroot
#[repr(C)]
pub struct ShadowRootObject {
    shadow_root: ShadowRootPrefix,
}

node_object!(ShadowRootObject, "ShadowRoot", shadow_root);

static SHADOW_ROOT_TYPE_INFO: CellTypeInfo = CellTypeInfo {
    finalize: Some(finalize_shadow_root),
    ..type_info_of::<ShadowRootObject>()
};

// SAFETY: The object starts with its NodePrefix, and is larger than DOM::ShadowRoot, whose shell has no members.
unsafe impl NodeObject for ShadowRootObject {
    const TYPE_INFO: &'static CellTypeInfo = &SHADOW_ROOT_TYPE_INFO;
}

/// # Safety
///
/// Only LibGC calls it, with a dead shadow root.
unsafe extern "C" fn finalize_shadow_root(cell: *mut c_void) {
    // SAFETY: Guaranteed by the caller. The finalizers of all dead cells run before any of them is destroyed, so the
    //         document of the shadow root can still be read.
    unsafe {
        finalize_node_object(cell);
        shadow_root::finalize(NodeRef::from_cell_unchecked(NonNull::new_unchecked(cell).cast()));
    }
}

impl Drop for ShadowRootObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, on the main thread, and nothing reads it after this.
        unsafe {
            destroy_slots(self);
            self.shadow_root.core.release(&mut main_thread());
        }
    }
}

/// The copy of `node` that "clone a single node" makes given `document`, where `node` is of a class whose objects Rust
/// defines, or none for a node of any other class. The node is no element, and its class runs no cloning steps, so the
/// copy is also what steps 2 and 3 of "clone a node" make of it.
/// https://dom.spec.whatwg.org/#clone-a-single-node
pub(super) fn clone_single_node(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef) -> Option<NodeRef> {
    // 4. Otherwise, set copy to the result of creating a node that implements the same interfaces as node, given
    //    document.
    // 5. Fulfill these additional requirements, switching on the interface node implements:
    // 8. Set copy's node document to document.
    // NB: Each copy is made with document as its node document.
    let copy = match node.class_id() {
        // -> DocumentType
        NodeClassId::DocumentType => {
            // Set copy's name, public ID, and system ID to those of node.
            let core = node.document_type_core().expect("the node is a doctype");
            let (name, public_id, system_id) = (
                core.name().to_fly_string(),
                core.public_id().to_utf16_string(),
                core.system_id().to_utf16_string(),
            );
            create_document_type(main_thread, document, name, public_id, system_id)
        }
        // -> Text
        NodeClassId::Text => {
            // Set copy's data to that of node.
            let data = node.read(main_thread).data().to_utf16_string();
            create_text(main_thread, document, data)
        }
        // NB: A CDATASection node is a Text node, whose copy is one too.
        NodeClassId::CDATASection => {
            let data = node.read(main_thread).data().to_utf16_string();
            create_cdata_section(main_thread, document, data)
        }
        // -> Comment
        NodeClassId::Comment => {
            // Set copy's data to that of node.
            let data = node.read(main_thread).data().to_utf16_string();
            create_comment(main_thread, document, data)
        }
        // -> ProcessingInstruction
        NodeClassId::ProcessingInstruction => {
            // Set copy's target and data to those of node.
            let target = node
                .processing_instruction_core()
                .expect("the node is a processing instruction")
                .target()
                .to_fly_string();
            let data = node.read(main_thread).data().to_utf16_string();
            create_processing_instruction(main_thread, document, data, target)
        }
        // -> Attr
        NodeClassId::Attr => {
            // Set copy's namespace, namespace prefix, local name, and value to those of node.
            let core = node.attr_core().expect("the node is an Attr node");
            let name = attributes::hold_qualified_name(core.qualified_name().parts());
            let value = attr_value(main_thread, core);
            create_attr(main_thread, document, name, value, None)
        }
        // -> Otherwise
        //    Do nothing.
        NodeClassId::DocumentFragment => create_document_fragment(main_thread, document),
        _ => return None,
    };

    // 9. Return copy.
    Some(copy)
}

/// The prefix of a new Text node of the class `class_id`, whose C++ class has the vtable pointer of `words`.
#[inline(always)]
fn text_prefix(
    words: CxxWords,
    class_id: NodeClassId,
    node_type: NodeType,
    node: NodePointer,
    document: NodePointer,
    data: ak::Utf16String,
) -> TextPrefix {
    TextPrefix::new(CharacterDataPrefix {
        node: NodePrefix::new(words, class_id, node_type, node, document),
        core: CharacterDataCore::new(data),
    })
}

/// A new Text node with the data `data` in the node document of `context`.
pub(crate) fn create_text(main_thread: &mut MainThread<'_>, context: NodeRef, data: ak::Utf16String) -> NodeRef {
    create_text_with_links(main_thread, context, data, None, |_| {})
}

/// A new Text node with the data `data` and no parent, for the fragment parser that allocates from `allocator`.
pub(crate) fn create_text_for_parser(
    main_thread: &mut MainThread<'_>,
    allocator: &ParserAllocations<'_>,
    data: ak::Utf16String,
) -> NodeRef {
    create_text_with_links(main_thread, *allocator.document, data, Some(allocator), |_| {})
}

/// The counters and local free lists the fragment parser allocates from. The list
/// for Text is shared by the whole fragment. Each tag has its own element list.
pub(crate) struct ParserAllocations<'a> {
    document: &'a NodeRef,
    objects: &'static NodeObjects,
    info: cell::InlineAllocationInfo,
    text_free_list: Option<NonNull<c_void>>,
    used_local_cells: core::cell::Cell<bool>,
}

impl<'a> ParserAllocations<'a> {
    pub(crate) fn new(document: &'a NodeRef) -> Self {
        let objects = node_objects();
        let heap = NonNull::new(document.document_core().heap()).expect("the document has a heap");
        // SAFETY: The document keeps its heap alive, and the Text allocator lives for the process.
        let local = unsafe { capi::gc_heap_allocator_local_free_list(heap.as_ptr(), objects.text.as_raw()) };
        let info = cell::InlineAllocationInfo::new(heap, &objects.gc_layout);
        Self {
            document,
            objects,
            info,
            text_free_list: NonNull::new(local),
            used_local_cells: core::cell::Cell::new(false),
        }
    }

    pub(crate) fn finish(self, _main_thread: &mut MainThread<'_>) {
        if self.used_local_cells.get() {
            // SAFETY: The document keeps the heap alive and all nodes in the fragment are initialized.
            unsafe { capi::gc_heap_finish_local_allocations(self.document.document_core().heap()) };
        }
    }

    pub(super) fn local_free_list(&self, allocator: &'static Allocator) -> Option<NonNull<c_void>> {
        // SAFETY: As above, both the heap and the allocator outlive this fragment.
        NonNull::new(unsafe {
            capi::gc_heap_allocator_local_free_list(self.document.document_core().heap(), allocator.as_raw())
        })
    }

    /// # Safety
    ///
    /// The list must belong to `allocator` on this heap and hand out cells of
    /// `cell_size` bytes starting with a T. As with allocate(), the caller must
    /// finish constructing the object before the next allocation.
    #[inline]
    pub(super) unsafe fn allocate<T: RustCell>(
        &self,
        main_thread: &mut MainThread<'_>,
        allocator: &Allocator,
        local: NonNull<c_void>,
        cell_size: usize,
        make: impl FnOnce(NodePointer) -> T,
    ) -> NodeRef {
        // SAFETY: Guaranteed by the caller.
        if let Some(storage) = unsafe { self.info.take_from_local_free_list(local, cell_size, true) } {
            self.used_local_cells.set(true);
            // SAFETY: As in allocate(), NodeCell has no size and make neither reads the cell nor allocates.
            unsafe {
                let cell = storage.cast::<NodeCell>();
                storage.cast::<T>().write(make(compress(cell.as_ref())));
                return NodeRef::from_cell_unchecked(cell);
            }
        }
        allocate(main_thread, *self.document, allocator, make)
    }
}

/// Initialize the new node's links before publishing it. The caller must update any links
/// from existing nodes immediately after allocation.
#[inline]
pub(super) fn create_text_with_links(
    main_thread: &mut MainThread<'_>,
    context: NodeRef,
    data: ak::Utf16String,
    parser_allocator: Option<&ParserAllocations<'_>>,
    initialize_links: impl FnOnce(&mut super::node_core::NodeCore),
) -> NodeRef {
    let objects = parser_allocator.map_or_else(node_objects, |allocator| allocator.objects);
    // OPTIMIZATION: The node document is already a compressed pointer, even for
    //               the document itself. Use it as is when initializing a new node.
    let document_pointer = context.core().document();
    let make = |node| {
        let mut text = text_prefix(
            objects.words(objects.hooks.text_vtable),
            NodeClassId::Text,
            NodeType::TEXT_NODE,
            node,
            document_pointer,
            data,
        );
        initialize_links(&mut text.character_data.node.core);
        TextObject { text }
    };
    if let Some(allocator) = parser_allocator
        && let Some(local) = allocator.text_free_list
    {
        debug_assert!(context.document() == *allocator.document);
        // SAFETY: The list belongs to this document's heap and hands out Text objects.
        return unsafe { allocator.allocate(main_thread, &objects.text, local, size_of::<TextObject>(), make) };
    }
    allocate(main_thread, context, &objects.text, make)
}

/// A new CDATASection node with the node document `document` and the data `data`.
pub(crate) fn create_cdata_section(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    data: ak::Utf16String,
) -> NodeRef {
    let objects = node_objects();
    let document_pointer = document.core().document();
    allocate(main_thread, document, &objects.cdata_section, |node| {
        CDATASectionObject {
            text: text_prefix(
                objects.words(objects.hooks.cdata_section_vtable),
                NodeClassId::CDATASection,
                NodeType::CDATA_SECTION_NODE,
                node,
                document_pointer,
                data,
            ),
        }
    })
}

/// A new Comment node with the node document `document` and the data `data`.
pub(crate) fn create_comment(main_thread: &mut MainThread<'_>, document: NodeRef, data: ak::Utf16String) -> NodeRef {
    let objects = node_objects();
    let words = objects.words(objects.hooks.comment_vtable);
    let document_pointer = document.core().document();
    allocate(main_thread, document, &objects.comment, |node| CommentObject {
        character_data: CharacterDataPrefix {
            node: NodePrefix::new(
                words,
                NodeClassId::Comment,
                NodeType::COMMENT_NODE,
                node,
                document_pointer,
            ),
            core: CharacterDataCore::new(data),
        },
    })
}

/// A new ProcessingInstruction node with the node document `document`, the data `data` and the target `target`.
pub(crate) fn create_processing_instruction(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    data: ak::Utf16String,
    target: ak::Utf16FlyString,
) -> NodeRef {
    let objects = node_objects();
    let words = objects.words(objects.hooks.processing_instruction_vtable);
    let document_pointer = document.core().document();
    allocate(main_thread, document, &objects.processing_instruction, |node| {
        ProcessingInstructionObject {
            character_data: CharacterDataPrefix {
                node: NodePrefix::new(
                    words,
                    NodeClassId::ProcessingInstruction,
                    NodeType::PROCESSING_INSTRUCTION_NODE,
                    node,
                    document_pointer,
                ),
                core: CharacterDataCore::new(data),
            },
            core: ProcessingInstructionCore::new(target),
        }
    })
}

/// A new DocumentType node with the node document `document`, and the name, public ID and system ID given.
pub(crate) fn create_document_type(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    name: ak::Utf16FlyString,
    public_id: ak::Utf16String,
    system_id: ak::Utf16String,
) -> NodeRef {
    let objects = node_objects();
    let words = objects.words(objects.hooks.document_type_vtable);
    let document_pointer = document.core().document();
    allocate(main_thread, document, &objects.document_type, |node| {
        DocumentTypeObject {
            node: NodePrefix::new(
                words,
                NodeClassId::DocumentType,
                NodeType::DOCUMENT_TYPE_NODE,
                node,
                document_pointer,
            ),
            core: DocumentTypeCore::new(name, public_id, system_id),
        }
    })
}

/// A new Attr node with the node document `document`, named `name`, with the value `value` and the element
/// `owner_element`, whose references pass to it.
pub(super) fn create_attr(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    name: NonNull<QualifiedNameImpl>,
    value: ak::Utf16String,
    owner_element: Option<NodePointer>,
) -> NodeRef {
    let objects = node_objects();
    let words = objects.words(objects.hooks.attr_vtable);
    let document_pointer = document.core().document();
    allocate(main_thread, document, &objects.attr, |node| AttrObject {
        node: NodePrefix::new(
            words,
            NodeClassId::Attr,
            NodeType::ATTRIBUTE_NODE,
            node,
            document_pointer,
        ),
        core: AttrCore::new(name, value, owner_element),
    })
}

/// A new DocumentFragment node with the node document `document`, which has no host.
pub(crate) fn create_document_fragment(main_thread: &mut MainThread<'_>, document: NodeRef) -> NodeRef {
    let objects = node_objects();
    let words = objects.words(objects.hooks.document_fragment_vtable);
    let document_pointer = document.core().document();
    allocate(main_thread, document, &objects.document_fragment, |node| {
        DocumentFragmentObject {
            document_fragment: DocumentFragmentPrefix {
                parent_node: ParentNodePrefix::new(NodePrefix::new(
                    words,
                    NodeClassId::DocumentFragment,
                    NodeType::DOCUMENT_FRAGMENT_NODE,
                    node,
                    document_pointer,
                )),
                tree_versions: TreeVersions::new(),
                core: DocumentFragmentCore::new(),
            },
        }
    })
}

/// The prefix of a new shadow root with the node document `document` and the host `host`, which is closed if `closed`,
/// over which C++ then constructs the payload of DOM::ShadowRoot, as DOM::ShadowRoot::create() does.
pub(super) fn create_shadow_root(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    host: NodeRef,
    closed: bool,
) -> NodeRef {
    let objects = node_objects();
    let words = objects.words(objects.hooks.shadow_root_vtable);
    let document_pointer = document.core().document();
    let host_pointer = host.pointer();
    let shadow_root = allocate(main_thread, document, &objects.shadow_root, |node| {
        let node_prefix = NodePrefix::new(
            words,
            NodeClassId::ShadowRoot,
            NodeType::DOCUMENT_FRAGMENT_NODE,
            node,
            document_pointer,
        );
        if closed {
            node_prefix.core.set_initial_flags(NODE_IS_CLOSED_SHADOW_ROOT);
        }
        ShadowRootObject {
            shadow_root: ShadowRootPrefix {
                document_fragment: DocumentFragmentPrefix {
                    parent_node: ParentNodePrefix::new(node_prefix),
                    tree_versions: TreeVersions::new(),
                    core: DocumentFragmentCore::with_host(host_pointer),
                },
                core: ShadowRootCore::new(),
            },
        }
    });
    shadow_root::register(document, shadow_root);
    shadow_root
}

/// The prefix of a new document of the class `class_id` with the URL `url`, which is connected and its own node
/// document, allocated in the heap of `relevant_global_event_target`, over which C++ then constructs the payload of the
/// class, as DOM::Document::allocate_document() does.
///
/// # Safety
///
/// `relevant_global_event_target` must be a live cell, which the caller holds on the stack.
unsafe fn create_document(
    _main_thread: &mut MainThread<'_>,
    class_id: NodeClassId,
    relevant_global_event_target: NonNull<c_void>,
    url: Url,
) -> NonNull<NodeCell> {
    let objects = node_objects();
    let allocator = match class_id {
        NodeClassId::Document => &objects.document,
        NodeClassId::HTMLDocument => &objects.html_document,
        NodeClassId::XMLDocument => &objects.xml_document,
        _ => panic!("a document is of one of the classes of documents"),
    };
    // NB: The constructor of DOM::Document writes the vtable pointers.
    let words = objects.words(core::ptr::null());
    // SAFETY: Guaranteed by the caller; the heap of the target is that of the main thread, whose token the caller holds.
    let heap = unsafe { cell::heap_of(relevant_global_event_target) };
    // SAFETY: The allocator is one of documents, whose objects start with a DocumentObject. The target, which the
    //         caller holds on the stack, outlives a collection the allocation runs, and the closure neither allocates
    //         nor reads the cell.
    let object = unsafe {
        cell::allocate_with(heap, allocator, |cell: NonNull<DocumentObject>| {
            // SAFETY: A NodeCell has no size, so the uninitialized storage is one.
            let node = compress(cell.cast::<NodeCell>().as_ref());
            // NB: A document is its own node document, and its own shadow-including root, so it is always connected.
            let node_prefix = NodePrefix::new(words, class_id, NodeType::DOCUMENT_NODE, node, node);
            node_prefix.core.set_initial_flags(NODE_IS_CONNECTED);
            DocumentObject {
                document: DocumentPrefix::new(ParentNodePrefix::new(node_prefix), heap, url),
            }
        })
    };
    object.cast()
}

/// A new Text node with the node document `document` and the data `data`, whose reference passes to it.
///
/// # Safety
///
/// `document` must be a live document, `data` the raw word of an AK::Utf16String whose reference the caller hands
/// over, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_create_text(document: EntryNode<'_>, data: usize) -> NonNull<NodeCell> {
    let (mut main_thread, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    let data = unsafe { ak::Utf16String::from_raw_owned(data) };
    let node = create_text(&mut main_thread, document, data);
    NonNull::from(node.cell())
}

/// The prefix of a new document of the class `class_id` with the URL `url`, allocated in the heap of
/// `relevant_global_event_target`, for DOM::Document::allocate_document(), which then constructs the payload of the
/// class over it.
///
/// # Safety
///
/// `relevant_global_event_target` must be a live event target, which the caller holds on the stack, the caller must lend
/// `url` for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_create_document(
    class_id: NodeClassId,
    relevant_global_event_target: NonNull<EventTargetCell>,
    url: &RustUrl,
) -> NonNull<NodeCell> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let mut main_thread = main_thread();
        create_document(
            &mut main_thread,
            class_id,
            relevant_global_event_target.cast(),
            url.to_url(),
        )
    }
}

// NB: The C++ classes assert that they have the sizes and alignments of these.
const _: () = assert!(size_of::<TextObject>() == 104 && align_of::<TextObject>() == 8);
const _: () = assert!(size_of::<CDATASectionObject>() == 104 && align_of::<CDATASectionObject>() == 8);
const _: () = assert!(size_of::<CommentObject>() == 104 && align_of::<CommentObject>() == 8);
const _: () =
    assert!(size_of::<ProcessingInstructionObject>() == 112 && align_of::<ProcessingInstructionObject>() == 8);
const _: () = assert!(size_of::<DocumentTypeObject>() == 120 && align_of::<DocumentTypeObject>() == 8);
const _: () = assert!(size_of::<AttrObject>() == 120 && align_of::<AttrObject>() == 8);
const _: () = assert!(size_of::<DocumentFragmentObject>() == 120 && align_of::<DocumentFragmentObject>() == 8);
const _: () = assert!(size_of::<ShadowRootObject>() == 216 && align_of::<ShadowRootObject>() == 8);
const _: () = assert!(size_of::<DocumentObject>() == size_of::<DocumentPrefix>() && align_of::<DocumentObject>() == 8);
