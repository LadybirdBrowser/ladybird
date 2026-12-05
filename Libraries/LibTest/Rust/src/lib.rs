/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! LibTest's runner of JavaScript test files.

#![cfg(not(test))]

pub mod javascript_test_host;
pub mod javascript_test_runner;
mod javascript_test_runner_main;
mod json;
mod live_display;
pub mod test_runner;

pub use javascript_test_runner_main::javascript_test_runner_main;
