/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The libraries that link this crate link OpenSSL, but a crate's unit tests link no such library. With the
//! `link-openssl` feature, this links OpenSSL's libcrypto itself: the one the build system passes in
//! LADYBIRD_OPENSSL_CRYPTO_LIBRARY, or else one that a build directory has, or else the system's.

use std::env;

fn main() {
    if env::var_os("CARGO_FEATURE_LINK_OPENSSL").is_some() {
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
}
