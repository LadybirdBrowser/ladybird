/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A slab is a whole number of pages on both 4 KiB and 16 KiB hosts.
pub(super) const SLAB_SIZE: usize = 16 * 1024;
