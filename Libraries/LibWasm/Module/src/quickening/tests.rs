/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::{Module, compile};
use std::path::Path;

fn check(name: &str, bytes: &[u8]) {
    let module = compile(bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
    assert!(module.original_bytes() == bytes, "{name}");
    assert!(module.was_compiled_from(bytes), "{name}");
    assert!(!module.was_compiled_from(&bytes[..bytes.len() - 1]), "{name}");
    assert!(!module.was_compiled_from(&[bytes, &[0]].concat()), "{name}");
}

fn section(id: u8, contents: &[u8]) -> Vec<u8> {
    let length = contents.len();
    let mut section = vec![id, length as u8 & 0x7f | 0x80, (length >> 7) as u8];
    section.extend_from_slice(contents);
    section
}

/// A module with a memory of the given limits, a mutable v128 global, and a function that takes an i32, an i64 and a
/// v128 and has the given instructions.
fn module(memory: &[u8], code: &[u8]) -> Vec<u8> {
    let mut global = vec![1, 0x7b, 1, 0xfd, 0x0c];
    global.extend_from_slice(&[0; 16]);
    global.push(0x0b);
    let mut body = vec![0];
    body.extend_from_slice(code);
    body.push(0x0b);
    let length = body.len();
    let mut functions = vec![1, length as u8 & 0x7f | 0x80, (length >> 7) as u8];
    functions.extend_from_slice(&body);
    [
        b"\0asm\x01\0\0\0".to_vec(),
        section(1, &[1, 0x60, 3, 0x7f, 0x7e, 0x7b, 0]),
        section(3, &[1, 0]),
        section(5, &[&[1], memory].concat()),
        section(6, &global),
        section(10, &functions),
    ]
    .concat()
}

const MEMORY32: &[u8] = &[0, 1];
const MEMORY64: &[u8] = &[4, 1];

/// Calls `check` with the path, the bytes and the module of each fixture that is valid.
pub(crate) fn for_each_fixture_module(mut check: impl FnMut(&Path, &[u8], Module)) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for directory in [
        "Libraries/LibWasm/Engine/tests/fixtures",
        "Libraries/LibWasm/Tests/Fixtures/Modules",
        "Libraries/LibWasm/Tests/CI",
        "Tests/LibWasm/Fixtures",
    ] {
        for entry in std::fs::read_dir(root.join(directory)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "wasm") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            if let Ok(module) = compile(&bytes) {
                check(&path, &bytes, module);
            }
        }
    }
}

#[test]
fn restores_the_fixture_modules() {
    let mut quickened_count = 0;
    for_each_fixture_module(|path, bytes, module| {
        quickened_count += usize::from(*module.bytes != *bytes);
        check(path.to_str().unwrap(), bytes);
    });
    assert!(quickened_count >= 10);
}

#[test]
fn restores_constants_of_every_length() {
    let mut code = Vec::new();
    for (opcode, bits) in [(0x41, 32), (0x42, 64_u32)] {
        for length in 1..=bits.div_ceil(7) {
            let highest = i64::MAX >> (64 - (7 * length).min(bits));
            for value in [
                0,
                1,
                -1,
                63,
                64,
                -64,
                -65,
                highest,
                -highest - 1,
                highest / 3,
                -highest / 3,
            ] {
                if !(-highest - 1..=highest).contains(&value) {
                    continue;
                }
                code.push(opcode);
                for index in 0..length {
                    let more = if index + 1 < length { 0x80 } else { 0 };
                    code.push((value >> (7 * index)) as u8 & 0x7f | more);
                }
                code.push(0x1a);
            }
        }
    }
    let bytes = module(MEMORY32, &code);
    assert!(*compile(&bytes).unwrap().bytes != *bytes);
    check("constants", &bytes);
}

#[test]
fn restores_v128_forms() {
    let code = [
        0x20, 2, 0x22, 2, 0x21, 2, 0x23, 0, 0x24, 0, 0x20, 2, 0x20, 2, 0x20, 0, 0x1b, 0x1a,
    ];
    let bytes = module(MEMORY32, &code);
    let changed = compile(&bytes)
        .unwrap()
        .bytes
        .iter()
        .zip(&bytes)
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(changed, 9);
    check("v128 forms", &bytes);
}

#[test]
fn restores_checked_accesses() {
    // The local with the address, and what comes before the offset: the alignment, and a memory index if it says so.
    let arguments: [&[u8]; 4] = [&[0], &[0x80, 0], &[0x40, 0], &[0xc0, 0x80, 0, 0x80, 0]];
    let offsets: [&[u8]; 3] = [&[0], &[0x90, 0x4e], &[0x81, 0x80, 0]];
    for (memory, address) in [(MEMORY32, 0), (MEMORY64, 1)] {
        for argument in arguments {
            for offset in offsets {
                let access = [argument, offset].concat();
                let code = [
                    &[0x20, address, 0x2d][..],
                    &access,
                    &[0x1a, 0x20, address, 0x20, 0, 0x3a],
                    &access,
                    // v128.load8_splat, and v128.load8_lane with a sub-opcode that takes more bytes than it has to.
                    &[0x20, address, 0xfd, 7],
                    &access,
                    &[0x1a, 0x20, address, 0x20, 2, 0xfd, 0xd4, 0],
                    &access,
                    &[15, 0x1a, 0x20, address, 0x20, 2, 0xfd, 0xd8, 0x80, 0],
                    &access,
                    &[15],
                ]
                .concat();
                check(&format!("{address} {argument:?} {offset:?}"), &module(memory, &code));
            }
        }
    }
}
