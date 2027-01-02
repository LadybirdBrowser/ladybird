/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, OnceCell, Ref, RefCell};
use core::ffi::c_void;
use core::ops::ControlFlow;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering, fence};
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use ak::waiter_list::AgentWaiter;
use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;
use libgc_api::capi::{self, GCVisitor};

use super::dispatch_tables::VmDispatchTables;
use super::interpreter_stack::InterpreterStackMemory;
use crate::build_configuration::VM_STACK_SPACE_LIMIT;
use crate::bytecode::executable::{
    Executable, KeyedPropertyLookupCache, PropertyLookupCache, StaticPropertyLookupCacheSite,
    StaticPropertyLookupCaches,
};
use crate::bytecode::flushing::{CodeFlushing, CodeFlushingOptions};
use crate::bytecode::property_access::Strict;
use crate::console::{Console, LogLevel, PrinterArguments};
use crate::debugger::Debugger;
use crate::embedding::hooks::Embedder;
use crate::embedding::host::registry::HostClassRegistry;
use crate::gc::class::{GcCell, define_cell};
use crate::gc::embedder_cell::{EmbedderCell, EmbedderValue};
use crate::gc::foreign::ForeignCellSlot;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::gc_ref_cell::ref_cell_for_trace;
use crate::gc::heap::Heap;
use crate::gc::root::{MarkedVec, Root, RootSet};
use crate::gc::sweep::Sweep;
use crate::gc::visitor::Visitor;
use crate::gc::weak_container::WeakContainer;
use crate::jit::code::INLINED_CALL_SITE_BIT;
use crate::jit::options::Options as JitOptions;
use crate::jit::{JitState, tier_up};
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::Environment;
use crate::layout::execution_context::{ExecutionContext, ScriptOrModule};
use crate::layout::function_object::{
    FunctionObject, NATIVE_FUNCTION_TABLE_CAPACITY, NATIVE_FUNCTION_TABLE_INDEX_MASK, NativeFunctionTableEntry,
    NativeFunctionType,
};
use crate::layout::member::{Member, NullableMember};
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::layout::value::Value;
use crate::layout::vm::{DISPATCH_TABLE_COUNT, ExecutionContextStackEntry, InterpreterStack, VmHead};
use crate::layout_forward::RawNativeFunctionPointer;
use crate::lexical_path;
use crate::runtime::abstract_operations::function_with_frame_as_this_environment;
use crate::runtime::abstract_operations::get_this_environment;
use crate::runtime::accessor::NativeAccessorRecords;
use crate::runtime::agent::AgentRecord;
use crate::runtime::array_buffer::{ArrayBuffer, ZeroFillNewBytes};
use crate::runtime::big_int::SignedBigInteger;
use crate::runtime::completion::{Must, Throw, ThrowCompletionOr};
use crate::runtime::cyclic_module::{CyclicModule, promise_of};
use crate::runtime::declarative_environment::DeclarativeEnvironment;
use crate::runtime::descriptor_array::DescriptorArray;
use crate::runtime::environment_coordinate::EnvironmentCoordinate;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_data::{ErrorDataCell, StackFrameSyntax};
use crate::runtime::error_types::ErrorType;
use crate::runtime::finalization_registry::FinalizationRegistry;
use crate::runtime::function_environment::FunctionEnvironment;
use crate::runtime::function_prototype::NativeFunctionSourceSyntax;
use crate::runtime::indexed_properties::IndexedDictionary;
use crate::runtime::job_callback::{JobCallback, call_job_callback, make_job_callback};
use crate::runtime::json_object::JsonStringifyCache;
use crate::runtime::json_text_parser::JsonParseCache;
use crate::runtime::module::{Module, finish_loading_imported_module};
use crate::runtime::module_loading::{ImportedModulePayload, ImportedModuleReferrer};
use crate::runtime::module_request::ModuleRequest;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::promise::{FastPathCaller, Promise, PromiseState, RejectionOperation};
use crate::runtime::promise_jobs::PromiseJob;
use crate::runtime::property_descriptor::DescriptorFieldCache;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::reference::Reference;
use crate::runtime::regexp_prototype::RegexCache;
use crate::runtime::shape::{ConstructShapeCache, PrototypeTransitionCache, ShapeKey};
use crate::runtime::source_text_module::SourceTextModule;
use crate::runtime::static_properties::StaticPropertyTable;
use crate::runtime::symbol::{self, GlobalSymbolRegistry, Symbol, enumerate_well_known_symbols};
use crate::runtime::synthetic_module::parse_json_module;
use crate::source_code::SourceCode;
use crate::source_range::SourceRange;
use crate::utf16::Utf16View;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandledByHost {
    Handled,
    Unhandled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvalMode {
    Direct,
    Indirect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompilationType {
    DirectEval,
    IndirectEval,
    Function,
    Timer,
}

/// The descriptor arrays of static property tables, by the addresses of the tables.
#[derive(Default, Trace)]
struct StaticDescriptors(HashMap<usize, Gc<DescriptorArray>>);

/// Backing memory for `Vm`'s native function table, which comes straight from the system so unused entries take no memory.
struct NativeFunctionTableMemory {
    entries: ak::ZeroedMemory,
}

impl NativeFunctionTableMemory {
    fn allocate() -> Self {
        let size = NATIVE_FUNCTION_TABLE_CAPACITY * size_of::<NativeFunctionTableEntry>();
        Self {
            entries: ak::ZeroedMemory::new(size, c"JS native function table"),
        }
    }

    fn as_ptr(&self) -> *const NativeFunctionTableEntry {
        self.entries.base().as_ptr().cast()
    }

    fn as_slice(&self) -> &[NativeFunctionTableEntry] {
        // SAFETY: The memory has room for `NATIVE_FUNCTION_TABLE_CAPACITY` entries for the life of `self`, and zeros are
        //         a valid entry: no function and the first function type.
        unsafe { ak::slice_from_raw_parts(self.as_ptr(), NATIVE_FUNCTION_TABLE_CAPACITY) }
    }

    fn as_mut_slice(&mut self) -> &mut [NativeFunctionTableEntry] {
        // SAFETY: As in `as_slice()`, and `&mut self` is exclusive.
        unsafe { ak::slice_from_raw_parts_mut(self.entries.base().as_ptr().cast(), NATIVE_FUNCTION_TABLE_CAPACITY) }
    }
}

/// The properties defined with Object::define_unimplemented_property, by the address of their object.
pub type UnimplementedPropertyMap =
    HashMap<Gc<Object>, HashSet<Utf16FlyString, foldhash::fast::RandomState>, foldhash::fast::RandomState>;

/// HostEnsureCanAddPrivateElement, which hosts that are web browsers may override.
pub type HostEnsureCanAddPrivateElement = fn(&Vm, &Object) -> ThrowCompletionOr<()>;

/// HostEnqueueFinalizationRegistryCleanupJob ( finalizationRegistry ), which hosts may override.
pub type HostEnqueueFinalizationRegistryCleanupJob = fn(&Vm, Gc<FinalizationRegistry>);

/// HostGetCodeForEval, which hosts may override.
pub type HostGetCodeForEval = fn(&Vm, &Object) -> Option<Gc<PrimitiveString>>;

/// HostEnsureCanCompileStrings ( calleeRealm, parameterStrings, bodyString, codeString, compilationType,
/// parameterArgs, bodyArg ), which hosts may override.
pub type HostEnsureCanCompileStrings = fn(
    &Vm,
    Gc<Realm>,
    &[Utf16String],
    Utf16View<'_>,
    Utf16View<'_>,
    CompilationType,
    &[Value],
    Value,
) -> ThrowCompletionOr<()>;

/// HostPromiseRejectionTracker ( promise, operation ), which hosts may override.
pub type HostPromiseRejectionTracker = fn(&Vm, Gc<Promise>, RejectionOperation);

/// HostCallJobCallback ( jobCallback, V, argumentsList ), which hosts may override.
pub type HostCallJobCallback = fn(&Vm, Gc<JobCallback>, Value, &[Value]) -> ThrowCompletionOr<Value>;

/// HostEnqueuePromiseJob ( job, realm ), which hosts may override.
pub type HostEnqueuePromiseJob = fn(&Vm, PromiseJob, Option<Gc<Realm>>);

/// HostMakeJobCallback ( callback ), which hosts may override.
pub type HostMakeJobCallback = fn(&Vm, Gc<FunctionObject>) -> Gc<JobCallback>;

/// Whether the host's promise job queue is empty, which the synchronous await fast path checks.
/// A JIT helper may only ask hosts that can answer without running code or allocating.
pub type HostPromiseJobQueueIsEmpty = fn(&Vm, FastPathCaller) -> bool;

/// HostSystemUTCEpochNanoseconds ( global ), which hosts may override.
pub type HostSystemUTCEpochNanoseconds = fn(&Vm, &Object) -> SignedBigInteger;

/// VM::host_unrecognized_date_string, which tells the host about a string that date parsing found no date in.
pub type HostUnrecognizedDateString = fn(&Vm, Utf16View<'_>);

/// Tells the host what a client of one of its consoles is about to print, with the log level and the printer
/// arguments, before the client's printer runs.
pub type HostConsoleWillPrint = for<'vm> fn(&'vm Vm, Gc<Console>, LogLevel, &PrinterArguments<'vm>);

/// VM::on_promise_unhandled_rejection and VM::on_promise_rejection_handled, which the default
/// HostPromiseRejectionTracker calls.
pub type PromiseRejectionCallback = fn(&Vm, Gc<Promise>);

/// VM::on_unimplemented_property_access, which [[GetOwnProperty]] calls for a missing property that was defined with
/// Object::define_unimplemented_property.
pub type OnUnimplementedPropertyAccess = fn(&Vm, &Object, &PropertyKey);

/// VM::host_realm_may_see_frames_of_realm: whether script of the first realm may see that code of the second realm
/// runs, which decides the frames in the stacks of errors of the first realm, and whether its functions show a caller
/// of the second realm. It is only asked about two different realms, and must not run JavaScript.
pub type HostRealmMaySeeFramesOfRealm = fn(&Vm, Gc<Realm>, Gc<Realm>) -> bool;

static STACK_FRAME_SYNTAX: AtomicU8 = AtomicU8::new(StackFrameSyntax::Indented as u8);
static NATIVE_FUNCTION_SOURCE_SYNTAX: AtomicU8 = AtomicU8::new(NativeFunctionSourceSyntax::SingleLine as u8);

/// How a VM is set up, which is fixed once it is created.
#[derive(Clone, Copy, Debug, Default)]
pub struct VmOptions {
    /// Makes the VM's heap the one GC::Heap::the() returns on this thread, so that the embedder's C++ cells are
    /// allocated from it.
    pub become_thread_default_heap: bool,
}

/// An execution context stack that VM::save_execution_context_stack() set aside, with the TypeErrorRealmScope that
/// was active on it.
struct SavedExecutionContextStack {
    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_in_untraced_type,
            reason = "a traced context below each entry holds its previous realm"
        )
    )]
    storage: Vec<ExecutionContextStackEntry>,
    length: usize,
    running_execution_context: *mut ExecutionContext,
    type_error_realm_override: Option<Gc<Realm>>,
    type_error_realm_override_depth: usize,
}

/// VM::for_each_execution_context_top_to_bottom() over any execution context stack, the live one or a saved one.
/// `stack_entry` returns the context at an index of the stack and the context that was running when it was pushed, or
/// None past the end of the stack. The walk asks for each entry when it gets there, so that a walk of the live stack
/// borrows it only for that moment.
fn for_each_execution_context_top_to_bottom_of(
    stack_length: usize,
    stack_entry: impl Fn(usize) -> Option<(NonNull<ExecutionContext>, *mut ExecutionContext)>,
    running_execution_context: *mut ExecutionContext,
    mut callback: impl FnMut(&ExecutionContext) -> ControlFlow<()>,
) {
    let mut stack_index = stack_length;
    let Some(mut context) = NonNull::new(running_execution_context) else {
        while stack_index > 0 {
            stack_index -= 1;
            let Some((context, _)) = stack_entry(stack_index) else {
                return;
            };
            // SAFETY: Contexts on the stack are live.
            if callback(unsafe { context.as_ref() }).is_break() {
                return;
            }
        }
        return;
    };
    loop {
        // SAFETY: Every context reachable from the running one is live.
        let context_ref = unsafe { context.as_ref() };
        if callback(context_ref).is_break() {
            return;
        }
        let next = match stack_index.checked_sub(1).and_then(&stack_entry) {
            Some((base_context, previous_running_context)) if base_context == context => {
                stack_index -= 1;
                previous_running_context
            }
            _ => context_ref.caller_frame.get(),
        };
        let Some(next) = NonNull::new(next) else {
            return;
        };
        context = next;
    }
}

pub(crate) fn default_host_promise_rejection_tracker(vm: &Vm, promise: Gc<Promise>, operation: RejectionOperation) {
    vm.promise_rejection_tracker(promise, operation);
}

pub(crate) fn default_host_enqueue_promise_job(vm: &Vm, job: PromiseJob, realm: Option<Gc<Realm>>) {
    vm.enqueue_promise_job(job, realm);
}

pub(crate) fn default_host_promise_job_queue_is_empty(vm: &Vm, _: FastPathCaller) -> bool {
    vm.job_queues().promise_jobs.borrow().is_empty()
}

// 2.3.1 HostSystemUTCEpochNanoseconds ( global ), https://tc39.es/proposal-temporal/#sec-hostsystemutcepochnanoseconds
pub(crate) fn default_host_system_utc_epoch_nanoseconds(_: &Vm, _: &Object) -> SignedBigInteger {
    use crate::runtime::temporal::instant::{NANOSECONDS_MAX_INSTANT, NANOSECONDS_MIN_INSTANT};

    // 1. Let ns be the approximate current UTC date and time, in nanoseconds since the epoch.
    // NB: Like AK::UnixDateTime::now().nanoseconds_since_epoch(), this saturates to the i64 range.
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or_else(
            |error| -(error.duration().as_nanos() as i128),
            |duration| duration.as_nanos() as i128,
        );
    let nanoseconds = SignedBigInteger::from(since_epoch.clamp(i128::from(i64::MIN), i128::from(i64::MAX)));

    // 2. Return the result of clamping ns between nsMinInstant and nsMaxInstant.
    nanoseconds.clamp(NANOSECONDS_MIN_INSTANT.clone(), NANOSECONDS_MAX_INSTANT.clone())
}

/// The VM's promise jobs, cleanup jobs, standalone timer tasks, pending async waits, and the objects kept alive for the
/// rest of the job, in a cell the VM roots.
#[repr(C)]
#[derive(Trace)]
pub struct JobQueues {
    header: CellHeader,
    promise_jobs: GcRefCell<VecDeque<PromiseJob>>,
    finalization_registry_cleanup_jobs: GcRefCell<Vec<Gc<FinalizationRegistry>>>,
    // Ephemerons must be visited during marking, not by the VM's root-gathering visitor.
    async_waits: GcRefCell<Vec<crate::runtime::async_wait::PendingWait>>,
    timeout_jobs: GcRefCell<Vec<crate::runtime::async_wait::TimeoutJob>>,
    /// The [[KeptAlive]] of the Agent Record, https://tc39.es/ecma262/#sec-agents
    kept_objects: GcRefCell<Vec<Value>>,
}

define_cell!(JobQueues, Other);

// 16.2.1.10 HostLoadImportedModule ( referrer, moduleRequest, hostDefined, payload ), https://tc39.es/ecma262/#sec-HostLoadImportedModule
/// HostLoadImportedModule, whose hostDefined is the cell LoadRequestedModules was given, or none for EMPTY.
pub type HostLoadImportedModule =
    fn(&Vm, ImportedModuleReferrer, &ModuleRequest, Option<NonNull<c_void>>, ImportedModulePayload);

/// HostGetImportMetaProperties, which returns the properties import.meta starts with.
pub type HostGetImportMetaProperties =
    for<'vm> fn(&'vm Vm, Gc<SourceTextModule>) -> MarkedVec<'vm, (PropertyKey, Value)>;

/// HostFinalizeImportMeta.
pub type HostFinalizeImportMeta = fn(&Vm, Gc<Object>, Gc<SourceTextModule>);

/// HostGetSupportedImportAttributes.
pub type HostGetSupportedImportAttributes = fn(&Vm) -> Vec<Utf16String>;

pub(crate) fn default_host_get_import_meta_properties(
    vm: &Vm,
    _: Gc<SourceTextModule>,
) -> MarkedVec<'_, (PropertyKey, Value)> {
    MarkedVec::new(vm)
}

pub(crate) fn default_host_finalize_import_meta(_: &Vm, _: Gc<Object>, _: Gc<SourceTextModule>) {}

pub(crate) fn default_host_get_supported_import_attributes(_: &Vm) -> Vec<Utf16String> {
    vec![Utf16String::from_utf8("type")]
}

/// A module the VM loaded.
#[derive(Clone, Trace)]
struct StoredModule {
    referrer: ImportedModuleReferrer,
    filename: String,
    module_type: String,
    module: Gc<Module>,
    has_once_started_linking: bool,
}

/// The modules the VM loaded, in a cell the VM roots.
#[repr(C)]
#[derive(Trace)]
pub struct LoadedModules {
    header: CellHeader,
    stored_modules: GcRefCell<Vec<StoredModule>>,
}

define_cell!(LoadedModules, Other);

/// An exception, and where in its source code the instruction that threw it is.
struct ThrowSite {
    value: Value,
    source_range: Option<SourceRange>,
}

/// HostResizeArrayBuffer, which hosts may override.
pub type HostResizeArrayBuffer = fn(&Vm, &ArrayBuffer, usize) -> ThrowCompletionOr<HandledByHost>;

/// HostGrowSharedArrayBuffer, which hosts may override.
pub type HostGrowSharedArrayBuffer = fn(&Vm, &ArrayBuffer, usize) -> ThrowCompletionOr<HandledByHost>;

// 25.1.3.8 HostResizeArrayBuffer ( buffer, newByteLength ), https://tc39.es/ecma262/#sec-hostresizearraybuffer
pub fn default_host_resize_array_buffer(
    vm: &Vm,
    buffer: &ArrayBuffer,
    new_byte_length: usize,
) -> ThrowCompletionOr<HandledByHost> {
    // The host-defined abstract operation HostResizeArrayBuffer takes arguments buffer (an ArrayBuffer) and
    // newByteLength (a non-negative integer) and returns either a normal completion containing either handled or
    // unhandled, or a throw completion. It gives the host an opportunity to perform implementation-defined resizing
    // of buffer. If the host chooses not to handle resizing of buffer, it may return unhandled for the default behaviour.

    // The implementation of HostResizeArrayBuffer must conform to the following requirements:
    // - The abstract operation does not detach buffer.
    // - If the abstract operation completes normally with handled, buffer.[[ArrayBufferByteLength]] is newByteLength.

    // The default implementation of HostResizeArrayBuffer is to return NormalCompletion(unhandled).

    if buffer.try_resize(vm, new_byte_length, ZeroFillNewBytes::Yes).is_err() {
        return vm.throw_completion(
            ErrorKind::RangeError,
            ErrorType::NotEnoughMemoryToAllocate,
            &[&new_byte_length],
        );
    }

    Ok(HandledByHost::Handled)
}

// 25.2.2.4 HostGrowSharedArrayBuffer ( buffer, newByteLength ), https://tc39.es/ecma262/#sec-hostgrowsharedarraybuffer
#[allow(clippy::unnecessary_wraps, reason = "the hook's type lets other hosts throw")]
pub fn default_host_grow_shared_array_buffer(_: &Vm, _: &ArrayBuffer, _: usize) -> ThrowCompletionOr<HandledByHost> {
    // The host-defined abstract operation HostGrowSharedArrayBuffer takes arguments buffer (a SharedArrayBuffer)
    // and newByteLength (a non-negative integer) and returns either a normal completion containing either handled
    // or unhandled, or a throw completion. It gives the host an opportunity to perform implementation-defined
    // growing of buffer. If the host chooses not to handle growing of buffer, it may return unhandled for the default behaviour.

    // The implementation of HostGrowSharedArrayBuffer must conform to the following requirements:
    // - If the abstract operation does not complete normally with unhandled, and newByteLength < the current byte length of the buffer or newByteLength > buffer.[[ArrayBufferMaxByteLength]], throw a RangeError exception.
    // - Let AR be the Agent Record of the surrounding agent. Let isLittleEndian be AR.[[LittleEndian]]. If the abstract operation completes normally with handled, a WriteSharedMemory or ReadModifyWriteSharedMemory event whose [[Order]] is seq-cst, [[Payload]] is NumericToRawBytes(biguint64, newByteLength, isLittleEndian), [[Block]] is buffer.[[ArrayBufferByteLengthData]], [[ByteIndex]] is 0, and [[ElementSize]] is 8 is added to the surrounding agent's candidate execution such that racing calls to SharedArrayBuffer.prototype.grow ( newLength ) are not "lost", i.e. silently do nothing.

    // The default implementation of HostGrowSharedArrayBuffer is to return NormalCompletion(unhandled).
    Ok(HandledByHost::Unhandled)
}

// 1 HostGetCodeForEval ( argument ), https://tc39.es/proposal-dynamic-code-brand-checks/#sec-hostgetcodeforeval
pub(crate) fn default_host_get_code_for_eval(_: &Vm, _: &Object) -> Option<Gc<PrimitiveString>> {
    // The host-defined abstract operation HostGetCodeForEval takes argument argument (an Object) and returns a
    // String or NO-CODE. It allows host environments to return a String of code from argument to be used by eval,
    // rather than eval returning argument.
    //
    // argument represents the Object to be checked for code.
    //
    // The default implementation of HostGetCodeForEval is to return NO-CODE.
    None
}

// 2 HostEnsureCanCompileStrings ( calleeRealm, parameterStrings, bodyString, codeString, compilationType, parameterArgs, bodyArg ), https://tc39.es/proposal-dynamic-code-brand-checks/#sec-hostensurecancompilestrings
#[allow(clippy::too_many_arguments, reason = "the hook takes the spec's arguments")]
#[allow(clippy::unnecessary_wraps, reason = "the hook's type lets other hosts throw")]
pub(crate) fn default_host_ensure_can_compile_strings(
    _: &Vm,
    _: Gc<Realm>,
    _: &[Utf16String],
    _: Utf16View<'_>,
    _: Utf16View<'_>,
    _: CompilationType,
    _: &[Value],
    _: Value,
) -> ThrowCompletionOr<()> {
    // The host-defined abstract operation HostEnsureCanCompileStrings takes arguments calleeRealm (a Realm Record),
    // parameterStrings (a List of Strings), bodyString (a String), and direct (a Boolean) and returns either a normal
    // completion containing unused or a throw completion.
    //
    // It allows host environments to block certain ECMAScript functions which allow developers to compile strings into ECMAScript code.
    // An implementation of HostEnsureCanCompileStrings must conform to the following requirements:
    //   - If the returned Completion Record is a normal completion, it must be a normal completion containing unused.
    // The default implementation of HostEnsureCanCompileStrings is to return NormalCompletion(unused).
    Ok(())
}

#[allow(clippy::unnecessary_wraps, reason = "the hook's type lets other hosts throw")]
pub(crate) fn default_host_ensure_can_add_private_element(_: &Vm, _: &Object) -> ThrowCompletionOr<()> {
    // The host-defined abstract operation HostEnsureCanAddPrivateElement takes argument O (an Object)
    // and returns either a normal completion containing unused or a throw completion.
    // It allows host environments to prevent the addition of private elements to particular host-defined exotic objects.
    // An implementation of HostEnsureCanAddPrivateElement must conform to the following requirements:
    // - If O is not a host-defined exotic object, this abstract operation must return NormalCompletion(unused) and perform no other steps.
    // - Any two calls of this abstract operation with the same argument must return the same kind of Completion Record.
    // The default implementation of HostEnsureCanAddPrivateElement is to return NormalCompletion(unused).
    Ok(())

    // This abstract operation is only invoked by ECMAScript hosts that are web browsers.
    // NOTE: Since LibJS has no way of knowing whether the current environment is a browser we always
    //       call HostEnsureCanAddPrivateElement when needed.
}

pub(crate) fn default_host_unrecognized_date_string(_: &Vm, _: Utf16View<'_>) {}

fn default_host_console_will_print(_: &Vm, _: Gc<Console>, _: LogLevel, _: &PrinterArguments<'_>) {}

// 9.10.4.1 HostEnqueueFinalizationRegistryCleanupJob ( finalizationRegistry ), https://tc39.es/ecma262/#sec-host-cleanup-finalization-registry
pub(crate) fn default_host_enqueue_finalization_registry_cleanup_job(
    vm: &Vm,
    finalization_registry: Gc<FinalizationRegistry>,
) {
    vm.enqueue_finalization_registry_cleanup_job(finalization_registry);
}

/// A thread that runs a VM should have a stack of at least this size, as JS::VM::MINIMUM_THREAD_STACK_SIZE in
/// LibJS/Runtime/VM.h says.
pub const MINIMUM_THREAD_STACK_SIZE: usize = 8 * 1024 * 1024;

pub const STRING_TO_ATOM_CACHE_SIZE: usize = 256;
pub const CHARACTERS_TO_ATOM_CACHE_SIZE: usize = 256;
pub const KEY_CONCATENATION_CACHE_SIZE: usize = 256;
pub const FLY_STRING_CACHE_SIZE: usize = 1024;
pub const NUMERIC_STRING_CACHE_SIZE: usize = 1000;
pub const LARGE_NUMERIC_STRING_CACHE_SIZE: usize = 1024;
const SINGLE_LATIN1_CHARACTER_STRING_COUNT: usize = 256;

/// Remembers the property key of a string that is not stored as a fly string.
#[derive(Default)]
pub struct StringToAtomCacheEntry {
    pub string: Option<Gc<PrimitiveString>>,
    pub atom: Option<Utf16FlyString>,
}

/// Remembers the fly string of an ASCII string that became a property key before it had storage, for the next
/// string with the same characters (see PrimitiveString::fly_string()).
#[derive(Default)]
pub struct CharactersToAtomCacheEntry {
    /// The hash of the characters that were looked up here without being found, if no lookup since then found
    /// `fly_string`. Characters only replace `fly_string` with theirs the second time in a row, so that keys that are
    /// only used once leave it alone.
    pub missed_hash: u64,
    pub fly_string: Option<Utf16FlyString>,
}

/// Remembers the string that the concatenation of the strings `lhs` and `rhs` made when it became a property key (see
/// RopeString::remember_key_concatenations()) or the name of a bound function, so that JIT code takes that string for
/// a later concatenation of the same two strings, and binding for the name of a later function. Also remembers the
/// result of wrapping a string tag in "[object " and "]", keyed by the empty value and the tag. The empty value can
/// never match a string. All three words are zero in an unused entry. JIT code finds entries by a shift, so their
/// size is a power of two (see RuntimeLayout::key_concatenation_cache).
#[repr(align(32))]
pub struct KeyConcatenationCacheEntry {
    pub lhs: Cell<u64>,
    pub rhs: Cell<u64>,
    pub string: Cell<u64>,
}

const _: () = assert!(size_of::<KeyConcatenationCacheEntry>().is_power_of_two());

/// Where the VM's cache of the concatenations that became property keys has the concatenation of the string values
/// `lhs` and `rhs`, if it has it. JIT code computes the same index.
fn key_concatenation_cache_index(lhs: u64, rhs: u64) -> usize {
    (((lhs >> 4) ^ (rhs >> 4).wrapping_mul(33)) as usize) & (KEY_CONCATENATION_CACHE_SIZE - 1)
}

/// The source, search string, replacement and result of a literal string replacement.
/// All four references are weak. Discard them on every collection, before cells can
/// move or their storage can be reused.
#[derive(Default)]
pub(crate) struct StringReplacementSlot {
    pub(crate) key: Cell<[u32; 3]>,
    pub(crate) result: NullableMember<PrimitiveString>,
}

const _: () = assert!(size_of::<StringReplacementSlot>() == 16);

impl StringReplacementSlot {
    pub(crate) fn compressed_key(strings: [Gc<PrimitiveString>; 3]) -> [u32; 3] {
        strings.map(|string| Member::new(string).compressed())
    }
}

// SAFETY: The VM clears all slots in remove_dead_strings_from_weak_caches().
unsafe impl crate::gc::weak::SweptAfterCollection for StringReplacementSlot {}

pub struct NumericStringCacheEntry {
    pub number: Cell<u64>,
    pub string: Cell<Option<Gc<PrimitiveString>>>,
}

#[derive(Trace)]
#[allow(non_snake_case)]
pub struct CachedStrings {
    pub number: Gc<PrimitiveString>,
    pub undefined: Gc<PrimitiveString>,
    pub object: Gc<PrimitiveString>,
    pub string: Gc<PrimitiveString>,
    pub symbol: Gc<PrimitiveString>,
    pub boolean: Gc<PrimitiveString>,
    pub bigint: Gc<PrimitiveString>,
    pub function: Gc<PrimitiveString>,
    pub fulfilled: Gc<PrimitiveString>,
    pub rejected: Gc<PrimitiveString>,
    pub object_Object: Gc<PrimitiveString>,
    pub object_Undefined: Gc<PrimitiveString>,
    pub object_Null: Gc<PrimitiveString>,
    pub object_String: Gc<PrimitiveString>,
    pub object_Number: Gc<PrimitiveString>,
    pub object_Boolean: Gc<PrimitiveString>,
    /// What the names of bound functions start with.
    pub bound: Gc<PrimitiveString>,
}

macro_rules! define_well_known_symbols {
    ($(($symbol_name:ident, $snake_name:ident),)*) => {
        #[derive(Trace)]
        pub struct WellKnownSymbols {
            $(pub $snake_name: Gc<Symbol>,)*
        }

        impl WellKnownSymbols {
            fn create(vm: &Vm) -> Self {
                let symbols = Self {
                    $($snake_name: Symbol::create(
                        vm,
                        Some(Utf16String::from_utf8(concat!("Symbol.", stringify!($symbol_name)))),
                        symbol::Kind::Unique,
                    ),)*
                };
                $(symbols.$snake_name.set_well_known_symbol(symbol::WellKnownSymbol::$snake_name);)*
                symbols
            }

            pub fn get(&self, symbol: symbol::WellKnownSymbol) -> Gc<Symbol> {
                match symbol {
                    $(symbol::WellKnownSymbol::$snake_name => self.$snake_name,)*
                }
            }
        }
    };
}

enumerate_well_known_symbols!(define_well_known_symbols);

/// The virtual machine the interpreter runs on. The interpreter reads and writes the head directly.
#[repr(C)]
pub struct Vm {
    pub head: VmHead,
    /// The lowest native stack address JIT code runs at, JIT_NATIVE_STACK_HEADROOM above the native stack limit.
    /// Below it, JIT code leaves calls to the interpreter, which runs JavaScript on its own stack, so that the code
    /// running after a stack overflow (catch blocks and the native functions they call) does not overflow again.
    /// Atomic since request_interrupt() raises it past every stack pointer from any thread, which sends JIT code that
    /// is entered from then on to the interpreter without JIT code ever having to check for that.
    pub jit_native_stack_limit: AtomicUsize,
    /// Set once script on this VM has to stop for good (see request_interrupt()). Any thread may set it.
    interrupt_requested: AtomicBool,
    /// This agent's node in the WaiterLists, which Atomics.wait() and memory.atomic.wait sleep on.
    agent_waiter: Arc<AgentWaiter>,
    pub(crate) async_wait_agent: std::sync::OnceLock<Arc<crate::runtime::async_wait::AsyncWaitAgent>>,
    pub(crate) next_async_wait_id: Cell<u64>,
    /// The tables `VmHead::dispatch_tables` points to.
    pub(crate) own_dispatch_tables: VmDispatchTables,
    /// The word that stops the WebAssembly code of this VM's agent (see set_wasm_stack_limit_word()), if it has any.
    /// The lock keeps the word from going away during an interrupt.
    wasm_stack_limit_word: Mutex<*const AtomicU64>,
    heap: OnceCell<Heap>,
    _interpreter_stack_memory: InterpreterStackMemory,
    /// The storage of the execution context stack, whose length is its capacity. The head points into it and knows
    /// which of its entries are on the stack.
    execution_context_stack_storage: RefCell<Vec<ExecutionContextStackEntry>>,
    /// All NATIVE_FUNCTION_TABLE_CAPACITY entries, of which the first native_function_count are registered. The rest
    /// have no function.
    native_function_table: RefCell<NativeFunctionTableMemory>,
    native_function_count: Cell<u32>,
    /// The index of each function in the native function table, by its address and type.
    native_function_indices: RefCell<HashMap<(usize, u32), u32>>,
    /// The indexed property dictionaries of the ECMAScript function objects that have one. Those objects have no
    /// pointer to their indexed elements (see `EcmascriptFunctionFields`), and hardly any of them has indexed
    /// properties. The objects trace their dictionary cells.
    pub(crate) function_indexed_dictionaries:
        RefCell<HashMap<Gc<Object>, Gc<IndexedDictionary>, foldhash::fast::RandomState>>,
    roots: RootSet,

    /// The fly strings of short ASCII strings that became property keys before they had storage, found by a hash of
    /// their characters. Every collection empties this cache, so that it keeps no fly string alive for long.
    characters_to_atom_cache: RefCell<Box<[CharactersToAtomCacheEntry; CHARACTERS_TO_ATOM_CACHE_SIZE]>>,
    /// The strings in this cache are weak: every collection empties it.
    key_concatenation_cache: Box<[KeyConcatenationCacheEntry; KEY_CONCATENATION_CACHE_SIZE]>,
    /// The strings in these two caches are weak: the sweep callback drops the ones that die.
    string_to_atom_cache: RefCell<Box<[StringToAtomCacheEntry; STRING_TO_ATOM_CACHE_SIZE]>>,
    fly_string_cache: Box<[Cell<Option<Gc<PrimitiveString>>>; FLY_STRING_CACHE_SIZE]>,
    numeric_string_cache: Box<[Cell<Option<Gc<PrimitiveString>>>; NUMERIC_STRING_CACHE_SIZE]>,
    large_numeric_string_cache: Box<[NumericStringCacheEntry; LARGE_NUMERIC_STRING_CACHE_SIZE]>,
    /// The interned PrimitiveString of each Utf16FlyString, by its raw identity, see PrimitiveString::is_interned().
    /// The strings are weak: the sweep callback drops the ones that die.
    interned_strings: RefCell<HashMap<usize, Gc<PrimitiveString>, foldhash::fast::RandomState>>,
    json_parse_cache: JsonParseCache,
    regex_cache: RegexCache,
    json_stringify_cache: JsonStringifyCache,
    empty_string: OnceCell<Gc<PrimitiveString>>,
    empty_realm: OnceCell<Gc<Realm>>,
    error_data_cell_without_frames: OnceCell<Gc<ErrorDataCell>>,
    cached_strings: OnceCell<CachedStrings>,
    single_latin1_character_strings: OnceCell<[Gc<PrimitiveString>; SINGLE_LATIN1_CHARACTER_STRING_COUNT]>,
    well_known_symbols: OnceCell<WellKnownSymbols>,
    /// What unwinds script after an interrupt (see request_interrupt()). Nothing can allocate it at that point, and
    /// script never gets to see it.
    interrupt_exception: OnceCell<Gc<Symbol>>,
    global_symbol_registry: OnceCell<Gc<GlobalSymbolRegistry>>,

    /// The executables whose inline caches the sweep callback prunes. The list is weak: the callback drops the
    /// executables that die.
    executables: RefCell<Vec<Gc<Executable>>>,
    static_property_lookup_caches: StaticPropertyLookupCaches,
    keyed_property_lookup_cache: KeyedPropertyLookupCache,
    prototype_transition_cache: Box<PrototypeTransitionCache>,
    descriptor_field_cache: DescriptorFieldCache,
    from_entries_shapes: [Cell<Option<ShapeKey>>; 8],
    construct_shape_cache: Box<ConstructShapeCache>,
    /// The writable own data properties that stores change and the properties they add, by shape and name.
    keyed_property_store_cache: KeyedPropertyLookupCache,
    host_ensure_can_add_private_element: Cell<HostEnsureCanAddPrivateElement>,
    host_get_code_for_eval: Cell<HostGetCodeForEval>,
    host_ensure_can_compile_strings: Cell<HostEnsureCanCompileStrings>,
    host_promise_rejection_tracker: Cell<HostPromiseRejectionTracker>,
    host_call_job_callback: Cell<HostCallJobCallback>,
    host_enqueue_finalization_registry_cleanup_job: Cell<HostEnqueueFinalizationRegistryCleanupJob>,
    host_enqueue_promise_job: Cell<HostEnqueuePromiseJob>,
    host_make_job_callback: Cell<HostMakeJobCallback>,
    host_promise_job_queue_is_empty: Cell<HostPromiseJobQueueIsEmpty>,
    host_system_utc_epoch_nanoseconds: Cell<HostSystemUTCEpochNanoseconds>,
    host_unrecognized_date_string: Cell<HostUnrecognizedDateString>,
    host_console_will_print: Cell<HostConsoleWillPrint>,
    on_promise_unhandled_rejection: Cell<Option<PromiseRejectionCallback>>,
    on_promise_rejection_handled: Cell<Option<PromiseRejectionCallback>>,
    job_queues: OnceCell<Gc<JobQueues>>,
    /// How many run_executable() calls are running: the outermost one runs the promise jobs its code queued.
    run_executable_depth: Cell<u32>,
    running_promise_jobs: Cell<bool>,
    /// Whether the embedder calls clear_kept_objects() itself.
    embedder_clears_kept_objects: Cell<bool>,
    /// The cells that hold others weakly, LibGC's list of weak containers. The list is weak: the sweep callback drops
    /// the containers that die, and has the others forget the cells that died.
    weak_containers: RefCell<Vec<WeakContainer>>,
    /// The finalization registries whose targets died in the collection in progress, which are handed to
    /// HostEnqueueFinalizationRegistryCleanupJob once it is over.
    finalization_registries_with_dead_cells: GcRefCell<VecDeque<Gc<FinalizationRegistry>>>,
    host_resize_array_buffer: Cell<HostResizeArrayBuffer>,
    host_grow_shared_array_buffer: Cell<HostGrowSharedArrayBuffer>,
    host_load_imported_module: Cell<HostLoadImportedModule>,
    host_get_import_meta_properties: Cell<HostGetImportMetaProperties>,
    host_finalize_import_meta: Cell<HostFinalizeImportMeta>,
    host_get_supported_import_attributes: Cell<HostGetSupportedImportAttributes>,
    dynamic_imports_allowed: Cell<bool>,
    /// Whether errors keep at least LONG_STACK_TRACE_FRAME_COUNT frames, for a debugger that lists them, even when
    /// Error.stackTraceLimit is not a number. Their stack strings and script-visible frames stay as without it.
    keeps_long_stack_traces: Cell<bool>,
    loaded_modules: OnceCell<Gc<LoadedModules>>,
    module_execution_depth: Cell<u32>,
    module_async_evaluation_count: Cell<u64>, // [[ModuleAsyncEvaluationCount]]
    /// The id the next PrivateEnvironment gives its names. It starts at one such that 0 can be invalid / default
    /// initialized.
    /// What the native accessors of the VM make their functions from (see NativeAccessor).
    native_accessor_records: NativeAccessorRecords,
    /// The descriptor array of each static property table that the shape of an object has had, by the address of the
    /// table.
    static_descriptors: GcRefCell<StaticDescriptors>,
    /// The fly strings of the string literals that static_property_key() made keys of, by the address and length of
    /// each literal.
    static_property_names: RefCell<HashMap<(usize, usize), Utf16FlyString, foldhash::fast::RandomState>>,
    /// The debugger, which the head points to while it is attached.
    debugger: RefCell<Option<Box<Debugger>>>,
    /// The last exception thrown, and where. A thrown value that is not an Error carries no location of its own, and
    /// its frames are gone by the time the embedder reports it.
    last_throw: RefCell<Option<ThrowSite>>,
    /// The properties defined with Object::define_unimplemented_property. The objects are weak: the sweep callback
    /// forgets the ones that die.
    unimplemented_properties: RefCell<UnimplementedPropertyMap>,
    on_unimplemented_property_access: Cell<Option<OnUnimplementedPropertyAccess>>,
    host_realm_may_see_frames_of_realm: Cell<Option<HostRealmMaySeeFramesOfRealm>>,

    options: VmOptions,
    embedder: Cell<Option<Embedder>>,
    agent: Cell<AgentRecord>,
    /// The data of the surrounding agent that an embedder written in Rust keeps, which the VM keeps alive.
    agent_data: ForeignCellSlot,
    /// How Error.prototype.stack writes its frames, and how Function.prototype.toString writes a built-in function:
    /// the embedder's choice, since scripts read both to tell engines apart.
    saved_execution_context_stacks: RefCell<Vec<SavedExecutionContextStack>>,
    host_classes: RefCell<HostClassRegistry>,
    pub jit: JitState,
    pub code_flushing: CodeFlushing,
    string_replacements: OnceCell<Box<[StringReplacementSlot]>>,
}

const _: () = assert!(core::mem::offset_of!(Vm, head) == 0);

/// How much native stack JIT code leaves to the code that runs after it overflows the stack (see
/// Vm::jit_native_stack_limit). Recursing in JIT code uses the native stack, unlike the interpreter, and catch blocks
/// that call native functions near the native stack limit would otherwise overflow again, once per frame they unwind.
const JIT_NATIVE_STACK_HEADROOM: usize = 4 * VM_STACK_SPACE_LIMIT as usize;

impl Vm {
    pub fn create() -> Box<Vm> {
        Self::create_with(VmOptions::default())
    }

    pub fn create_with(options: VmOptions) -> Box<Vm> {
        let mut storage = Box::<Vm>::new_uninit();
        // SAFETY: The box is storage for a Vm, and the VM stays in it until the box drops it.
        unsafe { Self::create_at(storage.as_mut_ptr(), options) };
        // SAFETY: create_at() constructed the VM in the box.
        unsafe { storage.assume_init() }
    }

    /// Constructs a VM in `storage`, its final address: the heap calls back into the VM there, and cells such as
    /// WeakRefs point into it.
    ///
    /// # Safety
    ///
    /// `storage` must be valid for writes of a Vm and aligned for one. The VM must stay there until it is dropped in
    /// place, which only the thread that constructed it may do.
    pub unsafe fn create_at(storage: *mut Vm, options: VmOptions) {
        // NB: Initializes the region cell pointers are relative to.
        let heap_region_base = capi::gc_heap_region_base();
        let primitive_storage_cage_base = crate::runtime::array_buffer::primitive_storage_cage_base();
        // NB: Hands the interpreter the mask of the cage before it runs any code.
        crate::gc::primitive_storage::cage_offset_mask();
        let interpreter_stack_memory = InterpreterStackMemory::allocate();
        let native_function_table = NativeFunctionTableMemory::allocate();
        #[cfg_attr(
            ladybird_gc_lints,
            expect(
                gc_container_on_stack,
                reason = "a traced context below each entry holds its previous realm"
            )
        )]
        let mut execution_context_stack_storage = Vec::new();
        let vm = Vm {
            head: VmHead {
                running_execution_context: Cell::new(core::ptr::null_mut()),
                interpreter_stack: interpreter_stack_memory.initial_state(),
                stack_base: Cell::new(0),
                native_stack_limit: Cell::new(0),
                execution_generation: Cell::new(0),
                primitive_storage_cage_base: Cell::new(primitive_storage_cage_base),
                heap_region_base: Cell::new(heap_region_base),
                // SAFETY: LibGC sets up the card table before any heap and never moves it.
                card_table: Cell::new(unsafe { libgc_api::capi::gc_card_table }),
                native_function_table_data: Cell::new(native_function_table.as_ptr()),
                debugger: Cell::new(core::ptr::null_mut()),
                execution_context_stack_entries: Cell::new(Vec::<ExecutionContextStackEntry>::as_mut_ptr(
                    &mut execution_context_stack_storage,
                )),
                execution_context_stack_length: Cell::new(0),
                execution_context_stack_capacity: Cell::new(0),
                type_error_realm_override: Cell::new(None),
                type_error_realm_override_depth: Cell::new(0),
                dispatch_tables: [const { Cell::new(core::ptr::null()) }; DISPATCH_TABLE_COUNT],
                current_realm: Cell::new(None),
                utf16_static_string_data: ak::static_string_data_address(),
            },
            jit_native_stack_limit: AtomicUsize::new(0),
            interrupt_requested: AtomicBool::new(false),
            agent_waiter: AgentWaiter::new(),
            async_wait_agent: std::sync::OnceLock::new(),
            next_async_wait_id: Cell::new(1),
            own_dispatch_tables: VmDispatchTables::new(),
            wasm_stack_limit_word: Mutex::new(core::ptr::null()),
            heap: OnceCell::new(),
            _interpreter_stack_memory: interpreter_stack_memory,
            execution_context_stack_storage: RefCell::new(execution_context_stack_storage),
            native_function_table: RefCell::new(native_function_table),
            native_function_count: Cell::new(0),
            native_function_indices: RefCell::new(HashMap::new()),
            function_indexed_dictionaries: RefCell::default(),
            roots: RootSet::default(),
            string_to_atom_cache: RefCell::new(Box::new(core::array::from_fn(|_| StringToAtomCacheEntry::default()))),
            characters_to_atom_cache: RefCell::new(Box::new(core::array::from_fn(|_| {
                CharactersToAtomCacheEntry::default()
            }))),
            key_concatenation_cache: Box::new(
                [const {
                    KeyConcatenationCacheEntry {
                        lhs: Cell::new(0),
                        rhs: Cell::new(0),
                        string: Cell::new(0),
                    }
                }; KEY_CONCATENATION_CACHE_SIZE],
            ),
            fly_string_cache: Box::new([const { Cell::new(None) }; FLY_STRING_CACHE_SIZE]),
            numeric_string_cache: Box::new([const { Cell::new(None) }; NUMERIC_STRING_CACHE_SIZE]),
            large_numeric_string_cache: Box::new(
                [const {
                    NumericStringCacheEntry {
                        number: Cell::new(0),
                        string: Cell::new(None),
                    }
                }; LARGE_NUMERIC_STRING_CACHE_SIZE],
            ),
            interned_strings: RefCell::default(),
            json_parse_cache: JsonParseCache::default(),
            regex_cache: RegexCache::default(),
            json_stringify_cache: JsonStringifyCache::new(),
            empty_string: OnceCell::new(),
            empty_realm: OnceCell::new(),
            error_data_cell_without_frames: OnceCell::new(),
            cached_strings: OnceCell::new(),
            single_latin1_character_strings: OnceCell::new(),
            well_known_symbols: OnceCell::new(),
            interrupt_exception: OnceCell::new(),
            global_symbol_registry: OnceCell::new(),
            executables: RefCell::new(Vec::new()),
            static_property_lookup_caches: StaticPropertyLookupCaches::new(),
            keyed_property_lookup_cache: KeyedPropertyLookupCache::new(),
            prototype_transition_cache: Box::new(PrototypeTransitionCache::new()),
            descriptor_field_cache: DescriptorFieldCache::default(),
            from_entries_shapes: Default::default(),
            construct_shape_cache: Box::new(ConstructShapeCache::new()),
            keyed_property_store_cache: KeyedPropertyLookupCache::new(),
            host_ensure_can_add_private_element: Cell::new(default_host_ensure_can_add_private_element),
            host_get_code_for_eval: Cell::new(default_host_get_code_for_eval),
            host_ensure_can_compile_strings: Cell::new(default_host_ensure_can_compile_strings),
            host_promise_rejection_tracker: Cell::new(default_host_promise_rejection_tracker),
            host_call_job_callback: Cell::new(call_job_callback),
            host_enqueue_finalization_registry_cleanup_job: Cell::new(
                default_host_enqueue_finalization_registry_cleanup_job,
            ),
            host_enqueue_promise_job: Cell::new(default_host_enqueue_promise_job),
            host_make_job_callback: Cell::new(make_job_callback),
            host_promise_job_queue_is_empty: Cell::new(default_host_promise_job_queue_is_empty),
            host_system_utc_epoch_nanoseconds: Cell::new(default_host_system_utc_epoch_nanoseconds),
            host_unrecognized_date_string: Cell::new(default_host_unrecognized_date_string),
            host_console_will_print: Cell::new(default_host_console_will_print),
            on_promise_unhandled_rejection: Cell::new(None),
            on_promise_rejection_handled: Cell::new(None),
            job_queues: OnceCell::new(),
            run_executable_depth: Cell::new(0),
            running_promise_jobs: Cell::new(false),
            embedder_clears_kept_objects: Cell::new(false),
            weak_containers: RefCell::new(Vec::new()),
            finalization_registries_with_dead_cells: GcRefCell::new(VecDeque::new()),
            host_resize_array_buffer: Cell::new(default_host_resize_array_buffer),
            host_grow_shared_array_buffer: Cell::new(default_host_grow_shared_array_buffer),
            host_load_imported_module: Cell::new(Vm::load_imported_module),
            host_get_import_meta_properties: Cell::new(default_host_get_import_meta_properties),
            host_finalize_import_meta: Cell::new(default_host_finalize_import_meta),
            host_get_supported_import_attributes: Cell::new(default_host_get_supported_import_attributes),
            dynamic_imports_allowed: Cell::new(false),
            keeps_long_stack_traces: Cell::new(false),
            loaded_modules: OnceCell::new(),
            module_execution_depth: Cell::new(0),
            module_async_evaluation_count: Cell::new(0),
            native_accessor_records: NativeAccessorRecords::default(),
            static_descriptors: GcRefCell::new(StaticDescriptors::default()),
            static_property_names: RefCell::default(),
            debugger: RefCell::new(None),
            last_throw: RefCell::new(None),
            unimplemented_properties: RefCell::new(HashMap::default()),
            on_unimplemented_property_access: Cell::new(None),
            host_realm_may_see_frames_of_realm: Cell::new(None),
            options,
            embedder: Cell::new(None),
            agent: Cell::new(AgentRecord::default()),
            agent_data: ForeignCellSlot::empty(),
            saved_execution_context_stacks: RefCell::new(Vec::new()),
            host_classes: RefCell::new(HostClassRegistry::default()),
            jit: JitState::new(JitOptions::from_environment()),
            code_flushing: CodeFlushing::new(CodeFlushingOptions::from_environment()),
            string_replacements: OnceCell::new(),
        };
        // SAFETY: The caller provides storage for a Vm.
        unsafe { storage.write(vm) };
        // SAFETY: The VM was just written there.
        let vm = unsafe { &*storage };
        vm.update_dispatch_tables();
        if options.become_thread_default_heap {
            libregex_rust::vm::set_interrupt_flag_of_this_thread(&raw const vm.interrupt_requested);
            VM_OF_THIS_THREAD.set(storage.cast_const());
        }
        let context = storage.cast();
        // SAFETY: The VM stays at this address until it is dropped, and it destroys the heap before anything else.
        let heap = unsafe { Heap::new(gather_roots, context, options.become_thread_default_heap) };
        // SAFETY: As above.
        unsafe { heap.register_sweep_callback(sweep, context) };
        // SAFETY: As above.
        unsafe { heap.register_before_timer_collection_callback(install_finished_compiles, context) };
        vm.head.stack_base.set(heap.stack_bounds().0);
        vm.head
            .native_stack_limit
            .set(heap.stack_bounds().0 + VM_STACK_SPACE_LIMIT as usize);
        vm.jit_native_stack_limit.store(
            vm.head.native_stack_limit.get() + JIT_NATIVE_STACK_HEADROOM,
            Ordering::Relaxed,
        );
        if vm.heap.set(heap).is_err() {
            unreachable!("the heap is created once");
        }
        vm.allocate_preallocated_strings_and_symbols();
    }

    fn allocate_preallocated_strings_and_symbols(&self) {
        // NB: The empty and single Latin-1 character strings are interned without being in the table of interned
        //     strings, since every way to create one of them returns these.
        let allocate_interned_string = |string: Utf16String| {
            let string = self.heap().allocate(|_| PrimitiveString::new(string));
            string.set_interned();
            string
        };

        let _ = self.empty_string.set(allocate_interned_string(Utf16String::default()));
        let _ = self
            .error_data_cell_without_frames
            .set(ErrorDataCell::without_frames(self));

        let _ = self
            .single_latin1_character_strings
            .set(core::array::from_fn(|character| {
                allocate_interned_string(Utf16String::from_latin1(&[character as u8]))
            }));

        let create_interned = |string: &str| PrimitiveString::create_interned(self, &Utf16FlyString::from_utf8(string));
        let _ = self.cached_strings.set(CachedStrings {
            number: create_interned("number"),
            undefined: create_interned("undefined"),
            object: create_interned("object"),
            string: create_interned("string"),
            symbol: create_interned("symbol"),
            boolean: create_interned("boolean"),
            bigint: create_interned("bigint"),
            function: create_interned("function"),
            fulfilled: create_interned("fulfilled"),
            rejected: create_interned("rejected"),
            object_Object: create_interned("[object Object]"),
            object_Undefined: create_interned("[object Undefined]"),
            object_Null: create_interned("[object Null]"),
            object_String: create_interned("[object String]"),
            object_Number: create_interned("[object Number]"),
            object_Boolean: create_interned("[object Boolean]"),
            bound: create_interned("bound "),
        });

        let _ = self.well_known_symbols.set(WellKnownSymbols::create(self));
        let _ = self.interrupt_exception.set(Symbol::create(
            self,
            Some(Utf16String::from_utf8("interrupt")),
            symbol::Kind::Unique,
        ));
        let _ = self.global_symbol_registry.set(GlobalSymbolRegistry::create(self));
        let _ = self.job_queues.set(self.heap().allocate(|_| JobQueues {
            header: CellHeader::for_class(JobQueues::CLASS),
            promise_jobs: GcRefCell::new(VecDeque::new()),
            finalization_registry_cleanup_jobs: GcRefCell::new(Vec::new()),
            async_waits: GcRefCell::new(Vec::new()),
            timeout_jobs: GcRefCell::new(Vec::new()),
            kept_objects: GcRefCell::new(Vec::new()),
        }));
        let _ = self.loaded_modules.set(self.heap().allocate(|_| LoadedModules {
            header: CellHeader::for_class(LoadedModules::CLASS),
            stored_modules: GcRefCell::new(Vec::new()),
        }));
    }

    #[inline]
    pub fn heap(&self) -> &Heap {
        self.heap.get().expect("the VM has a heap")
    }

    /// The heap, unless the VM let go of it, as it does while the heap is destroyed.
    pub fn heap_if_held(&self) -> Option<&Heap> {
        self.heap.get()
    }

    pub fn interpreter_stack(&self) -> &InterpreterStack {
        &self.head.interpreter_stack
    }

    #[inline]
    pub fn running_execution_context(&self) -> Option<NonNull<ExecutionContext>> {
        NonNull::new(self.head.running_execution_context.get())
    }

    /// The Realm of the running execution context.
    #[inline]
    pub fn current_realm(&self) -> Option<Gc<Realm>> {
        self.head.current_realm.get()
    }

    /// Whether `function` runs in the current realm. Only calls of such functions may enter their frame inline (see
    /// `VmHead::current_realm`).
    pub fn is_in_current_realm(&self, function: Gc<FunctionObject>) -> bool {
        function.function_realm() == self.current_realm()
    }

    /// Whether so little of the native stack is left that running more JavaScript could overflow it.
    pub fn did_reach_stack_space_limit(&self) -> bool {
        let marker = 0u8;
        let current = core::ptr::from_ref(&marker) as usize;
        current < self.head.native_stack_limit.get()
    }

    /// The address below which did_reach_stack_space_limit().
    pub fn native_stack_limit(&self) -> usize {
        self.head.native_stack_limit.get()
    }

    pub fn did_reach_jit_native_stack_limit(&self) -> bool {
        let marker = 0u8;
        let current = core::ptr::from_ref(&marker) as usize;
        current < self.jit_native_stack_limit.load(Ordering::Relaxed)
    }

    /// Stops script on this VM for good. This and interrupt_requested() are the only methods of a VM that any thread
    /// may call, as they stay away from everything else in it. The VM must stay alive until it returns, which an owner
    /// that joins the VM's thread before destroying the VM ensures.
    ///
    /// Script costs nothing to run for this: the interpreter stops at its next dispatch, as every dispatch table entry
    /// becomes the fallback handler, and JIT code stops at its next call or loop back edge, which compare the stack
    /// pointer with a limit anyway, so raising the limit past every stack pointer does it. A thread that sleeps on a word
    /// of shared memory gets woken.
    ///
    /// Script unwinds with interrupt_exception(), past every handler. The flag is never cleared: every later attempt to
    /// run code fails at once, which is what makes the places in native code that catch exceptions harmless. They can
    /// only ever try to run more code.
    pub fn request_interrupt(&self) {
        self.interrupt_requested.store(true, Ordering::SeqCst);
        self.jit_native_stack_limit.store(usize::MAX, Ordering::Relaxed);
        fence(Ordering::SeqCst);
        self.own_dispatch_tables.stop_dispatching();
        let word = self
            .wasm_stack_limit_word
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // SAFETY: Whoever set the word clears it before it goes away, which takes the lock.
        if let Some(word) = unsafe { word.as_ref() } {
            word.store(u64::MAX, Ordering::Relaxed);
        }
        self.agent_waiter.interrupt();
        if let Some(agent) = self.async_wait_agent.get() {
            agent.wake();
        }
    }

    /// This agent's node in the WaiterLists.
    pub fn agent_waiter(&self) -> &Arc<AgentWaiter> {
        &self.agent_waiter
    }

    /// Has an interrupt also store the highest address to `word` (null for none), which is how the embedder's
    /// WebAssembly store learns of it. Only the VM's thread may call this.
    ///
    /// # Safety
    ///
    /// `word` must be null, or point to a word that stays live until it is replaced or cleared by another call.
    pub unsafe fn set_wasm_stack_limit_word(&self, word: *const AtomicU64) {
        *self
            .wasm_stack_limit_word
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = word;
        // SAFETY: The caller guarantees that the word is live, or null.
        if self.interrupt_requested()
            && let Some(word) = unsafe { word.as_ref() }
        {
            word.store(u64::MAX, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn interrupt_requested(&self) -> bool {
        self.interrupt_requested.load(Ordering::Relaxed)
    }

    // 9.11 ClearKeptObjects ( ), https://tc39.es/ecma262/#sec-clear-kept-objects
    /// The VM does this at the end of a synchronous run of code, unless set_embedder_clears_kept_objects() says that the
    /// embedder does, whenever a synchronous sequence of executions of ECMAScript code completes.
    pub fn clear_kept_objects(&self) {
        // 1. Let agentRecord be the Agent Record of the surrounding agent.
        // 2. Set agentRecord.[[KeptAlive]] to a new empty List.
        let job_queues = self.job_queues();
        if job_queues.kept_objects.borrow().is_empty() {
            return;
        }
        // NB: Later jobs rarely keep as many objects as one that kept many did.
        const MAXIMUM_CAPACITY_TO_RETAIN: usize = 64;
        let mut kept_objects = job_queues.kept_objects.borrow_mut(self);
        kept_objects.clear();
        kept_objects.shrink_to(MAXIMUM_CAPACITY_TO_RETAIN);
        self.head
            .execution_generation
            .set(self.head.execution_generation.get() + 1);
    }

    /// Leaves ClearKeptObjects() to the embedder, which knows when a job ends if it runs the promise jobs itself.
    pub fn set_embedder_clears_kept_objects(&self) {
        self.embedder_clears_kept_objects.set(true);
    }

    /// ClearKeptObjects() at the end of a synchronous run of code, unless the embedder does it.
    pub(crate) fn clear_kept_objects_after_synchronous_run(&self) {
        if !self.embedder_clears_kept_objects.get() {
            self.clear_kept_objects();
        }
    }

    // 9.12 AddToKeptObjects ( value ), https://tc39.es/ecma262/#sec-addtokeptobjects
    pub(crate) fn add_to_kept_objects(&self, value: Value) {
        // 1. Let agentRecord be the Agent Record of the surrounding agent.
        // 2. Append value to agentRecord.[[KeptAlive]].
        self.job_queues().kept_objects.borrow_mut(self).push(value);
    }

    /// What an interrupted VM throws.
    pub fn interrupt_exception(&self) -> Value {
        Value::from_symbol(
            *self
                .interrupt_exception
                .get()
                .expect("the VM allocates its interrupt exception"),
        )
    }

    /// Throws interrupt_exception() from native code that noticed the interrupt.
    #[cold]
    pub fn throw_interrupt<T>(&self) -> ThrowCompletionOr<T> {
        Err(Throw::new(self.interrupt_exception()))
    }

    /// Makes `context` (which may be null) the running execution context, and its realm the current realm.
    pub fn set_running_execution_context(&self, context: *mut ExecutionContext) {
        self.head.running_execution_context.set(context);
        // SAFETY: The running context is live.
        let realm = NonNull::new(context).and_then(|context| unsafe { context.as_ref() }.realm());
        self.head.current_realm.set(realm);
    }

    /// Makes `frame`, a frame of bytecode entered inline for a call or left for its caller, the running execution
    /// context. Such frames run in the current realm: the interpreter and JIT code leave calls of ECMAScript functions
    /// of another realm to the runtime, and make the realm of the caller current again once a native function of
    /// another realm returned or threw.
    pub(crate) fn set_running_frame_in_current_realm(&self, frame: *mut ExecutionContext) {
        self.head.running_execution_context.set(frame);
        debug_assert!(
            // SAFETY: The running context is live.
            NonNull::new(frame).is_none_or(|frame| unsafe { frame.as_ref() }.realm() == self.head.current_realm.get()),
            "a frame entered or left inline runs in the current realm"
        );
    }

    #[inline]
    pub fn push_execution_context(&self, context: NonNull<ExecutionContext>) {
        // SAFETY: The caller passes a live context.
        let realm = unsafe { context.as_ref() }.realm();
        self.push_execution_context_in_realm(context, realm);
    }

    /// push_execution_context() of a context whose [[Realm]], `realm`, the caller has at hand, which saves asking the
    /// context for it.
    #[inline]
    pub fn push_execution_context_in_realm(&self, context: NonNull<ExecutionContext>, realm: Option<Gc<Realm>>) {
        // SAFETY: The caller passes a live context.
        let context_ref = unsafe { context.as_ref() };
        debug_assert!(realm == context_ref.realm(), "a context is pushed with its own realm");
        context_ref.caller_frame.set(core::ptr::null_mut());
        context_ref.caller_return_pc.set(0);
        context_ref.caller_dst_raw.set(0);
        context_ref.caller_is_construct.set(false);
        context_ref.caller_is_derived_construct.set(false);
        let length = self.head.execution_context_stack_length.get();
        if length == self.head.execution_context_stack_capacity.get() {
            self.grow_execution_context_stack();
        }
        // SAFETY: The storage has room for more entries than `length`.
        let entry = unsafe { &*self.head.execution_context_stack_entries.get().add(length) };
        entry.execution_context.set(context.as_ptr());
        entry
            .previous_running_execution_context
            .set(self.head.running_execution_context.get());
        entry.previous_realm.set(self.head.current_realm.get());
        self.head.execution_context_stack_length.set(length + 1);
        self.head.running_execution_context.set(context.as_ptr());
        self.head.current_realm.set(realm);
    }

    #[inline]
    pub fn pop_execution_context(&self) -> NonNull<ExecutionContext> {
        let length = self
            .head
            .execution_context_stack_length
            .get()
            .checked_sub(1)
            .expect("a context to pop");
        // SAFETY: The entry below the length is on the stack.
        let entry = unsafe { &*self.head.execution_context_stack_entries.get().add(length) };
        self.head.execution_context_stack_length.set(length);
        // NB: The realm of a context does not change while it runs, so the realm that was current when the entry was
        //     pushed is that of the context it makes running again.
        self.head
            .running_execution_context
            .set(entry.previous_running_execution_context.get());
        self.head.current_realm.set(entry.previous_realm.get());
        NonNull::new(entry.execution_context.get()).expect("every entry on the stack has its context")
    }

    #[cold]
    fn grow_execution_context_stack(&self) {
        let mut storage = self.execution_context_stack_storage.borrow_mut();
        let capacity = (storage.len() * 2).max(16);
        storage.resize_with(capacity, || ExecutionContextStackEntry {
            execution_context: Cell::new(core::ptr::null_mut()),
            previous_running_execution_context: Cell::new(core::ptr::null_mut()),
            previous_realm: Cell::new(None),
        });
        self.head.execution_context_stack_entries.set(storage.as_mut_ptr());
        self.head.execution_context_stack_capacity.set(capacity);
    }

    /// The context at `index` of the execution context stack and the context that was running when it was pushed, or
    /// None past the top of the stack.
    #[inline]
    fn execution_context_stack_entry(
        &self,
        index: usize,
    ) -> Option<(NonNull<ExecutionContext>, *mut ExecutionContext)> {
        if index >= self.head.execution_context_stack_length.get() {
            return None;
        }
        // SAFETY: The entries below the length are on the stack.
        let entry = unsafe { &*self.head.execution_context_stack_entries.get().add(index) };
        Some((
            NonNull::new(entry.execution_context.get()).expect("every entry on the stack has its context"),
            entry.previous_running_execution_context.get(),
        ))
    }

    /// Hands the head the storage of an execution context stack with `length` entries on it.
    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_on_stack,
            reason = "a traced context below each entry holds its previous realm"
        )
    )]
    fn install_execution_context_stack(&self, mut storage: Vec<ExecutionContextStackEntry>, length: usize) {
        assert!(length <= storage.len());
        self.head.execution_context_stack_entries.set(storage.as_mut_ptr());
        self.head.execution_context_stack_length.set(length);
        self.head.execution_context_stack_capacity.set(storage.len());
        *self.execution_context_stack_storage.borrow_mut() = storage;
    }

    /// Calls `callback` with each live execution context from the running one down, until it breaks, following both
    /// the frames the interpreter links through caller_frame and the contexts pushed onto the execution context stack.
    /// No borrow of the stack is held while `callback` runs, so it may run JavaScript, as long as it leaves the stack
    /// as it found it.
    pub fn for_each_execution_context_top_to_bottom(&self, callback: impl FnMut(&ExecutionContext) -> ControlFlow<()>) {
        let stack_length = self.execution_context_stack_size();
        for_each_execution_context_top_to_bottom_of(
            stack_length,
            |index| self.execution_context_stack_entry(index),
            self.head.running_execution_context.get(),
            callback,
        );
    }

    /// The id of a frame, which frames get when first asked (see ExecutionContext::frame_id).
    pub fn frame_id_of(&self, frame: &ExecutionContext) -> u64 {
        if frame.frame_id.get() == 0 {
            frame.frame_id.set(self.interpreter_stack().take_next_frame_id());
        }
        frame.frame_id.get()
    }

    /// Calls `callback` (until it breaks) with every execution context of the stack and of the stacks that
    /// save_execution_context_stack() saved, the way the garbage collector finds them.
    pub fn for_each_live_execution_context(&self, mut callback: impl FnMut(&ExecutionContext) -> ControlFlow<()>) {
        let stopped = Cell::new(false);
        let mut visit = |context: &ExecutionContext| {
            let flow = callback(context);
            stopped.set(flow.is_break());
            flow
        };
        self.for_each_execution_context_top_to_bottom(&mut visit);
        for saved_stack in self.saved_execution_context_stacks.borrow().iter() {
            if stopped.get() {
                return;
            }
            for_each_execution_context_top_to_bottom_of(
                saved_stack.length,
                |index| {
                    let entry = saved_stack.storage[..saved_stack.length].get(index)?;
                    Some((
                        NonNull::new(entry.execution_context.get()).expect("every entry on the stack has its context"),
                        entry.previous_running_execution_context.get(),
                    ))
                },
                saved_stack.running_execution_context,
                &mut visit,
            );
        }
    }

    /// VM::last_execution_context_matching(): the topmost execution context that `predicate` accepts, in the order of
    /// for_each_execution_context_top_to_bottom().
    pub fn last_execution_context_matching(
        &self,
        mut predicate: impl FnMut(NonNull<ExecutionContext>) -> bool,
    ) -> Option<NonNull<ExecutionContext>> {
        let mut matching_execution_context = None;
        self.for_each_execution_context_top_to_bottom(|execution_context| {
            let execution_context = NonNull::from(execution_context);
            if !predicate(execution_context) {
                return ControlFlow::Continue(());
            }
            matching_execution_context = Some(execution_context);
            ControlFlow::Break(())
        });
        matching_execution_context
    }

    /// The number of contexts pushed onto the execution context stack, VM::execution_context_stack().size(). Frames
    /// the interpreter links through caller_frame are not on it.
    pub fn execution_context_stack_size(&self) -> usize {
        self.head.execution_context_stack_length.get()
    }

    /// VM::save_execution_context_stack(): sets the execution context stack aside, with the TypeErrorRealmScope that
    /// is active on it, and leaves an empty stack with nothing running. The garbage collector keeps tracing the saved
    /// stack until restore_execution_context_stack() brings it back.
    pub fn save_execution_context_stack(&self) {
        #[cfg_attr(
            ladybird_gc_lints,
            expect(
                gc_container_on_stack,
                reason = "a traced context below each entry holds its previous realm"
            )
        )]
        let saved_stack = SavedExecutionContextStack {
            storage: core::mem::take(&mut *self.execution_context_stack_storage.borrow_mut()),
            length: self.head.execution_context_stack_length.get(),
            running_execution_context: self.head.running_execution_context.get(),
            type_error_realm_override: self.head.type_error_realm_override.take(),
            type_error_realm_override_depth: self.head.type_error_realm_override_depth.replace(0),
        };
        self.saved_execution_context_stacks.borrow_mut().push(saved_stack);
        self.set_running_execution_context(core::ptr::null_mut());
        self.install_execution_context_stack(Vec::new(), 0);
    }

    /// VM::clear_execution_context_stack(): forgets every context on the execution context stack, keeping the stack's
    /// storage.
    pub fn clear_execution_context_stack(&self) {
        self.head.execution_context_stack_length.set(0);
        self.set_running_execution_context(core::ptr::null_mut());
        self.head.type_error_realm_override.set(None);
        self.head.type_error_realm_override_depth.set(0);
    }

    /// VM::restore_execution_context_stack(): replaces the execution context stack with the one the matching
    /// save_execution_context_stack() set aside.
    pub fn restore_execution_context_stack(&self) {
        #[cfg_attr(
            ladybird_gc_lints,
            expect(
                gc_container_on_stack,
                reason = "a traced context below each entry holds its previous realm"
            )
        )]
        let saved_stack = self
            .saved_execution_context_stacks
            .borrow_mut()
            .pop()
            .expect("a saved execution context stack to restore");
        self.install_execution_context_stack(saved_stack.storage, saved_stack.length);
        self.set_running_execution_context(saved_stack.running_execution_context);
        self.head
            .type_error_realm_override
            .set(saved_stack.type_error_realm_override);
        self.head
            .type_error_realm_override_depth
            .set(saved_stack.type_error_realm_override_depth);
    }

    /// The context below the running one, the second to top element of the execution context stack.
    pub fn previous_execution_context(&self) -> Option<NonNull<ExecutionContext>> {
        let mut previous_execution_context = None;
        let mut found_running_execution_context = false;
        self.for_each_execution_context_top_to_bottom(|execution_context| {
            if !found_running_execution_context {
                found_running_execution_context = true;
                return ControlFlow::Continue(());
            }
            previous_execution_context = Some(NonNull::from(execution_context));
            ControlFlow::Break(())
        });
        previous_execution_context
    }

    pub fn roots(&self) -> &RootSet {
        &self.roots
    }

    fn gather_roots<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.code_flushing.begin_pass(self);
        self.jit.trace(visitor);
        self.trace_embedded_cells_of_running_jit_code(visitor);
        // SAFETY: The execution contexts stay where they are until the collection is over: no code runs during it.
        let outlives_the_collection = |context: &ExecutionContext| unsafe { &*core::ptr::from_ref(context) };
        self.for_each_execution_context_top_to_bottom(|context| {
            outlives_the_collection(context).trace(visitor);
            ControlFlow::Continue(())
        });
        // SAFETY: Nothing writes the saved stacks, the debugger or the last throw while a collection traces them.
        let (saved_execution_context_stacks, debugger, last_throw) = unsafe {
            (
                ref_cell_for_trace(&self.saved_execution_context_stacks),
                ref_cell_for_trace(&self.debugger),
                ref_cell_for_trace(&self.last_throw),
            )
        };
        for saved_stack in saved_execution_context_stacks {
            for_each_execution_context_top_to_bottom_of(
                saved_stack.length,
                |index| {
                    let entry = saved_stack.storage[..saved_stack.length].get(index)?;
                    Some((
                        NonNull::new(entry.execution_context.get()).expect("every entry on the stack has its context"),
                        entry.previous_running_execution_context.get(),
                    ))
                },
                saved_stack.running_execution_context,
                |context| {
                    outlives_the_collection(context).trace(visitor);
                    ControlFlow::Continue(())
                },
            );
            saved_stack.type_error_realm_override.trace(visitor);
        }
        self.roots.trace(visitor);
        self.native_accessor_records.trace(visitor);
        self.static_descriptors.trace(visitor);
        self.empty_string.trace(visitor);
        self.empty_realm.trace(visitor);
        self.error_data_cell_without_frames.trace(visitor);
        self.single_latin1_character_strings.trace(visitor);
        self.json_parse_cache.trace(visitor);
        self.json_stringify_cache.trace(visitor);
        self.cached_strings.trace(visitor);
        self.well_known_symbols.trace(visitor);
        self.interrupt_exception.trace(visitor);
        self.global_symbol_registry.trace(visitor);
        self.head.type_error_realm_override.trace(visitor);
        self.job_queues.trace(visitor);
        self.loaded_modules.trace(visitor);
        self.agent_data.trace(visitor);
        self.finalization_registries_with_dead_cells.trace(visitor);
        if let Some(debugger) = debugger {
            debugger.trace(visitor);
        }
        if let Some(throw_site) = last_throw {
            throw_site.value.trace(visitor);
        }
    }

    pub fn enable_debugging(&self) {
        if self.debugger.borrow().is_some() {
            return;
        }
        #[cfg_attr(
            ladybird_gc_lints,
            expect(gc_container_on_stack, reason = "a new debugger holds no copies of frames")
        )]
        let debugger = Box::new(Debugger::new(self));
        for executable in self.executables.borrow().iter() {
            debugger.register_executable(*executable);
        }
        let debugger: *const Debugger = self.debugger.borrow_mut().insert(debugger).as_ref();
        self.head.debugger.set(debugger.cast_mut().cast());
        self.update_dispatch_tables();
        crate::jit::debugging::did_attach_or_detach_debugger(self);
    }

    /// Detaches the debugger, which must not be paused. Nothing may hold the debugger meanwhile.
    pub fn disable_debugging(&self) {
        let mut debugger = self.debugger.borrow_mut();
        assert!(!debugger.as_ref().is_some_and(|debugger| debugger.is_paused()));
        self.head.debugger.set(core::ptr::null_mut());
        *debugger = None;
        drop(debugger);
        self.update_dispatch_tables();
        crate::jit::debugging::did_attach_or_detach_debugger(self);
    }

    #[inline]
    pub fn debugging_enabled(&self) -> bool {
        !self.head.debugger.get().is_null()
    }

    /// Whether a debugger keeps code from running in JIT code (see `Debugger::must_interpret()`).
    #[inline]
    pub fn must_interpret_for_debugger(&self) -> bool {
        self.debugging_enabled() && self.debugger().is_some_and(|debugger| debugger.must_interpret())
    }

    /// Lends the attached debugger, which cannot be detached while it is lent.
    #[inline]
    pub fn debugger(&self) -> Option<Ref<'_, Debugger>> {
        if !self.debugging_enabled() {
            return None;
        }
        Ref::filter_map(self.debugger.borrow(), |debugger| debugger.as_deref()).ok()
    }

    pub fn register_weak_container(&self, weak_container: WeakContainer) {
        self.weak_containers.borrow_mut().push(weak_container);
    }

    /// Has the weak containers that survived this collection forget the cells that died in it, as LibGC does before
    /// it runs its sweep callbacks.
    fn remove_dead_cells_from_weak_containers(&self, sweep: &Sweep<'_>) {
        self.weak_containers.borrow_mut().retain(|weak_container| {
            if sweep.is_dead(weak_container.owner()) {
                return false;
            }
            weak_container.remove_dead_cells(sweep);
            true
        });
    }

    /// Hands `finalization_registry` to HostEnqueueFinalizationRegistryCleanupJob once the collection in progress is
    /// over. Only the sweep callback calls this, through its Sweep.
    pub(crate) fn enqueue_finalization_registry_cleanup_job_after_collection(
        &self,
        sweep: &Sweep<'_>,
        finalization_registry: Gc<FinalizationRegistry>,
    ) {
        let mut finalization_registries = self.finalization_registries_with_dead_cells.borrow_mut_in_sweep(sweep);
        if finalization_registries.is_empty() {
            let context = core::ptr::from_ref::<Vm>(self).cast_mut().cast();
            // SAFETY: The VM outlives its heap, which runs the task before it is destroyed.
            unsafe {
                self.heap()
                    .enqueue_post_gc_task(enqueue_cleanup_jobs_of_finalization_registries_with_dead_cells, context);
            };
        }
        finalization_registries.push_back(finalization_registry);
    }

    fn enqueue_cleanup_jobs_of_finalization_registries_with_dead_cells(&self) {
        // NB: Each registry stays in the rooted list until it is handed to the host, which may allocate.
        loop {
            let Some(finalization_registry) = self
                .finalization_registries_with_dead_cells
                .borrow_mut(self)
                .pop_front()
            else {
                break;
            };
            (self.host_enqueue_finalization_registry_cleanup_job.get())(self, finalization_registry);
        }
    }

    /// Forgets the unimplemented properties of objects that died in this collection. The map is keyed by the identity of
    /// the objects, which moves do not change, and a collection that moves an object rewrites its key.
    fn remove_dead_objects_from_unimplemented_properties(&self, sweep: &Sweep<'_>) {
        let mut unimplemented_properties = self.unimplemented_properties.borrow_mut();
        unimplemented_properties.retain(|object, _| !sweep.is_dead(*object));
        if sweep.moves_cells() {
            for object in unimplemented_properties.keys() {
                // SAFETY: Only defining the properties of objects changes the map, which nothing does until the
                //         collection is over.
                unsafe { sweep.record_slot(object) };
            }
        }
    }

    /// Forgets the indexed dictionaries of functions that died in this collection. The map is keyed by the identity of
    /// the functions, which moves do not change, and a collection that moves a function rewrites its key.
    fn remove_dead_functions_from_indexed_dictionaries(&self, sweep: &Sweep<'_>) {
        let mut dictionaries = self.function_indexed_dictionaries.borrow_mut();
        dictionaries.retain(|function, _| !sweep.is_dead(*function));
        if sweep.moves_cells() {
            for function in dictionaries.keys() {
                // SAFETY: Only the functions change the map, which nothing runs until the collection is over.
                unsafe { sweep.record_slot(function) };
            }
        }
    }

    /// The descriptor array of `table`, which all the shapes with exactly its properties share.
    pub(crate) fn static_descriptors(&self, table: &'static StaticPropertyTable) -> Gc<DescriptorArray> {
        let address = core::ptr::from_ref(table).addr();
        if let Some(descriptors) = self.static_descriptors.borrow().0.get(&address) {
            return *descriptors;
        }
        let descriptors = DescriptorArray::create_static(self, table);
        self.static_descriptors.borrow_mut(self).0.insert(address, descriptors);
        descriptors
    }

    pub fn native_accessor_records(&self) -> &NativeAccessorRecords {
        &self.native_accessor_records
    }

    /// The property key of the string literal `name`. The fly string of each literal is made once per VM and found by
    /// the address of the literal after that, which takes no look at the characters.
    ///
    /// NB: Finding the string by the address and the length of `name` is sound, as a `&'static str` never goes away
    ///     and never changes: an address and length that are found again hold the same characters. A literal with the
    ///     characters of another at an address of its own only gets an entry of its own.
    pub fn static_property_key(&self, name: &'static str) -> PropertyKey {
        let name = self
            .static_property_names
            .borrow_mut()
            .entry((name.as_ptr() as usize, name.len()))
            .or_insert_with(|| Utf16FlyString::from_utf8(name))
            .clone();
        PropertyKey::from(name)
    }

    pub fn unimplemented_properties(&self) -> &RefCell<UnimplementedPropertyMap> {
        &self.unimplemented_properties
    }

    pub fn on_unimplemented_property_access(&self) -> Option<OnUnimplementedPropertyAccess> {
        self.on_unimplemented_property_access.get()
    }

    pub fn set_on_unimplemented_property_access(&self, callback: Option<OnUnimplementedPropertyAccess>) {
        self.on_unimplemented_property_access.set(callback);
    }

    /// Without the hook, script of every realm sees the frames of every other.
    pub fn set_host_realm_may_see_frames_of_realm(&self, hook: Option<HostRealmMaySeeFramesOfRealm>) {
        self.host_realm_may_see_frames_of_realm.set(hook);
    }

    /// Whether script of the observing realm may see the frames of the other realm.
    pub fn realm_may_see_frames_of_realm(&self, observer: Gc<Realm>, frame_realm: Gc<Realm>) -> bool {
        match self.host_realm_may_see_frames_of_realm.get() {
            Some(hook) if observer != frame_realm => hook(self, observer, frame_realm),
            _ => true,
        }
    }

    fn realm_of_frame(frame: &StackFrame<'_>) -> Option<Gc<Realm>> {
        // NB: The frame of a call that JIT code inlined has the context of its caller, so its realm is its function's.
        match frame.function {
            Some(function) if function.is_ecmascript_function_object() => Some(function.shape().realm()),
            Some(function) => function.function_realm(),
            None => frame.execution_context.realm(),
        }
    }

    /// The realm of the innermost frame that runs code, a function or a script, or none if no frame does, as when the
    /// host runs steps in an execution context of its own without script below. Unlike the current realm, this is not
    /// the realm that the host entered for its steps.
    ///
    /// NB: While code runs, this is never none, as script of no realm may see every frame. A frame of code always has a
    ///     realm; should one have none, the realm is that of the next frame of code that has one, or else the current
    ///     realm. With no frame of code on the stack, the stack has no frames of script for anyone to see.
    pub fn realm_of_running_code(&self) -> Option<Gc<Realm>> {
        let mut realm = None;
        let mut code_runs = false;
        self.for_each_stack_frame_top_to_bottom(|frame| {
            if !frame.runs_code() {
                return ControlFlow::Continue(());
            }
            code_runs = true;
            realm = Self::realm_of_frame(&frame);
            if realm.is_some() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        if realm.is_none() && code_runs {
            realm = self.current_realm();
            assert!(realm.is_some(), "code runs in a realm");
        }
        realm
    }

    /// Whether script of the observing realm may see the frame. Within one realm, this costs one compare of realms.
    #[inline]
    pub fn realm_may_see_frame(&self, observer: Option<Gc<Realm>>, frame: &StackFrame<'_>) -> bool {
        let Some(hook) = self.host_realm_may_see_frames_of_realm.get() else {
            return true;
        };
        match (observer, Self::realm_of_frame(frame)) {
            (Some(observer), Some(frame_realm)) if observer != frame_realm => hook(self, observer, frame_realm),
            _ => true,
        }
    }

    pub fn options(&self) -> VmOptions {
        self.options
    }

    pub fn embedder(&self) -> Option<Embedder> {
        self.embedder.get()
    }

    pub fn set_embedder(&self, embedder: Option<Embedder>) {
        self.embedder.set(embedder);
    }

    /// The Agent Record of the surrounding agent.
    pub fn agent(&self) -> AgentRecord {
        self.agent.get()
    }

    pub fn set_agent(&self, agent: AgentRecord) {
        self.agent.set(agent);
    }

    /// The data of the surrounding agent that an embedder written in Rust set, if it is a cell of the embedder's type.
    #[inline]
    pub fn agent_data<T: EmbedderValue>(&self) -> Option<Gc<EmbedderCell<T>>> {
        let cell = self.agent_data.get()?;
        // SAFETY: The slot only holds what set_agent_data() stores, which is a live cell of an embedder's type, and
        //         the VM keeps the cell alive.
        unsafe { T::CLASS.downcast(cell) }
    }

    /// Sets the data of the surrounding agent, a cell that the VM keeps alive from then on. A VM holds the data of one
    /// embedder.
    pub fn set_agent_data<T: EmbedderValue>(&self, data: Gc<EmbedderCell<T>>) {
        // SAFETY: The cell is a live cell of the VM's heap.
        unsafe { self.agent_data.set(Some(data.as_non_null().cast())) };
    }

    pub fn stack_frame_syntax(&self) -> StackFrameSyntax {
        StackFrameSyntax::from_abi(STACK_FRAME_SYNTAX.load(Ordering::Relaxed))
    }

    pub fn native_function_source_syntax(&self) -> NativeFunctionSourceSyntax {
        NativeFunctionSourceSyntax::from_abi(NATIVE_FUNCTION_SOURCE_SYNTAX.load(Ordering::Relaxed))
    }

    /// The embedder's choice for the whole process, as the engine that a page's script sees is the same in all its VMs.
    pub fn set_source_text_syntaxes(stack_frames: StackFrameSyntax, native_functions: NativeFunctionSourceSyntax) {
        STACK_FRAME_SYNTAX.store(stack_frames as u8, Ordering::Relaxed);
        NATIVE_FUNCTION_SOURCE_SYNTAX.store(native_functions as u8, Ordering::Relaxed);
    }

    pub fn host_classes(&self) -> &RefCell<HostClassRegistry> {
        &self.host_classes
    }

    /// The realm vm.throw_completion() creates a TypeError in.
    pub(crate) fn type_error_realm(&self) -> Option<Gc<Realm>> {
        if let Some(realm) = self.head.type_error_realm_override.get()
            && self.head.execution_context_stack_length.get() == self.head.type_error_realm_override_depth.get()
        {
            return Some(realm);
        }
        self.current_realm()
    }

    /// Has TypeErrors thrown at the current execution context stack depth created in `realm` until the scope ends.
    /// The override only applies at the depth the scope was created at, so callees pushed while it is alive are
    /// unaffected.
    pub fn type_error_realm_scope(&self, realm: Gc<Realm>) -> TypeErrorRealmScope<'_> {
        TypeErrorRealmScope {
            vm: self,
            previous: self.override_type_error_realm(realm),
        }
    }

    /// What type_error_realm_scope() does, for an embedder that cannot hold the scope: overrides the realm of
    /// TypeErrors at the current execution context stack depth, and returns the override this replaces, which the
    /// caller must put back with restore_type_error_realm_override().
    pub fn override_type_error_realm(&self, realm: Gc<Realm>) -> TypeErrorRealmOverride {
        let previous = TypeErrorRealmOverride {
            realm: self.head.type_error_realm_override.get(),
            depth: self.head.type_error_realm_override_depth.get(),
        };
        self.head.type_error_realm_override.set(Some(realm));
        self.head
            .type_error_realm_override_depth
            .set(self.head.execution_context_stack_length.get());
        previous
    }

    pub fn restore_type_error_realm_override(&self, previous: TypeErrorRealmOverride) {
        self.head.type_error_realm_override.set(previous.realm);
        self.head.type_error_realm_override_depth.set(previous.depth);
    }

    /// Remembers that the running executable's instruction at `program_counter` threw `value`. If that executable is of a
    /// builtin written in JavaScript, the code that called the builtin counts as what threw it, as for other builtins.
    pub fn did_throw(&self, value: Value, program_counter: u32) {
        let runs_builtin = self
            .active_function_object()
            .is_some_and(|function| function.is::<NativeJavaScriptBackedFunction>());
        let source_range = if runs_builtin {
            self.innermost_source_range()
        } else {
            self.current_executable().source_range_at(program_counter)
        };
        *self.last_throw.borrow_mut() = Some(ThrowSite { value, source_range });
    }

    /// Whether `value` is the last exception thrown.
    pub fn is_last_throw(&self, value: Value) -> bool {
        self.last_throw
            .borrow()
            .as_ref()
            .is_some_and(|throw_site| throw_site.value == value)
    }

    /// Forgets where `value` was thrown once a catch clause catches it or a report takes its location, so that reporting
    /// an equal value later does not take its location from this throw.
    pub fn forget_throw_site_of(&self, value: Value) {
        let mut last_throw = self.last_throw.borrow_mut();
        if last_throw.as_ref().is_some_and(|throw_site| throw_site.value == value) {
            *last_throw = None;
        }
    }

    /// Where `value` was thrown, if it is the last exception thrown.
    pub fn throw_site_of(&self, value: Value) -> Option<SourceRange> {
        self.last_throw
            .borrow()
            .as_ref()
            .filter(|throw_site| throw_site.value == value)
            .and_then(|throw_site| throw_site.source_range.clone())
    }

    /// Runs the steps, and then remembers the last throw from before them again, for an exception that is reported only
    /// after they have run other code.
    pub fn preserving_last_throw<R>(&self, steps: impl FnOnce() -> R) -> R {
        let last_throw = self.last_throw.take();
        let result = steps();
        *self.last_throw.borrow_mut() = last_throw;
        result
    }

    /// The frames of every execution context, from the running one down, with where each is in its executable.
    pub fn stack_trace(&self) -> MarkedVec<'_, StackTraceElement> {
        let stack_trace = MarkedVec::new(self);
        self.for_each_stack_frame_top_to_bottom(|frame| {
            stack_trace.push(StackTraceElement {
                execution_context: NonNull::from(frame.execution_context),
                function: frame.function,
                executable: frame.executable,
                source_range: frame.source_range(),
            });
            ControlFlow::Continue(())
        });
        stack_trace
    }

    /// The source range of the innermost frame that has one, as the first such element of stack_trace() has, without
    /// walking the rest of the stack.
    pub fn innermost_source_range(&self) -> Option<SourceRange> {
        self.innermost_source_range_matching(|_| true)
    }

    /// The source range of the innermost frame that has one and that script of the realm may see.
    pub fn innermost_source_range_visible_to(&self, observer: Option<Gc<Realm>>) -> Option<SourceRange> {
        self.innermost_source_range_matching(|frame| self.realm_may_see_frame(observer, frame))
    }

    fn innermost_source_range_matching(&self, matches: impl Fn(&StackFrame<'_>) -> bool) -> Option<SourceRange> {
        let mut source_range = None;
        self.for_each_stack_frame_top_to_bottom(|frame| {
            if matches(&frame) {
                source_range = frame.source_range();
            }
            if source_range.is_some() {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        source_range
    }

    /// Whether the errors of the code that is running are muted (see SourceCode::has_muted_errors()).
    pub fn is_running_code_with_muted_errors(&self) -> bool {
        let mut has_muted_errors = false;
        self.for_each_stack_frame_top_to_bottom(|frame| {
            let Some(executable) = frame.executable_with_source() else {
                return ControlFlow::Continue(());
            };
            has_muted_errors = executable
                .source_code
                .as_ref()
                .is_some_and(|source_code| source_code.has_muted_errors());
            ControlFlow::Break(())
        });
        has_muted_errors
    }

    /// Calls `callback` with each frame from the running one down, until it breaks, like
    /// for_each_execution_context_top_to_bottom(), and with the frames of calls that JIT code inlined and runs without
    /// execution contexts of their own (see INLINED_CALL_SITE_BIT), between the callee frame of the call they make and
    /// the frame of the function they are inlined in. Those all run in that function's realm and script, so walks that
    /// only look at realms and scripts need not see them.
    pub fn for_each_stack_frame_top_to_bottom(&self, mut callback: impl FnMut(StackFrame<'_>) -> ControlFlow<()>) {
        self.for_each_execution_context_top_to_bottom(|context| {
            callback(StackFrame {
                execution_context: context,
                function: context.function.get(),
                executable: context.executable.get().map(Executable::from_head),
                program_counter: context.program_counter.get(),
                inlined_call: None,
            })?;
            let caller = context.caller_frame.get();
            let return_pc = context.caller_return_pc.get();
            if caller.is_null() || return_pc & INLINED_CALL_SITE_BIT == 0 {
                return ControlFlow::Continue(());
            }
            // SAFETY: A frame's caller outlives it.
            let caller = unsafe { &*caller };
            let site = return_pc & !INLINED_CALL_SITE_BIT;
            let frame_pointer = crate::jit::translate::frame_pointer_from_low_half(context.caller_dst_raw.get());
            for frame in crate::jit::translate::call_site_frames(self, caller, site, frame_pointer)
                .values()
                .iter()
            {
                callback(StackFrame {
                    execution_context: caller,
                    function: Some(frame.function),
                    executable: Some(frame.executable),
                    program_counter: frame.program_counter,
                    inlined_call: Some(InlinedCallStackFrame {
                        site,
                        frame_pointer,
                        frame_state: frame.frame_state,
                    }),
                })?;
            }
            ControlFlow::Continue(())
        });
    }

    /// Keeps the cells that the JIT code which frames run embeds alive. Other JIT code holds them weakly (see
    /// `JitCode::embedded_cells`).
    fn trace_embedded_cells_of_running_jit_code(&self, visitor: &mut Visitor) {
        // NB: Frames of recursive calls run the same code, which is traced once.
        let mut traced_executables = HashSet::new();
        self.for_each_live_execution_context(|frame| {
            if frame.runs_jit_code.get()
                && let Some(head) = frame.executable.get()
                && traced_executables.insert(head.as_ptr().addr())
            {
                Executable::from_head(head).trace_embedded_cells_of_jit_code(self, visitor);
            }
            ControlFlow::Continue(())
        });
    }

    /// Clears the idle count of the executables that frames still run: they are not idle, even when no frame entered
    /// them for many collections (as in a long loop).
    fn clear_idle_collection_counts_of_running_executables(&self) {
        self.for_each_live_execution_context(|frame| {
            if let Some(head) = frame.executable.get() {
                Executable::from_head(head).head.idle_collection_count.set(0);
            }
            ControlFlow::Continue(())
        });
    }

    /// Drops the weak cache entries of strings that died in this collection, and every entry of the caches that each
    /// collection empties.
    fn remove_dead_strings_from_weak_caches(&self, sweep: &Sweep<'_>) {
        // NB: The caches forget strings that move.
        let is_dead = |string: Gc<PrimitiveString>| sweep.is_dead_or_moving(string);
        for cache_slot in self.fly_string_cache.iter() {
            if cache_slot.get().is_some_and(is_dead) {
                cache_slot.set(None);
            }
        }
        for entry in self.string_to_atom_cache.borrow_mut().iter_mut() {
            if entry.string.is_some_and(is_dead) {
                *entry = StringToAtomCacheEntry::default();
            }
        }
        let mut interned_strings = self.interned_strings.borrow_mut();
        interned_strings.retain(|_, string| !sweep.is_dead(*string));
        if sweep.moves_cells() {
            // NB: The table is keyed by the identity of the fly strings, which moves of the strings do not change.
            for string in interned_strings.values() {
                // SAFETY: Only creating an interned string changes the table, which nothing does until the collection
                //         is over.
                unsafe { sweep.record_slot(string) };
            }
        }
        drop(interned_strings);
        // NB: The numeric string caches hold their strings weakly, rather than as roots, which would keep every string
        //     they ever made where it is.
        let moves_cells = sweep.moves_cells();
        let slots = self
            .numeric_string_cache
            .iter()
            .chain(self.large_numeric_string_cache.iter().map(|entry| &entry.string));
        for slot in slots {
            if slot.get().is_some_and(|string| sweep.is_dead(string)) {
                slot.set(None);
            } else if moves_cells {
                // SAFETY: Only making a numeric string changes the caches, which nothing does until the collection is
                //         over.
                unsafe { sweep.record_optional_slot(slot) };
            }
        }
        self.characters_to_atom_cache
            .borrow_mut()
            .fill_with(CharactersToAtomCacheEntry::default);
        self.json_parse_cache.remove_dead_strings(sweep);
        if let Some(slots) = self.string_replacements.get() {
            for slot in slots {
                slot.key.set([0; 3]);
                slot.result.set(None);
            }
        }
        for entry in self.key_concatenation_cache.iter() {
            entry.lhs.set(0);
            entry.rhs.set(0);
            entry.string.set(0);
        }
    }

    /// Forgets the cells that died in this collection from the inline caches of executables and static call sites.
    fn remove_dead_cells_from_property_lookup_caches(&self, sweep: &Sweep<'_>) {
        self.executables.borrow_mut().retain(|executable| {
            if sweep.is_dead(*executable) {
                executable.free_jit_entry_slot(self, sweep);
                return false;
            }
            executable.remove_dead_cells(sweep);
            executable.drop_jit_code_that_lost_embedded_cells(self, sweep);
            let idle_collection_count = &executable.head.idle_collection_count;
            idle_collection_count.set(idle_collection_count.get().saturating_add(1));
            true
        });
        // NB: The list and the JIT entry table keep the executables by address, without visiting them, so a collection
        //     that moves executables rewrites the addresses of those that survived.
        if sweep.moves_cells() {
            for executable in self.executables.borrow().iter() {
                // SAFETY: Only creating an executable changes the list, which nothing does until the collection is
                //         over, and the executable survived.
                unsafe { sweep.record_slot(executable) };
                executable.record_jit_entry_slot_owner(self, sweep);
            }
        }
        self.static_property_lookup_caches.remove_dead_entries(sweep);
        self.keyed_property_lookup_cache.remove_dead_entries(sweep);
        self.prototype_transition_cache.remove_dead_entries(sweep);
        self.descriptor_field_cache.clear();
        for entry in &self.from_entries_shapes {
            entry.set(None);
        }
        self.construct_shape_cache.remove_dead_entries(sweep);
        self.json_stringify_cache.remove_dead_entries();
        self.keyed_property_store_cache.remove_dead_entries(sweep);
        self.jit.dependents.remove_dead_entries(self, sweep);
    }

    /// Calls `f` with every executable of the VM, which must not make or drop any meanwhile.
    #[cfg_attr(not(feature = "jit"), allow(dead_code))]
    pub(crate) fn for_each_executable(&self, mut f: impl FnMut(Gc<Executable>)) {
        for executable in self.executables.borrow().iter() {
            f(*executable);
        }
    }

    /// Has the JIT code that idled long enough in this collection flushed once the collection is over.
    pub(crate) fn enqueue_code_flushing_task(&self) {
        // SAFETY: The VM outlives its heap, whose collections run the task.
        unsafe {
            self.heap()
                .enqueue_post_gc_task(flush_idle_jit_code, core::ptr::from_ref(self).cast_mut().cast());
        }
    }

    pub fn register_executable(&self, executable: Gc<Executable>) {
        let (tier, tier_up_budget) = tier_up::initial_tier(&self.jit);
        executable.set_interpreter_tier(tier);
        executable.head.tier_up_budget.set(tier_up_budget);
        executable.allocate_jit_entry_slot(self);
        self.executables.borrow_mut().push(executable);
    }

    pub fn static_property_lookup_cache(&self, site: StaticPropertyLookupCacheSite) -> &PropertyLookupCache {
        self.static_property_lookup_caches.get(site)
    }

    pub fn is_static_property_lookup_cache(&self, cache: &PropertyLookupCache) -> bool {
        self.static_property_lookup_caches.contains(cache)
    }

    pub fn keyed_property_lookup_cache(&self) -> &KeyedPropertyLookupCache {
        &self.keyed_property_lookup_cache
    }

    pub fn prototype_transition_cache(&self) -> &PrototypeTransitionCache {
        &self.prototype_transition_cache
    }

    pub(crate) fn descriptor_field_cache(&self) -> &DescriptorFieldCache {
        &self.descriptor_field_cache
    }

    /// A hint for Object.fromEntries, keyed by the first name and the number
    /// of entries. The caller checks all keys before using the shape.
    #[inline]
    pub(crate) fn cached_from_entries_shape(&self, first: &PropertyKey, count: u32) -> &Cell<Option<ShapeKey>> {
        let hash = (first.raw_bits() as u64 ^ u64::from(count)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        &self.from_entries_shapes[(hash >> 61) as usize]
    }

    pub fn construct_shape_cache(&self) -> &ConstructShapeCache {
        &self.construct_shape_cache
    }

    pub fn keyed_property_store_cache(&self) -> &KeyedPropertyLookupCache {
        &self.keyed_property_store_cache
    }

    /// The executable of the running execution context.
    pub fn current_executable(&self) -> Gc<Executable> {
        let executable = self
            .running_execution_context_ref()
            .executable
            .get()
            .expect("the running execution context runs an executable");
        Executable::from_head(executable)
    }

    pub fn host_ensure_can_add_private_element(&self) -> HostEnsureCanAddPrivateElement {
        self.host_ensure_can_add_private_element.get()
    }

    pub fn set_host_ensure_can_add_private_element(&self, hook: HostEnsureCanAddPrivateElement) {
        self.host_ensure_can_add_private_element.set(hook);
    }

    pub fn host_get_code_for_eval(&self) -> HostGetCodeForEval {
        self.host_get_code_for_eval.get()
    }

    pub fn set_host_get_code_for_eval(&self, hook: HostGetCodeForEval) {
        self.host_get_code_for_eval.set(hook);
    }

    pub fn host_ensure_can_compile_strings(&self) -> HostEnsureCanCompileStrings {
        self.host_ensure_can_compile_strings.get()
    }

    pub fn set_host_ensure_can_compile_strings(&self, hook: HostEnsureCanCompileStrings) {
        self.host_ensure_can_compile_strings.set(hook);
    }

    pub fn host_promise_rejection_tracker(&self) -> HostPromiseRejectionTracker {
        self.host_promise_rejection_tracker.get()
    }

    pub fn set_host_promise_rejection_tracker(&self, hook: HostPromiseRejectionTracker) {
        self.host_promise_rejection_tracker.set(hook);
    }

    pub fn host_call_job_callback(&self) -> HostCallJobCallback {
        self.host_call_job_callback.get()
    }

    pub fn set_host_call_job_callback(&self, hook: HostCallJobCallback) {
        self.host_call_job_callback.set(hook);
    }

    pub fn host_enqueue_finalization_registry_cleanup_job(&self) -> HostEnqueueFinalizationRegistryCleanupJob {
        self.host_enqueue_finalization_registry_cleanup_job.get()
    }

    pub fn set_host_enqueue_finalization_registry_cleanup_job(&self, hook: HostEnqueueFinalizationRegistryCleanupJob) {
        self.host_enqueue_finalization_registry_cleanup_job.set(hook);
    }

    pub fn host_enqueue_promise_job(&self) -> HostEnqueuePromiseJob {
        self.host_enqueue_promise_job.get()
    }

    pub fn set_host_enqueue_promise_job(&self, hook: HostEnqueuePromiseJob) {
        self.host_enqueue_promise_job.set(hook);
    }

    pub fn host_make_job_callback(&self) -> HostMakeJobCallback {
        self.host_make_job_callback.get()
    }

    pub fn set_host_make_job_callback(&self, hook: HostMakeJobCallback) {
        self.host_make_job_callback.set(hook);
    }

    pub fn host_promise_job_queue_is_empty(&self) -> HostPromiseJobQueueIsEmpty {
        self.host_promise_job_queue_is_empty.get()
    }

    pub fn set_host_promise_job_queue_is_empty(&self, hook: HostPromiseJobQueueIsEmpty) {
        self.host_promise_job_queue_is_empty.set(hook);
    }

    pub fn host_system_utc_epoch_nanoseconds(&self) -> HostSystemUTCEpochNanoseconds {
        self.host_system_utc_epoch_nanoseconds.get()
    }

    pub fn set_host_system_utc_epoch_nanoseconds(&self, hook: HostSystemUTCEpochNanoseconds) {
        self.host_system_utc_epoch_nanoseconds.set(hook);
    }

    pub fn host_unrecognized_date_string(&self) -> HostUnrecognizedDateString {
        self.host_unrecognized_date_string.get()
    }

    pub fn set_host_unrecognized_date_string(&self, hook: HostUnrecognizedDateString) {
        self.host_unrecognized_date_string.set(hook);
    }

    pub fn host_console_will_print(&self) -> HostConsoleWillPrint {
        self.host_console_will_print.get()
    }

    pub fn set_host_console_will_print(&self, hook: HostConsoleWillPrint) {
        self.host_console_will_print.set(hook);
    }

    pub fn set_on_promise_unhandled_rejection(&self, callback: Option<PromiseRejectionCallback>) {
        self.on_promise_unhandled_rejection.set(callback);
    }

    pub fn set_on_promise_rejection_handled(&self, callback: Option<PromiseRejectionCallback>) {
        self.on_promise_rejection_handled.set(callback);
    }

    /// Names what scripts are in the middle of. A page is not saved until that is over, as no object that scripts left
    /// behind leads to it.
    pub(crate) fn what_is_under_way(&self) -> Option<&'static str> {
        let queues = self.job_queues();
        // NB: Tools keep the context of their realm on the stack, which runs no code.
        let runs_code =
            |context: &ExecutionContext| context.function.get().is_some() || context.executable.get().is_some();
        if self.running_execution_context_if_any().is_some_and(runs_code) || self.run_executable_depth.get() != 0 {
            Some("a script is running")
        } else if !queues.promise_jobs.borrow().is_empty() {
            Some("a promise job is waiting to run")
        } else if !queues.finalization_registry_cleanup_jobs.borrow().is_empty() {
            Some("a finalization registry is waiting to be cleaned up")
        } else if !queues.async_waits.borrow().is_empty() {
            Some("an Atomics.waitAsync() is waiting")
        } else if !queues.timeout_jobs.borrow().is_empty() {
            Some("a timer is waiting")
        } else {
            None
        }
    }

    fn job_queues(&self) -> Gc<JobQueues> {
        *self.job_queues.get().expect("the VM allocates its job queues")
    }

    pub(crate) fn async_waits(&self) -> &GcRefCell<Vec<crate::runtime::async_wait::PendingWait>> {
        &self
            .job_queues
            .get()
            .expect("the VM allocates its job queues")
            .async_waits
    }

    pub(crate) fn timeout_jobs(&self) -> &GcRefCell<Vec<crate::runtime::async_wait::TimeoutJob>> {
        &self
            .job_queues
            .get()
            .expect("the VM allocates its job queues")
            .timeout_jobs
    }

    pub fn is_running_promise_jobs(&self) -> bool {
        self.running_promise_jobs.get()
    }

    pub fn run_executable_depth(&self) -> &Cell<u32> {
        &self.run_executable_depth
    }

    pub fn run_queued_promise_jobs(&self) {
        // A reaction must finish settling its result promise before another job starts, even if its callback runs
        // bytecode that would otherwise trigger another checkpoint.
        if self.running_promise_jobs.get() || self.interrupt_requested() {
            return;
        }
        self.running_promise_jobs.set(true);
        let job_queues = self.job_queues();
        while !self.interrupt_requested() {
            let Some(job) = job_queues.promise_jobs.pop_front() else {
                break;
            };
            let _ = job.run(self);
        }
        self.running_promise_jobs.set(false);
        // NB: A caller that runs code still is in the job that called this.
        if self.run_executable_depth.get() == 0 {
            self.clear_kept_objects_after_synchronous_run();
        }
    }

    // 9.5.4 HostEnqueuePromiseJob ( job, realm ), https://tc39.es/ecma262/#sec-hostenqueuepromisejob
    pub fn enqueue_promise_job(&self, job: PromiseJob, _realm: Option<Gc<Realm>>) {
        // An implementation of HostEnqueuePromiseJob must conform to the requirements in 9.5 as well as the following:
        // - FIXME: If realm is not null, each time job is invoked the implementation must perform implementation-defined steps such that execution is prepared to evaluate ECMAScript code at the time of job's invocation.
        // - FIXME: Let scriptOrModule be GetActiveScriptOrModule() at the time HostEnqueuePromiseJob is invoked. If realm is not null, each time job is invoked the implementation must perform implementation-defined steps
        //          such that scriptOrModule is the active script or module at the time of job's invocation.
        // - Jobs must run in the same order as the HostEnqueuePromiseJob invocations that scheduled them.
        self.job_queues().promise_jobs.push_back(job);
    }

    pub fn run_queued_finalization_registry_cleanup_jobs(&self) {
        let job_queues = self.job_queues();
        // NB: A cleanup that fails is queued again, and it would fail forever once interrupted.
        while !self.interrupt_requested() {
            let Some(finalization_registry) = job_queues.finalization_registry_cleanup_jobs.borrow_mut(self).pop()
            else {
                break;
            };
            // FIXME: Handle any uncatched exceptions here.
            let result = finalization_registry.cleanup(self, None);
            if result.is_err() && finalization_registry.has_empty_cells() {
                job_queues
                    .finalization_registry_cleanup_jobs
                    .borrow_mut(self)
                    .push(finalization_registry);
            }
        }
    }

    // 9.10.4.1 HostEnqueueFinalizationRegistryCleanupJob ( finalizationRegistry ), https://tc39.es/ecma262/#sec-host-cleanup-finalization-registry
    pub fn enqueue_finalization_registry_cleanup_job(&self, finalization_registry: Gc<FinalizationRegistry>) {
        self.job_queues()
            .finalization_registry_cleanup_jobs
            .borrow_mut(self)
            .push(finalization_registry);
    }

    // 27.2.1.9 HostPromiseRejectionTracker ( promise, operation ), https://tc39.es/ecma262/#sec-host-promise-rejection-tracker
    pub fn promise_rejection_tracker(&self, promise: Gc<Promise>, operation: RejectionOperation) {
        match operation {
            RejectionOperation::Reject => {
                // A promise was rejected without any handlers
                if let Some(on_promise_unhandled_rejection) = self.on_promise_unhandled_rejection.get() {
                    on_promise_unhandled_rejection(self, promise);
                }
            }
            RejectionOperation::Handle => {
                // A handler was added to an already rejected promise
                if let Some(on_promise_rejection_handled) = self.on_promise_rejection_handled.get() {
                    on_promise_rejection_handled(self, promise);
                }
            }
        }
    }

    pub fn host_resize_array_buffer(&self) -> HostResizeArrayBuffer {
        self.host_resize_array_buffer.get()
    }

    pub fn set_host_resize_array_buffer(&self, hook: HostResizeArrayBuffer) {
        self.host_resize_array_buffer.set(hook);
    }

    pub fn host_grow_shared_array_buffer(&self) -> HostGrowSharedArrayBuffer {
        self.host_grow_shared_array_buffer.get()
    }

    pub fn set_host_grow_shared_array_buffer(&self, hook: HostGrowSharedArrayBuffer) {
        self.host_grow_shared_array_buffer.set(hook);
    }

    pub fn host_load_imported_module(&self) -> HostLoadImportedModule {
        self.host_load_imported_module.get()
    }

    pub fn set_host_load_imported_module(&self, hook: HostLoadImportedModule) {
        self.host_load_imported_module.set(hook);
    }

    pub fn host_get_import_meta_properties(&self) -> HostGetImportMetaProperties {
        self.host_get_import_meta_properties.get()
    }

    pub fn set_host_get_import_meta_properties(&self, hook: HostGetImportMetaProperties) {
        self.host_get_import_meta_properties.set(hook);
    }

    pub fn host_finalize_import_meta(&self) -> HostFinalizeImportMeta {
        self.host_finalize_import_meta.get()
    }

    pub fn set_host_finalize_import_meta(&self, hook: HostFinalizeImportMeta) {
        self.host_finalize_import_meta.set(hook);
    }

    pub fn host_get_supported_import_attributes(&self) -> HostGetSupportedImportAttributes {
        self.host_get_supported_import_attributes.get()
    }

    pub fn set_host_get_supported_import_attributes(&self, hook: HostGetSupportedImportAttributes) {
        self.host_get_supported_import_attributes.set(hook);
    }

    pub fn set_dynamic_imports_allowed(&self, value: bool) {
        self.dynamic_imports_allowed.set(value);
    }

    pub fn keeps_long_stack_traces(&self) -> bool {
        self.keeps_long_stack_traces.get()
    }

    pub fn set_keeps_long_stack_traces(&self, value: bool) {
        self.keeps_long_stack_traces.set(value);
    }

    pub fn enter_module_execution(&self) {
        self.module_execution_depth.set(self.module_execution_depth.get() + 1);
    }

    pub fn leave_module_execution(&self) {
        assert!(self.module_execution_depth.get() > 0);
        self.module_execution_depth.set(self.module_execution_depth.get() - 1);
    }

    pub fn is_executing_module(&self) -> bool {
        self.module_execution_depth.get() > 0
    }

    pub fn increment_module_async_evaluation_count(&self) -> u64 {
        let count = self.module_async_evaluation_count.get();
        self.module_async_evaluation_count.set(count + 1);
        count
    }

    fn loaded_modules(&self) -> Gc<LoadedModules> {
        *self
            .loaded_modules
            .get()
            .expect("the VM allocates its list of loaded modules")
    }

    pub fn string_to_atom_cache(&self) -> &RefCell<Box<[StringToAtomCacheEntry; STRING_TO_ATOM_CACHE_SIZE]>> {
        &self.string_to_atom_cache
    }

    pub fn characters_to_atom_cache(
        &self,
    ) -> &RefCell<Box<[CharactersToAtomCacheEntry; CHARACTERS_TO_ATOM_CACHE_SIZE]>> {
        &self.characters_to_atom_cache
    }

    pub fn key_concatenation_cache(&self) -> &[KeyConcatenationCacheEntry; KEY_CONCATENATION_CACHE_SIZE] {
        &self.key_concatenation_cache
    }

    /// The concatenation of `lhs` and `rhs`, if remember_key_concatenation() was told of it since the last collection.
    pub fn remembered_key_concatenation(
        &self,
        lhs: Gc<PrimitiveString>,
        rhs: Gc<PrimitiveString>,
    ) -> Option<Gc<PrimitiveString>> {
        let result = self.remembered_string(Value::from_string(lhs), Value::from_string(rhs));
        (!result.is_empty()).then(|| result.as_string())
    }

    /// Remembers that `string` is the concatenation of `lhs` and `rhs`, see KeyConcatenationCacheEntry.
    pub fn remember_key_concatenation(
        &self,
        lhs: Gc<PrimitiveString>,
        rhs: Gc<PrimitiveString>,
        string: Gc<PrimitiveString>,
    ) {
        self.remember_string(Value::from_string(lhs), rhs, string);
    }

    /// The result of Object.prototype.toString for a string-valued @@toStringTag only depends on the tag.
    #[inline]
    pub(crate) fn remembered_object_string(&self, tag: Value) -> Value {
        debug_assert!(tag.is_string());
        self.remembered_string(Value::EMPTY, tag)
    }

    #[inline]
    pub(crate) fn remember_object_string(&self, tag: Gc<PrimitiveString>, string: Gc<PrimitiveString>) {
        self.remember_string(Value::EMPTY, tag, string);
    }

    #[inline]
    fn remembered_string(&self, lhs: Value, rhs: Value) -> Value {
        let entry = &self.key_concatenation_cache[key_concatenation_cache_index(lhs.0, rhs.0)];
        if entry.lhs.get() == lhs.0 && entry.rhs.get() == rhs.0 {
            return Value::from_bits(entry.string.get());
        }
        Value::EMPTY
    }

    fn remember_string(&self, lhs: Value, rhs: Gc<PrimitiveString>, string: Gc<PrimitiveString>) {
        let (lhs, rhs) = (lhs.0, Value::from_string(rhs).0);
        let entry = &self.key_concatenation_cache[key_concatenation_cache_index(lhs, rhs)];
        entry.lhs.set(lhs);
        entry.rhs.set(rhs);
        entry.string.set(Value::from_string(string).0);
    }

    pub fn fly_string_cache(&self) -> &[Cell<Option<Gc<PrimitiveString>>>; FLY_STRING_CACHE_SIZE] {
        &self.fly_string_cache
    }

    pub fn interned_strings(&self) -> &RefCell<HashMap<usize, Gc<PrimitiveString>, foldhash::fast::RandomState>> {
        &self.interned_strings
    }

    pub fn numeric_string_cache(&self) -> &[Cell<Option<Gc<PrimitiveString>>>; NUMERIC_STRING_CACHE_SIZE] {
        &self.numeric_string_cache
    }

    pub fn large_numeric_string_cache(&self) -> &[NumericStringCacheEntry; LARGE_NUMERIC_STRING_CACHE_SIZE] {
        &self.large_numeric_string_cache
    }

    pub fn empty_string(&self) -> Gc<PrimitiveString> {
        *self.empty_string.get().expect("the VM allocates the empty string")
    }

    /// The error data cell with a stack of no frames that an error data cell gives a reader that may not see its frames
    /// (see ErrorDataCell::error_data_for()).
    pub(crate) fn error_data_cell_without_frames(&self) -> &ErrorDataCell {
        self.error_data_cell_without_frames
            .get()
            .expect("the VM allocates the error data cell without frames")
    }

    /// A realm with no intrinsics, global object, global environment or host-defined data, which nothing can give it.
    /// An object that belongs to no realm lives in it, and whatever asks that realm for one of those panics.
    pub fn empty_realm(&self) -> Gc<Realm> {
        *self.empty_realm.get_or_init(|| Realm::create_empty(self))
    }

    pub(crate) fn single_latin1_character_strings(
        &self,
    ) -> &[Gc<PrimitiveString>; SINGLE_LATIN1_CHARACTER_STRING_COUNT] {
        self.single_latin1_character_strings
            .get()
            .expect("the VM allocates the single Latin-1 character strings")
    }

    pub fn single_latin1_character_string(&self, character: u8) -> Gc<PrimitiveString> {
        self.single_latin1_character_strings()[usize::from(character)]
    }

    /// The address of the strings of the Latin-1 characters, indexed by character, for JIT code.
    pub fn single_latin1_character_strings_address(&self) -> u64 {
        self.single_latin1_character_strings().as_ptr().expose_provenance() as u64
    }

    pub fn regex_cache(&self) -> &RegexCache {
        &self.regex_cache
    }

    pub fn json_parse_cache(&self) -> &JsonParseCache {
        &self.json_parse_cache
    }

    /// Reuse literal substitutions in long strings. The table is lazy and cleared at every collection.
    pub(crate) fn string_replacement_slots(
        &self,
        string: Gc<PrimitiveString>,
        search: Gc<PrimitiveString>,
        replacement: Gc<PrimitiveString>,
    ) -> &[StringReplacementSlot] {
        const SLOT_COUNT: usize = 1024;
        const WAYS: usize = 4;
        let slots = self.string_replacements.get_or_init(|| {
            let mut slots = Vec::with_capacity(SLOT_COUNT);
            slots.resize_with(SLOT_COUNT, StringReplacementSlot::default);
            slots.into_boxed_slice()
        });
        let hash = crate::runtime::primitive_string::u64_hash(
            (string.as_ptr().addr() as u64)
                ^ (search.as_ptr().addr() as u64).rotate_left(21)
                ^ (replacement.as_ptr().addr() as u64).rotate_left(42),
        );
        let first = hash as usize % (SLOT_COUNT / WAYS) * WAYS;
        &slots[first..first + WAYS]
    }

    pub fn json_stringify_cache(&self) -> &JsonStringifyCache {
        &self.json_stringify_cache
    }

    pub fn cached_strings(&self) -> &CachedStrings {
        self.cached_strings.get().expect("the VM allocates the cached strings")
    }

    pub fn well_known_symbols(&self) -> &WellKnownSymbols {
        self.well_known_symbols
            .get()
            .expect("the VM creates the well-known symbols")
    }

    pub fn global_symbol_registry(&self) -> Gc<GlobalSymbolRegistry> {
        *self
            .global_symbol_registry
            .get()
            .expect("the VM creates the global symbol registry")
    }

    pub fn register_native_function(&self, entry: NativeFunctionTableEntry) -> u32 {
        let function = entry.function.expect("a native function has a function pointer");
        let key = (function as usize, entry.function_type as u32);
        if let Some(index) = self.native_function_indices.borrow().get(&key) {
            return *index;
        }

        let index = self.native_function_count.get();
        assert!(
            (index as usize) < NATIVE_FUNCTION_TABLE_CAPACITY,
            "the native function table is full"
        );
        self.native_function_table.borrow_mut().as_mut_slice()[index as usize] = entry;
        self.native_function_count.set(index + 1);
        self.native_function_indices.borrow_mut().insert(key, index);
        index
    }

    pub fn native_function(&self, index: u32, expected_type: NativeFunctionType) -> RawNativeFunctionPointer {
        let table = self.native_function_table.borrow();
        let entry = &table.as_slice()[(index & NATIVE_FUNCTION_TABLE_INDEX_MASK) as usize];
        assert!(entry.function_type == expected_type);
        assert!(entry.function.is_some());
        entry.function
    }

    /// Pushes `context`, unless so little of the native stack is left that the next call could overflow it.
    #[inline]
    pub fn push_execution_context_checking_stack_space(
        &self,
        context: NonNull<ExecutionContext>,
    ) -> ThrowCompletionOr<()> {
        // Ensure we got some stack space left, so the next function call doesn't kill us.
        if self.did_reach_stack_space_limit() {
            return self.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }
        self.push_execution_context(context);
        Ok(())
    }

    /// push_execution_context_checking_stack_space() of a suspended context that resumes, such as that of a generator.
    #[inline(always)]
    pub fn push_resumed_execution_context_checking_stack_space(
        &self,
        context: NonNull<ExecutionContext>,
    ) -> ThrowCompletionOr<()> {
        // Ensure we got some stack space left, so the next function call doesn't kill us.
        if self.did_reach_stack_space_limit() {
            return self.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }
        // SAFETY: The caller passes a live context.
        let realm = unsafe { context.as_ref() }.realm_of_resumed_frame();
        self.push_execution_context_in_realm(context, realm);
        Ok(())
    }

    // 9.4.1 GetActiveScriptOrModule ( ), https://tc39.es/ecma262/#sec-getactivescriptormodule
    pub fn get_active_script_or_module(&self) -> ScriptOrModule {
        self.active_script_or_module_visible_to(self.current_realm())
    }

    /// GetActiveScriptOrModule(), as code of the realm sees it.
    pub fn active_script_or_module_visible_to(&self, observer: Option<Gc<Realm>>) -> ScriptOrModule {
        // 1. If the execution context stack is empty, return null.
        if self.running_execution_context().is_none() {
            return ScriptOrModule::Empty;
        }

        // 2. Let executionContext be the topmost execution context on the execution context stack whose ScriptOrModule
        //    component is not null.
        // AD-HOC: Skip the scripts of isolated realms, whose URLs the observer must not see.
        let mut script_or_module = ScriptOrModule::Empty;
        self.for_each_execution_context_top_to_bottom(|execution_context| {
            let candidate = execution_context.script_or_module();
            let script_realm = match candidate {
                ScriptOrModule::Empty => return ControlFlow::Continue(()),
                ScriptOrModule::Script(script) => script.realm(),
                ScriptOrModule::Module(module) => module.realm(),
            };
            if observer.is_some_and(|observer| script_realm.is_isolated_from(observer)) {
                return ControlFlow::Continue(());
            }
            script_or_module = candidate;
            ControlFlow::Break(())
        });

        // 3. If no such execution context exists, return null.
        // 4. Return executionContext's ScriptOrModule.
        script_or_module
    }

    /// The VM whose heap is the default heap of this thread, for an embedder that is called without being handed a
    /// VM or a cell. The thread must have such a VM.
    #[inline]
    pub fn of_this_thread() -> &'static Vm {
        let vm = VM_OF_THIS_THREAD.get();
        assert!(!vm.is_null(), "the thread has a VM");
        // SAFETY: The VM stays at this address until it is dropped, which clears the pointer, and nothing on the
        //         thread runs past the drop of its VM.
        unsafe { &*vm }
    }

    /// The VM whose heap `cell` lives in.
    pub(crate) fn of_cell<T: GcCell>(cell: &T) -> &Vm {
        assert!(
            crate::gc::class::is_in_heap_region(core::ptr::from_ref(cell).addr()),
            "a {} that has yet to be allocated is in no heap",
            T::CLASS.name
        );
        // SAFETY: The cell is in the heap region, so it is a cell of a heap, which the VM creates with itself as the
        //         context and outlives every cell in.
        unsafe { &*capi::gc_cell_heap_context(core::ptr::from_ref(cell).cast()).cast::<Vm>() }
    }

    #[inline]
    pub(crate) fn running_execution_context_ref(&self) -> &ExecutionContext {
        self.running_execution_context_if_any()
            .expect("there is a running execution context")
    }

    /// The running execution context, if there is one.
    ///
    /// NB: Callers that deallocate the running frame keep using running_execution_context(), since the reference
    ///     would outlive the frame.
    #[inline]
    pub(crate) fn running_execution_context_if_any(&self) -> Option<&ExecutionContext> {
        // SAFETY: The running execution context is live while it runs, which outlasts any use of this reference by
        // the code running in it.
        self.running_execution_context()
            .map(|context| unsafe { context.as_ref() })
    }

    /// The number of arguments the running execution context has slots for.
    #[inline]
    pub fn argument_count(&self) -> usize {
        self.running_execution_context_ref().argument_count.get() as usize
    }

    #[inline]
    pub fn argument(&self, index: usize) -> Value {
        self.running_execution_context_ref().argument(index)
    }

    #[inline]
    pub fn this_value(&self) -> Value {
        let this_value = self.running_execution_context_ref().this_value.get();
        assert!(!this_value.is_empty(), "the running execution context has a this value");
        this_value
    }

    pub fn lexical_environment(&self) -> Option<Gc<Environment>> {
        self.running_execution_context_ref().lexical_environment.get()
    }

    pub fn active_function_object(&self) -> Option<Gc<FunctionObject>> {
        self.running_execution_context_ref().function.get()
    }
}

impl Vm {
    pub fn execution_context_stack_is_empty(&self) -> bool {
        self.head.execution_context_stack_length.get() == 0
    }

    pub fn variable_environment(&self) -> Option<Gc<Environment>> {
        self.running_execution_context_ref().variable_environment()
    }

    /// The Realm of the running execution context, which C++ VM::realm() dereferences.
    fn running_realm(&self) -> Gc<Realm> {
        self.current_realm().expect("the running execution context has a realm")
    }

    pub fn global_object(&self) -> Gc<Object> {
        self.running_realm().global_object()
    }

    pub fn global_declarative_environment(&self) -> Gc<DeclarativeEnvironment> {
        self.running_realm().global_declarative_environment()
    }

    // 9.1.2.1 GetIdentifierReference ( envRecord, name, strict ), https://tc39.es/ecma262/#sec-getidentifierreference
    pub fn get_identifier_reference(
        &self,
        mut environment: Option<Gc<Environment>>,
        name: Utf16FlyString,
        strict: Strict,
        mut hops: usize,
    ) -> ThrowCompletionOr<Reference> {
        // NB: The recursion of step 5 is a loop, so that a long chain of environments does not grow the stack.
        loop {
            // 1. If envRecord is null, then
            let Some(current) = environment else {
                // a. Return the Reference Record { [[Base]]: unresolvable, [[ReferencedName]]: name, [[Strict]]: strict, [[ThisValue]]: empty }.
                return Ok(Reference::new(None, name, strict, None));
            };

            // 2. Let exists be ? envRecord.HasBinding(name).
            let mut index = None;
            let exists = current.has_binding(self, &name, Some(&mut index))?;

            // 3. If exists is true, then
            if exists {
                // Note: This is an optimization for looking up the same reference.
                let environment_coordinate = index.map(|index| EnvironmentCoordinate {
                    hops: u32::try_from(hops).expect("the hop count fits in u32"),
                    index: u32::try_from(index).expect("the binding index fits in u32"),
                });

                // a. Return the Reference Record { [[Base]]: envRecord, [[ReferencedName]]: name, [[Strict]]: strict, [[ThisValue]]: empty }.
                return Ok(Reference::new(Some(current), name, strict, environment_coordinate));
            }

            // 4. Let outer be envRecord.[[OuterEnv]].
            // 5. Return ? GetIdentifierReference(outer, name, strict).
            environment = current.outer_environment();
            hops += 1;
        }
    }

    // 9.4.2 ResolveBinding ( name [ , env ] ), https://tc39.es/ecma262/#sec-resolvebinding
    pub fn resolve_binding(
        &self,
        name: &Utf16FlyString,
        strict: Strict,
        environment: Option<Gc<Environment>>,
    ) -> ThrowCompletionOr<Reference> {
        // 1. If env is not present or if env is undefined, then
        //     a. Set env to the running execution context's LexicalEnvironment.
        let environment = environment.or_else(|| self.lexical_environment());

        // 2. Assert: env is an Environment Record.
        let environment = environment.expect("ResolveBinding has an environment to resolve in");

        // 3. If the source text matched by the syntactic production that is being evaluated is contained in strict mode code, let strict be true; else let strict be false.
        // NOTE: We take this as a parameter.

        // 4. Return ? GetIdentifierReference(env, name, strict).
        self.get_identifier_reference(Some(environment), name.clone(), strict, 0)

        // NOTE: The spec says:
        //       Note: The result of ResolveBinding is always a Reference Record whose [[ReferencedName]] field is name.
        //       But this is not actually correct as GetIdentifierReference (or really the methods it calls) can throw.
    }

    // 9.4.4 ResolveThisBinding ( ), https://tc39.es/ecma262/#sec-resolvethisbinding
    pub fn resolve_this_binding(&self) -> ThrowCompletionOr<Value> {
        // OPTIMIZATION: A frame that answers for the environment has the this value, which is empty while it is not
        //               initialized.
        if function_with_frame_as_this_environment(self).is_some() {
            let this_value = self.running_execution_context_ref().this_value.get();
            if this_value.is_empty() {
                return self.throw_completion(ErrorKind::ReferenceError, ErrorType::ThisHasNotBeenInitialized, &[]);
            }
            return Ok(this_value);
        }

        // 1. Let envRec be GetThisEnvironment().
        let environment = get_this_environment(self);

        // 2. Return ? envRec.GetThisBinding().
        environment.get_this_binding(self)
    }

    // 9.4.5 GetNewTarget ( ), https://tc39.es/ecma262/#sec-getnewtarget
    pub fn get_new_target(&self) -> Value {
        // OPTIMIZATION: A frame that answers for the environment has the new target.
        if function_with_frame_as_this_environment(self).is_some() {
            return self.running_execution_context_ref().new_target.get();
        }

        // 1. Let envRec be GetThisEnvironment().
        let environment = get_this_environment(self);

        // 2. Assert: envRec has a [[NewTarget]] field.
        // 3. Return envRec.[[NewTarget]].
        environment
            .downcast::<FunctionEnvironment>()
            .expect("the this environment of new.target is a function environment")
            .new_target()
    }

    // 9.4.5 GetGlobalObject ( ), https://tc39.es/ecma262/#sec-getglobalobject
    pub fn get_global_object(&self) -> Gc<Object> {
        // 1. Let currentRealm be the current Realm Record.
        let current_realm = self.current_realm().expect("there is a current realm");

        // 2. Return currentRealm.[[GlobalObject]].
        current_realm.global_object()
    }
}

thread_local! {
    /// The VM whose heap is the default heap of this thread, if there is one.
    static VM_OF_THIS_THREAD: Cell<*const Vm> = const { Cell::new(core::ptr::null()) };
}

impl Drop for Vm {
    fn drop(&mut self) {
        if let Some(agent) = self.async_wait_agent.get() {
            agent.close();
        }
        for wait in self.async_waits().borrow().iter() {
            ak::waiter_list::cancel_async_waiter(&wait.waiter);
        }
        self.async_waits().borrow_mut(self).clear();
        if self.options.become_thread_default_heap {
            libregex_rust::vm::set_interrupt_flag_of_this_thread(core::ptr::null());
        }
        // The debugger holds weak references to executables, which go away with the heap.
        drop(self.debugger.take());
        // So do these caches of shapes. A weak reference that outlives the heap also keeps its weak block allocated.
        self.json_parse_cache = JsonParseCache::default();
        self.json_stringify_cache = JsonStringifyCache::new();
        // Compile jobs that are still running are abandoned; their results are dropped when they finish.
        self.jit.abandon_compile_jobs();
        // The heap's final collection destroys every cell, so it has to happen while the rest of the VM exists.
        drop(self.heap.take());
        // NB: Only the VM that the thread's slot holds lets go of it.
        if VM_OF_THIS_THREAD.get() == core::ptr::from_mut(self).cast_const() {
            VM_OF_THIS_THREAD.set(core::ptr::null());
        }
    }
}

// SAFETY: gather_roots() visits the VM's roots. The caches it skips are weak, and the VM clears them of dead cells after
// each collection.
unsafe impl Trace for Vm {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.gather_roots(visitor);
    }
}

unsafe extern "C" fn gather_roots(context: *mut c_void, visitor: *mut GCVisitor) {
    // SAFETY: The heap was created with the VM as its context, and LibGC passes a live visitor.
    let (vm, mut visitor) = unsafe { (&*context.cast::<Vm>(), Visitor::from_raw(visitor)) };
    vm.gather_roots(&mut visitor);
}

/// Installs the compiles that finished since JavaScript last ran, before a collection that a timer starts. A compile
/// job keeps every cell its snapshot refers to alive, which can be the whole document of a frame that went away, and
/// nothing else would finish the job of a page that went quiet. Installed code lets go of realms that died.
unsafe extern "C" fn install_finished_compiles(context: *mut c_void) {
    // SAFETY: The callback was registered with the VM as its context.
    let vm = unsafe { &*context.cast::<Vm>() };
    crate::jit::tier_up::install_finished_compiles(vm);
}

unsafe extern "C" fn sweep(context: *mut c_void) {
    // SAFETY: The sweep callback was registered with the VM as its context.
    let vm = unsafe { &*context.cast::<Vm>() };
    // SAFETY: LibGC runs sweep callbacks once the marks are final, before it sweeps the cells that died.
    let sweep = unsafe { Sweep::new(vm) };
    vm.code_flushing.finish_pass(vm, &sweep);
    crate::parser::release_idle_reparse_contexts();
    // NB: The VM has no heap anymore when this runs for the last collection of a heap that goes away.
    if vm.heap.get().is_some_and(Heap::is_returning_memory_to_system) {
        crate::source_text::park_all_source_texts();
        vm.regex_cache.clear();
        vm.json_parse_cache.release_idle_memory();
        ak::release_idle_thread_memory();
    } else {
        crate::source_text::park_idle_source_texts();
        vm.regex_cache.remove_unused();
    }
    vm.remove_dead_async_waits(&sweep);
    vm.remove_dead_cells_from_weak_containers(&sweep);
    vm.remove_dead_strings_from_weak_caches(&sweep);
    vm.remove_dead_cells_from_property_lookup_caches(&sweep);
    vm.clear_idle_collection_counts_of_running_executables();
    vm.remove_dead_objects_from_unimplemented_properties(&sweep);
    vm.remove_dead_functions_from_indexed_dictionaries(&sweep);
    if let Some(debugger) = vm.debugger() {
        debugger.remove_dead_executables(&sweep);
    }
}

unsafe extern "C" fn flush_idle_jit_code(context: *mut c_void) {
    // SAFETY: The task was enqueued with the VM as its context.
    let vm = unsafe { &*context.cast::<Vm>() };
    vm.code_flushing.flush_idle_jit_code(vm);
}

unsafe extern "C" fn enqueue_cleanup_jobs_of_finalization_registries_with_dead_cells(context: *mut c_void) {
    // SAFETY: The task was enqueued with the VM as its context.
    let vm = unsafe { &*context.cast::<Vm>() };
    vm.enqueue_cleanup_jobs_of_finalization_registries_with_dead_cells();
}

/// VM::TypeErrorRealmScope.
pub struct TypeErrorRealmScope<'vm> {
    vm: &'vm Vm,
    previous: TypeErrorRealmOverride,
}

impl Drop for TypeErrorRealmScope<'_> {
    fn drop(&mut self) {
        self.vm.restore_type_error_realm_override(self.previous);
    }
}

/// The realm that TypeErrors are created in at an execution context stack depth, if any.
#[derive(Clone, Copy)]
pub struct TypeErrorRealmOverride {
    pub realm: Option<Gc<Realm>>,
    pub depth: usize,
}

/// An element of VM::stack_trace(): a frame's execution context, its function and where it is in its executable, if it
/// runs one. A frame of a call that JIT code inlined has the execution context of the function it is inlined in.
#[derive(Clone, Trace)]
pub struct StackTraceElement {
    #[gc(untraced)]
    pub execution_context: NonNull<ExecutionContext>,
    pub function: Option<Gc<FunctionObject>>,
    pub executable: Option<Gc<Executable>>,
    #[gc(untraced)]
    pub source_range: Option<SourceRange>,
}

impl StackTraceElement {
    /// The name of the function or script that the frame runs, as call stacks show it, or the empty string for a frame
    /// that runs no executable.
    pub fn function_name(&self) -> Utf16FlyString {
        self.executable.map(|executable| executable.name()).unwrap_or_default()
    }

    /// The source code of the executable that the frame runs, if it runs one that has source code.
    pub fn source_code(&self) -> Option<Rc<SourceCode>> {
        self.executable?.source_code().cloned()
    }
}

/// A frame of VM::for_each_stack_frame_top_to_bottom(): an execution context, or a frame of a call that JIT code
/// inlined, with the execution context of the function it is inlined in.
#[derive(Clone, Copy)]
pub struct StackFrame<'a> {
    pub execution_context: &'a ExecutionContext,
    pub function: Option<Gc<FunctionObject>>,
    pub executable: Option<Gc<Executable>>,
    pub program_counter: u32,
    /// For a frame of a call that JIT code inlined: where its values are.
    pub inlined_call: Option<InlinedCallStackFrame>,
}

impl StackFrame<'_> {
    /// Whether the frame is of a function or a script, rather than an execution context that the host runs steps in.
    pub fn runs_code(&self) -> bool {
        self.function.is_some() || self.executable.is_some()
    }

    /// The executable whose source the frame is in, or none for a frame that runs no bytecode.
    fn executable_with_source(&self) -> Option<Gc<Executable>> {
        // NB: Builtins written in JavaScript show up like other builtins, without a position in their source.
        let runs_builtin = self
            .function
            .is_some_and(|function| function.is::<NativeJavaScriptBackedFunction>());
        self.executable.filter(|_| !runs_builtin)
    }

    /// Where the frame is in the source of its executable, which is nowhere for a frame that runs no bytecode.
    pub fn source_range(&self) -> Option<SourceRange> {
        self.executable_with_source()
            .map(|executable| executable.get_source_range(self.program_counter))
    }
}

/// Where the values of a frame of a call that JIT code inlined are: the inlined call site of the code running the
/// execution context of the stack frame, the JIT frame, and the frame's frame state there (see
/// jit::translate::call_site_frame_arguments()).
#[derive(Clone, Copy)]
pub struct InlinedCallStackFrame {
    pub site: u32,
    pub frame_pointer: u64,
    pub frame_state: usize,
}

/// TextCodec's UTF-8 decoder, unless the bytes start with a byte order mark, which picks the encoding instead. Both
/// replace what they cannot decode.
fn decode_module_source(bytes: &[u8]) -> Vec<u16> {
    let decode_utf16 = |bytes: &[u8], code_unit_from_bytes: fn([u8; 2]) -> u16| {
        let (chunks, remainder) = bytes.as_chunks::<2>();
        let mut code_units: Vec<u16> = char::decode_utf16(chunks.iter().map(|&chunk| code_unit_from_bytes(chunk)))
            .map(|decoded| decoded.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect::<String>()
            .encode_utf16()
            .collect();
        if !remainder.is_empty() {
            code_units.push(char::REPLACEMENT_CHARACTER as u16);
        }
        code_units
    };
    if let Some(bytes) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(bytes).encode_utf16().collect();
    }
    if let Some(bytes) = bytes.strip_prefix(b"\xFE\xFF") {
        return decode_utf16(bytes, u16::from_be_bytes);
    }
    if let Some(bytes) = bytes.strip_prefix(b"\xFF\xFE") {
        return decode_utf16(bytes, u16::from_le_bytes);
    }
    String::from_utf8_lossy(bytes).encode_utf16().collect()
}

/// Whether a file or directory is at `path`, FileSystem::exists().
fn file_exists(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

/// FileSystem::is_directory()
fn is_directory(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

fn resolve_module_filename(filename: &str, module_type: &str) -> String {
    let extensions: &[&str] = if module_type == "json" {
        &["json"]
    } else {
        &["js", "mjs"]
    };
    if !file_exists(filename) {
        for extension in extensions {
            // import "./foo" -> import "./foo.ext"
            let resolved_filepath = format!("{filename}.{extension}");
            if file_exists(&resolved_filepath) {
                return resolved_filepath;
            }
        }
    } else if is_directory(filename) {
        for extension in extensions {
            // import "./foo" -> import "./foo/index.ext"
            let resolved_filepath = lexical_path::join(filename, &format!("index.{extension}"));
            if file_exists(&resolved_filepath) {
                return resolved_filepath;
            }
        }
    }
    filename.to_string()
}

impl Vm {
    // 13.3.12.1 Runtime Semantics: Evaluation, https://tc39.es/ecma262/#sec-meta-properties-runtime-semantics-evaluation
    // ImportMeta branch only
    pub fn get_import_meta(&self) -> Gc<Object> {
        // 1. Let module be GetActiveScriptOrModule().
        let ScriptOrModule::Module(module) = self.get_active_script_or_module() else {
            unreachable!("import.meta is only evaluated in the code of a module");
        };

        // 2. Assert: module is a Source Text Module Record.
        let module = module
            .downcast::<SourceTextModule>()
            .expect("import.meta is only evaluated in the code of a Source Text Module Record");

        // 3. Let importMeta be module.[[ImportMeta]].
        // 5. Else,
        if let Some(import_meta) = module.import_meta() {
            // a. Assert: Type(importMeta) is Object.
            // Note: This is always true by the type.

            // b. Return importMeta.
            return import_meta;
        }

        // 4. If importMeta is empty, then
        // a. Set importMeta to OrdinaryObjectCreate(null).
        let realm = self.current_realm().expect("import.meta is evaluated in a realm");
        let import_meta = Object::create(self, realm, None);

        // b. Let importMetaValues be HostGetImportMetaProperties(module).
        let import_meta_values = (self.host_get_import_meta_properties.get())(self, module);

        // c. For each Record { [[Key]], [[Value]] } p of importMetaValues, do
        for index in 0..import_meta_values.len() {
            let (key, value) = import_meta_values.get(index).expect("the index is in bounds");
            // i. Perform ! CreateDataPropertyOrThrow(importMeta, p.[[Key]], p.[[Value]]).
            import_meta.create_data_property_or_throw(self, &key, value).must();
        }

        // d. Perform HostFinalizeImportMeta(importMeta, module).
        (self.host_finalize_import_meta.get())(self, import_meta, module);

        // e. Set module.[[ImportMeta]] to importMeta.
        module.set_import_meta(import_meta);

        // f. Return importMeta.
        import_meta
    }

    fn get_stored_module(&self, filename: &str) -> Option<Gc<Module>> {
        // Note the spec says:
        // If this operation is called multiple times with the same (referrer, specifier) pair and it performs
        // FinishLoadingImportedModule(referrer, specifier, payload, result) where result is a normal completion,
        // then it must perform FinishLoadingImportedModule(referrer, specifier, payload, result) with the same result each time.

        // Editor's Note from https://tc39.es/ecma262/#sec-hostresolveimportedmodule
        // The above text requires that hosts support JSON modules when imported with type: "json" (and HostLoadImportedModule
        // completes normally), but it does not prohibit hosts from supporting JSON modules when imported without type: "json".

        // FIXME: This should probably check referrer as well.
        self.loaded_modules()
            .stored_modules
            .borrow()
            .iter()
            .find(|stored_module| stored_module.filename == filename)
            .map(|stored_module| stored_module.module)
    }

    fn store_module(&self, referrer: ImportedModuleReferrer, filename: String, module: Gc<Module>) {
        self.loaded_modules()
            .stored_modules
            .borrow_mut(self)
            .push(StoredModule {
                referrer,
                filename,
                module_type: String::new(),
                module,
                has_once_started_linking: true,
            });
    }

    /// Visits each module that later imports of its file give, as nothing else may lead to it.
    pub(crate) fn for_each_stored_module(&self, visit: impl FnMut(Gc<Module>)) {
        let loaded_modules = self.loaded_modules();
        let stored_modules = loaded_modules.stored_modules.borrow();
        stored_modules
            .iter()
            .map(|stored_module| stored_module.module)
            .for_each(visit);
    }

    /// Has later imports of the file of `module` give this one, which no import loaded.
    pub(crate) fn store_module_by_filename(&self, module: Gc<CyclicModule>) {
        let filename = module.filename().to_string();
        if !filename.is_empty() {
            let absolute_filename = resolve_module_filename(&lexical_path::absolute_path(".", &filename), "");
            if self.get_stored_module(&absolute_filename).is_none() {
                self.store_module(
                    ImportedModuleReferrer::CyclicModule(module),
                    absolute_filename,
                    module.upcast(),
                );
            }
        }
    }

    pub fn link_and_eval_module(&self, module: Gc<CyclicModule>) -> ThrowCompletionOr<Gc<Promise>> {
        // Register the entry module before loading dependencies so self-imports resolve to this Module Record.
        self.store_module_by_filename(module);

        let module: Gc<Module> = module.upcast();
        let promise_capability = module.load_requested_modules(self, ForeignCellSlot::empty());

        let promise = promise_of(promise_capability);
        if promise.state() == PromiseState::Rejected {
            crate::embedding::completion::log_exception_if_enabled(self, promise.result());
            return Err(Throw::new(promise.result()));
        }

        module.link(self)?;

        let evaluated_value = Root::new(self, promise_of(module.evaluate(self)?));

        self.run_queued_promise_jobs();

        if evaluated_value.get().state() == PromiseState::Rejected {
            crate::embedding::completion::log_exception_if_enabled(self, evaluated_value.get().result());
            return Err(Throw::new(evaluated_value.get().result()));
        }

        // The host owns the tasks that can resume a suspended module, so it also observes the evaluation promise.
        Ok(evaluated_value.value())
    }

    // 16.2.1.8 HostLoadImportedModule ( referrer, specifier, hostDefined, payload ), https://tc39.es/ecma262/#sec-HostLoadImportedModule
    pub fn load_imported_module(
        vm: &Vm,
        referrer: ImportedModuleReferrer,
        module_request: &ModuleRequest,
        _host_defined: Option<NonNull<c_void>>,
        payload: ImportedModulePayload,
    ) {
        // An implementation of HostLoadImportedModule must conform to the following requirements:
        //
        // - The host environment must perform FinishLoadingImportedModule(referrer, specifier, payload, result),
        //   where result is either a normal completion containing the loaded Module Record or a throw completion,
        //   either synchronously or asynchronously.
        // - If this operation is called multiple times with the same (referrer, specifier) pair and it performs
        //   FinishLoadingImportedModule(referrer, specifier, payload, result) where result is a normal completion,
        //   then it must perform FinishLoadingImportedModule(referrer, specifier, payload, result) with the same result each time.
        // - If moduleRequest.[[Attributes]] has an entry entry such that entry.[[Key]] is "type" and entry.[[Value]] is "json",
        //   when the host environment performs FinishLoadingImportedModule(referrer, moduleRequest, payload, result), result
        //   must either be the Completion Record returned by an invocation of ParseJSONModule or a throw completion.
        // - The operation must treat payload as an opaque value to be passed through to FinishLoadingImportedModule.
        //
        // The actual process performed is host-defined, but typically consists of performing whatever I/O operations are necessary to
        // load the appropriate Module Record. Multiple different (referrer, specifier) pairs may map to the same Module Record instance.
        // The actual mapping semantics is host-defined but typically a normalization process is applied to specifier as part of the
        // mapping process. A typical normalization process would include actions such as expansion of relative and abbreviated path specifiers.

        let module_specifier = Utf16View::of_fly_string(&module_request.module_specifier).to_utf8();

        // Here we check, against the spec, if payload is a promise capability, meaning that this was called for a dynamic import
        if matches!(payload, ImportedModulePayload::PromiseCapability(_)) && !vm.dynamic_imports_allowed.get() {
            // If you are here because you want to enable dynamic module importing make sure it won't be a security problem
            // by checking the default implementation of HostImportModuleDynamically and creating your own hook or calling
            // vm.allow_dynamic_imports().
            finish_loading_imported_module(
                vm,
                referrer,
                module_request,
                payload,
                vm.throw_completion(ErrorKind::InternalError, ErrorType::DynamicImportNotAllowed, &[]),
            );
            return;
        }

        let module_type = module_request
            .attributes()
            .iter()
            .find(|attribute| Utf16View::of_string(&attribute.key).to_utf8() == "type")
            .map(|attribute| Utf16View::of_string(&attribute.value).to_utf8())
            .unwrap_or_default();

        let base_filename = match referrer {
            ImportedModuleReferrer::Realm(_) => {
                // Generally within ECMA262 we always get a referencing_script_or_module. However, ShadowRealm gives an explicit null.
                // To get around this is we attempt to get the active script_or_module otherwise we might start loading "random" files from the working directory.
                match vm.get_active_script_or_module() {
                    ScriptOrModule::Empty => ".".to_string(),
                    ScriptOrModule::Script(script) => script.filename().to_string(),
                    ScriptOrModule::Module(module) => module.filename().to_string(),
                }
            }
            ImportedModuleReferrer::Script(script) => script.filename().to_string(),
            ImportedModuleReferrer::CyclicModule(module) => module.filename().to_string(),
        };

        let filename = lexical_path::absolute_path(&lexical_path::dirname(&base_filename), &module_specifier);
        let filename = resolve_module_filename(&filename, &module_type);

        if let Some(loaded_module) = vm.get_stored_module(&filename) {
            finish_loading_imported_module(vm, referrer, module_request, payload, Ok(loaded_module));
            return;
        }

        let module_not_found = || {
            vm.throw_completion(
                ErrorKind::SyntaxError,
                ErrorType::ModuleNotFound,
                &[&module_request.module_specifier],
            )
        };

        let Ok(mut file) = std::fs::File::open(&filename) else {
            finish_loading_imported_module(vm, referrer, module_request, payload, module_not_found());
            return;
        };

        // FIXME: Don't read the file in one go.
        let mut file_content = Vec::new();
        if let Err(error) = std::io::Read::read_to_end(&mut file, &mut file_content) {
            let result = if error.kind() == std::io::ErrorKind::OutOfMemory {
                vm.throw_completion(ErrorKind::InternalError, ErrorType::OutOfMemory, &[])
            } else {
                module_not_found()
            };
            finish_loading_imported_module(vm, referrer, module_request, payload, result);
            return;
        }

        let source = decode_module_source(&file_content);
        let realm = vm.current_realm().expect("modules are loaded in a realm");

        // If moduleRequest.[[Attributes]] has an entry entry such that entry.[[Key]] is "type" and entry.[[Value]] is "json",
        // when the host environment performs FinishLoadingImportedModule(referrer, moduleRequest, payload, result), result
        // must either be the Completion Record returned by an invocation of ParseJSONModule or a throw completion.
        let module: ThrowCompletionOr<Gc<Module>> = if module_type == "json" {
            parse_json_module(vm, realm, Utf16View::Utf16(&source), filename).map(Gc::upcast)
        } else {
            // Note: We treat all files as module, so if a script does not have exports it just runs it.
            let source_code = SourceCode::create(Utf16String::from_utf8(&filename), Utf16String::from_utf16(&source));
            match SourceTextModule::parse(vm, source_code, realm, &filename) {
                Err(errors) => vm.throw_completion_with_message(ErrorKind::SyntaxError, errors[0].to_string()),
                Ok(module) => Ok(module.upcast()),
            }
        };

        if let Ok(module) = module {
            vm.store_module(referrer, module.filename().to_string(), module);
        }

        finish_loading_imported_module(vm, referrer, module_request, payload, module);
    }
}
