/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGUnitTypes, https://svgwg.org/svg2-draft/types.html#InterfaceSVGUnitTypes

use libjs_rust::api::Trace;

use crate::bindings::interface::Wrappable;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGUnitTypes
// NB: The interface only holds constants, so nothing makes one.
#[derive(Trace)]
pub(crate) struct SVGUnitTypes;

impl Wrappable for SVGUnitTypes {}
