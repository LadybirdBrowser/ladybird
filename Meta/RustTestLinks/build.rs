/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_HARFBUZZ").is_some() {
        ladybird_build_support::link_library_for_tests(
            "LADYBIRD_HARFBUZZ_LIBRARY",
            &[
                "lib/libharfbuzz.so",
                "lib/libharfbuzz.dylib",
                "lib/libharfbuzz.a",
                "lib/harfbuzz.lib",
            ],
            "harfbuzz",
        );
    }
    if env::var_os("CARGO_FEATURE_OPENSSL").is_some() {
        ladybird_build_support::link_library_for_tests(
            "LADYBIRD_OPENSSL_CRYPTO_LIBRARY",
            &[
                "lib/libcrypto.so",
                "lib/libcrypto.dylib",
                "lib/libcrypto.a",
                "lib/libcrypto.lib",
            ],
            "crypto",
        );
    }
    if env::var_os("CARGO_FEATURE_SQLITE").is_some() {
        ladybird_build_support::find_sqlite_for_tests();
    }
    if env::var_os("CARGO_FEATURE_LIBYUV").is_some() {
        ladybird_build_support::find_libyuv_for_tests();
    }
}
