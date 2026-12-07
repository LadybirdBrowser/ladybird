/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebAssembly code that calls back into C++ tests, for them to look at the stack from below its frames. It has to run
//! in a process that the C++ build links.

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

use libwasm_engine::runtime::suspension::SuspendedCallSlot;
use libwasm_engine::runtime::{ExternValue, FunctionAddress, MarkedValues, Store, Trap, Value};
use libwasm_engine::types::FuncType;
use std::rc::Rc;
use std::sync::Arc;

// (module
//   (import "host" "callback" (func $callback))
//   (func $inner (call $callback))
//   (func (export "run") (call $inner)))
const MODULE: &[u8] = &[
    // Magic and version.
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, //
    // Types.
    0x01, 0x04, 0x01, 0x60, 0x00, 0x00, //
    // Imports.
    0x02, 0x11, 0x01, 0x04, b'h', b'o', b's', b't', //
    0x08, b'c', b'a', b'l', b'l', b'b', b'a', b'c', b'k', 0x00, 0x00, //
    // Functions.
    0x03, 0x03, 0x02, 0x00, 0x00, //
    // Exports.
    0x07, 0x07, 0x01, 0x03, b'r', b'u', b'n', 0x00, 0x02, //
    // Code.
    0x0a, 0x0b, 0x02, 0x04, 0x00, 0x10, 0x00, 0x0b, 0x04, 0x00, 0x10, 0x01, 0x0b,
];

/// Runs a module in a store of its own. Its exported function calls a function of the module's own, which calls the
/// imported function, which calls `callback`.
#[unsafe(no_mangle)]
pub extern "C" fn wasm_callback_test_run(callback: extern "C" fn()) {
    let mut store = Store::new();
    let run = instantiate(&mut store, callback);
    let _ = store.invoke(run, &[]);
}

/// As `wasm_callback_test_run()`, but as a call that the store can suspend, which runs on a stack of its own and calls
/// `callback` on the thread's.
#[unsafe(no_mangle)]
pub extern "C" fn wasm_callback_test_run_on_a_stack_of_its_own(callback: extern "C" fn()) {
    let mut store = Store::new();
    let run = instantiate(&mut store, callback);
    let slot = SuspendedCallSlot::default();
    let _ = store.invoke_suspendable(run, &[], &slot);
}

/// The exported function of the module, instantiated in `store` with an imported function that calls `callback`.
fn instantiate(store: &mut Store, callback: extern "C" fn()) -> FunctionAddress {
    let host = move |_: &mut Store, _: &[Value]| -> Result<MarkedValues, Trap> {
        callback();
        Ok(MarkedValues::default())
    };
    let host_type = FuncType {
        params: vec![],
        results: vec![],
    };
    let host = store.allocate_host_function(host_type, Rc::new(host));

    let module = libwasm_engine::compile(MODULE).expect("the module compiles");
    let instance = store
        .instantiate(Arc::new(module), &[ExternValue::Function(host)])
        .expect("the module instantiates");
    let Some(ExternValue::Function(run)) = store.instance(instance).export("run") else {
        panic!("the module exports run");
    };
    run
}
