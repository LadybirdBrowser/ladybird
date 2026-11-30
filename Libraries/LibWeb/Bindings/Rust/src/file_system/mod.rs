/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The File System Standard, https://fs.spec.whatwg.org/

#[cfg(not(test))]
pub(crate) mod entry;
#[cfg(not(test))]
pub(crate) mod file_system_directory_handle;
#[cfg(not(test))]
pub(crate) mod file_system_file_handle;
#[cfg(not(test))]
pub(crate) mod file_system_handle;
#[cfg(not(test))]
pub(crate) mod file_system_queue;
#[cfg(not(test))]
pub(crate) mod file_system_sync_access_handle;
#[cfg(not(test))]
pub(crate) mod file_system_writable_file_stream;
