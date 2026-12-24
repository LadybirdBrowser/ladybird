/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dictionaries of MediaCapture/MediaStreamConstraints.idl, with the members that
//! MediaCapture/DisplayMediaStreamOptions.idl adds to them.

use ak::Utf16String;

use crate::bindings::conversions::DOMStringOrDOMStringSequence;

#[derive(Clone, Default)]
pub(crate) struct DoubleRange {
    pub(crate) max: Option<f64>,
    pub(crate) min: Option<f64>,
}

#[derive(Clone, Default)]
pub(crate) struct ULongRange {
    pub(crate) max: Option<u32>,
    pub(crate) min: Option<u32>,
}

#[derive(Clone, Default)]
pub(crate) struct ConstrainDoubleRange {
    pub(crate) parent: DoubleRange,
    pub(crate) exact: Option<f64>,
    pub(crate) ideal: Option<f64>,
}

#[derive(Clone, Default)]
pub(crate) struct ConstrainULongRange {
    pub(crate) parent: ULongRange,
    pub(crate) exact: Option<u32>,
    pub(crate) ideal: Option<u32>,
}

#[derive(Clone)]
pub(crate) enum BooleanOrDOMString {
    Boolean(bool),
    DOMString(Utf16String),
}

#[derive(Clone, Default)]
pub(crate) struct ConstrainBooleanParameters {
    pub(crate) exact: Option<bool>,
    pub(crate) ideal: Option<bool>,
}

#[derive(Clone, Default)]
pub(crate) struct ConstrainBooleanOrDOMStringParameters {
    pub(crate) exact: Option<BooleanOrDOMString>,
    pub(crate) ideal: Option<BooleanOrDOMString>,
}

#[derive(Clone, Default)]
pub(crate) struct ConstrainDOMStringParameters {
    pub(crate) exact: Option<DOMStringOrDOMStringSequence>,
    pub(crate) ideal: Option<DOMStringOrDOMStringSequence>,
}

#[derive(Clone)]
pub(crate) enum ConstrainULong {
    UnsignedLong(u32),
    ConstrainULongRange(ConstrainULongRange),
}

#[derive(Clone)]
pub(crate) enum ConstrainDouble {
    Double(f64),
    ConstrainDoubleRange(ConstrainDoubleRange),
}

#[derive(Clone)]
pub(crate) enum ConstrainBoolean {
    Boolean(bool),
    ConstrainBooleanParameters(ConstrainBooleanParameters),
}

#[derive(Clone)]
pub(crate) enum ConstrainBooleanOrDOMString {
    Boolean(bool),
    DOMString(Utf16String),
    ConstrainBooleanOrDOMStringParameters(ConstrainBooleanOrDOMStringParameters),
}

#[derive(Clone)]
pub(crate) enum ConstrainDOMString {
    DOMString(Utf16String),
    Sequence(Vec<Utf16String>),
    ConstrainDOMStringParameters(ConstrainDOMStringParameters),
}

#[derive(Clone, Default)]
pub(crate) struct MediaTrackConstraintSet {
    pub(crate) aspect_ratio: Option<ConstrainDouble>,
    pub(crate) auto_gain_control: Option<ConstrainBoolean>,
    pub(crate) background_blur: Option<ConstrainBoolean>,
    pub(crate) channel_count: Option<ConstrainULong>,
    pub(crate) cursor: Option<ConstrainDOMString>,
    pub(crate) device_id: Option<ConstrainDOMString>,
    pub(crate) display_surface: Option<ConstrainDOMString>,
    pub(crate) echo_cancellation: Option<ConstrainBooleanOrDOMString>,
    pub(crate) facing_mode: Option<ConstrainDOMString>,
    pub(crate) frame_rate: Option<ConstrainDouble>,
    pub(crate) group_id: Option<ConstrainDOMString>,
    pub(crate) height: Option<ConstrainULong>,
    pub(crate) latency: Option<ConstrainDouble>,
    pub(crate) logical_surface: Option<ConstrainBoolean>,
    pub(crate) noise_suppression: Option<ConstrainBoolean>,
    pub(crate) resize_mode: Option<ConstrainDOMString>,
    pub(crate) sample_rate: Option<ConstrainULong>,
    pub(crate) sample_size: Option<ConstrainULong>,
    pub(crate) width: Option<ConstrainULong>,
}

#[derive(Clone, Default)]
pub(crate) struct MediaTrackConstraints {
    pub(crate) parent: MediaTrackConstraintSet,
    pub(crate) advanced: Option<Vec<MediaTrackConstraintSet>>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "the bindings make one for each media type of a call, which lives on the stack"
)]
pub(crate) enum BooleanOrMediaTrackConstraints {
    Boolean(bool),
    MediaTrackConstraints(MediaTrackConstraints),
}

pub(crate) struct MediaStreamConstraints {
    pub(crate) audio: BooleanOrMediaTrackConstraints,
    pub(crate) video: BooleanOrMediaTrackConstraints,
}

#[derive(Clone, Default)]
pub(crate) struct MediaTrackCapabilities {
    pub(crate) aspect_ratio: Option<DoubleRange>,
    pub(crate) auto_gain_control: Option<Vec<bool>>,
    pub(crate) background_blur: Option<Vec<bool>>,
    pub(crate) channel_count: Option<ULongRange>,
    pub(crate) cursor: Option<Vec<Utf16String>>,
    pub(crate) device_id: Option<Utf16String>,
    pub(crate) display_surface: Option<Utf16String>,
    pub(crate) echo_cancellation: Option<Vec<BooleanOrDOMString>>,
    pub(crate) facing_mode: Option<Vec<Utf16String>>,
    pub(crate) frame_rate: Option<DoubleRange>,
    pub(crate) group_id: Option<Utf16String>,
    pub(crate) height: Option<ULongRange>,
    pub(crate) latency: Option<DoubleRange>,
    pub(crate) logical_surface: Option<bool>,
    pub(crate) noise_suppression: Option<Vec<bool>>,
    pub(crate) resize_mode: Option<Vec<Utf16String>>,
    pub(crate) sample_rate: Option<ULongRange>,
    pub(crate) sample_size: Option<ULongRange>,
    pub(crate) width: Option<ULongRange>,
}

<<<<<<< HEAD
=======
pub(crate) struct MediaTrackSupportedConstraints {
    pub(crate) aspect_ratio: bool,
    pub(crate) auto_gain_control: bool,
    pub(crate) background_blur: bool,
    pub(crate) channel_count: bool,
    pub(crate) cursor: bool,
    pub(crate) device_id: bool,
    pub(crate) display_surface: bool,
    pub(crate) echo_cancellation: bool,
    pub(crate) facing_mode: bool,
    pub(crate) frame_rate: bool,
    pub(crate) group_id: bool,
    pub(crate) height: bool,
    pub(crate) latency: bool,
    pub(crate) logical_surface: bool,
    pub(crate) noise_suppression: bool,
    pub(crate) resize_mode: bool,
    pub(crate) sample_rate: bool,
    pub(crate) sample_size: bool,
    pub(crate) width: bool,
}

>>>>>>> a6a39e2b5 (LibWeb: Implement MediaDevices.getDisplayMedia())
#[derive(Clone, Default)]
pub(crate) struct MediaTrackSettings {
    pub(crate) aspect_ratio: Option<f64>,
    pub(crate) auto_gain_control: Option<bool>,
    pub(crate) background_blur: Option<bool>,
    pub(crate) channel_count: Option<u32>,
    pub(crate) cursor: Option<Utf16String>,
    pub(crate) device_id: Option<Utf16String>,
    pub(crate) display_surface: Option<Utf16String>,
    pub(crate) echo_cancellation: Option<BooleanOrDOMString>,
    pub(crate) facing_mode: Option<Utf16String>,
    pub(crate) frame_rate: Option<f64>,
    pub(crate) group_id: Option<Utf16String>,
    pub(crate) height: Option<u32>,
    pub(crate) latency: Option<f64>,
    pub(crate) logical_surface: Option<bool>,
    pub(crate) noise_suppression: Option<bool>,
    pub(crate) resize_mode: Option<Utf16String>,
    pub(crate) sample_rate: Option<u32>,
    pub(crate) sample_size: Option<u32>,
    pub(crate) width: Option<u32>,
}
