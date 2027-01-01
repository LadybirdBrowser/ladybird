/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 * Copyright (c) 2022, the SerenityOS developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! wasm: compiles a WebAssembly module, and links, instantiates, and runs it.

#![cfg(not(test))]

#[path = "../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../Libraries/RustPanic.rs"]
mod rust_panic;

use core::cell::{Cell, RefCell};
use core::ffi::{c_char, c_int};
use core::ptr::NonNull;
use std::collections::HashMap;
use std::ffi::CStr;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use ak::float_format::{format_f32, format_f64};
use ak::{GenericLexer, ScopeGuard, Utf16String};
use libcore_rust::args_parser::{ArgsParser, OptionDescription, PositionalArgument, option, option_with_value};
use libgc_api::ForeignCellRoot;
use libjs_rust::api::{
    BigInt, CellRoot, DEFAULT_ATTRIBUTES, ErrorKind, FunctionObject, Gc, MarkedVec, Must, NativeClosure,
    NativeFunction, Object, PropertyKey, Realm, Script, ThrowCompletionOr, Trace, Utf16View, Value as JsValue, Visitor,
    Vm, call, system_error_string, utf16_formatted,
};
use libwasm_engine::Module;
use libwasm_engine::module::{Import, ImportDescription};
use libwasm_engine::runtime::{
    ExternValue, HostFunction, HostOutcome, InstanceAddress, InstantiationError, MarkedValues, Store, Trap, Value, heap,
};
use libwasm_engine::types::{FuncType, HeapType, ValType};
use libwasm_engine::wasi::{self, Wasi};

#[derive(Default)]
struct BenchmarkTimings {
    parse: Vec<f64>,
    validation: Vec<f64>,
    native_compilation: Vec<f64>,
    instantiation: Vec<f64>,
    execution: Vec<f64>,
}

impl BenchmarkTimings {
    fn to_json(&self) -> String {
        let array = |times: &[f64]| {
            let times: Vec<String> = times.iter().map(|&time| format_f64(time)).collect();
            format!("[{}]", times.join(","))
        };
        format!(
            "{{\"parse_time\":{},\"validation_time\":{},\"native_compilation_time\":{},\"instantiation_time\":{},\"execution_time\":{}}}",
            array(&self.parse),
            array(&self.validation),
            array(&self.native_compilation),
            array(&self.instantiation),
            array(&self.execution),
        )
    }
}

/// Command-line export names are byte strings, grouped by module.
type ExportsByModule = HashMap<Vec<u8>, HashMap<Vec<u8>, ExternValue>>;

/// The cells of the entities the utility allocates.
#[derive(Default)]
struct EntityRoots(RefCell<Vec<ForeignCellRoot>>);

impl EntityRoots {
    fn keep<T>(&self, entity: libwasm_engine::runtime::entity::Handle<T>) -> libwasm_engine::runtime::entity::Handle<T>
    where
        T: libwasm_engine::runtime::entity::Entity,
    {
        let cell = NonNull::new(entity.cell().cast()).expect("an entity has a cell");
        // SAFETY: The entity lives, so its cell is live.
        self.0.borrow_mut().push(unsafe { ForeignCellRoot::new(cell) });
        entity
    }

    fn keep_extern(&self, value: ExternValue) -> ExternValue {
        match value {
            ExternValue::Function(address) => ExternValue::Function(self.keep(address)),
            ExternValue::Table(address) => ExternValue::Table(self.keep(address)),
            ExternValue::Memory(address) => ExternValue::Memory(self.keep(address)),
            ExternValue::Global(address) => ExternValue::Global(self.keep(address)),
            ExternValue::Tag(address) => ExternValue::Tag(self.keep(address)),
        }
    }
}

/// The scalar value types, as the `--arg` and `--export-js` options name them.
fn consume_scalar_type(lexer: &mut GenericLexer<'_, u8>) -> Option<ValType> {
    [
        ("i32", ValType::I32),
        ("i64", ValType::I64),
        ("f32", ValType::F32),
        ("f64", ValType::F64),
        ("v128", ValType::V128),
    ]
    .into_iter()
    .find_map(|(name, ty)| lexer.consume_specific_slice(name.as_bytes()).then_some(ty))
}

/// The text of part of a string that a lexer split at ASCII characters.
fn text_of(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).expect("the lexer splits text at ASCII characters")
}

fn type_of(value: Value) -> ValType {
    match value {
        Value::I32(_) => ValType::I32,
        Value::I64(_) => ValType::I64,
        Value::F32(_) => ValType::F32,
        Value::F64(_) => ValType::F64,
        Value::V128(_) => ValType::V128,
        Value::Ref(_) => unreachable!("an argument is a scalar"),
    }
}

fn trim_ascii_whitespace(text: &str) -> &str {
    text.trim_matches(|character: char| character.is_ascii_whitespace())
}

fn parse_integer<T: core::str::FromStr>(text: &str) -> Result<T, &'static str> {
    trim_ascii_whitespace(text).parse().map_err(|_| "Invalid scalar value")
}

fn parse_float(text: &str) -> Result<f64, &'static str> {
    let text = trim_ascii_whitespace(text);
    if text.eq_ignore_ascii_case("nan") {
        return Ok(f64::NAN);
    }
    if text.eq_ignore_ascii_case("inf") {
        return Ok(f64::INFINITY);
    }
    if text
        .chars()
        .any(|character| character.is_ascii_alphabetic() && !matches!(character, 'e' | 'E'))
    {
        return Err("Invalid scalar value");
    }
    text.parse().map_err(|_| "Invalid scalar value")
}

fn parse_f32(text: &str) -> Result<f32, &'static str> {
    let value = parse_float(text)?;
    if value.is_nan() || value.is_infinite() {
        return Ok(value as f32);
    }
    trim_ascii_whitespace(text).parse().map_err(|_| "Invalid scalar value")
}

fn parse_u128(text: &str) -> Result<u128, &'static str> {
    let value = match text.strip_prefix("0x") {
        Some(digits) => {
            let mut value = 0u128;
            for digit in digits.chars() {
                if value > (u128::MAX >> 4) {
                    return Err("Invalid v128 value");
                }
                let digit = digit.to_digit(16).ok_or("Invalid v128 value")?;
                value = (value << 4) + u128::from(digit);
            }
            (!digits.is_empty()).then_some(value)
        }
        None => {
            let mut value = 0u128;
            for digit in text.chars() {
                let digit = digit.to_digit(10).ok_or("Invalid v128 value")?;
                value = value.wrapping_mul(10).wrapping_add(u128::from(digit));
            }
            (!text.is_empty()).then_some(value)
        }
    };
    value.ok_or("Invalid v128 value")
}

fn is_separator(character: u8) -> bool {
    character.is_ascii_whitespace() || character == b':'
}

/// A value of `--arg`: `T.const:v`, `T.const v`, or `v(T.const:v, ...)`.
fn parse_value(spec: &str) -> Result<Value, &'static str> {
    fn rest<'a>(lexer: &mut GenericLexer<'a, u8>) -> &'a str {
        lexer.ignore_while(is_separator);
        text_of(lexer.consume_all())
    }

    let mut lexer = GenericLexer::new(spec.as_bytes());
    if lexer.consume_specific_slice(b"v128.const") {
        return Ok(Value::V128(parse_u128(rest(&mut lexer))?));
    }
    if lexer.consume_specific_slice(b"i8.const") {
        return Ok(Value::I32(i32::from(parse_integer::<i8>(rest(&mut lexer))?)));
    }
    if lexer.consume_specific_slice(b"i16.const") {
        return Ok(Value::I32(i32::from(parse_integer::<i16>(rest(&mut lexer))?)));
    }
    if lexer.consume_specific_slice(b"i32.const") {
        return Ok(Value::I32(parse_integer(rest(&mut lexer))?));
    }
    if lexer.consume_specific_slice(b"i64.const") {
        return Ok(Value::I64(parse_integer(rest(&mut lexer))?));
    }
    if lexer.consume_specific_slice(b"f32.const") {
        return Ok(Value::F32(parse_f32(rest(&mut lexer))?.to_bits()));
    }
    if lexer.consume_specific_slice(b"f64.const") {
        return Ok(Value::F64(parse_float(rest(&mut lexer))?.to_bits()));
    }

    if lexer.consume_specific_slice(b"v(") {
        // The type and bits of each lane.
        let mut lanes = Vec::new();
        loop {
            lexer.ignore_while(is_separator);
            if lexer.consume_specific(b')') {
                break;
            }
            if lexer.is_eof() {
                eprintln!("Expected ')' to close vector");
                break;
            }
            let value = parse_value(text_of(
                lexer.consume_while(|character| !matches!(character, b',' | b')')),
            ))?;
            let bits = match value {
                Value::I32(value) => u128::from(value as u32),
                Value::I64(value) => u128::from(value as u64),
                Value::F32(bits) => u128::from(bits),
                Value::F64(bits) => u128::from(bits),
                Value::V128(bits) => bits,
                Value::Ref(_) => unreachable!("an argument is a scalar"),
            };
            lanes.push((type_of(value), bits));
            lexer.consume_specific(b',');
        }
        let Some(&(element_type, _)) = lanes.first() else {
            return Err("Empty vector");
        };

        let width = match element_type {
            ValType::I32 | ValType::F32 => 32,
            ValType::I64 | ValType::F64 => 64,
            _ => return Err("Invalid vector element"),
        };

        let mut result = 0u128;
        let mut last_value = 0u128;
        let mut total_size = 0;
        for &(lane_type, bits) in &lanes {
            if lane_type != element_type {
                return Err("Mixed types in vector");
            }
            if total_size >= 128 {
                return Err("Vector too large");
            }
            last_value = bits;
            result |= last_value << total_size;
            total_size += width;
        }
        if total_size < 128 {
            eprintln!(
                "Vector value '{spec}' is only {} bytes wide, repeating last element",
                total_size / 8
            );
        }
        while total_size < 128 {
            result |= last_value << total_size;
            total_size += width;
        }
        return Ok(Value::V128(result));
    }

    Err("Invalid value")
}

fn argument_path(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    PathBuf::from(String::from_utf8_lossy(bytes).as_ref())
}

fn warn_with_argument(prefix: &str, argument: &[u8], suffix: core::fmt::Arguments<'_>) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(prefix.as_bytes());
    let _ = stderr.write_all(argument);
    let _ = writeln!(stderr, "{suffix}");
}

fn compile(filename: &[u8]) -> Option<Arc<Module>> {
    let bytes = match std::fs::read(argument_path(filename)) {
        Ok(bytes) => bytes,
        Err(error) => {
            warn_with_argument(
                "Failed to open ",
                filename,
                format_args!(": {}", system_error_string("open", &error)),
            );
            return None;
        }
    };
    match libwasm_engine::compile(&bytes) {
        Ok(module) => Some(Arc::new(module)),
        Err(error) => {
            warn_with_argument("Failed to compile ", filename, format_args!(": {error}"));
            None
        }
    }
}

fn format_value(value: Value) -> String {
    match value {
        Value::I32(value) => value.to_string(),
        Value::I64(value) => value.to_string(),
        Value::F32(bits) => format_f32(f32::from_bits(bits)),
        Value::F64(bits) => format_f64(f64::from_bits(bits)),
        Value::V128(bits) => {
            let high = (bits >> 64) as u64;
            let low = bits as u64;
            if high == 0 {
                format!("v128({low:x})")
            } else {
                format!("v128({high:x}'{low:04x})")
            }
        }
        Value::Ref(0) => "addr(null)".to_string(),
        Value::Ref(bits) => format!("addr({bits:#x})"),
    }
}

#[derive(Default)]
struct ReentryState {
    main_instance: Cell<Option<InstanceAddress>>,
    active_store: Cell<Option<NonNull<Store>>>,
}

struct ReentryTarget(Rc<ReentryState>);

// SAFETY: The utility roots the main instance for the lifetime of the store.
unsafe impl Trace for ReentryTarget {
    fn trace<'c>(&'c self, _: &mut Visitor<'c>) {}
}

impl NativeClosure for ReentryTarget {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<JsValue> {
        reenter(vm, self)
    }
}

fn type_error<T>(vm: &Vm, message: String) -> ThrowCompletionOr<T> {
    vm.throw_completion_with_message(ErrorKind::TypeError, message)
}

fn reenter(vm: &Vm, target: &ReentryTarget) -> ThrowCompletionOr<JsValue> {
    let state = &target.0;
    let (Some(mut store), Some(main_instance)) = (state.active_store.get(), state.main_instance.get()) else {
        return type_error(vm, "wasm reentry: instance not ready yet".to_string());
    };
    let export_name = vm.argument(0).to_utf16_string(vm)?;
    // SAFETY: The host call lends its store until it returns; this borrow ends before arguments are coerced.
    let store_ref = unsafe { store.as_ref() };
    let Some(ExternValue::Function(callee)) = Utf16View::of_string(&export_name)
        .to_utf8_if_well_formed()
        .and_then(|name| store_ref.instance(main_instance).export(&name))
    else {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            utf16_formatted("wasm reentry: no exported function '{}'", &[&export_name]),
        );
    };
    let ty = store_ref.function(callee).ty.clone();
    let mut arguments = MarkedValues::default();
    for (index, &parameter) in ty.params.iter().enumerate() {
        let value = vm.argument(index + 1);
        let value = match parameter {
            ValType::I32 => Value::I32(value.to_u32(vm)? as i32),
            ValType::I64 => Value::I64(value.to_bigint_uint64(vm)? as i64),
            ValType::F32 => Value::F32((value.to_double(vm)? as f32).to_bits()),
            ValType::F64 => Value::F64(value.to_double(vm)?.to_bits()),
            _ => return type_error(vm, "wasm reentry: unsupported parameter type".to_string()),
        };
        arguments.push(value, heap::TRACE_NONE);
    }
    // SAFETY: Any nested host calls made during argument coercion have returned.
    let results = match unsafe { store.as_mut() }.invoke(callee, &arguments) {
        Ok(results) => results,
        Err(trap) => return type_error(vm, format!("wasm reentry trapped: {}", trap.message())),
    };
    let Some(&returned) = results.first() else {
        return Ok(JsValue::UNDEFINED);
    };
    if ty.results.len() > 1 {
        return type_error(
            vm,
            "wasm reentry: multi-value results are not yet supported".to_string(),
        );
    }
    Ok(match returned {
        Value::I32(value) => JsValue::from_i32(value),
        Value::I64(value) => JsValue::from_f64(value as f64),
        Value::F32(bits) => JsValue::from_f64(f64::from(f32::from_bits(bits))),
        Value::F64(bits) => JsValue::from_f64(f64::from_bits(bits)),
        _ => JsValue::UNDEFINED,
    })
}

/// The 128 bits of a BigInt modulo 2^128, as BigInt.asUintN(128, value) gives them.
fn v128_of_bigint(bigint: Gc<BigInt>) -> u128 {
    let magnitude = bigint.magnitude_to_bytes_be();
    let mut bits = 0u128;
    for &byte in magnitude.iter().rev().take(16).rev() {
        bits = (bits << 8) | u128::from(byte);
    }
    if bigint.is_negative() {
        bits.wrapping_neg()
    } else {
        bits
    }
}

/// A function of `--export-js`, which calls a JavaScript function.
struct JsExport {
    vm: NonNull<Vm>,
    realm: Gc<Realm>,
    function: Gc<FunctionObject>,
    ty: FuncType,
    name: String,
    reentry: Rc<ReentryState>,
}

impl JsExport {
    fn convert_result(&self, vm: &Vm, value: JsValue) -> ThrowCompletionOr<Value> {
        Ok(match self.ty.results[0] {
            ValType::I32 => Value::I32(value.to_u32(vm)? as i32),
            ValType::I64 => Value::I64(value.to_bigint_uint64(vm)? as i64),
            ValType::F32 => Value::F32((value.to_double(vm)? as f32).to_bits()),
            ValType::F64 => Value::F64(value.to_double(vm)?.to_bits()),
            ValType::V128 => Value::V128(v128_of_bigint(value.to_bigint(vm)?)),
            ValType::Ref(_) => unreachable!("an export's results are scalars"),
        })
    }
}

impl HostFunction for JsExport {
    fn visit_edges(&self, visitor: &heap::Visitor) {
        // SAFETY: The realm and the function are live cells of the heap.
        unsafe {
            visitor.visit_foreign_cell(self.realm.as_non_null().cast());
            visitor.visit_foreign_cell(self.function.as_non_null().cast());
        }
    }

    fn call(&self, store: &mut Store, arguments: &[Value]) -> Result<HostOutcome, Trap> {
        // SAFETY: The VM outlives the store, whose functions are only called while it runs.
        let vm = unsafe { self.vm.as_ref() };
        let previous = self.reentry.active_store.replace(Some(NonNull::from(store)));
        let _restore = ScopeGuard::new(|| self.reentry.active_store.set(previous));
        let realm = self.realm;
        let js_arguments = MarkedVec::with_capacity(vm, arguments.len());
        for &argument in arguments {
            js_arguments.push(match argument {
                Value::I32(value) => JsValue::from_f64(f64::from(value as u32)),
                Value::I64(value) => JsValue::from_f64(value as u64 as f64),
                Value::F32(bits) => JsValue::from_f64(f64::from(f32::from_bits(bits))),
                Value::F64(bits) => JsValue::from_f64(f64::from_bits(bits)),
                // NB: The vector is the unsigned 128-bit integer with the low half first.
                Value::V128(bits) => {
                    JsValue::from_bigint(BigInt::create_from_magnitude_bytes_be(vm, false, &bits.to_be_bytes()))
                }
                Value::Ref(_) => return Err(Trap::Host("Unsupported argument type".to_string())),
            });
        }

        // The function's `this` can call back into the main instance's exports.
        let reentry_this = Object::create(vm, realm, Some(realm.object_prototype()));
        let invoke_key = PropertyKey::from_utf8("invoke");
        let target = ReentryTarget(self.reentry.clone());
        let invoke = NativeFunction::create_closure(vm, target, 1, &invoke_key, Some(realm), None);
        reentry_this.define_direct_property(vm, &invoke_key, JsValue::from_object(invoke), DEFAULT_ATTRIBUTES);

        let function = JsValue::from_object(self.function);
        let result = match call(vm, function, JsValue::from_object(reentry_this), &js_arguments.values()) {
            Ok(result) => result,
            Err(throw) => {
                let message = throw.value().to_utf16_string(vm).must();
                eprintln!("JS exception: {}", Utf16View::of_string(&message).to_utf8());
                return Err(Trap::Host("JS exception".to_string()));
            }
        };
        if self.ty.results.is_empty() {
            return Ok(HostOutcome::Return(MarkedValues::default()));
        }
        match self.convert_result(vm, result) {
            Ok(value) => Ok(HostOutcome::Return(MarkedValues::without_references(&[value]))),
            Err(_) => {
                eprintln!("JS export function '{}' returned a value of the wrong type", self.name);
                Err(Trap::Host("JS exception".to_string()))
            }
        }
    }
}

/// The function of `--export-js` that `text` describes: `module.function(arg:T...):T=source`.
fn parse_js_export<'a>(
    vm: &Vm,
    realm: Gc<Realm>,
    reentry: &Rc<ReentryState>,
    bytes: &'a [u8],
) -> Option<(&'a [u8], &'a [u8], JsExport)> {
    let mut lexer = GenericLexer::new(bytes);

    // [module] <.> [function] <(> {[name] <:> [type]} <)> (<:> [type])? <=> [text]
    let module = lexer.consume_while(|character| character != b'.');
    if !lexer.consume_specific(b'.') {
        warn_with_argument("Invalid JS export module in '", bytes, format_args!("'"));
        return None;
    }
    let function_name = lexer.consume_while(|character| !matches!(character, b'(' | b'=' | b':'));
    let mut parameters = Vec::new();
    let mut parameter_names = Vec::new();
    if lexer.consume_specific(b'(') {
        while !lexer.consume_specific(b')') {
            let name = lexer.consume_while(|character| !matches!(character, b',' | b':' | b')'));
            if name.is_empty() {
                warn_with_argument("Invalid JS export argument name in '", bytes, format_args!("'"));
                return None;
            }
            let mut ty = ValType::I32;
            if lexer.consume_specific(b':') {
                let Some(parameter_type) = consume_scalar_type(&mut lexer) else {
                    warn_with_argument("Invalid JS export argument type in '", bytes, format_args!("'"));
                    return None;
                };
                ty = parameter_type;
            }
            parameters.push(ty);
            parameter_names.push(String::from_utf8_lossy(name));
            lexer.consume_specific(b',');
        }
    }
    let mut result_type = None;
    if lexer.consume_specific(b':') {
        let Some(ty) = consume_scalar_type(&mut lexer) else {
            warn_with_argument("Invalid JS export return type in '", bytes, format_args!("'"));
            return None;
        };
        result_type = Some(ty);
    }
    if !lexer.consume_specific(b'=') || lexer.is_eof() {
        warn_with_argument("Invalid JS export source in '", bytes, format_args!("'"));
        return None;
    }

    let source = format!(
        "(function ({}) {{ return ({}); }})",
        parameter_names.join(", "),
        trim_ascii_whitespace(&String::from_utf8_lossy(lexer.consume_all()))
    );
    let name = format!(
        "{}.{}",
        String::from_utf8_lossy(module),
        String::from_utf8_lossy(function_name)
    );
    let Ok(script) = Script::parse_with_filename(vm, &Utf16String::from_utf8(&source), realm, &name) else {
        eprintln!("Failed to parse JS export source of '{name}'");
        return None;
    };
    let function = match vm.run_script(script, None) {
        Ok(value) if value.is_function() => value.as_function(),
        _ => {
            eprintln!("JS export source of '{name}' did not evaluate to a function");
            return None;
        }
    };

    let ty = FuncType {
        params: parameters,
        results: result_type.into_iter().collect(),
    };
    let export = JsExport {
        vm: NonNull::from(vm),
        realm,
        function,
        ty,
        name,
        reentry: reentry.clone(),
    };
    Some((module, function_name, export))
}

fn split_argument(bytes: &[u8], separator: u8) -> Option<(&[u8], &[u8])> {
    let index = bytes.iter().position(|&byte| byte == separator)?;
    Some((&bytes[..index], &bytes[index + 1..]))
}

fn title_of(path: &[u8]) -> &[u8] {
    let basename = path
        .rsplit(|&byte| byte == b'/')
        .find(|part| !part.is_empty())
        .unwrap_or(path);
    match basename.iter().rposition(|&byte| byte == b'.') {
        Some(dot) if dot != 0 => &basename[..dot],
        _ => basename,
    }
}

fn kind_matches(value: ExternValue, description: &ImportDescription) -> bool {
    matches!(
        (value, description),
        (ExternValue::Function(_), ImportDescription::Function(_))
            | (ExternValue::Table(_), ImportDescription::Table(_))
            | (ExternValue::Memory(_), ImportDescription::Memory(_))
            | (ExternValue::Global(_), ImportDescription::Global(_))
            | (ExternValue::Tag(_), ImportDescription::Tag(_))
    )
}

fn names_a_concrete_type(ty: &ValType) -> bool {
    matches!(ty, ValType::Ref(reference) if matches!(reference.heap, HeapType::Concrete(_)))
}

#[derive(Clone, Copy)]
enum OptionTarget {
    Instantiate,
    Execute,
    ExportNoop,
    BenchmarkTimings,
    Wasi,
    ExportJs,
    WasiMapDir,
    Link,
    Arg,
}

const OPTIONS: &[OptionDescription<OptionTarget>] = &[
    option(
        "Attempt to instantiate the module",
        "instantiate",
        Some(b'i'),
        OptionTarget::Instantiate,
    ),
    option_with_value(
        "Attempt to execute the named exported function from the module (implies -i)",
        "execute",
        Some(b'e'),
        Some("name"),
        OptionTarget::Execute,
    ),
    option(
        "Export noop functions corresponding to imports",
        "export-noop",
        None,
        OptionTarget::ExportNoop,
    ),
    option(
        "Emit machine-readable Wasm phase timings to stderr",
        "benchmark-timings",
        None,
        OptionTarget::BenchmarkTimings,
    ),
    option("Enable WASI", "wasi", Some(b'w'), OptionTarget::Wasi),
    option_with_value(
        "Export js `function(arg...) { source }` returning T as [module].[function]",
        "export-js",
        None,
        Some("module.function(arg:T...):T=source"),
        OptionTarget::ExportJs,
    ),
    option_with_value(
        "Directory mappings to expose via WASI",
        "wasi-map-dir",
        None,
        Some("path[:path]"),
        OptionTarget::WasiMapDir,
    ),
    option_with_value(
        "Extra modules to link with, whose exports resolve imports of the module name (default: the file's name without its extension)",
        "link",
        Some(b'l'),
        Some("[name=]file"),
        OptionTarget::Link,
    ),
    option_with_value(
        "Supply arguments to the function (default=0) (T.const:v or v(T.const:v, ...))",
        "arg",
        None,
        Some("value"),
        OptionTarget::Arg,
    ),
];

const ARGS_PARSER: ArgsParser<'static, OptionTarget> = ArgsParser {
    general_help: None,
    options: OPTIONS,
    positional_arguments: &[
        PositionalArgument {
            name: "file",
            help_string: "File name to run",
            required: true,
            variadic: false,
        },
        PositionalArgument {
            name: "args",
            help_string: "Arguments to pass to the WASI module",
            required: false,
            variadic: true,
        },
    ],
};

#[derive(Default)]
struct Options<'a> {
    attempt_instantiate: bool,
    export_all_imports: bool,
    benchmark_timings: bool,
    wasi: bool,
    exported_function_to_execute: &'a [u8],
    values_to_push: MarkedValues,
    /// The modules to link in, and the module name importers know each by.
    modules_to_link_in: Vec<(&'a [u8], &'a [u8])>,
    wasi_preopened_mappings: Vec<&'a [u8]>,
}

/// What links and runs the module.
struct Runtime<'a> {
    vm: &'a Vm,
    realm: Gc<Realm>,
    store: &'a mut Store,
    roots: &'a EntityRoots,
    reentry: Rc<ReentryState>,
    js_exports: ExportsByModule,
}

fn ladybird_main<'a>(arguments: impl Iterator<Item = &'a [u8]>) -> c_int {
    let vm = Vm::create();
    let root_execution_context = Realm::initialize_host_defined_realm(&vm, None, None).must();
    let realm = root_execution_context
        .realm()
        .expect("InitializeHostDefinedRealm sets the realm of its context");
    // SAFETY: The VM owns this thread's heap and outlives the store.
    let mut store = unsafe { Store::with_heap(vm.heap().raw()) };
    let roots = EntityRoots::default();
    let mut runtime = Runtime {
        vm: &vm,
        realm,
        store: &mut store,
        roots: &roots,
        reentry: Rc::default(),
        js_exports: HashMap::new(),
    };

    let mut options = Options::default();
    let positional_arguments = ARGS_PARSER.parse_bytes(arguments, &mut std::io::stdout(), |target, value| {
        match target {
            OptionTarget::Instantiate => options.attempt_instantiate = true,
            OptionTarget::Execute => options.exported_function_to_execute = value,
            OptionTarget::ExportNoop => options.export_all_imports = true,
            OptionTarget::BenchmarkTimings => options.benchmark_timings = true,
            OptionTarget::Wasi => options.wasi = true,
            OptionTarget::ExportJs => {
                let Some((module, name, export)) = parse_js_export(runtime.vm, runtime.realm, &runtime.reentry, value)
                else {
                    return false;
                };
                let _function_root = CellRoot::new(export.function);
                #[cfg_attr(
                    ladybird_gc_lints,
                    expect(
                        gc_container_on_stack,
                        reason = "the execution context roots the realm and _function_root roots the function"
                    )
                )]
                let function = runtime.store.allocate_host_function(export.ty.clone(), Rc::new(export));
                let exports = runtime.js_exports.entry(module.to_vec()).or_default();
                exports.insert(name.to_vec(), ExternValue::Function(runtime.roots.keep(function)));
            }
            OptionTarget::WasiMapDir => {
                if value.is_empty() {
                    return false;
                }
                options.wasi_preopened_mappings.push(value);
            }
            OptionTarget::Link => {
                if value.is_empty() {
                    return false;
                }
                let module = split_argument(value, b'=').unwrap_or_else(|| (title_of(value), value));
                options.modules_to_link_in.push(module);
            }
            OptionTarget::Arg => match parse_value(&String::from_utf8_lossy(value)) {
                Ok(parsed) => options.values_to_push.push(parsed, heap::TRACE_NONE),
                Err(error) => {
                    eprintln!("Failed to parse value: {error}");
                    return false;
                }
            },
        }
        true
    });
    let positional_arguments = match positional_arguments {
        Ok(positional_arguments) => positional_arguments,
        Err(exit_code) => return exit_code,
    };

    let mut timings = BenchmarkTimings::default();
    let exit_code = run(&mut runtime, &mut options, &positional_arguments, &mut timings);
    if options.benchmark_timings {
        eprintln!("wasm-benchmark-timings: {}", timings.to_json());
    }
    exit_code
}

fn timed<R>(enabled: bool, phase: &mut Vec<f64>, callback: impl FnOnce() -> R) -> R {
    let start = Instant::now();
    let result = callback();
    if enabled {
        // NB: The timings are in seconds, to the microsecond.
        phase.push(start.elapsed().as_micros() as f64 / 1e6);
    }
    result
}

/// A function of `--export-noop`, which reports its calls.
fn stub_function(name: String, ty: FuncType) -> Rc<dyn HostFunction> {
    Rc::new(
        move |_: &mut Store, arguments: &[Value]| -> Result<MarkedValues, Trap> {
            let arguments: Vec<String> = arguments.iter().map(|&argument| format_value(argument)).collect();
            eprintln!(
                "[wasm runtime] Stub function {name} was called with the following arguments: {}",
                arguments.join(", ")
            );
            let mut results = MarkedValues::default();
            for _ in &ty.results {
                results.push(Value::I32(0), heap::TRACE_NONE);
            }
            Ok(results)
        },
    )
}

/// What the imports of the modules resolve to besides the functions of `--export-js`.
struct Linker<'a> {
    wasi: Option<Rc<Wasi>>,
    export_all_imports: bool,
    /// Each linked module's exports, by its module name and the export's name.
    linked_exports: ExportsByModule,
    timings: &'a mut BenchmarkTimings,
    benchmark_timings: bool,
}

impl Linker<'_> {
    fn stub(&self, runtime: &mut Runtime<'_>, module: &Module, import: &Import) -> Option<ExternValue> {
        match &import.description {
            ImportDescription::Function(type_index) => {
                let ty = module.types.get(*type_index as usize)?.as_func()?;
                // NB: A module's concrete types have no identity in the store until it is instantiated.
                if ty.params.iter().chain(&ty.results).any(names_a_concrete_type) {
                    eprintln!(
                        "Cannot stub import {} of a type that names a type of its module",
                        import.name
                    );
                    return None;
                }
                let function = stub_function(import.name.clone(), ty.clone());
                Some(ExternValue::Function(
                    runtime.store.allocate_host_function(ty.clone(), function),
                ))
            }
            ImportDescription::Table(ty) => runtime.store.allocate_table(*ty, 0).map(ExternValue::Table),
            ImportDescription::Memory(ty) => runtime.store.allocate_memory(*ty).map(ExternValue::Memory),
            ImportDescription::Global(ty) => Some(ExternValue::Global(
                runtime.store.allocate_global(*ty, Value::default_for(ty.value)),
            )),
            ImportDescription::Tag(_) => None,
        }
    }

    fn resolve_imports(&self, runtime: &mut Runtime<'_>, module: &Module) -> Option<Vec<ExternValue>> {
        let mut imports = Vec::with_capacity(module.imports.len());
        let mut missing = false;
        for import in &module.imports {
            let lookup = |exports: &ExportsByModule| {
                exports
                    .get(import.module.as_bytes())?
                    .get(import.name.as_bytes())
                    .copied()
            };
            if let Some(value) = lookup(&self.linked_exports)
                && kind_matches(value, &import.description)
            {
                imports.push(value);
                continue;
            }
            if let Some(wasi) = &self.wasi
                && import.module == wasi::MODULE_NAME
            {
                if let Some(function) = wasi.allocate_function(runtime.store, &import.name) {
                    imports.push(ExternValue::Function(runtime.roots.keep(function)));
                    continue;
                }
                eprintln!("wasi function {} not implemented :(", import.name);
            }
            if let Some(value) = lookup(&runtime.js_exports) {
                imports.push(value);
                continue;
            }
            if self.export_all_imports
                && let Some(stub) = self.stub(runtime, module, import)
            {
                imports.push(runtime.roots.keep_extern(stub));
                continue;
            }
            eprintln!("Missing import '{}::{}'", import.module, import.name);
            missing = true;
        }
        (!missing).then_some(imports)
    }

    fn instantiate(&mut self, runtime: &mut Runtime<'_>, module: &Arc<Module>, name: &[u8]) -> Option<InstanceAddress> {
        let Some(imports) = self.resolve_imports(runtime, module) else {
            warn_with_argument("Linking ", name, format_args!(" failed"));
            return None;
        };
        let instance = timed(self.benchmark_timings, &mut self.timings.instantiation, || {
            runtime.store.instantiate(module.clone(), &imports)
        });
        match instance {
            Ok(instance) => Some(runtime.roots.keep(instance)),
            Err(error) => {
                let message = match error {
                    InstantiationError::Link(message) => message,
                    InstantiationError::Trap(trap) => trap.message(),
                };
                warn_with_argument("Instantiation of ", name, format_args!(" failed: {message}"));
                None
            }
        }
    }
}

fn run(
    runtime: &mut Runtime<'_>,
    options: &mut Options<'_>,
    positional_arguments: &[&[u8]],
    timings: &mut BenchmarkTimings,
) -> c_int {
    let filename = positional_arguments[0];
    let args_if_wasi = &positional_arguments[1..];
    let benchmark_timings = options.benchmark_timings;

    if !options.exported_function_to_execute.is_empty() {
        options.attempt_instantiate = true;
    }

    let Some(module) = timed(benchmark_timings, &mut timings.parse, || compile(filename)) else {
        return 1;
    };
    if !options.attempt_instantiate {
        return 0;
    }

    let mut wasi = None;
    if options.wasi {
        let mut preopens = Vec::new();
        for &mapping in &options.wasi_preopened_mappings {
            let (host_path, guest_path) = split_argument(mapping, b':').unwrap_or((mapping, mapping));
            let host_path = match std::fs::canonicalize(argument_path(host_path)) {
                Ok(path) => path.to_string_lossy().into_owned(),
                Err(error) => {
                    eprintln!("Runtime error: {}", system_error_string("realpath", &error));
                    return 1;
                }
            };
            preopens.push(wasi::Preopen::new(
                host_path,
                String::from_utf8_lossy(guest_path).into_owned(),
            ));
        }
        let arguments = args_if_wasi
            .iter()
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .collect();
        wasi = Some(Rc::new(Wasi::new(arguments, Vec::new(), preopens)));
    }

    let mut linker = Linker {
        wasi,
        export_all_imports: options.export_all_imports,
        linked_exports: HashMap::new(),
        timings,
        benchmark_timings,
    };

    // Each linked module's exports resolve the imports of the modules after it.
    for &(module_name, name) in &options.modules_to_link_in {
        let Some(linked_module) = timed(benchmark_timings, &mut linker.timings.parse, || compile(name)) else {
            warn_with_argument("Failed to compile linked module '", name, format_args!("'"));
            return 1;
        };
        let Some(instance) = linker.instantiate(runtime, &linked_module, name) else {
            return 1;
        };
        let exports = linker.linked_exports.entry(module_name.to_vec()).or_default();
        for (export_name, &value) in &runtime.store.instance(instance).exports {
            exports.insert(export_name.as_bytes().to_vec(), value);
        }
    }

    let Some(main_instance) = linker.instantiate(runtime, &module, filename) else {
        return 1;
    };
    runtime.reentry.main_instance.set(Some(main_instance));
    if let Some(wasi) = &linker.wasi
        && let Some(ExternValue::Memory(memory)) = runtime.store.instance(main_instance).export("memory")
    {
        wasi.set_memory(memory);
    }

    if options.exported_function_to_execute.is_empty() {
        return 0;
    }

    let Some(ExternValue::Function(function)) = str::from_utf8(options.exported_function_to_execute)
        .ok()
        .and_then(|name| runtime.store.instance(main_instance).export(name))
    else {
        eprintln!("No such exported function, sorry :(");
        return 1;
    };

    let ty = runtime.store.function(function).ty.clone();
    let mut values = MarkedValues::new(runtime.store);
    for &parameter in &ty.params {
        let trace = runtime.store.trace_of(parameter);
        match options.values_to_push.last() {
            None => values.push(Value::default_for(parameter), trace),
            Some(&value) if type_of(value) == parameter => {
                options.values_to_push.pop();
                values.push(value, trace);
            }
            Some(_) => {
                eprintln!("Type mismatch in argument");
                return 1;
            }
        }
    }

    let result = timed(benchmark_timings, &mut linker.timings.execution, || {
        runtime.store.invoke(function, &values)
    });
    let results = match result {
        Ok(results) => results,
        Err(trap) => {
            if let Some(exit_code) = linker.wasi.as_ref().and_then(|wasi| wasi.exit_code()) {
                return exit_code;
            }
            eprintln!("Execution trapped: {}", trap.message());
            return 0;
        }
    };

    if !results.is_empty() {
        eprintln!("Returned:");
    }
    for &value in results.iter() {
        println!("  -> {}", format_value(value));
    }
    0
}

/// The entry point the C++ main of wasm calls.
///
/// # Safety
///
/// `argv` must point to `argc` valid C strings, as main() receives them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wasm_utility_main(argc: c_int, argv: *const *const c_char) -> c_int {
    let arguments = (0..usize::try_from(argc).unwrap_or(0))
        // SAFETY: The caller passes argc valid strings that live through this call.
        .map(|index| unsafe { CStr::from_ptr(*argv.add(index)) }.to_bytes());
    let exit_code = ladybird_main(arguments);
    libjs_rust::api::standard_output::flush();
    exit_code
}
