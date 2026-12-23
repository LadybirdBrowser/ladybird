/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Links what the libraries of Ladybird link a crate with into the crate's unit tests, which are no such library: the
//! third-party libraries its features name. Only test builds have this crate, so a test build of a crate in the target
//! directory that the libraries are built in shares what they built.
