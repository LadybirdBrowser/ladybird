/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The WebAssembly JavaScript Interface, https://webassembly.github.io/spec/js-api/, its Web API,
//! https://webassembly.github.io/spec/web-api/, and its ESM integration,
//! https://webassembly.github.io/esm-integration/js-api/, on the engine of Libraries/LibWasm/Engine.
//!
//! The engine's entities (functions, tables, memories, globals, tags and instances) and its exceptions and GC objects
//! are cells of the agent's heap. The store keeps none of them alive: each lives while an object that stands for it,
//! or another entity, refers to it. The engine has each cell keep the object that stands for it alive in turn
//! (`set_host_object()`), which makes that object the cell's entry in the agent's object caches: the object stays the
//! same one for as long as both live, and both go away together.

pub(crate) mod exception;
pub(crate) mod global;
pub(crate) mod instance;
pub(crate) mod memory;
pub(crate) mod module;
pub(crate) mod module_record;
// idl_files.cmake leaves Suspending.idl out for Windows, see WebAssembly::initialize().
#[cfg(not(windows))]
pub(crate) mod suspending;
pub(crate) mod table;
pub(crate) mod tag;
#[allow(
    clippy::module_inception,
    reason = "the module of an IDL file is named after it, WebAssembly/WebAssembly.idl"
)]
pub(crate) mod web_assembly;

mod builtins;
mod errors;
mod exported_function;
mod gc_object;
mod promise_integration;
mod values;

use core::cell::{Cell, OnceCell, RefCell, UnsafeCell};
use core::ffi::{c_char, c_void};
use core::ptr::NonNull;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use libjs_rust::api::{
    CellRoot, EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Gc, GcWeak, Realm, Throw,
    ThrowCompletionOr, Trace, Value, Visitor, Vm,
};
use libwasm_engine::Module as CoreModule;
use libwasm_engine::runtime::entity::{Entity, Handle};
use libwasm_engine::runtime::heap::{CellTypeInfo, GcInterface, GcLayout, PrimitiveStorageLayout};
use libwasm_engine::runtime::{InstantiationError, Store, TagAddress, Trap, Value as WasmValue};
use libwasm_engine::types::{FuncType, ValType};
use smallvec::SmallVec;

use crate::bindings::conversions::BufferSource;
use crate::bindings::interface::{Interface, Ref, Wrapped, implementation_if_wrapper};
use crate::web_assembly::errors::{WebAssemblyError, throw_webassembly_error};
use crate::web_assembly::exception::Exception;
use crate::web_assembly::memory::{Memory, refresh_the_memory_buffer};
use crate::web_assembly::promise_integration::PromisingCall;
use crate::web_assembly::values::{EXTERNREF, ExternValueBox, to_js_value};

// https://webassembly.github.io/spec/js-api/#page-size
pub(crate) const PAGE_SIZE: u64 = 65536;

unsafe extern "C" {
    // The functions of Libraries/LibGC/CAPI.h that the engine uses, with the types of its GcInterface.
    fn gc_get_layout(layout: *mut GcLayout, layout_size: usize);
    fn gc_allocator_create(
        type_info: *const CellTypeInfo,
        name: *const c_char,
        name_length: usize,
        foreign_type: *const c_void,
    ) -> *mut c_void;
    fn gc_allocator_set_traced_on_owner_thread_only(allocator: *mut c_void);
    fn gc_heap_allocate_cell(heap: *mut c_void, allocator: *mut c_void) -> *mut c_void;
    fn gc_heap_defer_gc(heap: *mut c_void);
    fn gc_heap_undefer_gc(heap: *mut c_void);
    fn gc_heap_collect_garbage(heap: *mut c_void, collection_type: i32, print_report: bool);
    fn gc_heap_did_allocate_external_memory(heap: *mut c_void, size: usize);
    fn gc_root_create(cell: *mut c_void) -> *mut c_void;
    fn gc_root_destroy(root: *mut c_void);
    pub(crate) fn gc_visitor_visit_cell(visitor: *mut c_void, cell: *mut c_void);
    fn gc_visitor_visit_conservatively(visitor: *mut c_void, heap: *const c_void, words: *const usize, count: usize);
    fn gc_primitive_storage_reserve(
        size: usize,
        capacity: usize,
        zero_fill: bool,
        guard_size: usize,
        out_handle: *mut u64,
        out_layout: *mut PrimitiveStorageLayout,
    ) -> bool;
    fn gc_primitive_storage_resize(
        handle: u64,
        new_size: usize,
        zero_fill: bool,
        out_layout: *mut PrimitiveStorageLayout,
    ) -> bool;
    fn gc_primitive_storage_free(handle: u64);
    fn gc_primitive_storage_data(handle: u64) -> *mut u8;
}

fn gc_interface(heap: *mut c_void) -> GcInterface {
    GcInterface {
        heap,
        gc_get_layout,
        gc_allocator_create,
        gc_allocator_set_traced_on_owner_thread_only,
        gc_heap_allocate_cell,
        gc_heap_defer_gc,
        gc_heap_undefer_gc,
        gc_heap_collect_garbage,
        gc_heap_did_allocate_external_memory,
        gc_root_create,
        gc_root_destroy,
        gc_visitor_visit_cell,
        gc_visitor_visit_conservatively,
        gc_primitive_storage_reserve,
        gc_primitive_storage_resize,
        gc_primitive_storage_free,
        gc_primitive_storage_data,
    }
}

/// An entity of the store, which keeps its cell alive where it is traced.
pub(crate) struct EntityRef<T>(pub(crate) Handle<T>);

impl<T> Clone for EntityRef<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for EntityRef<T> {}

// SAFETY: The handle is the address of the entity's cell, which this visits.
unsafe impl<T: Entity + 'static> Trace for EntityRef<T> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.visit(visitor);
    }
}

impl<T: Entity + 'static> EntityRef<T> {
    /// Visits the cell by value: the handle is not a slot the collector could rewrite.
    pub(crate) fn visit(&self, visitor: &mut Visitor<'_>) {
        let Some(raw) = visitor.as_raw() else {
            return;
        };
        // SAFETY: The visitor is live while it traces, and the cell is a cell of its heap.
        unsafe { gc_visitor_visit_cell(raw.as_ptr().cast(), self.0.cell().cast()) };
    }
}

/// An exception, a GC object, or another reference that is the address of a cell, which keeps the cell alive where it
/// is traced.
#[derive(Clone, Copy)]
pub(crate) struct CellReference(pub(crate) u64);

// SAFETY: The reference is the address of its cell, which this visits.
unsafe impl Trace for CellReference {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(raw) = visitor.as_raw() else {
            return;
        };
        // SAFETY: The visitor is live while it traces, and the reference is the address of a cell of its heap.
        unsafe { gc_visitor_visit_cell(raw.as_ptr().cast(), self.0 as *mut c_void) };
    }
}

/// How many values a WasmValues holds in its cell before it moves them to memory of their own.
const INLINE_WASM_VALUES: usize = 4;

/// How the collector follows each of some values, as the store's trace_of() says.
pub(crate) type WasmValueTraces = SmallVec<[u8; INLINE_WASM_VALUES]>;

/// Values of the store, which may be references that keep cells alive where they are traced. Each is traced as the type
/// it was made for says, which a function reference needs, as it points into its function's cell. They live in a cell of
/// their own, which a Gc in a local keeps alive. As allocating the cell can collect garbage, it is allocated empty,
/// before there are values for it to keep alive.
/// NB: Calls between JavaScript and WebAssembly that pass references make such cells, and the collector counts only the
///     bytes of cells towards the next collection. Keeping the few values of a call in the cell makes the collector see
///     what the call allocated, which it would not if they were in memory of their own.
pub(crate) struct WasmValues {
    values: RefCell<SmallVec<[WasmValue; INLINE_WASM_VALUES]>>,
    traces: RefCell<WasmValueTraces>,
}

static WASM_VALUES_CLASS: EmbedderClass<WasmValues> = EmbedderClass::new("WasmValues");

impl EmbedderValue for WasmValues {
    const CLASS: &'static EmbedderClass<Self> = &WASM_VALUES_CLASS;
}

impl WasmValues {
    pub(crate) fn allocate(vm: &Vm) -> Gc<EmbedderCell<WasmValues>> {
        WASM_VALUES_CLASS.allocate(vm, |_| WasmValues {
            values: RefCell::default(),
            traces: RefCell::default(),
        })
    }

    /// How the collector follows values of `types`, for push().
    pub(crate) fn traces_of(vm: &Vm, types: &[ValType]) -> WasmValueTraces {
        let store = Agent::the(vm).store();
        types.iter().map(|&ty| store.trace_of(ty)).collect()
    }

    /// Appends a value, which the collector follows as `trace` says.
    pub(crate) fn push(&self, value: WasmValue, trace: u8) {
        self.values.borrow_mut().push(value);
        self.traces.borrow_mut().push(trace);
    }

    /// Replaces the values with ones of the types `types`.
    pub(crate) fn set(&self, vm: &Vm, values: Vec<WasmValue>, types: &[ValType]) {
        *self.traces.borrow_mut() = Self::traces_of(vm, types);
        *self.values.borrow_mut() = SmallVec::from_vec(values);
    }

    pub(crate) fn values(&self) -> core::cell::Ref<'_, [WasmValue]> {
        core::cell::Ref::map(self.values.borrow(), |values| values.as_slice())
    }

    pub(crate) fn take(&self) -> Vec<WasmValue> {
        self.traces.take();
        self.values.take().into_vec()
    }
}

// SAFETY: Every reference among the values is traced as the type it was made for says.
unsafe impl Trace for WasmValues {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(raw) = visitor.as_raw() else {
            return;
        };
        let wasm_visitor = libwasm_engine::runtime::heap::Visitor::new(raw.as_ptr().cast());
        let (values, traces) = (self.values.borrow(), self.traces.borrow());
        debug_assert_eq!(values.len(), traces.len());
        for (value, &trace) in values.iter().zip(traces.iter()) {
            if let WasmValue::Ref(bits) = *value {
                wasm_visitor.visit_value(bits, trace);
            }
        }
    }
}

/// The surrounding agent's associated store, and the agent's caches of the objects that are not the host objects of
/// cells: the boxes of the host value cache, https://webassembly.github.io/spec/js-api/#host-value-cache
pub(crate) struct Agent {
    vm: NonNull<Vm>,
    // NB: The store must not move once it is attached to the heap.
    store: Box<UnsafeCell<Store>>,
    // https://webassembly.github.io/spec/js-api/#javascript-exception-tag
    js_tag: TagAddress,
    // NB: The root of the tag's cell, which lives as long as the agent.
    _js_tag_root: NonNull<c_void>,
    // NB: The module whose types are the funcTypes of the builtins, https://webassembly.github.io/spec/js-api/#builtins
    builtin_types_module: OnceCell<CompiledModule>,
    // NB: An entry whose box is gone is stale. Stale entries go once there are as many of them as live ones.
    extern_value_boxes: RefCell<HashMap<u64, GcWeak<EmbedderCell<ExternValueBox>>>>,
    live_extern_value_boxes_after_pruning: Cell<usize>,
    // The calls of promising functions whose code runs, from the one that started or was resumed first.
    running_promising_calls: RefCell<Vec<CellRoot<EmbedderCell<PromisingCall>>>>,
}

thread_local! {
    static AGENT: Cell<Option<&'static Agent>> = const { Cell::new(None) };
}

impl Agent {
    /// The agent of the current thread, which the first use on it creates. Each thread is one agent with one VM and one
    /// heap, which outlive it: shut_down() ends it before they go.
    pub(crate) fn the(vm: &Vm) -> &'static Agent {
        if let Some(agent) = AGENT.get() {
            return agent;
        }
        let store_cell = Box::new(UnsafeCell::new(Store::with_heap(Some(gc_interface(
            vm.heap().raw().cast(),
        )))));
        // SAFETY: Nothing else has the store yet.
        let store = unsafe { &mut *store_cell.get() };
        store.attach_to_heap();

        // NB: An interrupt of the agent's VM has to stop the store's code too.
        // SAFETY: The word is in the boxed store, which does not move, and shut_down() clears it before the store goes.
        unsafe { vm.set_wasm_stack_limit_word(store.stack_limit_word()) };
        store.agent_waiter = Some(vm.agent_waiter().clone());

        // NB: The store is the agent's, whose [[CanBlock]] decides whether memory.atomic.wait may block.
        store.can_block = libjs_rust::api::agent_can_suspend(vm);

        let js_tag = store.allocate_tag(FuncType {
            params: vec![EXTERNREF],
            results: Vec::new(),
        });
        // NB: The tag lives as long as the agent, which roots its cell.
        // SAFETY: The cell is a live cell of the heap.
        let js_tag_root = NonNull::new(unsafe { gc_root_create(js_tag.cell().cast()) }).expect("a root is allocated");

        // https://webassembly.github.io/spec/js-api/#memory-objects
        // Whenever memory.grow is executed, refresh the memory buffer of the memory's Memory object, if it has one.
        store.memory_grow_callback = Some(Rc::new(|memory| {
            let agent = AGENT.get().expect("a store's callbacks run on the thread of its agent");
            if let Some(object) = host_object::<EmbedderCell<Wrapped<Memory>>>(memory.cell()) {
                refresh_the_memory_buffer(agent.vm(), object);
            }
        }));

        let agent: &'static Agent = Box::leak(Box::new(Agent {
            vm: NonNull::from(vm),
            store: store_cell,
            js_tag,
            _js_tag_root: js_tag_root,
            builtin_types_module: OnceCell::new(),
            extern_value_boxes: RefCell::default(),
            live_extern_value_boxes_after_pruning: Cell::new(0),
            running_promising_calls: RefCell::default(),
        }));
        AGENT.set(Some(agent));
        agent
    }

    /// Ends the agent of the current thread, if it has one, while its heap is alive. The store and the root of the
    /// JavaScript exception tag point into the heap, and whatever cells of the store remain go with the heap.
    pub(crate) fn shut_down() {
        let Some(agent) = AGENT.take() else {
            return;
        };
        // SAFETY: Null is always allowed.
        unsafe { agent.vm().set_wasm_stack_limit_word(std::ptr::null()) };
        // SAFETY: The root belongs to the agent, which is going away, and the heap it is in is alive.
        unsafe { gc_root_destroy(agent._js_tag_root.as_ptr()) };
        // SAFETY: the() leaked this box, and AGENT held the only way to reach the agent.
        drop(unsafe { Box::from_raw(std::ptr::from_ref(agent).cast_mut()) });
    }

    /// The agent of the current thread, which must have one.
    pub(crate) fn current() -> &'static Agent {
        AGENT.get().expect("the thread has an agent")
    }

    pub(crate) fn vm(&self) -> &'static Vm {
        // SAFETY: The VM of the thread outlives its agent.
        unsafe { self.vm.as_ref() }
    }

    /// The store, which a call into it can be on the stack below. It belongs to the thread of the agent, and is reached
    /// the way the engine's C interface reaches it, through a pointer, for as long as any one use lasts: a caller keeps
    /// the reference no longer than that, as the JavaScript and WebAssembly that run in between reach the store through
    /// the agent as well.
    #[allow(
        clippy::mut_from_ref,
        reason = "the store is the agent's, as an embedder of the engine holds it"
    )]
    pub(crate) fn store(&self) -> &mut Store {
        // SAFETY: The agent lives as long as the thread, which is the only one that uses its store.
        unsafe { &mut *self.store.get() }
    }

    pub(crate) fn js_tag(&self) -> TagAddress {
        self.js_tag
    }

    /// Runs `run`, which starts or resumes the call of a promising function, as the code of that call. Nothing collects
    /// garbage between what `run` returns and what this returns.
    pub(crate) fn run_promising_call<R>(&self, call: Gc<EmbedderCell<PromisingCall>>, run: impl FnOnce() -> R) -> R {
        self.running_promising_calls.borrow_mut().push(CellRoot::new(call));
        let result = run();
        self.running_promising_calls.borrow_mut().pop();
        result
    }

    /// The call of a promising function whose code runs: of those that do, the one that started or was resumed last.
    pub(crate) fn running_promising_call(&self) -> Option<Gc<EmbedderCell<PromisingCall>>> {
        self.running_promising_calls.borrow().last().map(CellRoot::cell)
    }

    pub(crate) fn builtin_types_module(&self) -> &CompiledModule {
        self.builtin_types_module.get_or_init(|| {
            Arc::new(
                libwasm_engine::compile(&builtins::BUILTIN_TYPES_MODULE_BYTES)
                    .expect("the funcTypes of the builtins are a valid module"),
            )
        })
    }

    pub(crate) fn extern_value_box(&self, value: Value) -> Option<Gc<EmbedderCell<ExternValueBox>>> {
        self.extern_value_boxes
            .borrow()
            .get(&value.to_raw())
            .and_then(GcWeak::get)
    }

    pub(crate) fn set_extern_value_box(&self, value: Value, value_box: Gc<EmbedderCell<ExternValueBox>>) {
        let mut boxes = self.extern_value_boxes.borrow_mut();
        if boxes.len() >= 2 * self.live_extern_value_boxes_after_pruning.get() + 16 {
            boxes.retain(|_, weak| weak.get().is_some());
            self.live_extern_value_boxes_after_pruning.set(boxes.len());
        }
        boxes.insert(value.to_raw(), GcWeak::new(self.vm().heap(), value_box));
    }
}

/// The object that the cell keeps alive as the one that stands for it, if it has one (`set_host_object()`).
pub(crate) fn host_object<T>(cell: *mut u8) -> Option<Gc<T>> {
    // SAFETY: The cell is a live cell of the runtime.
    let object = unsafe { libwasm_engine::runtime::heap::host_object(cell.cast()) };
    // SAFETY: Each kind of cell keeps one kind of object, which its cache stores as a cell of that type.
    NonNull::new(object.cast::<T>()).map(|object| unsafe { Gc::from_non_null(object) })
}

/// Has the cell keep the object alive as the one that stands for it, for as long as the cell lives.
pub(crate) fn set_host_object<T>(cell: *mut u8, object: Gc<T>) {
    // SAFETY: The cell is a live cell of the runtime, and the object a cell of the same heap.
    unsafe { libwasm_engine::runtime::heap::set_host_object(cell, object.as_ptr().cast()) };
}

/// The object of the interface that the value is the wrapper of, if it is one.
pub(crate) fn implementation_of_value<T: Interface>(value: Value) -> Option<Ref<T>> {
    if !value.is_object() {
        return None;
    }
    implementation_if_wrapper(value.as_object())
}

/// A copy of the bytes held by a buffer, which the algorithms compile: their stableBytes.
pub(crate) fn stable_bytes_of(bytes: BufferSource) -> Vec<u8> {
    // SAFETY: Copying the bytes neither runs script nor allocates a cell.
    unsafe { bytes.with_bytes(<[u8]>::to_vec) }
}

/// What a compiled WebAssembly module is to its objects: the module, which threads can share.
pub(crate) type CompiledModule = Arc<CoreModule>;

/// https://webassembly.github.io/spec/js-api/#compile-a-webassembly-module
/// https://webassembly.github.io/content-security-policy/js-api/#compile-a-webassembly-module
pub(crate) fn compile_a_webassembly_module(
    vm: &Vm,
    realm: Gc<Realm>,
    bytes: &[u8],
) -> ThrowCompletionOr<CompiledModule> {
    host_ensure_can_compile_wasm_bytes(realm)?;

    match libwasm_engine::compile(bytes) {
        Ok(module) => Ok(Arc::new(module)),
        Err(error) => Err(throw_webassembly_error(
            vm,
            realm,
            WebAssemblyError::Compile,
            &error.to_string(),
        )),
    }
}

unsafe extern "C" {
    /// EnsureCSPDoesNotBlockWasmByteCompilation(realm), which completes with nothing, or throws a CompileError.
    fn web_bindings_ensure_csp_does_not_block_wasm_byte_compilation(
        realm: *mut c_void,
    ) -> libjs_rust::api::RawNativeFunctionResult;
}

// https://webassembly.github.io/content-security-policy/js-api/#abstract-opdef-hostensurecancompilewasmbytes
pub(crate) fn host_ensure_can_compile_wasm_bytes(realm: Gc<Realm>) -> ThrowCompletionOr<()> {
    // 2. Perform EnsureCSPDoesNotBlockWasmByteCompilation(realm)
    // This algorithm does not return a value, but raises a CompileError exception if the operation cannot complete
    // successfully.
    // SAFETY: The realm is live.
    unsafe { web_bindings_ensure_csp_does_not_block_wasm_byte_compilation(realm.as_ptr().cast()) }
        .into_completion()
        .map(|_| ())
}

/// How instantiating a module or calling a function of the store failed, as the exception it throws,
/// https://webassembly.github.io/spec/js-api/#error-objects
pub(crate) fn throw_of_trap(vm: &Vm, trap: Trap) -> Throw {
    let realm = vm.current_realm().expect("WebAssembly code runs in a realm");
    let agent = Agent::the(vm);
    match trap {
        // https://webassembly.github.io/spec/js-api/#stack-overflow
        // 6.1. Whenever a stack overflow occurs in WebAssembly code, the same class of exception is thrown as for a stack overflow in JavaScript.
        Trap::StackExhausted => {
            thrown(vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]))
        }
        Trap::UncaughtException(exception) => {
            // https://webassembly.github.io/spec/js-api/#call-an-exported-function
            // 11. If ret is of the form exception exnaddr, then
            //     1. Let tagaddr be exn_tag(store, exnaddr).
            //     2. Let payload be exn_read(store, exnaddr).
            //     3. Let jsTagAddr be the result of getting the JavaScript exception tag.
            let store = agent.store();
            let tagaddr = store.exception(exception).tag;

            //     4. If tagaddr is equal to jsTagAddr,
            if tagaddr == agent.js_tag() {
                //     1. Throw ToJSValue(payload[0]).
                let payload = store.exception_values(exception)[0];
                return Throw::new(to_js_value(vm, payload, EXTERNREF).unwrap_or_else(|throw| throw.value()));
            }

            //     5. Otherwise,
            //         1. Let exception be a new Exception created from exnaddr.
            //         2. Throw exception.
            Throw::new(Exception::wrapper_of_address(vm, realm, exception))
        }
        // FIXME: Use the convoluted mapping of errors defined in the spec.
        trap => throw_webassembly_error(
            vm,
            realm,
            WebAssemblyError::Runtime,
            &format!("Wasm execution trapped (WIP): {}", trap.message()),
        ),
    }
}

pub(crate) fn throw_of_instantiation_error(vm: &Vm, error: InstantiationError) -> Throw {
    match error {
        InstantiationError::Link(message) => throw_webassembly_error(
            vm,
            vm.current_realm().expect("instantiation runs in a realm"),
            WebAssemblyError::Link,
            &message,
        ),
        InstantiationError::Trap(trap) => throw_of_trap(vm, trap),
    }
}

fn thrown(completion: ThrowCompletionOr<()>) -> Throw {
    match completion {
        Err(throw) => throw,
        Ok(()) => unreachable!("throwing a completion throws"),
    }
}
