/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

fn main() {
    ladybird_build_support::link_ak_for_tests();
    ladybird_build_support::generate_crate_ffi_header("RustFFI.h");
}
