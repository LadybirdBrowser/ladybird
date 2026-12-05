/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! test-js-runtime, the runner of the LibJS runtime tests in Tests/LibJS.

#![cfg(not(test))]

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

mod test_js;

use core::ffi::{c_char, c_int};

use ak::Utf16String;
use libjs_rust::interpreter::vm::Vm;
use libtest_rust::javascript_test_host::{JavaScriptTestHost, ProgramFlag};

static HOST: JavaScriptTestHost = JavaScriptTestHost {
    test_root_fragment: "Tests/LibJS/Runtime",
    global_functions: test_js::EXPOSED_GLOBAL_FUNCTIONS,
    program_flag: Some(ProgramFlag {
        help_string: "Run test262 parser tests",
        long_name: "test262-parser-tests",
    }),
    main_hook: Some(main_hook),
    main_exit_hook: None,
    run_file: Some(test_js::run_file),
};

fn host_get_supported_import_attributes(_: &Vm) -> Vec<Utf16String> {
    vec![
        Utf16String::from_utf8("type"),
        Utf16String::from_utf8("key"),  // Used in modules/import-with-attributes.mjs test
        Utf16String::from_utf8("key1"), // Used in modules/basic-modules.js
        Utf16String::from_utf8("key2"), // Used in modules/import-with-attributes.mjs test
        Utf16String::from_utf8("default"), // Used in modules/import-with-attributes.mjs test
    ]
}

fn main_hook(vm: &Vm) {
    vm.set_dynamic_imports_allowed(true);

    // Configure the test VM to support additional import attributes
    // This allows tests to use import attributes beyond just "type"
    vm.set_host_get_supported_import_attributes(host_get_supported_import_attributes);
}

/// The entry point the C++ main of test-js-runtime calls.
///
/// # Safety
///
/// `argv` must point to `argc` valid C strings, as main() receives them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn test_js_runtime_main(argc: c_int, argv: *const *const c_char) -> c_int {
    // SAFETY: The caller passes main()'s arguments.
    unsafe { libtest_rust::javascript_test_runner_main(&HOST, argc, argv) }
}
