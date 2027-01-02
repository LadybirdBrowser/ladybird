/*
 * Copyright (c) 2025, Miguel Sacristán Izcue <miguel_tete17@hotmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TrustedScript, https://w3c.github.io/trusted-types/dist/spec/#trusted-script

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::trusted_types::trusted_type_policy::{TrustedType, TrustedTypeOrString};

/// (TrustedScript or DOMString), the script text that the members of HTMLScriptElement take and return.
pub(crate) enum TrustedScriptOrDOMString {
    TrustedScript(Ref<TrustedScript>),
    DOMString(Utf16String),
}

impl From<TrustedScriptOrDOMString> for TrustedTypeOrString {
    fn from(value: TrustedScriptOrDOMString) -> Self {
        match value {
            TrustedScriptOrDOMString::TrustedScript(value) => Self::TrustedType(TrustedType::TrustedScript(value)),
            TrustedScriptOrDOMString::DOMString(value) => Self::String(value),
        }
    }
}

/// https://w3c.github.io/trusted-types/dist/spec/#trusted-script
#[derive(Snapshot, Trace)]
pub(crate) struct TrustedScript {
    #[snapshot("data")]
    data: Utf16String,
}

impl Wrappable for TrustedScript {}

impl TrustedScript {
    pub(crate) fn create(vm: &Vm, data: Utf16String) -> Ref<Self> {
        allocate(vm, |_| Self { data })
    }

    pub(crate) fn data(&self) -> &Utf16String {
        &self.data
    }

    // https://w3c.github.io/trusted-types/dist/spec/#trustedscript-stringification-behavior
    pub(crate) fn to_string(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // 1. return the associated data value.
        Ok(self.data.clone())
    }

    // https://w3c.github.io/trusted-types/dist/spec/#dom-trustedscript-tojson
    pub(crate) fn to_json(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // 1. return the associated data value.
        self.to_string(cx)
    }
}
