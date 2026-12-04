/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLObjectElement that are implemented in Rust.

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};
pub(crate) use crate::html::navigable_container::{content_document, content_window, get_svg_document};
