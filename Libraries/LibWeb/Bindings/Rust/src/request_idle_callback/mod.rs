/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Cooperative Scheduling of Background Tasks, https://w3c.github.io/requestidlecallback/

pub(crate) mod idle_callbacks;
pub(crate) mod idle_deadline;
mod idle_periods;
pub(crate) mod idle_request;
