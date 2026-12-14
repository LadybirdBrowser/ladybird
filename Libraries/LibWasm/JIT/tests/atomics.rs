/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Atomic read-modify-writes of every operation and width, and compare-exchanges of every width, against the
//! interpreter: with the LSE instructions where the CPU has them, and with the exclusive loops of CPUs without them
//! (`Options::no_lse`). Each function also runs with its result dropped, which leaves the old value nowhere.

#![cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", not(windows))))]

mod harness;

use std::fmt::Write as _;
use std::sync::Arc;

use harness::{CompiledModule, Outcome, TestBinding};
use libwasm_engine::runtime::{ExternValue, Store, Value};

const OPERATIONS: [&str; 6] = ["add", "sub", "and", "or", "xor", "xchg"];
/// The type, and the width with its suffix, of each access.
const WIDTHS: [(&str, &str, &str); 7] = [
    ("i32", "rmw", ""),
    ("i32", "rmw8", "_u"),
    ("i32", "rmw16", "_u"),
    ("i64", "rmw", ""),
    ("i64", "rmw8", "_u"),
    ("i64", "rmw16", "_u"),
    ("i64", "rmw32", "_u"),
];
/// What memory holds before each operation.
const MEMORY: [u64; 3] = [0, 0x8899_aabb_ccdd_eeff, 0x0102_0304_8000_00ff];
/// The operands, and the expected values of compare-exchanges: some equal memory in the low bytes only.
const OPERANDS: [u64; 6] = [
    0,
    1,
    0xffff_ffff_ffff_ffff,
    0x8899_aabb_ccdd_eeff,
    0x1234_5678_ccdd_eeff,
    0xffff_ff00_8000_00ff,
];
const ADDRESS: i32 = 8;

fn script() -> String {
    let mut text = String::from("(module\n  (memory 1)\n");
    text.push_str("  (func (export \"poke\") (param i64) (i64.store (i32.const 8) (local.get 0)))\n");
    text.push_str("  (func (export \"peek\") (result i64) (i64.load (i32.const 8)))\n");
    for (ty, width, suffix) in WIDTHS {
        for operation in OPERATIONS.into_iter().chain(["cmpxchg"]) {
            let (parameters, operands) = if operation == "cmpxchg" {
                (format!("{ty} {ty}"), "(local.get 1) (local.get 2)")
            } else {
                (ty.to_owned(), "(local.get 1)")
            };
            let access = format!("({ty}.atomic.{width}.{operation}{suffix} (local.get 0) {operands})");
            writeln!(
                text,
                "  (func (export \"{ty}.{width}.{operation}\") (param i32 {parameters}) (result {ty}) {access})\n  \
                 (func (export \"{ty}.{width}.{operation}.drop\") (param i32 {parameters}) (drop {access}))"
            )
            .unwrap();
        }
    }
    text.push_str(")\n");
    text
}

fn operand(ty: &str, bits: u64) -> Value {
    if ty == "i32" {
        Value::I32(bits as i32)
    } else {
        Value::I64(bits as i64)
    }
}

#[test]
fn atomics_run_the_same_compiled_with_and_without_lse() {
    let panics = harness::panics();
    let directory = std::env::temp_dir().join(format!("libwasm-atomics-{}", std::process::id()));
    let Some(json) = harness::script::write_wast(&directory, "atomics", &script()) else {
        eprintln!("no wasm-tools; skipped");
        return;
    };
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    let path = directory.join(json["commands"][0]["filename"].as_str().unwrap());
    let module = Arc::new(libwasm_engine::compile(&std::fs::read(path).unwrap()).unwrap());
    for no_lse in [false, true] {
        let options = libwasm_jit::Options {
            verify_ir: true,
            no_lse,
            ..Default::default()
        };
        let mut interpreted = Store::new();
        interpreted.disable_jit();
        let mut jit = Store::new();
        let interpreted_instance = interpreted.instantiate(module.clone(), &[]).unwrap();
        let jit_instance = jit.instantiate(module.clone(), &[]).unwrap();
        let compiled = CompiledModule::compile(module.clone(), options);
        assert!(compiled.runnable.iter().all(|runnable| *runnable));
        let mut binding = TestBinding::new(&compiled, &jit, jit_instance);
        let mut run = |name: &str, arguments: &[Value]| {
            let Some(ExternValue::Function(reference)) = interpreted.instance(interpreted_instance).export(name) else {
                panic!("no {name} export");
            };
            let Some(ExternValue::Function(function)) = jit.instance(jit_instance).export(name) else {
                panic!("no {name} export");
            };
            let index = harness::function_index(&jit, function, jit_instance).unwrap();
            let expected = interpreted.invoke(reference, arguments).unwrap().into_vec();
            let actual = binding.call(&mut jit, &compiled, index, arguments);
            assert_eq!(
                actual,
                Outcome::Values(expected),
                "{name}{arguments:?}, no_lse={no_lse}"
            );
        };
        for (ty, width, _) in WIDTHS {
            for operation in OPERATIONS.into_iter().chain(["cmpxchg"]) {
                for name in [
                    format!("{ty}.{width}.{operation}"),
                    format!("{ty}.{width}.{operation}.drop"),
                ] {
                    for memory in MEMORY {
                        for value in OPERANDS {
                            let mut arguments = vec![Value::I32(ADDRESS), operand(ty, value)];
                            if operation == "cmpxchg" {
                                // An expected value equal to memory in its low 32 bits, then the operand itself.
                                arguments[1] = operand(ty, memory ^ (value & 0xffff_ffff_0000_0000));
                                arguments.push(operand(ty, value));
                            }
                            run("poke", &[Value::I64(memory as i64)]);
                            run(&name, &arguments);
                            run("peek", &[]);
                            if operation == "cmpxchg" {
                                run("poke", &[Value::I64(memory as i64)]);
                                arguments[1] = operand(ty, value);
                                run(&name, &arguments);
                                run("peek", &[]);
                            }
                        }
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&directory);
    assert_eq!(
        panics.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "a compile panicked"
    );
}
