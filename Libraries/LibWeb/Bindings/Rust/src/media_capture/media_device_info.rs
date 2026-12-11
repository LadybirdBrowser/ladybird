/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaDeviceInfo, https://w3c.github.io/mediacapture-main/#device-info

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{PropertyKey, Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::{
    InterfaceCell, Wrappable, allocate, cell_into_abi, create_dictionary_object, set_dictionary_member,
};
use crate::bindings::world::{self, BrandedCallContext, ToWorldValue};

// https://w3c.github.io/mediacapture-main/#dom-mediadevicekind
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "C++ passes the variants"))]
pub(crate) enum MediaDeviceKind {
    Audioinput,
    Audiooutput,
    Videoinput,
}

impl MediaDeviceKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Audioinput => "audioinput",
            Self::Audiooutput => "audiooutput",
            Self::Videoinput => "videoinput",
        }
    }
}

// https://w3c.github.io/mediacapture-main/#device-info
#[derive(Trace)]
pub(crate) struct MediaDeviceInfo {
    #[gc(untraced)]
    device_id: Utf16String,
    #[gc(untraced)]
    kind: MediaDeviceKind,
    #[gc(untraced)]
    label: Utf16String,
    #[gc(untraced)]
    group_id: Utf16String,
}

impl Wrappable for MediaDeviceInfo {}

impl MediaDeviceInfo {
    // https://w3c.github.io/mediacapture-main/#dom-mediadeviceinfo-deviceid
    pub(crate) fn device_id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.device_id.clone())
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadeviceinfo-kind
    pub(crate) fn kind(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaDeviceKind> {
        Ok(self.kind)
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadeviceinfo-label
    pub(crate) fn label(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.label.clone())
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadeviceinfo-groupid
    pub(crate) fn group_id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.group_id.clone())
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadeviceinfo-tojson
    pub(crate) fn to_json<'w>(&self, call_cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        let cx: &BrandedCallContext<'w> = call_cx;
        let result = create_dictionary_object(cx);
        let members = [
            ("deviceId", cx.with_brand(|cx| self.device_id.clone().to_js(cx))?),
            (
                "kind",
                cx.with_brand(|cx| Utf16String::from_ascii(self.kind.as_str().as_bytes()).to_js(cx))?,
            ),
            ("label", cx.with_brand(|cx| self.label.clone().to_js(cx))?),
            ("groupId", cx.with_brand(|cx| self.group_id.clone().to_js(cx))?),
        ];
        for (name, value) in members {
            set_dictionary_member(cx, result, &PropertyKey::from_utf8(name), value)?;
        }
        Ok(Value::from_object(result).to_world_value(call_cx))
    }
}

/// A new MediaDeviceInfo, which takes over the strings.
///
/// # Safety
///
/// The strings must be raw AK::Utf16Strings that the caller hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_media_device_info_create(
    device_id: usize,
    kind: MediaDeviceKind,
    label: usize,
    group_id: usize,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller hands over the strings.
    let (device_id, label, group_id) = unsafe {
        (
            Utf16String::from_raw_owned(device_id),
            Utf16String::from_raw_owned(label),
            Utf16String::from_raw_owned(group_id),
        )
    };
    // AD-HOC: device, mediaDevices, exposure checks handled by the caller.
    cell_into_abi(allocate(vm, |_| MediaDeviceInfo {
        device_id,
        kind,
        label,
        group_id,
    }))
}

/// Whether the two MediaDeviceInfo objects have the same kind, device ID, label and group ID.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_device_info_matches(first: &InterfaceCell, second: &InterfaceCell) -> bool {
    let first = first.implementation::<MediaDeviceInfo>();
    let second = second.implementation::<MediaDeviceInfo>();
    first.kind == second.kind
        && first.device_id == second.device_id
        && first.label == second.label
        && first.group_id == second.group_id
}
