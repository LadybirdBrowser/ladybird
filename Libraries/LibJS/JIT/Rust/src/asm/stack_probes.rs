/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stack probes, for the JITs of both LibJS and LibWasm. A stack grows as code touches the pages right below the part
//! in use: Windows commits it a guard page at a time, and Linux extends the stack of the main thread. So code that
//! takes stack touches the pages it takes from the top down, each touch at most a page below the one before, and never
//! ends up past the guard pages without having touched them.

/// How far apart the touches are: the smallest page size.
pub(super) const STACK_PROBE_INTERVAL: i32 = 4096;

/// Code that takes less stack than this does not touch it. Two such takes in a row, or one and the return address of a
/// call, stay within a page of what was touched last, so that nothing is skipped however they fall on the pages.
const STACK_PROBE_THRESHOLD: i32 = STACK_PROBE_INTERVAL / 2;

/// Up to this many touches above the bottom one are emitted one by one, and more take a loop.
const UNROLLED_STACK_PROBES: i32 = 4;

/// Whether code that takes `size` bytes of stack has to touch them.
pub const fn needs_stack_probes(size: i32) -> bool {
    size >= STACK_PROBE_THRESHOLD
}

/// Whether the touches of `size` bytes of stack are emitted one by one.
pub(super) const fn unrolls_stack_probes(size: i32) -> bool {
    size <= (UNROLLED_STACK_PROBES + 1) * STACK_PROBE_INTERVAL
}
