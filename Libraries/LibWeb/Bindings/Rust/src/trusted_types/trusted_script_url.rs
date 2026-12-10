/*
 * Copyright (c) 2025, Miguel Sacristán Izcue <miguel_tete17@hotmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TrustedScriptURL, https://w3c.github.io/trusted-types/dist/spec/#trused-script-url

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::trusted_types::trusted_type_policy::{TrustedType, TrustedTypeOrString};

/// (TrustedScriptURL or USVString), the script URL that the Worker constructor takes.
pub(crate) enum TrustedScriptURLOrUSVString {
    TrustedScriptURL(Ref<TrustedScriptURL>),
    USVString(UsvString),
}

impl From<TrustedScriptURLOrUSVString> for TrustedTypeOrString {
    fn from(value: TrustedScriptURLOrUSVString) -> Self {
        match value {
            TrustedScriptURLOrUSVString::TrustedScriptURL(value) => {
                Self::TrustedType(TrustedType::TrustedScriptURL(value))
            }
            TrustedScriptURLOrUSVString::USVString(value) => Self::String(value.into()),
        }
    }
}

/// https://w3c.github.io/trusted-types/dist/spec/#trused-script-url
#[derive(Trace)]
pub(crate) struct TrustedScriptURL {
    data: Utf16String,
}

impl Wrappable for TrustedScriptURL {}

impl TrustedScriptURL {
    pub(crate) fn create(vm: &Vm, data: Utf16String) -> Ref<Self> {
        allocate(vm, |_| Self { data })
    }

    pub(crate) fn data(&self) -> &Utf16String {
        &self.data
    }

    // https://w3c.github.io/trusted-types/dist/spec/#trustedscripturl-stringification-behavior
    pub(crate) fn to_string(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // 1. return the associated data value.
        Ok(self.data.clone())
    }

    // https://w3c.github.io/trusted-types/dist/spec/#dom-trustedscripturl-tojson
    pub(crate) fn to_json(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. return the associated data value.
        Ok(UsvString::from_utf16_string(&self.to_string(cx)?))
    }
}

/// A new TrustedScriptURL with the data, a raw AK::Utf16String that C++ hands over.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_trusted_types_create_trusted_script_url(data: Utf16String) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(TrustedScriptURL::create(vm, data))
}

/// The associated data of the TrustedScriptURL, a raw AK::Utf16String that the call lends for as long as the object lives.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_trusted_types_trusted_script_url_data(cell: &InterfaceCell) -> usize {
    cell.object::<TrustedScriptURL>().data().raw_identity()
}
