/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::visitor::EdgeStores;
use libjs_rust::api::{ForeignCellSlot, Gc, GcWeak, Trace, Visitor, Vm};
use libweb_rust::dom::node::NodeCell;

/// A cell of LibWeb's C++ code, which this keeps alive. It never holds another one, so that a list of them outside the
/// heap needs no records of its own, see Trace::edge_stores().
pub(crate) struct CppCell(ForeignCellSlot);

// SAFETY: Visits the one cell in the slot.
unsafe impl Trace for CppCell {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: Only from_raw() sets the slot, before it returns the CppCell.
        unsafe { EdgeStores::assume_immutable() }
    }
}

impl Clone for CppCell {
    fn clone(&self) -> Self {
        // SAFETY: The slot keeps the cell alive.
        unsafe { Self::from_raw(self.0.as_ptr()) }
    }
}

/// The C++ classes of the cells that LibWeb's C++ code lends the exports of the crate, which name the class of a
/// LentCppCell.
pub(crate) mod cpp_class {
    pub(crate) use libweb_rust::dom::node_class::node_classes::{Document, Element};

    /// A GC::Cell of any class, which the code that the export hands it to does not rely on.
    pub(crate) enum Cell {}

    /// A GC::Function<void(double)> that runs with the animation frame callbacks of a Window.
    pub(crate) enum AnimationFrameSteps {}
    /// An HTML::BrowsingContext.
    pub(crate) enum BrowsingContext {}

    /// An HTML::LocalNavigable.
    pub(crate) enum LocalNavigable {}
    /// A Fetch::Fetching::BodyStreamPullSource.
    pub(crate) enum BodyStreamPullSource {}
    /// A GC::Function<void(ByteBuffer)>, a Streams::ReadableStreamDefaultReader::SuccessSteps.
    pub(crate) enum BytesSteps {}
    /// A WebIDL::CallbackType, a cell of the bindings that C++ names as a GC::ForeignCell, see bindings::callback.
    pub(crate) enum CallbackType {}
    /// An HTML::EnvironmentSettingsObject.
    pub(crate) enum EnvironmentSettingsObject {}
    /// A DOM::Event.
    pub(crate) enum Event {}
    /// An HTML::EventLoop.
    pub(crate) enum EventLoop {}
    /// A DOM::EventTarget.
    pub(crate) enum EventTarget {}
    /// A GC::Function<void(Streams::StreamError)>, a Streams::ReadableStreamDefaultReader::FailureSteps.
    pub(crate) enum FailureSteps {}
    /// A Fetch::Infrastructure::FetchController.
    pub(crate) enum FetchController {}
    /// A WebIDL::NativeCallbackSteps, a GC::Function<void(DOM::Event*)>.
    pub(crate) enum NativeCallbackSteps {}
    /// An HTML::NavigationParams.
    pub(crate) enum NavigationParams {}
    /// A Page.
    pub(crate) enum Page {}
    /// A PageClient.
    pub(crate) enum PageClient {}
    /// A GC::Function<GC::Ref<WebIDL::Promise>()>, a Streams::PullAlgorithm.
    pub(crate) enum PromiseAlgorithm {}
    /// A Streams::ReadRequest.
    pub(crate) enum ReadRequest {}
    /// An HTML::RemoteWindow.
    pub(crate) enum RemoteWindow {}
    /// A Fetch::Infrastructure::ResponseView.
    pub(crate) enum ResponseView {}
    /// A GC::Function<void()> that streams run.
    pub(crate) enum Steps {}
    /// A CSS::StyleSheetImportCell.
    pub(crate) enum StyleSheetImportCell {}
    /// A CSS::StyleSheetStateCell.
    pub(crate) enum StyleSheetStateCell {}
    /// An HTML::TextTrack.
    pub(crate) enum TextTrack {}
    /// An HTML::Window.
    pub(crate) enum Window {}
}

/// A cell of LibWeb's C++ code, of the C++ class that `Class` names, which C++ lends the exports of the crate for as
/// long as they run. The exports take a `&LentCppCell<Class>` where C++ passes such a cell, as they take a `&Vm` where
/// it passes the VM, so a reference to one is always a live cell of that class. The wrappers of the cells of a class
/// make themselves only of a cell lent as one of that class; CppCell, which assumes no class, of any.
#[repr(C)]
pub(crate) struct LentCppCell<Class> {
    // NB: The cell is mutable behind a shared reference, and bigger than Rust sees, so a reference to one must not tell
    //     the compiler that the memory behind it is read only or unaliased.
    _opaque: core::cell::UnsafeCell<[u8; 0]>,
    _not_send_sync_or_unpin: core::marker::PhantomData<(*const (), core::marker::PhantomPinned)>,
    _class: core::marker::PhantomData<Class>,
}

/// The VM whose heap the cell lives in.
///
/// # Safety
///
/// `cell` must be a live cell, which stays live for `'a`.
pub(crate) unsafe fn vm_of_cell<'a>(cell: *const c_void) -> &'a Vm {
    // SAFETY: The caller passes a live cell. The VM creates its heap with itself as the context, and outlives every
    //         cell in it.
    unsafe { &*libgc_api::capi::gc_cell_heap_context(cell.cast_mut()).cast::<Vm>() }
}

impl<Class> LentCppCell<Class> {
    /// The VM whose heap the cell lives in.
    pub(crate) fn vm(&self) -> &Vm {
        // SAFETY: A lent cell is live for as long as the reference to it.
        unsafe { vm_of_cell(core::ptr::from_ref(self).cast()) }
    }
}

impl CppCell {
    /// Keeps alive the cell that C++ lends, whatever its class.
    pub(crate) fn from_lent<Class>(cell: &LentCppCell<Class>) -> Self {
        // SAFETY: A LentCppCell is a live cell.
        unsafe { Self::from_raw(NonNull::from(cell).as_ptr().cast()) }
    }

    pub(crate) fn of_node(node: &NodeCell) -> Self {
        // SAFETY: A reference to a node's cell is that of a live cell.
        unsafe { Self::from_raw(core::ptr::from_ref(node).cast_mut().cast()) }
    }

    /// # Safety
    ///
    /// `cell` must be a live cell of LibWeb's C++ code.
    pub(crate) unsafe fn from_raw(cell: *mut c_void) -> Self {
        let slot = ForeignCellSlot::empty();
        // SAFETY: The caller passes a live cell.
        unsafe { slot.set(Some(NonNull::new(cell).expect("C++ passes a cell"))) };
        Self(slot)
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn non_null(&self) -> NonNull<c_void> {
        self.0.get().expect("a CppCell holds a cell")
    }
}

/// A cell of LibWeb's C++ code, which this does not keep alive.
#[derive(Clone, Trace)]
pub(crate) struct WeakCppCell(GcWeak<c_void>);

impl WeakCppCell {
    pub(crate) fn new(vm: &Vm, cell: &CppCell) -> Self {
        let cell = NonNull::new(cell.as_ptr()).expect("a CppCell holds a cell");
        // SAFETY: The CppCell keeps the cell alive.
        Self(GcWeak::new(vm.heap(), unsafe { Gc::from_non_null(cell) }))
    }

    pub(crate) fn get(&self) -> Option<CppCell> {
        // SAFETY: A cell that the weak reference still has is live.
        self.0.get().map(|cell| unsafe { CppCell::from_raw(cell.as_ptr()) })
    }
}
