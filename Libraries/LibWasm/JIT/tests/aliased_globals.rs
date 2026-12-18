/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", not(windows))))]

mod harness;

use harness::{CompiledModule, Outcome, TestBinding};
use libwasm_engine::runtime::{ExternValue, Store, Value};
use std::sync::Arc;

fn check(name: &str, aliased_result: i32) {
    let bytes = include_bytes!("../../Engine/tests/fixtures/aliased_globals.wasm");
    let module = Arc::new(libwasm_engine::compile(bytes).unwrap());
    let options = libwasm_jit::Options {
        verify_ir: true,
        ..Default::default()
    };
    let compiled = CompiledModule::compile(module.clone(), options);
    let mut store = Store::new();
    let a = ExternValue::Global(store.allocate_global(module.global_space[0], Value::I32(0)));
    let b = ExternValue::Global(store.allocate_global(module.global_space[1], Value::I32(0)));
    for (imports, expected) in [([a, b], 0), ([a, a], aliased_result)] {
        let instance = store.instantiate(module.clone(), &imports).unwrap();
        let Some(ExternValue::Function(function)) = store.instance(instance).export(name) else {
            panic!("no {name} export");
        };
        let index = harness::function_index(&store, function, instance).unwrap();
        let mut binding = TestBinding::new(&compiled, &store, instance);
        assert_eq!(
            binding.call(&mut store, &compiled, index, &[]),
            Outcome::Values(vec![Value::I32(expected)])
        );
    }
}

#[test]
fn a_write_through_another_import_invalidates_an_earlier_read() {
    check("read_after_write", 7);
}

#[test]
fn a_read_is_not_loop_invariant_if_the_loop_writes_through_another_import() {
    check("sum", 45);
}
