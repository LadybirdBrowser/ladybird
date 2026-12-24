/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The parts of WebDriver that work with JS values, https://w3c.github.io/webdriver/

pub(crate) mod action_dispatch;
pub(crate) mod action_objects;
pub(crate) mod bidi;
pub(crate) mod commands;
pub(crate) mod element_interaction;
pub(crate) mod element_location_strategies;
pub(crate) mod element_references;
pub(crate) mod execute_script;
pub(crate) mod input_commands;
pub(crate) mod input_state;
pub(crate) mod json;
pub(crate) mod properties;
