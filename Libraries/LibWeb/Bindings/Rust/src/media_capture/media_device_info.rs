/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaDeviceInfo, https://w3c.github.io/mediacapture-main/#device-info

use ak::Utf16String;
use libjs_rust::api::{PropertyKey, Trace, Value};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::{Wrappable, create_dictionary_object, set_dictionary_member};
use crate::bindings::world::{self, BrandedCallContext, ToWorldValue};

// https://w3c.github.io/mediacapture-main/#dom-mediadevicekind
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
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
    pub(super) device_id: Utf16String,
    #[gc(untraced)]
    pub(super) kind: MediaDeviceKind,
    #[gc(untraced)]
    pub(super) label: Utf16String,
    #[gc(untraced)]
    pub(super) group_id: Utf16String,
}

impl Wrappable for MediaDeviceInfo {}

impl MediaDeviceInfo {
    pub(super) fn new(kind: MediaDeviceKind) -> Self {
        Self {
            device_id: Utf16String::default(),
            kind,
            label: Utf16String::default(),
            group_id: Utf16String::default(),
        }
    }

    pub(super) fn matches(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.device_id == other.device_id
            && self.label == other.label
            && self.group_id == other.group_id
    }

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
            ("deviceId", self.device_id.clone().to_js(cx)?),
            (
                "kind",
                Utf16String::from_ascii(self.kind.as_str().as_bytes()).to_js(cx)?,
            ),
            ("label", self.label.clone().to_js(cx)?),
            ("groupId", self.group_id.clone().to_js(cx)?),
        ];
        for (name, value) in members {
            set_dictionary_member(cx, result, &PropertyKey::from_utf8(name), value)?;
        }
        Ok(Value::from_object(result).to_world_value(call_cx))
    }
}
