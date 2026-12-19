/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Standalone Rust tests use the test harness allocator without linking the C++ runtime, so crates only depend on this
// one through an "allocator" feature that the CMake build enables.
#![cfg(not(test))]

// Only the embedding application installs a global allocator. Libraries
// can use typed storage without changing their callers' global allocator.
#[global_allocator]
static LADYBIRD_ALLOCATOR: liballocator::Global = liballocator::Global;
