/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether bytecode gets dumped, which the code generator keeps the names of bindings for.

use core::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Bytecode::g_dump_bytecode, which js --dump-bytecode sets.
static DUMP_BYTECODE: AtomicBool = AtomicBool::new(false);

pub fn set_dump_bytecode(dump_bytecode: bool) {
    DUMP_BYTECODE.store(dump_bytecode, Ordering::Relaxed);
}

pub fn should_dump_interpreter_assembly() -> bool {
    static SHOULD_DUMP: OnceLock<bool> = OnceLock::new();
    *SHOULD_DUMP.get_or_init(|| {
        let Some(value) = std::env::var_os("LADYBIRD_JS_INTERPRETER_DUMP") else {
            return false;
        };
        if value == "0" {
            return false;
        }
        if value == "1" {
            return true;
        }
        ak::warnln!(
            "Ignoring LADYBIRD_JS_INTERPRETER_DUMP value '{}': expected 0 or 1",
            value.to_string_lossy()
        );
        false
    })
}

pub fn should_dump_bytecode() -> bool {
    DUMP_BYTECODE.load(Ordering::Relaxed) || should_dump_interpreter_assembly()
}
