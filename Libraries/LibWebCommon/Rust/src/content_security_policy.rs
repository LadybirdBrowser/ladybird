/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The source expressions of Content Security Policy, for the C++ code of LibWebCommon's callers.

use ak::{Span, Utf16StringUnits};
use libfetch_rust::content_security_policy::source_expression::{Part, Production, parse_source_expression};

use crate::rust_panic::abort_on_panic;

/// A part of a source expression: the code units from `start` up to `end`, if it has the part.
#[repr(C)]
#[derive(Default)]
pub struct FfiSourceExpressionPart {
    pub has_value: bool,
    pub start: usize,
    pub end: usize,
}

impl From<Option<Part>> for FfiSourceExpressionPart {
    fn from(part: Option<Part>) -> Self {
        part.map_or_else(Self::default, |part| Self {
            has_value: true,
            start: part.start,
            end: part.end,
        })
    }
}

/// The parts of a source expression.
#[repr(C)]
pub struct FfiSourceExpression {
    pub scheme_part: FfiSourceExpressionPart,
    pub host_part: FfiSourceExpressionPart,
    pub port_part: FfiSourceExpressionPart,
    pub path_part: FfiSourceExpressionPart,
    pub base64_value: FfiSourceExpressionPart,
    pub hash_algorithm: FfiSourceExpressionPart,
}

/// Whether the input, whose code units are either `latin1` or `utf16`, matches the production, which is a value of
/// Production of LibWebCommon. Writes the parts of the input to `result` if it does.
#[unsafe(no_mangle)]
pub extern "C" fn webcommon_csp_parse_source_expression(
    production: u8,
    latin1: Span<'_, u8>,
    utf16: Span<'_, u16>,
    result: &mut FfiSourceExpression,
) -> bool {
    abort_on_panic(|| {
        let production = match production {
            0 => Production::SchemeSource,
            1 => Production::HostSource,
            2 => Production::NonceSource,
            3 => Production::HashSource,
            _ => panic!("{production} is not a production of a source expression"),
        };
        let input = if utf16.as_slice().is_empty() {
            Utf16StringUnits::Latin1(latin1.as_slice())
        } else {
            Utf16StringUnits::Utf16(utf16.as_slice())
        };
        let Some(parts) = parse_source_expression(production, input) else {
            return false;
        };
        *result = FfiSourceExpression {
            scheme_part: parts.scheme_part.into(),
            host_part: parts.host_part.into(),
            port_part: parts.port_part.into(),
            path_part: parts.path_part.into(),
            base64_value: parts.base64_value.into(),
            hash_algorithm: parts.hash_algorithm.into(),
        };
        true
    })
}
