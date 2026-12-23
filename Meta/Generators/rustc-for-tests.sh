#!/bin/sh
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#
# The RUSTC_WRAPPER of the builds of test binaries (see test_rust_crate()): lets the rustc of a test binary, the one
# that is asked for -Zpanic-abort-tests, take that unstable flag, and runs any other rustc as the build would. With
# RUSTC_BOOTSTRAP in cargo's environment instead, the build scripts that look for it, such as proc-macro2's, would run
# again, and cargo would build everything that depends on them apart from the build of the libraries.

for argument in "$@"; do
    case "$argument" in
        panic-abort-tests | -Zpanic-abort-tests) export RUSTC_BOOTSTRAP=1 ;;
    esac
done
exec ${LADYBIRD_TEST_RUSTC_WRAPPER:+"$LADYBIRD_TEST_RUSTC_WRAPPER"} "$@"
