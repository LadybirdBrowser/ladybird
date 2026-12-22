/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The URL Standard, https://url.spec.whatwg.org/, and the Origin interface of the HTML Standard,
//! https://html.spec.whatwg.org/multipage/browsers.html#the-origin-interface

#[cfg(not(test))]
pub(crate) mod origin;
#[cfg(not(test))]
pub(crate) mod url;
#[cfg(not(test))]
pub(crate) mod url_search_params;
