/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! test-wasm, the runner of the LibWasm tests in Libraries/LibWasm/Tests.

#![cfg(not(test))]

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

use core::cell::RefCell;
use core::ffi::{c_char, c_int, c_void};
use core::ptr::NonNull;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use libgc_api::ForeignCellRoot;
use libjs_rust::api::{
    Array, ArrayBuffer, ArrayBufferOrder, ArrayBufferShared, BigInt, CellRoot, DEFAULT_ATTRIBUTES, EmbedderCell,
    EmbedderClass, EmbedderValue, ErrorKind, Gc, HostObject, JS_HOST_CLASS_OBJECT, JSHostClass, MarkedVec, Must,
    Object, PropertyKey, RawNativeFunctionPointer, Realm, ThrowCompletionOr, Trace, TypedArrayBase, TypedArrayKind,
    Uint8Array, Utf16View, Value as JsValue, Visitor, Vm, error_code_to_string, host_data_of, is_host_instance_of,
    make_typed_array_with_buffer_witness_record, raw_native, typed_array_byte_length, utf16_formatted,
};
use libtest_rust::javascript_test_host::{JavaScriptTestHost, RunFileContext, RunFileHookResult};
use libtest_rust::javascript_test_runner::JSFileResult;
use libwasm_engine::Module;
use libwasm_engine::runtime::entity::{Entity, Handle};
use libwasm_engine::runtime::{
    ExternValue, FunctionAddress, InstanceAddress, InstantiationError, MarkedValues, Store, Trap, Value,
};
use libwasm_engine::types::{
    AddressType, FuncType, GlobalType, HeapType, Limits, MemoryType, RefType, TableType, ValType,
};

/// The store of the current file, and what keeps its entities alive.
#[derive(Default)]
struct State {
    store: Option<NonNull<Store>>,
    spec_test_namespace: HashMap<&'static str, ExternValue>,
    /// The roots of the current file's entities.
    roots: Vec<ForeignCellRoot>,
    /// The cell of each host value, which equal values share.
    host_values: HashMap<u64, CellRoot<EmbedderCell<HostValue>>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn store(vm: &Vm) -> &'static mut Store {
    let store = STATE.with_borrow_mut(|state| {
        *state.store.get_or_insert_with(|| {
            // SAFETY: reset_store() drops this file's store before its VM is destroyed.
            let store = Box::new(unsafe { Store::with_heap(vm.heap().raw()) });
            NonNull::from(Box::leak(store))
        })
    });
    // SAFETY: The store lives until reset_store(), and its functions never call back into script.
    unsafe { &mut *store.as_ptr() }
}

fn reset_store() {
    let state = STATE.take();
    drop(state.roots);
    drop(state.host_values);
    if let Some(store) = state.store {
        // SAFETY: store() leaked the box, and the state held the only way to reach it.
        drop(unsafe { Box::from_raw(store.as_ptr()) });
    }
}

/// Keep an entity of the current file alive.
fn keep<T: Entity>(entity: Handle<T>) -> Handle<T> {
    let cell = NonNull::new(entity.cell().cast()).expect("an entity has a cell");
    // SAFETY: The entity lives, so its cell is live.
    let root = unsafe { ForeignCellRoot::new(cell) };
    STATE.with_borrow_mut(|state| state.roots.push(root));
    entity
}

fn type_error<T>(vm: &Vm, message: impl Into<String>) -> ThrowCompletionOr<T> {
    vm.throw_completion_with_message(ErrorKind::TypeError, message.into())
}

fn key(name: &str) -> PropertyKey {
    PropertyKey::from_utf8(name)
}

/// The value of a host reference (`ref.extern n` in the spec tests).
struct HostValue(u64);

// SAFETY: The value refers to no cell.
unsafe impl Trace for HostValue {
    fn trace<'c>(&'c self, _: &mut Visitor<'c>) {}
}

static HOST_VALUE_CLASS: EmbedderClass<HostValue> = EmbedderClass::new("HostValue");

impl EmbedderValue for HostValue {
    const CLASS: &'static EmbedderClass<Self> = &HOST_VALUE_CLASS;
}

fn host_reference_bits(vm: &Vm, value: u64) -> u64 {
    let cell = STATE.with_borrow(|state| state.host_values.get(&value).map(CellRoot::cell));
    let cell = cell.unwrap_or_else(|| {
        let cell = HostValue::CLASS.allocate(vm, |_| HostValue(value));
        STATE.with_borrow_mut(|state| state.host_values.insert(value, CellRoot::new(cell)));
        cell
    });
    cell.as_ptr() as u64 | 2
}

fn host_reference_value(bits: u64) -> Option<u64> {
    if bits & 3 != 2 {
        return None;
    }
    let cell = NonNull::new((bits & !3) as *mut c_void)?;
    // SAFETY: A reference with these low bits is the address of a live host value cell.
    let cell = unsafe { HostValue::CLASS.downcast(cell) }?;
    Some(cell.0)
}

/// The module that parseWebAssemblyModule() instantiates.
struct WebAssemblyModule {
    instance: InstanceAddress,
}

// SAFETY: The instance is the one cell the module refers to, which this visits.
unsafe impl Trace for WebAssemblyModule {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let cell = NonNull::new(self.instance.cell().cast()).expect("an instance has a cell");
        // SAFETY: The module keeps the instance, so its cell is live.
        unsafe { visitor.visit_foreign_cell(cell) };
    }
}

static WEB_ASSEMBLY_MODULE_CLASS: EmbedderClass<WebAssemblyModule> = EmbedderClass::new("WebAssemblyModule");

impl EmbedderValue for WebAssemblyModule {
    const CLASS: &'static EmbedderClass<Self> = &WEB_ASSEMBLY_MODULE_CLASS;
}

static WEB_ASSEMBLY_MODULE_HOST_CLASS: JSHostClass =
    JSHostClass::new(JS_HOST_CLASS_OBJECT, "WebAssemblyModule", None, core::ptr::null(), 0);

impl WebAssemblyModule {
    fn from_object(object: &Object) -> Option<Gc<EmbedderCell<WebAssemblyModule>>> {
        if !is_host_instance_of(object, &WEB_ASSEMBLY_MODULE_HOST_CLASS) {
            return None;
        }
        // SAFETY: The host data of an object of the class is a module's cell.
        unsafe { Self::CLASS.downcast(host_data_of(object)?) }
    }

    fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        module: Arc<Module>,
        registered: &HashMap<String, InstanceAddress>,
    ) -> ThrowCompletionOr<Gc<HostObject>> {
        ensure_spec_test_namespace(vm);
        let store = store(vm);
        let mut imports = Vec::with_capacity(module.imports.len());
        for import in &module.imports {
            if let Some(&instance) = registered.get(&import.module)
                && let Some(value) = store.instance(instance).export(&import.name)
            {
                imports.push(value);
                continue;
            }
            if import.module == "spectest"
                && let Some(value) =
                    STATE.with_borrow(|state| state.spec_test_namespace.get(import.name.as_str()).copied())
            {
                imports.push(value);
                continue;
            }
            return type_error(vm, "Link failed");
        }
        let instance = match store.instantiate(module, &imports) {
            Ok(instance) => keep(instance),
            Err(InstantiationError::Link(message)) => return type_error(vm, message),
            Err(InstantiationError::Trap(trap)) => return type_error(vm, trap.message()),
        };

        let data = Self::CLASS.allocate(vm, |_| WebAssemblyModule { instance });
        // SAFETY: The class is of kind JS_HOST_CLASS_OBJECT, and the host data is a live cell of the heap.
        let object = unsafe {
            HostObject::create(
                vm,
                realm,
                &WEB_ASSEMBLY_MODULE_HOST_CLASS,
                Some(realm.object_prototype()),
                None,
                Some(NonNull::new_unchecked(data.as_ptr().cast())),
            )
        };
        object.define_capturing_native_function(
            vm,
            realm,
            &key("getExport"),
            (),
            get_export,
            1,
            DEFAULT_ATTRIBUTES,
            None,
        );
        object.define_capturing_native_function(
            vm,
            realm,
            &key("invoke"),
            (),
            wasm_invoke,
            1,
            DEFAULT_ATTRIBUTES,
            None,
        );
        Ok(object)
    }
}

fn ensure_spec_test_namespace(vm: &Vm) {
    if STATE.with_borrow(|state| !state.spec_test_namespace.is_empty()) {
        return;
    }

    let store = store(vm);
    let mut namespace = HashMap::new();
    let mut add = |name: &'static str, value: ExternValue| {
        namespace.insert(name, value);
    };
    let mut add_print = |store: &mut Store, name: &'static str, params: Vec<ValType>| {
        let function = store.allocate_host_function(
            FuncType {
                params,
                results: Vec::new(),
            },
            // Noop, this just needs to exist.
            Rc::new(|_: &mut Store, _: &[Value]| -> Result<MarkedValues, Trap> { Ok(MarkedValues::default()) }),
        );
        add(name, ExternValue::Function(keep(function)));
    };
    add_print(store, "print", vec![]);
    add_print(store, "print_i32", vec![ValType::I32]);
    add_print(store, "print_i64", vec![ValType::I64]);
    add_print(store, "print_f32", vec![ValType::F32]);
    add_print(store, "print_f64", vec![ValType::F64]);
    add_print(store, "print_i32_f32", vec![ValType::I32, ValType::F32]);
    add_print(store, "print_f64_f64", vec![ValType::F64, ValType::F64]);

    let limits = |min, max, address_type| Limits {
        min,
        max: Some(max),
        address_type,
        shared: false,
    };
    let table = |address_type| TableType {
        element: RefType::FUNCREF,
        limits: limits(10, 20, address_type),
    };
    let table32 = store
        .allocate_table(table(AddressType::I32), 0)
        .expect("the table is allocated");
    add("table", ExternValue::Table(keep(table32)));
    let table64 = store
        .allocate_table(table(AddressType::I64), 0)
        .expect("the table is allocated");
    add("table64", ExternValue::Table(keep(table64)));

    let memory = store
        .allocate_memory(MemoryType {
            limits: limits(1, 2, AddressType::I32),
        })
        .expect("the memory is allocated");
    add("memory", ExternValue::Memory(keep(memory)));

    let mut add_global = |name: &'static str, value: ValType, initial: Value| {
        let global = store.allocate_global(GlobalType { value, mutable: false }, initial);
        add(name, ExternValue::Global(keep(global)));
    };
    add_global("global_i32", ValType::I32, Value::I32(666));
    add_global("global_i64", ValType::I64, Value::I64(666));
    add_global("global_f32", ValType::F32, Value::F32(666.6f32.to_bits()));
    add_global("global_f64", ValType::F64, Value::F64(666.6f64.to_bits()));

    STATE.with_borrow_mut(|state| state.spec_test_namespace = namespace);
}

fn read_binary_wasm_file(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let realm = vm.current_realm().expect("readBinaryWasmFile runs in a realm");
    let filename = vm.argument(0).to_utf16_string(vm)?;
    let filename = Utf16View::of_string(&filename);
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(filename.to_wtf8())
    };
    #[cfg(windows)]
    let path = {
        use std::os::windows::ffi::OsStringExt;
        filename.with_utf16_code_units(std::ffi::OsString::from_wide)
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = error
                .raw_os_error()
                .map_or_else(|| error.to_string(), error_code_to_string);
            return type_error(vm, message);
        }
    };
    let array = Uint8Array::create(vm, realm, bytes.len())?;
    array.viewed_array_buffer().overwrite(array.byte_offset(), &bytes);
    Ok(JsValue::from_object(array))
}

fn bytes_of_typed_array(vm: &Vm, value: JsValue, function_name: &str) -> ThrowCompletionOr<Vec<u8>> {
    let object = value.to_object(vm)?;
    let Some(array) = object
        .downcast::<TypedArrayBase>()
        .filter(|array| array.kind() == TypedArrayKind::Uint8Array)
    else {
        return type_error(vm, format!("Expected a Uint8Array argument to {function_name}"));
    };
    let record = make_typed_array_with_buffer_witness_record(&array, ArrayBufferOrder::SeqCst);
    Ok(array
        .viewed_array_buffer()
        .copy_to_byte_buffer(array.byte_offset(), typed_array_byte_length(&record)))
}

fn compile(vm: &Vm, bytes: &[u8]) -> ThrowCompletionOr<Module> {
    libwasm_engine::compile(bytes)
        .or_else(|error| vm.throw_completion_with_message(ErrorKind::SyntaxError, error.to_string()))
}

fn parse_webassembly_module(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let realm = vm.current_realm().expect("parseWebAssemblyModule runs in a realm");
    let bytes = bytes_of_typed_array(vm, vm.argument(0), "parse_webassembly_module")?;
    let module = compile(vm, &bytes)?;

    let mut registered = HashMap::new();
    let import_value = vm.argument(1);
    if import_value.is_object() {
        let import_object = import_value.as_object();
        let keys = import_object.ordinary_own_property_keys(vm)?;
        for &property_key_value in keys.values().iter() {
            let property_key = PropertyKey::from_value(vm, property_key_value).must();
            if !property_key.is_string() {
                continue;
            }
            let module_value = import_object.get_without_side_effects(vm, &property_key);
            let Some(module_object) = module_value
                .is_object()
                .then(|| WebAssemblyModule::from_object(&module_value.as_object()))
                .flatten()
            else {
                continue;
            };
            if let Some(name) = Utf16View::of_fly_string(property_key.as_string()).to_utf8_if_well_formed() {
                registered.insert(name, module_object.instance);
            }
        }
    }

    let object = WebAssemblyModule::create(vm, realm, Arc::new(module), &registered)?;
    Ok(JsValue::from_object(object))
}

fn validate_webassembly_module(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let bytes = bytes_of_typed_array(vm, vm.argument(0), "validate_webassembly_module")?;
    compile(vm, &bytes)?;
    Ok(JsValue::UNDEFINED)
}

/// The most memory the process has had resident, in bytes.
#[cfg(windows)]
fn peak_resident_memory_size(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: The counters are plain data, which the call fills in.
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { core::mem::zeroed() };
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: The counters are writable and of the size passed.
    if unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, size) } == 0 {
        return type_error(vm, "GetProcessMemoryInfo failed");
    }
    Ok(JsValue::from_f64(counters.PeakWorkingSetSize as f64))
}

#[cfg(unix)]
fn peak_resident_memory_size(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    // SAFETY: The usage is plain data, which the call fills in.
    let mut usage: libc::rusage = unsafe { core::mem::zeroed() };
    // SAFETY: The usage is writable.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &raw mut usage) } != 0 {
        return type_error(vm, "getrusage failed");
    }
    let maximum = usage.ru_maxrss as f64;
    // NB: macOS counts the size in bytes, and the others in kilobytes.
    if cfg!(target_os = "macos") {
        Ok(JsValue::from_f64(maximum))
    } else {
        Ok(JsValue::from_f64(maximum * 1024.0))
    }
}

fn typed_array_argument(vm: &Vm, index: usize) -> ThrowCompletionOr<Gc<TypedArrayBase>> {
    let object = vm.argument(index).to_object(vm)?;
    match object.downcast::<TypedArrayBase>() {
        Some(array) => Ok(array),
        None => type_error(vm, "Expected a TypedArray"),
    }
}

fn compare_typed_arrays(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let lhs = typed_array_argument(vm, 0)?;
    let rhs = typed_array_argument(vm, 1)?;
    let lhs_record = make_typed_array_with_buffer_witness_record(&lhs, ArrayBufferOrder::SeqCst);
    let rhs_record = make_typed_array_with_buffer_witness_record(&rhs, ArrayBufferOrder::SeqCst);
    let lhs_byte_length = typed_array_byte_length(&lhs_record);
    let rhs_byte_length = typed_array_byte_length(&rhs_record);
    if lhs_byte_length != rhs_byte_length {
        return Ok(JsValue::from_bool(false));
    }
    let lhs_bytes = lhs
        .viewed_array_buffer()
        .copy_to_byte_buffer(lhs.byte_offset(), lhs_byte_length);
    let rhs_bytes = rhs
        .viewed_array_buffer()
        .copy_to_byte_buffer(rhs.byte_offset(), rhs_byte_length);
    Ok(JsValue::from_bool(lhs_bytes == rhs_bytes))
}

fn is_canonical_nan32_bits(value: u32) -> bool {
    value == 0x7FC0_0000 || value == 0xFFC0_0000
}

fn is_canonical_nan64_bits(value: u64) -> bool {
    value == 0x7FF8_0000_0000_0000 || value == 0xFFF8_0000_0000_0000
}

fn is_canonical_nan32(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let value = vm.argument(0).to_u32(vm)?;
    Ok(JsValue::from_bool(is_canonical_nan32_bits(value)))
}

fn is_canonical_nan64(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let value = vm.argument(0).to_bigint_uint64(vm)?;
    Ok(JsValue::from_bool(is_canonical_nan64_bits(value)))
}

fn is_arithmetic_nan32(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let bits = vm.argument(0).to_u32(vm)?;
    let payload = bits & 0x007F_FFFF;
    Ok(JsValue::from_bool(
        (bits & 0x7F80_0000) == 0x7F80_0000 && payload >= 0x0040_0000,
    ))
}

fn is_arithmetic_nan64(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let bits = vm.argument(0).to_bigint_uint64(vm)?;
    let payload = bits & 0x000F_FFFF_FFFF_FFFF;
    Ok(JsValue::from_bool(
        (bits & 0x7FF0_0000_0000_0000) == 0x7FF0_0000_0000_0000 && payload >= 0x0008_0000_0000_0000,
    ))
}

fn u64_of(vm: &Vm, value: JsValue) -> ThrowCompletionOr<u64> {
    if value.is_bigint() {
        value.to_bigint_uint64(vm)
    } else {
        value.to_length(vm)
    }
}

fn test_simd_vector(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let expected = vm.argument(0).to_object(vm)?;
    let Some(expected_array) = expected.downcast::<Array>() else {
        return type_error(vm, "Expected an Array");
    };
    let got_array = typed_array_argument(vm, 1)?;
    let length = expected_array.get(vm, &key("length"))?.to_u32(vm)?;
    let element_size = 128u32.checked_div(length).unwrap_or(0);
    let mut index = 0u32;
    for expected_index in 0..expected_array.indexed_array_like_size() {
        if !expected_array.has_own_property(vm, &PropertyKey::from(expected_index))? {
            continue;
        }
        let got = u64_of(vm, got_array.get(vm, &PropertyKey::from(index))?)?;
        index += 1;
        let expect = expected_array.get(vm, &PropertyKey::from(expected_index))?;
        if expect.is_string() {
            if element_size != 32 && element_size != 64 {
                return type_error(vm, "Expected element of size 32 or 64");
            }
            let string = Utf16View::of_string(&expect.to_utf16_string(vm)?).to_utf8();
            match string.as_str() {
                "nan:canonical" => {
                    let is_canonical = if element_size == 32 {
                        is_canonical_nan32_bits(got as u32)
                    } else {
                        is_canonical_nan64_bits(got)
                    };
                    if !is_canonical {
                        return Ok(JsValue::from_bool(false));
                    }
                }
                "nan:arithmetic" => {
                    let is_arithmetic = if element_size == 32 {
                        f32::from_bits(got as u32).is_nan()
                    } else {
                        f64::from_bits(got).is_nan()
                    };
                    if !is_arithmetic {
                        return Ok(JsValue::from_bool(false));
                    }
                }
                _ => return type_error(vm, format!("Bad SIMD float expectation: {string}")),
            }
            continue;
        }
        if got != u64_of(vm, expect)? {
            return Ok(JsValue::from_bool(false));
        }
    }
    Ok(JsValue::from_bool(true))
}

fn is_valid_funcref_in(vm: &Vm) -> ThrowCompletionOr<JsValue> {
    let value = vm.argument(0).to_length(vm)?;
    let module_object = vm.argument(1).to_object(vm)?;
    if WebAssemblyModule::from_object(&module_object).is_none() {
        return type_error(vm, "Expected a WebAssemblyModule");
    }
    // NB: A function reference surfaces as its function's address, which is never zero.
    Ok(JsValue::from_bool(value != 0))
}

fn reference_to_js_value(vm: &Vm, bits: u64, ty: RefType) -> JsValue {
    if bits == 0 {
        return JsValue::NULL;
    }
    if let Some(host) = host_reference_value(bits) {
        return JsValue::from_f64(host as f64);
    }
    if bits & 1 != 0 {
        return JsValue::from_f64(f64::from((bits as i32) >> 1));
    }
    if matches!(ty.heap, HeapType::Func | HeapType::NoFunc | HeapType::Concrete(_)) {
        let function = store(vm)
            .function_from_reference(bits)
            .expect("a function reference is a function's");
        return JsValue::from_f64(function.cell() as u64 as f64);
    }
    JsValue::UNDEFINED
}

fn to_js_value(vm: &Vm, value: Value, ty: ValType) -> ThrowCompletionOr<JsValue> {
    Ok(match (value, ty) {
        (Value::I32(value), _) => JsValue::from_f64(f64::from(value)),
        (Value::I64(value), _) => JsValue::from_bigint(BigInt::create_from_i64(vm, value)),
        (Value::F32(bits), _) => JsValue::from_f64(f64::from(bits)),
        (Value::F64(bits), _) => JsValue::from_bigint(BigInt::create_from_u64(vm, bits)),
        (Value::V128(bits), _) => {
            let realm = vm.current_realm().expect("invoke runs in a realm");
            let buffer = ArrayBuffer::create(vm, realm, 16, ArrayBufferShared::No)?;
            buffer.overwrite(0, &bits.to_le_bytes());
            JsValue::from_object(buffer)
        }
        (Value::Ref(bits), ValType::Ref(ty)) => reference_to_js_value(vm, bits, ty),
        (Value::Ref(_), _) => unreachable!("a reference is of a reference type"),
    })
}

fn function_entity(number: f64) -> FunctionAddress {
    // SAFETY: The tests pass addresses of functions that getExport() gave them.
    unsafe { Handle::from_cell(number as u64 as usize as *mut c_void) }.expect("the address is a function's")
}

fn get_export(vm: &Vm, _: &()) -> ThrowCompletionOr<JsValue> {
    let name = vm.argument(0).to_utf16_string(vm)?;
    let object = vm.this_value().to_object(vm)?;
    let Some(module) = WebAssemblyModule::from_object(&object) else {
        return type_error(vm, "Not a WebAssemblyModule");
    };
    let store = store(vm);
    let Some(value) = Utf16View::of_string(&name)
        .to_utf8_if_well_formed()
        .and_then(|name| store.instance(module.instance).export(&name))
    else {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            utf16_formatted("'{}' could not be found", &[&name]),
        );
    };
    match value {
        // NB: A function is its entity's address, which a double holds exactly.
        ExternValue::Function(function) => Ok(JsValue::from_f64(function.cell() as u64 as f64)),
        ExternValue::Global(global) => {
            let global = store.global(global);
            Ok(match global.get() {
                Value::I32(value) => JsValue::from_f64(f64::from(value)),
                Value::I64(value) => JsValue::from_bigint(BigInt::create_from_i64(vm, value)),
                Value::F32(bits) => JsValue::from_f64(f64::from(f32::from_bits(bits))),
                Value::F64(bits) => JsValue::from_f64(f64::from_bits(bits)),
                // NB: The vector is the unsigned 128-bit integer with the low half first.
                Value::V128(bits) => {
                    JsValue::from_bigint(BigInt::create_from_magnitude_bytes_be(vm, false, &bits.to_be_bytes()))
                }
                Value::Ref(bits) => {
                    let ValType::Ref(ty) = global.ty.value else {
                        unreachable!("a reference is of a reference type");
                    };
                    reference_to_js_value(vm, bits, ty)
                }
            })
        }
        _ => vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            utf16_formatted("'{}' does not refer to a function or a global", &[&name]),
        ),
    }
}

fn wasm_invoke(vm: &Vm, _: &()) -> ThrowCompletionOr<JsValue> {
    let address = function_entity(vm.argument(0).to_double(vm)?);
    let store = store(vm);
    let ty = store.function(address).ty.clone();

    if ty.params.len() + 1 > vm.argument_count() {
        return type_error(
            vm,
            format!(
                "Expected {} arguments for call, but found {}",
                ty.params.len() + 1,
                vm.argument_count()
            ),
        );
    }
    let mut arguments = MarkedValues::new(store);
    for (index, &parameter) in ty.params.iter().enumerate() {
        let argument = vm.argument(index + 1);
        let mut double_value = 0.0;
        if !argument.is_bigint() && !argument.is_object() {
            double_value = argument.to_double(vm)?;
        }
        let value = match parameter {
            ValType::I32 => Value::I32(double_value as i64 as i32),
            ValType::I64 if argument.is_bigint() => Value::I64(argument.to_bigint_uint64(vm)? as i64),
            ValType::I64 => Value::I64(double_value as i64),
            ValType::F32 => Value::F32(double_value as u32),
            ValType::F64 if argument.is_bigint() => Value::F64(argument.to_bigint_uint64(vm)?),
            ValType::F64 => Value::F64(double_value.to_bits()),
            ValType::V128 => {
                let object = argument.to_object(vm).must();
                let Some(array) = object.downcast::<TypedArrayBase>() else {
                    return type_error(vm, "Expected typed array");
                };
                let record = make_typed_array_with_buffer_witness_record(&array, ArrayBufferOrder::SeqCst);
                if typed_array_byte_length(&record) < 16 {
                    return type_error(vm, "Expected at least 16 bytes");
                }
                let bytes = array.viewed_array_buffer().copy_to_byte_buffer(array.byte_offset(), 16);
                Value::V128(u128::from_le_bytes(bytes.try_into().expect("the vector is 16 bytes")))
            }
            ValType::Ref(_) if argument.is_null() => Value::Ref(0),
            ValType::Ref(reference) => match reference.heap {
                HeapType::Func => Value::Ref(store.function_reference(function_entity(double_value))),
                HeapType::Extern | HeapType::Any => Value::Ref(host_reference_bits(vm, double_value as u64)),
                _ => return type_error(vm, "GC Heap references are not supported"),
            },
        };
        arguments.push(value, store.trace_of(parameter));
    }

    let values = match store.invoke(address, &arguments) {
        Ok(values) => values,
        Err(trap) => return type_error(vm, format!("Execution trapped: {}", trap.message())),
    };
    match &values[..] {
        [] => Ok(JsValue::NULL),
        [value] => to_js_value(vm, *value, ty.results[0]),
        _ => {
            let js_values = MarkedVec::new(vm);
            for (&value, &result_type) in values.iter().zip(&ty.results) {
                js_values.push(to_js_value(vm, value, result_type)?);
            }
            let realm = vm.current_realm().expect("invoke runs in a realm");
            Ok(JsValue::from_object(Array::create_from_list(vm, realm, &js_values)))
        }
    }
}

const GLOBAL_FUNCTIONS: &[(&str, RawNativeFunctionPointer)] = &[
    ("readBinaryWasmFile", raw_native!(read_binary_wasm_file)),
    ("parseWebAssemblyModule", raw_native!(parse_webassembly_module)),
    ("validateWebAssemblyModule", raw_native!(validate_webassembly_module)),
    ("peakResidentMemorySize", raw_native!(peak_resident_memory_size)),
    ("compareTypedArrays", raw_native!(compare_typed_arrays)),
    ("isCanonicalNaN32", raw_native!(is_canonical_nan32)),
    ("isCanonicalNaN64", raw_native!(is_canonical_nan64)),
    ("isArithmeticNaN32", raw_native!(is_arithmetic_nan32)),
    ("isArithmeticNaN64", raw_native!(is_arithmetic_nan64)),
    ("testSIMDVector", raw_native!(test_simd_vector)),
    ("isValidFuncrefIn", raw_native!(is_valid_funcref_in)),
];

fn run_file(vm: &Vm, _: &RunFileContext<'_>, _: &str, _: Gc<Realm>) -> Result<JSFileResult, RunFileHookResult> {
    reset_store();
    // NB: The heap does not collect the last file's memories when address space runs out.
    vm.heap().collect_garbage();
    Err(RunFileHookResult::RunAsNormal)
}

static HOST: JavaScriptTestHost = JavaScriptTestHost {
    test_root_fragment: "Libraries/LibWasm/Tests",
    global_functions: GLOBAL_FUNCTIONS,
    program_flag: None,
    main_hook: None,
    main_exit_hook: Some(reset_store),
    run_file: Some(run_file),
};

/// The entry point the C++ main of test-wasm calls.
///
/// # Safety
///
/// `argv` must point to `argc` valid C strings, as main() receives them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn test_wasm_main(argc: c_int, argv: *const *const c_char) -> c_int {
    // SAFETY: The caller passes main()'s arguments.
    unsafe { libtest_rust::javascript_test_runner_main(&HOST, argc, argv) }
}
