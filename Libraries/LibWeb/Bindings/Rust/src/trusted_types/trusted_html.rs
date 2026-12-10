/*
 * Copyright (c) 2025, Miguel Sacristán Izcue <miguel_tete17@hotmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TrustedHTML, https://w3c.github.io/trusted-types/dist/spec/#trusted-html

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::trusted_types::trusted_type_policy::{TrustedType, TrustedTypeOrString};

/// (TrustedHTML or DOMString), which the IDL of several interfaces names without a typedef.
#[derive(Clone, Trace)]
pub(crate) enum TrustedHTMLOrDOMString {
    TrustedHTML(Ref<TrustedHTML>),
    DOMString(Utf16String),
}

impl From<TrustedHTMLOrDOMString> for TrustedTypeOrString {
    fn from(value: TrustedHTMLOrDOMString) -> Self {
        match value {
            TrustedHTMLOrDOMString::TrustedHTML(value) => Self::TrustedType(TrustedType::TrustedHTML(value)),
            TrustedHTMLOrDOMString::DOMString(value) => Self::String(value),
        }
    }
}

impl TrustedHTMLOrDOMString {
    /// The TrustedHTML cell, or else the string, as the engine functions of LibWeb take a TrustedHTMLOrString.
    pub(crate) fn to_abi(&self) -> (*mut c_void, usize) {
        match self {
            Self::TrustedHTML(trusted_html) => (cell_into_abi(*trusted_html), 0),
            Self::DOMString(string) => (core::ptr::null_mut(), string.raw_identity()),
        }
    }
}

/// https://w3c.github.io/trusted-types/dist/spec/#trusted-html
#[derive(Trace)]
pub(crate) struct TrustedHTML {
    data: Utf16String,
}

impl Wrappable for TrustedHTML {}

impl TrustedHTML {
    pub(crate) fn create(vm: &Vm, data: Utf16String) -> Ref<Self> {
        allocate(vm, |_| Self { data })
    }

    pub(crate) fn data(&self) -> &Utf16String {
        &self.data
    }

    // https://w3c.github.io/trusted-types/dist/spec/#trustedhtml-stringification-behavior
    pub(crate) fn to_string(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // 1. return the associated data value.
        Ok(self.data.clone())
    }

    // https://w3c.github.io/trusted-types/dist/spec/#dom-trustedhtml-tojson
    pub(crate) fn to_json(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // 1. return the associated data value.
        self.to_string(cx)
    }
}

/// A new TrustedHTML with the data, a raw AK::Utf16String that C++ hands over.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_trusted_types_create_trusted_html(data: Utf16String) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(TrustedHTML::create(vm, data))
}

/// The associated data of the TrustedHTML, a raw AK::Utf16String that the call lends for as long as the object lives.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_trusted_types_trusted_html_data(cell: &InterfaceCell) -> usize {
    cell.object::<TrustedHTML>().data().raw_identity()
}
