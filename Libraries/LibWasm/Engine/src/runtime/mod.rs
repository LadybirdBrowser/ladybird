/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime: the store, which holds what the entities of a thread share (types, runtime types, the interpreter's
//! context), the entities themselves (see entity.rs), instantiation, and calling into the interpreter.

/// Export the runtime functions that the interpreter and compiled code call, under the names they call them by, with
/// the System V calling convention on every x86-64 target, Windows included.
macro_rules! export_runtime_functions {
    ($($symbol:ident => $function:ident),* $(,)?) => {
        $(
            /// # Safety
            ///
            /// Only the interpreter and compiled code call this, with the context of the store they run in.
            #[cfg(all(target_arch = "x86_64", windows))]
            #[unsafe(no_mangle)]
            pub unsafe extern "sysv64" fn $symbol(context: *mut ExecutionContext) -> u64 {
                unsafe { $function(context) }
            }

            /// # Safety
            ///
            /// Only the interpreter and compiled code call this, with the context of the store they run in.
            #[cfg(not(all(target_arch = "x86_64", windows)))]
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $symbol(context: *mut ExecutionContext) -> u64 {
                unsafe { $function(context) }
            }
        )*
    };
}

pub mod constant;
pub mod entity;
pub mod gc;
pub mod heap;
pub mod helpers;
pub mod interpreter;
pub mod jit;
pub mod marked_values;
pub mod memory;
pub mod ranges;
pub mod restoring;
#[cfg(wasm_interpreter)]
mod stack_walk;
#[cfg(wasm_suspendable_calls)]
pub mod suspension;
#[cfg(not(wasm_suspendable_calls))]
#[path = "no_suspension.rs"]
pub mod suspension;
#[cfg(all(test, any(wasm_suspendable_calls, all(wasm_interpreter, unix))))]
mod test_backtrace;

use crate::abi::{
    EntryRecord, ExecutionContext, FRAME_HEADER_SIZE, FUNCTION_KIND_HOST, FUNCTION_KIND_WASM,
    FUNCTION_KIND_WASM_VECTOR, FunctionHeader, InstanceData, MemoryData, SPILL_AREA_SIZE, STACK_LIMIT_INTERRUPTED,
    Segment, TableData,
};
use crate::module::{DataMode, ElementItems, ElementMode, ExternalKind, ImportDescription, Module};
use crate::types::{FuncType, GlobalType, HeapType, RefType, TableType, TypeCanonicalizer, ValType};
use ak::waiter_list::AgentWaiter;
pub use marked_values::MarkedValues;
use memory::MemoryInstance;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A value as the runtime's API sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    I32(i32),
    I64(i64),
    /// The bits of an f32.
    F32(u32),
    /// The bits of an f64.
    F64(u64),
    V128(u128),
    /// A reference: zero for null, otherwise its encoded bits.
    Ref(u64),
}

impl Value {
    pub fn default_for(ty: ValType) -> Self {
        match ty {
            ValType::I32 => Self::I32(0),
            ValType::I64 => Self::I64(0),
            ValType::F32 => Self::F32(0),
            ValType::F64 => Self::F64(0),
            ValType::V128 => Self::V128(0),
            ValType::Ref(_) => Self::Ref(0),
        }
    }

    /// Whether the value can be one of type `ty`: one of its kind, and not null where `ty` is not nullable.
    ///
    /// NB: The heap type of a reference is the embedder's to check, which knows what the reference is. Its bits do
    ///     not say which hierarchy it is of: an externref keeps the bits of the anyref it externalizes.
    pub fn matches(self, ty: ValType) -> bool {
        match (self, ty) {
            (Self::I32(_), ValType::I32)
            | (Self::I64(_), ValType::I64)
            | (Self::F32(_), ValType::F32)
            | (Self::F64(_), ValType::F64)
            | (Self::V128(_), ValType::V128) => true,
            (Self::Ref(bits), ValType::Ref(ty)) => bits != 0 || ty.nullable,
            _ => false,
        }
    }

    /// The value's slots in memory order (a v128's low half first), and how many of the two it takes.
    pub fn to_slots(self) -> ([u64; 2], usize) {
        match self {
            Self::I32(value) => ([u64::from(value as u32), 0], 1),
            Self::I64(value) => ([value as u64, 0], 1),
            Self::F32(bits) => ([u64::from(bits), 0], 1),
            Self::F64(bits) | Self::Ref(bits) => ([bits, 0], 1),
            Self::V128(bits) => ([bits as u64, (bits >> 64) as u64], 2),
        }
    }

    /// Append the slots of this value in memory order: a v128's low half first.
    pub fn push_slots(self, slots: &mut Vec<u64>) {
        let (value, count) = self.to_slots();
        slots.extend_from_slice(&value[..count]);
    }

    pub fn from_slots(ty: ValType, slots: &[u64]) -> Self {
        match ty {
            ValType::I32 => Self::I32(slots[0] as u32 as i32),
            ValType::I64 => Self::I64(slots[0] as i64),
            ValType::F32 => Self::F32(slots[0] as u32),
            ValType::F64 => Self::F64(slots[0]),
            ValType::Ref(_) => Self::Ref(slots[0]),
            ValType::V128 => Self::V128(u128::from(slots[0]) | (u128::from(slots[1]) << 64)),
        }
    }

    /// The slots of `values` as the operand stack holds them, which grows down: the last value in the lowest slots.
    pub fn operand_slots_of(values: &[Value]) -> Vec<u64> {
        let mut slots = Vec::new();
        for value in values.iter().rev() {
            value.push_slots(&mut slots);
        }
        slots
    }
}

/// Whether `values` can be values of `types`, one of each.
fn values_match(values: &[Value], types: &[ValType]) -> bool {
    values.len() == types.len() && values.iter().zip(types).all(|(value, &ty)| value.matches(ty))
}

/// Declares `Trap`, with a variant for each trap that has a `TRAP_*` code and a message of its own, besides traps of
/// the host and uncaught exceptions.
macro_rules! traps {
    ($($variant:ident = $code:ident, $message:literal;)*) => {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum Trap {
            $($variant,)*
            Host(String),
            UncaughtException(u64),
        }

        impl Trap {
            fn from_code(code: u32, pending: Option<Trap>) -> Self {
                match code {
                    $(crate::abi::$code => Self::$variant,)*
                    _ => pending
                        .unwrap_or_else(|| Self::Host("the runtime reported a trap without details".to_string())),
                }
            }

            /// The `TRAP_*` code the interpreter and compiled code know the trap by.
            pub fn code(&self) -> u32 {
                match self {
                    $(Self::$variant => crate::abi::$code,)*
                    Self::Host(_) => crate::abi::TRAP_RUNTIME,
                    Self::UncaughtException(_) => crate::abi::TRAP_UNCAUGHT_EXCEPTION,
                }
            }

            pub fn message(&self) -> String {
                match self {
                    $(Self::$variant => $message.to_string(),)*
                    Self::Host(message) => message.clone(),
                    Self::UncaughtException(_) => "uncaught exception".to_string(),
                }
            }
        }
    };
}

traps! {
    Unreachable = TRAP_UNREACHABLE, "unreachable";
    StackExhausted = TRAP_STACK_EXHAUSTED, "call stack exhausted";
    MemoryOutOfBounds = TRAP_MEMORY_OUT_OF_BOUNDS, "Memory access out of bounds";
    IntegerDivideByZero = TRAP_INTEGER_DIVIDE_BY_ZERO, "integer divide by zero";
    IntegerOverflow = TRAP_INTEGER_OVERFLOW, "integer overflow";
    InvalidConversion = TRAP_INVALID_CONVERSION, "invalid conversion to integer";
    UndefinedElement = TRAP_UNDEFINED_ELEMENT, "undefined element";
    UninitializedElement = TRAP_UNINITIALIZED_ELEMENT, "uninitialized element";
    IndirectCallTypeMismatch = TRAP_INDIRECT_CALL_TYPE_MISMATCH, "indirect call type mismatch";
    TableOutOfBounds = TRAP_TABLE_OUT_OF_BOUNDS, "out of bounds table access";
    NullReference = TRAP_NULL_REFERENCE, "null reference";
    CastFailure = TRAP_CAST_FAILURE, "cast failure";
    ArrayOutOfBounds = TRAP_ARRAY_OUT_OF_BOUNDS, "out of bounds array access";
    UnalignedAtomic = TRAP_UNALIGNED_ATOMIC, "Unaligned atomic memory access";
    ExpectedSharedMemory = TRAP_EXPECTED_SHARED_MEMORY, "Expected shared memory";
}

pub type FunctionAddress = entity::Handle<FunctionInstance>;
pub type TableAddress = entity::Handle<TableInstance>;
pub type MemoryAddress = entity::Handle<MemoryInstance>;
pub type GlobalAddress = entity::Handle<GlobalInstance>;
pub type InstanceAddress = entity::Handle<Instance>;
pub type TagAddress = entity::Handle<TagInstance>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternValue {
    Function(FunctionAddress),
    Table(TableAddress),
    Memory(MemoryAddress),
    Global(GlobalAddress),
    Tag(TagAddress),
}

/// A tag, which exceptions are thrown with. Its address is its identity.
pub struct TagInstance {
    /// The types of the values an exception with this tag carries.
    pub ty: FuncType,
    pub type_identity: u32,
}

/// What a call of a host function comes to.
pub enum HostOutcome {
    /// The function's results, in the function type's order.
    Return(MarkedValues),
    /// The call into WebAssembly that called the function is to be suspended. The function's results are what the call
    /// is resumed with (see `Store::resume()`). Only a function that `Store::can_suspend()` is true for may ask.
    Suspend,
}

/// A function the embedder implements. As each is an `Any`, the embedder can tell which of its functions one is.
pub trait HostFunction: core::any::Any {
    /// Get the arguments, in the function type's order, and say what the call comes to.
    fn call(&self, store: &mut Store, arguments: &[Value]) -> Result<HostOutcome, Trap>;

    /// Whether calls of the function go through `call_with_slots()` instead of `call()`.
    fn takes_slots(&self) -> bool {
        false
    }

    /// Like `call()`, for a function that takes its arguments and gives its results as the operand stack holds them:
    /// the first value in the highest slot. Only called if `takes_slots()` is true. Such a function never suspends
    /// the call.
    ///
    /// # Safety
    ///
    /// `arguments` must have the function's parameter slots and `results` room for its result slots. They may
    /// overlap, so the function must read every argument before it writes a result.
    unsafe fn call_with_slots(
        &self,
        _store: &mut Store,
        _arguments: *const u64,
        _results: *mut u64,
    ) -> Result<(), Trap> {
        unreachable!("only a function that takes slots is called with them")
    }

    /// Visit the cells the function refers to, which its function keeps alive.
    #[cfg(feature = "libgc")]
    fn visit_edges(&self, _visitor: &heap::Visitor) {}

    /// The embedder's data of a function made through the C interface.
    fn user_data(&self) -> *mut core::ffi::c_void {
        core::ptr::null_mut()
    }
}

impl<F: Fn(&mut Store, &[Value]) -> Result<MarkedValues, Trap> + 'static> HostFunction for F {
    fn call(&self, store: &mut Store, arguments: &[Value]) -> Result<HostOutcome, Trap> {
        self(store, arguments).map(HostOutcome::Return)
    }
}

pub type HostCallback = Rc<dyn HostFunction>;

pub enum FunctionKind {
    Wasm {
        module: Arc<Module>,
        index: u32,
        instance: InstanceAddress,
    },
    Host(HostCallback),
}

/// A function. The interpreter sees its header, which is its first field, so that a function reference, which points
/// at the header, is the function's handle.
#[repr(C)]
pub struct FunctionInstance {
    pub header: FunctionHeader,
    pub ty: FuncType,
    /// What `header.vector_storage` points at.
    pub vector_storage: Box<[u32]>,
    pub kind: FunctionKind,
    /// Where compiled code passes its values, once a call between the tiers needed it.
    pub native_shapes: std::cell::OnceCell<Box<jit::NativeShapes>>,
}

/// A table. The interpreter sees its data, which is its first field and so at its handle.
#[repr(C)]
pub struct TableInstance {
    pub data: TableData,
    pub ty: TableType,
    pub elements: Vec<u64>,
    /// How the collector follows the elements (TRACE_*).
    pub trace: u8,
}

impl TableInstance {
    fn new(ty: TableType, mut elements: Vec<u64>, trace: u8) -> Self {
        let data = TableData {
            elements: elements.as_mut_ptr(),
            size: elements.len() as u64,
            address64: u64::from(ty.limits.address_type == crate::types::AddressType::I64),
        };
        Self {
            data,
            ty,
            elements,
            trace,
        }
    }

    /// The bytes of the elements, which are outside the heap.
    pub(crate) fn external_memory_size(&self) -> usize {
        self.elements.capacity() * size_of::<u64>()
    }

    fn sync(&mut self) {
        self.data.elements = self.elements.as_mut_ptr();
        self.data.size = self.elements.len() as u64;
    }

    pub fn grow(&mut self, delta: u64, initial: u64) -> Option<u64> {
        let previous = self.elements.len() as u64;
        let new_size = previous.checked_add(delta)?;
        let maximum = self.ty.limits.max.unwrap_or(u64::from(u32::MAX));
        if new_size > maximum || new_size > MAX_TABLE_SIZE {
            return None;
        }
        self.elements.resize(new_size as usize, initial);
        self.sync();
        Some(previous)
    }
}

/// The largest number of elements a table may grow to.
const MAX_TABLE_SIZE: u64 = 10_000_000;

/// A global. The interpreter sees its value's slots, which are its first field and so at its handle.
#[repr(C, align(16))]
pub struct GlobalInstance {
    /// The value's slots: one, or two for v128.
    pub value: [u64; 2],
    pub ty: GlobalType,
    /// How the collector follows the value (TRACE_*).
    pub trace: u8,
}

impl GlobalInstance {
    pub fn get(&self) -> Value {
        Value::from_slots(self.ty.value, &self.value)
    }

    pub fn set(&mut self, value: Value) {
        let (slots, count) = value.to_slots();
        self.value[..count].copy_from_slice(&slots[..count]);
    }
}

/// An instance. The interpreter sees its data, which is its first field and so at its handle.
#[repr(C)]
pub struct Instance {
    pub data: InstanceData,
    pub module: Arc<Module>,
    pub functions: Vec<FunctionAddress>,
    pub tables: Vec<TableAddress>,
    pub memories: Vec<MemoryAddress>,
    /// The data of each memory. The interpreter sees them through `memories` of the instance's data.
    memory_data: Vec<*const MemoryData>,
    pub globals: Vec<GlobalAddress>,
    pub tags: Vec<TagAddress>,
    pub exports: HashMap<String, ExternValue>,
    /// The identity of each of the module's types, which the instances of a module share.
    pub type_identities: Rc<[u32]>,
    /// The references of each passive element segment. The interpreter sees them through `element_segments`.
    pub element_storage: Vec<Vec<u64>>,
    /// How the collector follows the references of each element segment (TRACE_*).
    pub element_traces: Vec<u8>,
    /// Each element segment, empty once dropped or used by instantiation.
    pub element_segments: Vec<Segment>,
    /// Each data segment, empty once dropped or used by instantiation.
    pub data_segments: Vec<Segment>,
}

impl Instance {
    pub fn export(&self, name: &str) -> Option<ExternValue> {
        self.exports.get(name).copied()
    }
}

const MEMORY_ALLOCATION_FAILED: &str = "cannot allocate memory";

const CANNOT_SUSPEND: &str = "a host function suspended a call that cannot be suspended";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstantiationError {
    Link(String),
    Trap(Trap),
}

/// The bytes of stack a call into WebAssembly leaves free for the runtime functions it calls.
const STACK_RESERVE: usize = 256 * 1024;

/// What the entities of a thread share. Its heap holds the entities, which the store does not refer to: they live
/// while their embedder, other entities, or running code refer to them, and belong to the store that made them.
pub struct Store {
    context: Box<ExecutionContext>,
    /// Where entities, GC objects, exceptions, runtime types, and memories live.
    pub heap: heap::Heap,
    roots: gc::StoreRoot,
    canonicalizer: TypeCanonicalizer,
    /// The type of each store-wide type identity, with its type indices replaced by identities, so that types of
    /// different modules can be compared.
    types: Vec<crate::types::SubType>,
    /// The module `module_type_identities_of()` was last asked about, and its identities. An embedder asks about
    /// one module many times in a row while it links its imports.
    last_module_identities: Option<(std::sync::Weak<Module>, Rc<[u32]>)>,
    /// What runs after `memory.grow` grows a memory that is not shared.
    pub memory_grow_callback: Option<Rc<dyn Fn(MemoryAddress)>>,
    /// Whether the agent the store runs code for may block, its [[CanBlock]]: `memory.atomic.wait` traps where it
    /// may not. The embedder decides (a browser's window agents may not block).
    pub can_block: bool,
    /// What lets another thread end a `memory.atomic.wait` of this store's code. The embedder sets this, along with
    /// whatever makes it stop the store.
    pub agent_waiter: Option<Arc<AgentWaiter>>,
    /// The store's compiled code, once it has some.
    jit: Option<jit::StoreJit>,
    /// Which of the store's calls host functions can suspend, and the stacks those run on.
    #[cfg(wasm_suspendable_calls)]
    suspension: suspension::State,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.heap.drop_standalone_entities();
    }
}

impl Store {
    /// A store whose GC objects and memories are plain allocations that are never freed.
    pub fn new() -> Self {
        Self::create(heap::Heap::Standalone(Default::default()))
    }

    /// Creates a store in the embedder's LibGC heap and roots the state it traces.
    ///
    /// # Safety
    ///
    /// `heap` must be a live heap of the current thread and outlive the store.
    #[cfg(feature = "libgc")]
    pub unsafe fn with_heap(heap: *mut libgc_api::capi::GCHeap) -> Self {
        let heap = core::ptr::NonNull::new(heap).expect("a store requires a live heap");
        Self::create(heap::Heap::Gc(heap::GcHeap::new(heap)))
    }

    fn create(heap: heap::Heap) -> Self {
        interpreter::check_cpu_features();
        interpreter::install_fault_handler();
        #[cfg(wasm_interpreter)]
        stack_walk::install();
        Self {
            context: Box::new(ExecutionContext {
                stack_limit: AtomicU64::new(0),
                entry_fp: 0,
                entry_record: std::ptr::null_mut(),
                store: std::ptr::null_mut(),
                arguments: [0; 6],
                rtts: std::ptr::null(),
                exception: 0,
                resume: [0; 3],
            }),
            canonicalizer: TypeCanonicalizer::new(),
            types: Vec::new(),
            last_module_identities: None,
            roots: gc::StoreRoot::new(&heap),
            heap,
            memory_grow_callback: None,
            can_block: true,
            agent_waiter: None,
            jit: None,
            #[cfg(wasm_suspendable_calls)]
            suspension: suspension::State::default(),
        }
    }

    /// What another thread stores `STACK_LIMIT_INTERRUPTED` to, to stop the code of this store for good. It stays where
    /// it is for as long as the store lives.
    pub fn stack_limit_word(&self) -> *const AtomicU64 {
        &raw const self.context.stack_limit
    }

    // NB: The accessors below trust that the entity lives, which its embedder, or the instance it belongs to,
    //     guarantees while it uses it.

    pub fn function(&self, address: FunctionAddress) -> &FunctionInstance {
        unsafe { address.get() }
    }

    pub fn memory(&self, address: MemoryAddress) -> &MemoryInstance {
        unsafe { address.get() }
    }

    pub fn memory_mut(&mut self, address: MemoryAddress) -> &mut MemoryInstance {
        unsafe { address.get_mut() }
    }

    pub fn table(&self, address: TableAddress) -> &TableInstance {
        unsafe { address.get() }
    }

    pub fn table_mut(&mut self, address: TableAddress) -> &mut TableInstance {
        unsafe { address.get_mut() }
    }

    pub fn global(&self, address: GlobalAddress) -> &GlobalInstance {
        unsafe { address.get() }
    }

    pub fn global_mut(&mut self, address: GlobalAddress) -> &mut GlobalInstance {
        unsafe { address.get_mut() }
    }

    pub fn instance(&self, address: InstanceAddress) -> &Instance {
        unsafe { address.get() }
    }

    /// The store-wide identity of a function type that is not part of a recursion group.
    fn identity_of_function_type(&mut self, ty: &FuncType) -> u32 {
        let sub_type = crate::types::SubType {
            is_final: true,
            supertypes: Vec::new(),
            composite: crate::types::CompositeType::Func(ty.clone()),
        };
        // The type refers to other types by their identities, and to none in its group.
        let identities = self
            .canonicalizer
            .canonicalize_group(std::slice::from_ref(&sub_type), u32::MAX, |identity| identity);
        self.register_types(&[sub_type], &identities);
        identities[0]
    }

    /// Remember the store-wide form of a canonicalized group the first time it is seen. Its types must already have
    /// identities in place of their type indices.
    fn register_types(&mut self, group: &[crate::types::SubType], identities: &[u32]) {
        if identities
            .first()
            .is_none_or(|&first| first as usize != self.types.len())
        {
            return;
        }
        let first = self.types.len() as u32;
        for sub_type in group {
            self.types.push(sub_type.clone());
        }
        // Types of a group refer to each other, so they all have to be there before their runtime types are made.
        for identity in first..self.types.len() as u32 {
            let rtt = gc::allocate_rtt(self, identity);
            self.roots.rtt_pointers.push(rtt);
        }
        self.context.rtts = self.roots.rtt_pointers.as_ptr();
    }

    /// Give the types of `module` store-wide identities, and return the identity of each.
    pub fn module_type_identities(&mut self, module: &Module) -> Vec<u32> {
        let mut type_identities: Vec<u32> = Vec::with_capacity(module.types.len());
        for group in &module.recursion_groups {
            let types = &module.types[group.start as usize..(group.start + group.count) as usize];
            let identities = self
                .canonicalizer
                .canonicalize_group(types, group.start, |index| type_identities[index as usize]);
            let map = |index: u32| {
                if index >= group.start {
                    identities[(index - group.start) as usize]
                } else {
                    type_identities[index as usize]
                }
            };
            let store_types: Vec<_> = types.iter().map(|ty| ty.map_type_indices(&map)).collect();
            self.register_types(&store_types, &identities);
            type_identities.extend(identities);
        }
        type_identities
    }

    /// `module_type_identities()`, remembered for the last module asked about.
    pub fn module_type_identities_of(&mut self, module: &Arc<Module>) -> Rc<[u32]> {
        if let Some((last, identities)) = &self.last_module_identities
            && last.upgrade().is_some_and(|last| Arc::ptr_eq(&last, module))
        {
            return identities.clone();
        }
        let identities: Rc<[u32]> = self.module_type_identities(module).into();
        self.last_module_identities = Some((Arc::downgrade(module), identities.clone()));
        identities
    }

    /// All types of the store as a module that has nothing else, in which the index of each type is its identity. An
    /// error if no module can have these types: a store has those of many modules, and those of host functions and tags,
    /// which no validation limits.
    pub fn types_as_module(&self) -> crate::Result<Vec<u8>> {
        let module = crate::encoder::module_of_types(&self.types, &self.canonicalizer.group_sizes());
        crate::compile(&module)?;
        Ok(module)
    }

    /// Whether a non-null reference matches `heap`, whose concrete types are identities. References of the any
    /// hierarchy must be in their internal form: i31 references, GC objects, or host references.
    pub fn reference_matches(&self, reference: u64, heap: HeapType) -> bool {
        let tag = reference & 3;
        let object_rtt = || unsafe { &**(reference as *const *const crate::abi::Rtt) };
        let is_subtype = |actual: &crate::abi::Rtt, identity: u32| {
            let target = self.rtt(identity);
            actual.depth >= target.depth && unsafe { *actual.display.add(target.depth as usize) } == identity
        };
        match heap {
            HeapType::Any | HeapType::Extern | HeapType::Func | HeapType::Exn => true,
            HeapType::Eq => reference & 1 != 0 || tag == 0,
            HeapType::I31 => reference & 1 != 0,
            HeapType::Struct => tag == 0 && object_rtt().kind == crate::abi::RTT_KIND_STRUCT,
            HeapType::Array => tag == 0 && object_rtt().kind == crate::abi::RTT_KIND_ARRAY,
            HeapType::Concrete(identity) => {
                if self.rtt(identity).kind == crate::abi::RTT_KIND_FUNCTION {
                    let function = unsafe { &*(reference as *const FunctionHeader) };
                    is_subtype(self.rtt(function.type_identity), identity)
                } else {
                    tag == 0 && is_subtype(object_rtt(), identity)
                }
            }
            HeapType::None | HeapType::NoFunc | HeapType::NoExtern | HeapType::NoExn | HeapType::Bottom => false,
        }
    }

    /// Whether the type `identity` is a function type, as opposed to a struct or array type.
    pub fn is_function_type(&self, identity: u32) -> bool {
        self.rtt(identity).kind == crate::abi::RTT_KIND_FUNCTION
    }

    fn function_type(&self, identity: u32) -> &FuncType {
        self.types[identity as usize]
            .as_func()
            .expect("validation checks the types of functions and tags")
    }

    /// The types of the store, where concrete heap types are identities.
    fn type_context(&self) -> crate::validator::TypeContext<'_> {
        crate::validator::TypeContext {
            types: &self.types,
            identities: None,
        }
    }

    pub fn allocate_host_function(&mut self, ty: FuncType, callback: HostCallback) -> FunctionAddress {
        let function = self.host_function(ty, callback);
        let function = entity::allocate(&self.heap, function);
        unsafe { function.get_mut() }.header.host = function.as_ptr().cast_const().cast();
        function
    }

    /// A host function whose header does not have its address yet.
    fn host_function(&mut self, ty: FuncType, callback: HostCallback) -> FunctionInstance {
        let type_identity = self.identity_of_function_type(&ty);
        FunctionInstance {
            header: FunctionHeader {
                code: std::ptr::null(),
                code_end: std::ptr::null(),
                side_table: std::ptr::null(),
                instance: std::ptr::null(),
                kind: FUNCTION_KIND_HOST,
                param_slots: ty.params.iter().map(|param| param.slot_count()).sum(),
                result_slots: ty.results.iter().map(|result| result.slot_count()).sum(),
                local_count: 0,
                locals_size: 0,
                tier_up_budget: jit::initial_tier_up_budget(),
                frame_size: 0,
                type_identity,
                host: std::ptr::null(),
                vector_storage: std::ptr::null(),
                native_entry: jit::initial_native_entry(),
            },
            ty,
            vector_storage: Box::new([]),
            kind: FunctionKind::Host(callback),
            native_shapes: std::cell::OnceCell::new(),
        }
    }

    pub fn allocate_memory(&mut self, ty: crate::types::MemoryType) -> Option<MemoryAddress> {
        let memory = match MemoryInstance::new(ty, &self.heap) {
            Some(memory) => memory,
            None => {
                // NB: Collections are deferred while a module instantiates, which retries once they are not.
                if !self.release_reservations_of_dead_memories() {
                    return None;
                }
                MemoryInstance::new(ty, &self.heap)?
            }
        };
        let size = memory.size();
        let address = entity::allocate(&self.heap, memory);
        self.heap.did_allocate_external_memory_without_collecting(size);
        Some(address)
    }

    /// Grows the memory by `delta` pages, returning the previous size in pages.
    pub fn grow_memory(&mut self, address: MemoryAddress, delta: u64) -> Option<u64> {
        let memory = self.memory_mut(address);
        let previous = memory.grow(delta)?;
        // NB: See entity_external_memory_size() for shared memories.
        if memory.shared().is_none() {
            self.heap
                .did_allocate_external_memory_without_collecting((delta * memory::PAGE_SIZE) as usize);
        }
        Some(previous)
    }

    /// A memory of this store over a shared memory, which another agent of the process may have made.
    pub fn allocate_memory_sharing(&mut self, shared: Arc<memory::SharedMemory>) -> MemoryAddress {
        entity::allocate(&self.heap, MemoryInstance::sharing(shared))
    }

    /// Collects garbage so that the memories that died release their reservations, before failing to allocate one.
    /// Each memory reserves gigabytes of address space, which a memory that died keeps until a collection sweeps it, and
    /// nothing counts the reservations towards a collection. So a page that makes memories in a loop runs out of address
    /// space with most of them dead. Returns whether it collected.
    fn release_reservations_of_dead_memories(&self) -> bool {
        #[cfg(feature = "libgc")]
        if let Some(gc) = self.heap.gc()
            && !gc.is_gc_deferred()
        {
            // NB: A collection leaves the sweep of what it found dead to later. The next one finishes that sweep first,
            //     which releases the reservations.
            for _ in 0..2 {
                libgc_api::capi::gc_heap_collect_garbage(
                    gc.heap(),
                    libgc_api::capi::GC_COLLECTION_TYPE_COLLECT_GARBAGE,
                    false,
                );
            }
            return true;
        }
        false
    }

    /// Add a table of `ty.limits.min` elements set to `initial`. Returns None if it would be too large.
    pub fn allocate_table(&mut self, ty: TableType, initial: u64) -> Option<TableAddress> {
        if ty.limits.min > MAX_TABLE_SIZE {
            return None;
        }
        let trace = gc::trace_of(ValType::Ref(ty.element), &self.types);
        let table = TableInstance::new(ty, vec![initial; ty.limits.min as usize], trace);
        let size = table.external_memory_size();
        // NB: Only the cell keeps what the elements refer to alive, so nothing may collect before the table is in it.
        let address = entity::allocate(&self.heap, table);
        self.heap.did_allocate_external_memory_without_collecting(size);
        Some(address)
    }

    /// Grows the table by `delta` elements, returning the previous size.
    pub fn grow_table(&mut self, address: TableAddress, delta: u64, initial: u64) -> Option<u64> {
        let table = self.table_mut(address);
        let previous_size = table.external_memory_size();
        let previous = table.grow(delta, initial)?;
        let growth = table.external_memory_size() - previous_size;
        self.heap.did_allocate_external_memory_without_collecting(growth);
        Some(previous)
    }

    pub fn allocate_global(&mut self, ty: GlobalType, value: Value) -> GlobalAddress {
        let mut global = GlobalInstance {
            value: [0; 2],
            ty,
            trace: gc::trace_of(ty.value, &self.types),
        };
        global.set(value);
        entity::allocate(&self.heap, global)
    }

    pub fn instantiate(
        &mut self,
        module: Arc<Module>,
        imports: &[ExternValue],
    ) -> Result<InstanceAddress, InstantiationError> {
        // Instantiation keeps references in places the collector does not look, like the values of constant
        // expressions on their way into globals and segments. The start function runs once they are in place.
        let mut instance = self.instantiate_deferring_gc(&module, imports);
        if matches!(&instance, Err(InstantiationError::Link(message)) if message == MEMORY_ALLOCATION_FAILED)
            && self.release_reservations_of_dead_memories()
        {
            // NB: Nothing the failed attempt did is visible yet: a module's memories are allocated before any segment
            //     is written to what it imports.
            instance = self.instantiate_deferring_gc(&module, imports);
        }
        let (instance, start) = instance?;
        jit::instantiated(self, instance);
        if let Some(start) = start {
            self.invoke(start, &[]).map_err(InstantiationError::Trap)?;
        }
        Ok(instance)
    }

    fn instantiate_deferring_gc(
        &mut self,
        module: &Arc<Module>,
        imports: &[ExternValue],
    ) -> Result<(InstanceAddress, Option<FunctionAddress>), InstantiationError> {
        // Instantiation keeps references in places the collector does not look, like the values of constant
        // expressions on their way into globals and segments. The start function runs once they are in place.
        self.heap.defer_gc();
        let instance = self.instantiate_without_starting(Arc::clone(module), imports);
        self.heap.undefer_gc();
        instance
    }

    fn instantiate_without_starting(
        &mut self,
        module: Arc<Module>,
        imports: &[ExternValue],
    ) -> Result<(InstanceAddress, Option<FunctionAddress>), InstantiationError> {
        let link_error = |message: &str| Err(InstantiationError::Link(message.to_string()));
        if imports.len() != module.imports.len() {
            return link_error("wrong number of imports");
        }

        // NB: The embedder usually asked about the module's types while it linked its imports.
        let type_identities = self.module_type_identities_of(&module);

        let canonical = |value: ValType| canonical_type(value, &type_identities);
        let mut functions = Vec::new();
        let mut tables = Vec::new();
        let mut memories = Vec::new();
        let mut globals = Vec::new();
        let mut tags = Vec::new();
        for (import, value) in module.imports.iter().zip(imports) {
            if !self.is_of_declared_type(value, &import.description, &type_identities) {
                return link_error("incompatible import type");
            }
            match *value {
                ExternValue::Function(address) => functions.push(address),
                ExternValue::Table(address) => tables.push(address),
                ExternValue::Memory(address) => memories.push(address),
                ExternValue::Global(address) => globals.push(address),
                ExternValue::Tag(address) => tags.push(address),
            }
        }

        // The instance is allocated before its contents, so that its functions can point at its data.
        let instance = self.instance_without_entities(&module, &type_identities);
        let instance_address = entity::allocate(&self.heap, instance);
        let instance = unsafe { instance_address.get_mut() };

        for offset in 0..module.functions.len() {
            let function = self.defined_function(&module, offset, instance_address, &type_identities);
            functions.push(entity::allocate(&self.heap, function));
        }
        instance.functions = functions;

        for memory in &module.memories {
            let address = self
                .allocate_memory(*memory)
                .ok_or_else(|| InstantiationError::Link(MEMORY_ALLOCATION_FAILED.to_string()))?;
            memories.push(address);
        }
        instance.memories = memories;

        // Globals are initialized in order, and an initializer may read the globals before its own.
        for global in &module.globals {
            let value = constant::evaluate(
                self,
                &globals,
                &instance.functions,
                &instance.type_identities,
                &module,
                &global.initializer,
            )
            .map_err(InstantiationError::Trap)?;
            let ty = GlobalType {
                value: canonical(global.ty.value),
                mutable: global.ty.mutable,
            };
            globals.push(self.allocate_global(ty, value));
        }
        instance.globals = globals;

        for table in &module.tables {
            let initial = match &table.initializer {
                Some(initializer) => {
                    match constant::evaluate(
                        self,
                        &instance.globals,
                        &instance.functions,
                        &instance.type_identities,
                        &module,
                        initializer,
                    )
                    .map_err(InstantiationError::Trap)?
                    {
                        Value::Ref(bits) => bits,
                        _ => 0,
                    }
                }
                None => 0,
            };
            let ValType::Ref(element) = canonical(ValType::Ref(table.ty.element)) else {
                unreachable!("table elements are references");
            };
            let address = self
                .allocate_table(TableType { element, ..table.ty }, initial)
                .ok_or_else(|| InstantiationError::Link("cannot allocate table".to_string()))?;
            tables.push(address);
        }
        instance.tables = tables;
        for tag in &module.tags {
            let type_identity = type_identities[tag.type_index as usize];
            let ty = self.function_type(type_identity).clone();
            tags.push(self.allocate_tag_with_identity(ty, type_identity));
        }
        instance.tags = tags;
        refresh_instance_data(instance);

        instance.exports = exports_of(instance);

        // Element segments.
        let mut element_values = Vec::with_capacity(module.elements.len());
        for element in &module.elements {
            let values = match &element.items {
                ElementItems::Functions(indices) => indices
                    .iter()
                    .map(|&index| self.function_reference(instance.functions[index as usize]))
                    .collect::<Vec<_>>(),
                ElementItems::Expressions(expressions) => {
                    let mut values = Vec::with_capacity(expressions.len());
                    for expression in expressions {
                        match constant::evaluate(
                            self,
                            &instance.globals,
                            &instance.functions,
                            &instance.type_identities,
                            &module,
                            expression,
                        )
                        .map_err(InstantiationError::Trap)?
                        {
                            Value::Ref(bits) => values.push(bits),
                            _ => values.push(0),
                        }
                    }
                    values
                }
            };
            element_values.push(values);
        }
        instance.element_storage = element_values;
        instance.element_traces = self.traces_of_element_segments(&module, &type_identities);
        instance.element_segments = instance
            .element_storage
            .iter()
            .zip(&module.elements)
            .map(|(values, element)| Segment {
                contents: values.as_ptr().cast(),
                length: if matches!(element.mode, ElementMode::Passive) {
                    values.len() as u64
                } else {
                    0
                },
            })
            .collect();
        instance.data.element_segments = instance.element_segments.as_ptr();
        instance.data.data_segments = instance.data_segments.as_ptr();

        for (index, element) in module.elements.iter().enumerate() {
            if let ElementMode::Active { table, offset } = &element.mode {
                let offset = self.evaluate_offset(instance_address, &module, offset)?;
                let instance = unsafe { instance_address.get_mut() };
                let table_address = instance.tables[*table as usize];
                let values = std::mem::take(&mut instance.element_storage[index]);
                // NB: The segment no longer owns the values, so it does not point at them either.
                instance.element_segments[index].contents = std::ptr::null();
                let table = self.table_mut(table_address);
                let end = offset.checked_add(values.len() as u64);
                if end.is_none_or(|end| end > table.elements.len() as u64) {
                    return Err(InstantiationError::Trap(Trap::TableOutOfBounds));
                }
                table.elements[offset as usize..offset as usize + values.len()].copy_from_slice(&values);
            }
        }

        for (index, data) in module.data.iter().enumerate() {
            if let DataMode::Active { memory, offset } = &data.mode {
                let offset = self.evaluate_offset(instance_address, &module, offset)?;
                let memory_address = self.instance(instance_address).memories[*memory as usize];
                let bytes = module.bytes_of(&data.bytes);
                let memory = self.memory_mut(memory_address);
                let end = offset.checked_add(bytes.len() as u64);
                if end.is_none_or(|end| end > memory.size() as u64) {
                    return Err(InstantiationError::Trap(Trap::MemoryOutOfBounds));
                }
                memory.write(offset as usize, bytes);
                unsafe { instance_address.get_mut() }.data_segments[index].length = 0;
            }
        }

        let start = module
            .start
            .map(|start| self.instance(instance_address).functions[start as usize]);
        Ok((instance_address, start))
    }

    /// Whether an entity is of the type that a module declares for an import, or for an entity of its own.
    fn is_of_declared_type(
        &self,
        value: &ExternValue,
        declaration: &ImportDescription,
        type_identities: &[u32],
    ) -> bool {
        match (declaration, value) {
            (ImportDescription::Function(type_index), ExternValue::Function(address)) => {
                let expected = type_identities[*type_index as usize];
                let actual = self.function(*address).header.type_identity;
                self.type_context()
                    .heap_subtype(HeapType::Concrete(actual), HeapType::Concrete(expected))
            }
            (ImportDescription::Table(ty), ExternValue::Table(address)) => {
                let table = self.table(*address);
                limits_match(table.elements.len() as u64, table.ty.limits.max, &ty.limits)
                    && table.ty.limits.address_type == ty.limits.address_type
                    && ValType::Ref(table.ty.element) == canonical_type(ValType::Ref(ty.element), type_identities)
            }
            (ImportDescription::Memory(ty), ExternValue::Memory(address)) => {
                let memory = self.memory(*address);
                limits_match(memory.pages(), memory.ty.limits.max, &ty.limits)
                    && memory.ty.limits.address_type == ty.limits.address_type
                    && memory.ty.limits.shared == ty.limits.shared
            }
            (ImportDescription::Global(ty), ExternValue::Global(address)) => {
                let global = self.global(*address);
                let expected = canonical_type(ty.value, type_identities);
                if ty.mutable {
                    global.ty.mutable && global.ty.value == expected
                } else {
                    !global.ty.mutable && self.type_context().value_subtype(global.ty.value, expected)
                }
            }
            (ImportDescription::Tag(ty), ExternValue::Tag(address)) => {
                self.tag(*address).type_identity == type_identities[ty.type_index as usize]
            }
            _ => false,
        }
    }

    /// An instance of the module that has none of its entities yet.
    fn instance_without_entities(&mut self, module: &Arc<Module>, type_identities: &Rc<[u32]>) -> Instance {
        Instance {
            data: InstanceData {
                memory0_base: std::ptr::null_mut(),
                memories: std::ptr::null(),
                globals: std::ptr::null(),
                functions: std::ptr::null(),
                tables: std::ptr::null(),
                type_identities: std::ptr::null(),
                data_segments: std::ptr::null(),
                element_segments: std::ptr::null(),
                tags: std::ptr::null(),
                function_count: 0,
                memory_count: 0,
                context: &raw mut *self.context,
            },
            module: module.clone(),
            functions: Vec::new(),
            tables: Vec::new(),
            memories: Vec::new(),
            memory_data: Vec::new(),
            globals: Vec::new(),
            exports: HashMap::new(),
            type_identities: type_identities.clone(),
            element_storage: Vec::new(),
            element_traces: Vec::new(),
            element_segments: Vec::new(),
            data_segments: module
                .data
                .iter()
                .map(|data| Segment {
                    contents: module.bytes.as_ptr().wrapping_add(data.bytes.start as usize),
                    length: u64::from(data.bytes.end - data.bytes.start),
                })
                .collect(),
            tags: Vec::new(),
        }
    }

    /// The function that the module defines at `offset`, after those that it imports.
    fn defined_function(
        &self,
        module: &Arc<Module>,
        offset: usize,
        instance: InstanceAddress,
        type_identities: &[u32],
    ) -> FunctionInstance {
        let info = &module.function_infos[offset];
        let body = &module.code[offset];
        let type_identity = type_identities[module.functions[offset] as usize];
        let ty = self.function_type(type_identity).clone();
        let local_count = info.local_count;
        // Each local has an 8-byte slot. A v128 local's slot holds the address of its 16-byte storage, which
        // follows the slots, 16-byte aligned like fp.
        let scalar_size = (local_count * 8).next_multiple_of(16);
        // The locals of legacy exception handlers hold exception references.
        let local_types = ty
            .params
            .iter()
            .copied()
            .chain(
                body.locals
                    .iter()
                    .flat_map(|&(count, local)| std::iter::repeat_n(local, count as usize)),
            )
            .chain(std::iter::repeat_n(
                ValType::Ref(RefType::EXNREF),
                info.exception_local_count as usize,
            ));
        let mut vector_storage = Vec::new();
        let mut locals_size = scalar_size;
        for local in local_types {
            if local == ValType::V128 {
                vector_storage.push(locals_size);
                locals_size += 16;
            } else {
                vector_storage.push(0);
            }
        }
        let has_v128_locals = locals_size != scalar_size;
        if !has_v128_locals {
            vector_storage.clear();
        }
        let vector_storage = vector_storage.into_boxed_slice();
        let frame_size =
            (FRAME_HEADER_SIZE as u32 + info.max_stack_slots * 8 + SPILL_AREA_SIZE as u32).next_multiple_of(16);
        let code = module.bytes.as_ptr().wrapping_add(body.code.start as usize);
        let code_end = module.bytes.as_ptr().wrapping_add(body.code.end as usize - 1);
        FunctionInstance {
            header: FunctionHeader {
                code,
                code_end,
                side_table: info.side_table.as_ptr().cast(),
                instance: instance.as_ptr().cast_const().cast(),
                kind: if has_v128_locals {
                    FUNCTION_KIND_WASM_VECTOR
                } else {
                    FUNCTION_KIND_WASM
                },
                param_slots: ty.params.iter().map(|param| param.slot_count()).sum(),
                result_slots: ty.results.iter().map(|result| result.slot_count()).sum(),
                local_count,
                locals_size,
                tier_up_budget: jit::initial_tier_up_budget(),
                frame_size,
                type_identity,
                host: std::ptr::null(),
                vector_storage: if has_v128_locals {
                    vector_storage.as_ptr()
                } else {
                    std::ptr::null()
                },
                native_entry: jit::initial_native_entry(),
            },
            ty,
            vector_storage,
            kind: FunctionKind::Wasm {
                module: module.clone(),
                index: module.imported_function_count + offset as u32,
                instance,
            },
            native_shapes: std::cell::OnceCell::new(),
        }
    }

    /// How the collector follows the references of each element segment of the module (TRACE_*).
    fn traces_of_element_segments(&self, module: &Module, type_identities: &[u32]) -> Vec<u8> {
        module
            .elements
            .iter()
            .map(|element| gc::trace_of(canonical_type(ValType::Ref(element.ty), type_identities), &self.types))
            .collect()
    }

    fn evaluate_offset(
        &mut self,
        instance: InstanceAddress,
        module: &Module,
        expression: &crate::module::ConstantExpression,
    ) -> Result<u64, InstantiationError> {
        // NB: Evaluating may allocate in the store, but leaves the instance's vectors as they are.
        let instance = unsafe { instance.get() };
        match constant::evaluate(
            self,
            &instance.globals,
            &instance.functions,
            &instance.type_identities,
            module,
            expression,
        )
        .map_err(InstantiationError::Trap)?
        {
            Value::I32(value) => Ok(u64::from(value as u32)),
            Value::I64(value) => Ok(value as u64),
            _ => Ok(0),
        }
    }

    pub fn tag(&self, address: TagAddress) -> &TagInstance {
        unsafe { address.get() }
    }

    /// Add a tag for exceptions that carry values of the parameter types of `ty`.
    pub fn allocate_tag(&mut self, ty: FuncType) -> TagAddress {
        let type_identity = self.identity_of_function_type(&ty);
        self.allocate_tag_with_identity(ty, type_identity)
    }

    fn allocate_tag_with_identity(&mut self, ty: FuncType, type_identity: u32) -> TagAddress {
        entity::allocate(&self.heap, TagInstance { ty, type_identity })
    }

    /// Allocate an exception with the tag `tag` that carries `values`, one for each parameter of the tag's type.
    pub fn allocate_exception_with_values(&mut self, tag: TagAddress, values: &[Value]) -> u64 {
        assert!(
            values_match(values, &self.tag(tag).ty.params),
            "an exception carries values of its tag's parameter types"
        );
        // An exception's slots are in operand stack order, the last value first.
        let payload = Value::operand_slots_of(values);
        self.allocate_exception(tag, &payload)
    }

    /// The values an exception carries, one for each parameter of its tag's type.
    pub fn exception_values(&self, reference: u64) -> MarkedValues {
        let exception = self.exception(reference);
        let types = &self.tag(exception.tag).ty.params;
        MarkedValues::from_operand_slots(self, types, exception.payload)
    }

    /// The tag of a tag identity, which is the tag's handle.
    pub fn tag_from_identity(&self, identity: u64) -> TagAddress {
        unsafe { TagAddress::from_ptr(identity as *const TagInstance) }
    }

    /// How the collector follows a value of a type of this store, as one of the TRACE_* kinds of heap.rs.
    pub fn trace_of(&self, ty: ValType) -> u8 {
        gc::trace_of(ty, &self.types)
    }

    /// The type with an identity of this store, in which type indices are identities too.
    pub fn type_with_identity(&self, identity: u32) -> Option<&crate::types::SubType> {
        self.types.get(identity as usize)
    }

    /// Whether a type is one of this store, which a concrete type is if it names an identity of the store.
    pub fn knows_type(&self, ty: ValType) -> bool {
        match ty {
            ValType::Ref(RefType {
                heap: HeapType::Concrete(identity),
                ..
            }) => (identity as usize) < self.types.len(),
            _ => true,
        }
    }

    pub fn function_reference(&self, address: FunctionAddress) -> u64 {
        address.as_ptr() as u64
    }

    /// The function a function reference refers to, which is the function's handle.
    pub fn function_from_reference(&self, reference: u64) -> Option<FunctionAddress> {
        if reference == 0 {
            return None;
        }
        Some(unsafe { FunctionAddress::from_ptr(reference as *const FunctionInstance) })
    }

    pub fn invoke(&mut self, address: FunctionAddress, arguments: &[Value]) -> Result<MarkedValues, Trap> {
        self.check_arguments(address, arguments)?;
        let function = self.function(address);
        if let FunctionKind::Host(_) = function.kind {
            return self.call_host(address, arguments);
        }
        let argument_slots = Value::operand_slots_of(arguments);
        let mut result_slots = vec![0u64; function.header.result_slots as usize];
        self.invoke_slots(address, &argument_slots, &mut result_slots)?;
        let types = &self.function(address).ty.results;
        Ok(MarkedValues::from_operand_slots(self, types, &result_slots))
    }

    fn check_arguments(&self, address: FunctionAddress, arguments: &[Value]) -> Result<(), Trap> {
        // NB: Code reads the arguments as the function's type says they are, and host functions index them by it.
        if !values_match(arguments, &self.function(address).ty.params) {
            return Err(Trap::Host("the arguments do not match the function's type".to_string()));
        }
        Ok(())
    }

    /// Makes `limit` the lowest address a frame may reach, unless another thread has stopped the store's code.
    fn set_stack_limit(&self, limit: u64) {
        // NB: The limit is the one thing another thread writes, and an interrupt must stick.
        let current = self.context.stack_limit.load(Ordering::Relaxed);
        if current != STACK_LIMIT_INTERRUPTED {
            let _ = self
                .context
                .stack_limit
                .compare_exchange(current, limit, Ordering::Relaxed, Ordering::Relaxed);
        }
    }

    /// Calls the WebAssembly function `address` with the slots of its arguments as the operand stack holds them (the
    /// last argument in the lowest slots), and stores its results' slots the same way in `result_slots`.
    pub fn invoke_slots(
        &mut self,
        address: FunctionAddress,
        argument_slots: &[u64],
        result_slots: &mut [u64],
    ) -> Result<(), Trap> {
        let function = self.function(address);
        debug_assert!(!matches!(function.kind, FunctionKind::Host(_)));
        debug_assert_eq!(argument_slots.len(), function.header.param_slots as usize);
        debug_assert_eq!(result_slots.len(), function.header.result_slots as usize);
        let header: *const FunctionHeader = &raw const function.header;
        let is_outermost = self.context.entry_record.is_null();
        if is_outermost {
            self.set_stack_limit(self.stack_limit_of_this_stack());
        }
        let large_images = jit::large_images_in_use();
        self.context.store = (self as *mut Store).cast();
        let mut record = EntryRecord {
            function: header,
            arguments: argument_slots.as_ptr(),
            results: result_slots.as_mut_ptr(),
            context: &raw mut *self.context,
            trap: 0,
            padding: 0,
            saved_entry_fp: 0,
            saved_entry_record: std::ptr::null_mut(),
        };
        unsafe { interpreter::enter(&mut record) };
        // NB: A trap may have skipped calls into compiled code that held large images.
        jit::release_large_images(large_images);
        if record.trap != crate::abi::TRAP_NONE {
            return Err(Trap::from_code(record.trap, self.roots.pending_trap.take()));
        }
        Ok(())
    }

    fn call_host(&mut self, address: FunctionAddress, arguments: &[Value]) -> Result<MarkedValues, Trap> {
        let outcome = self.call_host_function(address, arguments);
        self.finish_host_call(address, outcome)
    }

    /// Calls the host function at `address` on the thread's own stack.
    fn call_host_function(&mut self, address: FunctionAddress, arguments: &[Value]) -> Result<HostOutcome, Trap> {
        let FunctionKind::Host(callback) = &self.function(address).kind else {
            unreachable!("only host functions are called as host functions")
        };
        let callback = callback.clone();
        // The closure owns this reference, so that dropping it happens on the thread's stack too: that runs the
        // embedder's code if it is the last one.
        self.host_function_on_thread_stack(move |store| callback.call(store, arguments))
    }

    /// Calls the host function at `address` with the arguments that `slots` hold as the operand stack does.
    ///
    /// The values are gone once this returns, which is before the call can be suspended (see `finish_host_call()`).
    fn call_host_function_with_slots(&mut self, address: FunctionAddress, slots: &[u64]) -> Result<HostOutcome, Trap> {
        let function = self.function(address);
        // Host calls are frequent in code that uses JavaScript wrappers for exception handling. Most have only a
        // few arguments, so keep those on the stack instead of allocating a vector for each call.
        let mut small_values = [Value::I32(0); 8];
        let mut large_values = Vec::new();
        let values = if function.ty.params.len() <= small_values.len() {
            &mut small_values[..function.ty.params.len()]
        } else {
            large_values.resize(function.ty.params.len(), Value::I32(0));
            &mut large_values
        };
        let mut slot = slots.len();
        for (value, &ty) in values.iter_mut().zip(&function.ty.params) {
            slot -= ty.slot_count() as usize;
            *value = Value::from_slots(ty, &slots[slot..]);
        }
        self.call_host_function(address, values)
    }

    /// What the call of the host function at `address` returns, given what the function came to: its results, or
    /// what the call it suspended is resumed with.
    ///
    /// A call that is suspended here may never be resumed, and then nothing returns to this frame or to those of
    /// its callers. So none of them owns anything across this that needs dropping.
    fn finish_host_call(
        &mut self,
        address: FunctionAddress,
        outcome: Result<HostOutcome, Trap>,
    ) -> Result<MarkedValues, Trap> {
        let values = match outcome? {
            HostOutcome::Return(values) => values,
            HostOutcome::Suspend => self.suspend()?,
        };
        // NB: Code reads the results as the function's type says they are, and they must fit where they go.
        if !values_match(&values, &self.function(address).ty.results) {
            return Err(Trap::Host(
                "a host function returned results that do not match its type".to_string(),
            ));
        }
        Ok(values)
    }

    /// Calls the host function at `address` with the arguments in `arguments`, its parameter slots in operand stack
    /// order (the first argument in the highest slots), and writes its result slots in that order to `results`.
    ///
    /// # Safety
    ///
    /// `arguments` must have the function's parameter slots and `results` room for its result slots. They may
    /// overlap: every argument is read before a result is written.
    pub(crate) unsafe fn call_host_slots(
        &mut self,
        address: FunctionAddress,
        arguments: *const u64,
        results: *mut u64,
    ) -> Result<(), Trap> {
        let FunctionKind::Host(callback) = &self.function(address).kind else {
            unreachable!("only host functions are called as host functions")
        };
        // OPTIMIZATION: A function that takes the slots as they are needs no list of values for its results.
        if callback.takes_slots() {
            let callback = callback.clone();
            // NB: The closure owns the reference, as the one in `call_host_function()` does.
            return self.host_function_on_thread_stack(move |store| unsafe {
                callback.call_with_slots(store, arguments, results)
            });
        }
        let parameter_slots = self.function(address).header.param_slots as usize;
        let slots = unsafe { ak::slice_from_raw_parts(arguments, parameter_slots) };
        let outcome = self.call_host_function_with_slots(address, slots);
        let values = self.finish_host_call(address, outcome)?;
        let mut next = results;
        for value in values.iter().rev() {
            let (value, count) = value.to_slots();
            unsafe {
                next.copy_from_nonoverlapping(value.as_ptr(), count);
                next = next.add(count);
            }
        }
        Ok(())
    }
}

/// A type of a module, with the store's identities where the module has type indices.
fn canonical_type(ty: ValType, type_identities: &[u32]) -> ValType {
    ty.map_type_indices(&|index| type_identities[index as usize])
}

/// What an instance that has all of its entities exports.
fn exports_of(instance: &Instance) -> HashMap<String, ExternValue> {
    let exports = instance.module.exports.iter();
    exports
        .map(|export| {
            let index = export.index as usize;
            let value = match export.kind {
                ExternalKind::Function => ExternValue::Function(instance.functions[index]),
                ExternalKind::Table => ExternValue::Table(instance.tables[index]),
                ExternalKind::Memory => ExternValue::Memory(instance.memories[index]),
                ExternalKind::Global => ExternValue::Global(instance.globals[index]),
                ExternalKind::Tag => ExternValue::Tag(instance.tags[index]),
            };
            (export.name.clone(), value)
        })
        .collect()
}

/// Point the instance's interpreter-visible data at its current contents. The interpreter's view of each entity is at
/// its handle, except for that of a memory, which is elsewhere if the memory is shared.
fn refresh_instance_data(instance: &mut Instance) {
    // NB: A handle is the address of its entity's interpreter view (see entity.rs), so the instance's vectors of
    //     handles are the arrays of views the interpreter indexes.
    const {
        assert!(size_of::<FunctionAddress>() == size_of::<*const FunctionHeader>());
        assert!(core::mem::offset_of!(FunctionInstance, header) == 0);
        assert!(core::mem::offset_of!(GlobalInstance, value) == 0);
        assert!(core::mem::offset_of!(TableInstance, data) == 0);
    };
    instance.memory_data = instance
        .memories
        .iter()
        .map(|address| MemoryInstance::data(*address))
        .collect();
    let data = &mut instance.data;
    data.functions = instance.functions.as_ptr().cast();
    data.function_count = instance.functions.len() as u32;
    data.globals = instance.globals.as_ptr().cast();
    data.tables = instance.tables.as_ptr().cast();
    data.memories = instance.memory_data.as_ptr().cast();
    data.memory_count = instance.memory_data.len() as u32;
    data.memory0_base = instance
        .memory_data
        .first()
        .map_or(std::ptr::null_mut(), |&data| unsafe { &*data }.base);
    data.type_identities = instance.type_identities.as_ptr();
    data.tags = instance.tags.as_ptr().cast();
}

fn limits_match(current: u64, current_max: Option<u64>, expected: &crate::types::Limits) -> bool {
    if current < expected.min {
        return false;
    }
    match expected.max {
        None => true,
        Some(max) => current_max.is_some_and(|current_max| current_max <= max),
    }
}
