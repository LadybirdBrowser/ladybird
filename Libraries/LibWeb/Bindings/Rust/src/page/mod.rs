/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a tab does across the documents that one process hosts of it, for Page/Page.cpp.

mod find_in_page;
pub(crate) mod fullscreen;
pub(crate) mod geolocation;
mod notifications;
#[expect(clippy::module_inception, reason = "it mirrors Page/Page.h")]
pub(crate) mod page;
pub(crate) mod page_client;
mod pickers;
pub(crate) mod pointers;
pub(crate) mod state;
pub(crate) mod text_services;
mod translation;
