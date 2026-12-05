/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a JavaScript test program gives the runner of its test files.

use libjs_rust::interpreter::vm::Vm;
use libjs_rust::layout::cell::Gc;
use libjs_rust::layout_forward::RawNativeFunctionPointer;
use libjs_rust::runtime::realm::Realm;

use crate::javascript_test_runner::JSFileResult;

pub struct JavaScriptTestHost {
    /// The tests to run without a test root argument, relative to LADYBIRD_SOURCE_DIR.
    pub test_root_fragment: &'static str,
    /// The global functions the tests call besides the harness, each with a length of 1.
    pub global_functions: &'static [(&'static str, RawNativeFunctionPointer)],
    /// An option of the program's own, which the run of each file sees.
    pub program_flag: Option<ProgramFlag>,
    /// Runs once the VM exists.
    pub main_hook: Option<fn(&Vm)>,
    /// Runs before the VM goes away.
    pub main_exit_hook: Option<fn()>,
    /// Runs each file in place of the runner, or hands it back to the runner.
    pub run_file: Option<RunFile>,
}

pub struct ProgramFlag {
    pub help_string: &'static str,
    pub long_name: &'static str,
}

pub struct RunFileContext<'a> {
    pub test_root: &'a str,
    /// Whether the program flag was given.
    pub program_flag: bool,
}

/// What the run file hook tells the runner to do with a file it does not run itself.
pub enum RunFileHookResult {
    RunAsNormal,
    SkipFile,
}

pub type RunFile = fn(
    vm: &Vm,
    context: &RunFileContext<'_>,
    test_path: &str,
    realm: Gc<Realm>,
) -> Result<JSFileResult, RunFileHookResult>;
