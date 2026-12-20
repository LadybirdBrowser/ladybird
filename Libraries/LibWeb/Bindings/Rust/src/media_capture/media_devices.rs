/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaDevices, https://w3c.github.io/mediacapture-main/#mediadevices

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::Vm;

use super::media_stream_constraints::{
    BooleanOrMediaTrackConstraints, ConstrainDOMString, ConstrainDouble, ConstrainULong, MediaStreamConstraints,
    MediaTrackConstraints, MediaTrackSupportedConstraints,
};
use crate::bindings::conversions::{CppInterface, DOMStringOrDOMStringSequence};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::world::{BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};

#[repr(C)]
struct DeviceIdConstraintAbi<'a> {
    device_ids: ak::Span<'a, usize>,
    is_required: bool,
}

#[repr(C)]
struct StreamRequest {
    width: u32,
    height: u32,
    frame_rate: u32,
}

#[repr(C)]
struct RequiredRange {
    min: f64,
    max: f64,
}

#[repr(C)]
struct VideoRequestAbi<'a> {
    device_id_constraint: Option<&'a DeviceIdConstraintAbi<'a>>,
    stream_request: StreamRequest,
    width: RequiredRange,
    height: RequiredRange,
    frame_rate: RequiredRange,
}

unsafe extern "C" {
    fn web_media_devices_enumerate_devices(media_devices: *mut c_void, promise: *mut c_void);
    fn web_media_devices_get_user_media(
        media_devices: *mut c_void,
        audio_requested: bool,
        audio_device_id_constraint: Option<&DeviceIdConstraintAbi<'_>>,
        video_request: Option<&VideoRequestAbi<'_>>,
        promise: *mut c_void,
    );
}

#[derive(Clone, Copy, Default)]
struct ConstrainRange {
    exact: Option<f64>,
    ideal: Option<f64>,
    max: Option<f64>,
    min: Option<f64>,
}

impl From<&ConstrainULong> for ConstrainRange {
    fn from(constraint: &ConstrainULong) -> Self {
        match constraint {
            ConstrainULong::UnsignedLong(value) => Self {
                ideal: Some(f64::from(*value)),
                ..Self::default()
            },
            ConstrainULong::ConstrainULongRange(range) => Self {
                exact: range.exact.map(f64::from),
                ideal: range.ideal.map(f64::from),
                max: range.parent.max.map(f64::from),
                min: range.parent.min.map(f64::from),
            },
        }
    }
}

impl From<&ConstrainDouble> for ConstrainRange {
    fn from(constraint: &ConstrainDouble) -> Self {
        match constraint {
            ConstrainDouble::Double(value) => Self {
                ideal: Some(*value),
                ..Self::default()
            },
            ConstrainDouble::ConstrainDoubleRange(range) => Self {
                exact: range.exact,
                ideal: range.ideal,
                max: range.parent.max,
                min: range.parent.min,
            },
        }
    }
}

impl ConstrainRange {
    // https://w3c.github.io/mediacapture-main/#dfn-fitness-distance
    // NB: What a constraint would most like, which is as far as this goes: the camera is asked for it and gives the
    //     closest it does. A range without an ideal value is taken for its upper end, or else its lower.
    fn preferred_value(self) -> Option<f64> {
        self.exact.or(self.ideal).or(self.max).or(self.min)
    }

    // https://w3c.github.io/mediacapture-main/#dfn-fitness-distance
    // If the constraint is required (constraintValue either contains one or more members named 'min', 'max', or 'exact',
    // or is itself a bare value in an advanced ConstraintSet), and the settings dictionary's constraintName member's
    // value does not satisfy the constraint or doesn't exist, the fitness distance is positive infinity.
    fn required_range(self) -> RequiredRange {
        let bounds = |bound: Option<f64>| [self.exact, bound].into_iter().flatten();
        RequiredRange {
            min: bounds(self.min).fold(f64::NEG_INFINITY, f64::max),
            max: bounds(self.max).fold(f64::INFINITY, f64::min),
        }
    }
}

fn constrain_range<'a, T>(constraint: Option<&'a T>) -> ConstrainRange
where
    ConstrainRange: From<&'a T>,
{
    constraint.map(ConstrainRange::from).unwrap_or_default()
}

fn stream_request_from(width: ConstrainRange, height: ConstrainRange, frame_rate: ConstrainRange) -> StreamRequest {
    // FIXME: Take the advanced constraint sets, aspectRatio, facingMode and resizeMode into account.
    let dimension = |constraint: ConstrainRange| constraint.preferred_value().unwrap_or(0.0) as u32;
    StreamRequest {
        width: dimension(width),
        height: dimension(height),
        frame_rate: frame_rate
            .preferred_value()
            .filter(|frame_rate| *frame_rate >= 1.0)
            .map_or(0, |frame_rate| frame_rate.min(240.0) as u32),
    }
}

struct DeviceIdConstraint<'a> {
    device_ids: Vec<&'a Utf16String>,
    is_required: bool,
}

impl<'a> DeviceIdConstraint<'a> {
    fn extract(device_id: Option<&'a ConstrainDOMString>) -> Option<Self> {
        // https://w3c.github.io/mediacapture-main/#dom-constraindomstring
        // ConstrainDOMString is (DOMString or sequence<DOMString> or ConstrainDOMStringParameters).
        // https://w3c.github.io/mediacapture-main/#dfn-required-constraints
        // A bare value is an ideal one, so only exact makes the device a requirement.
        let (device_ids, is_required) = match device_id? {
            ConstrainDOMString::DOMString(device_id) => (core::slice::from_ref(device_id), false),
            ConstrainDOMString::Sequence(device_ids) => (device_ids.as_slice(), false),
            ConstrainDOMString::ConstrainDOMStringParameters(parameters) => {
                match (&parameters.exact, &parameters.ideal) {
                    (Some(exact), _) => (strings_of(exact), true),
                    (None, Some(ideal)) => (strings_of(ideal), false),
                    (None, None) => return None,
                }
            }
        };

        // https://w3c.github.io/mediacapture-main/#constraint-types
        // List values MUST be interpreted as disjunctions.
        let device_ids: Vec<_> = device_ids.iter().filter(|device_id| !device_id.is_empty()).collect();

        // NB: Device ids are never empty, so an exact constraint without any other id is one that no device satisfies,
        //     such as the empty ids that enumerateDevices() exposes before the page may capture.
        if device_ids.is_empty() && !is_required {
            return None;
        }
        Some(Self {
            device_ids,
            is_required,
        })
    }
}

fn strings_of(value: &DOMStringOrDOMStringSequence) -> &[Utf16String] {
    match value {
        DOMStringOrDOMStringSequence::DOMString(string) => core::slice::from_ref(string),
        DOMStringOrDOMStringSequence::Sequence(strings) => strings,
    }
}

fn requested_constraints<'a>(
    value: &'a BooleanOrMediaTrackConstraints,
    no_constraints: &'a MediaTrackConstraints,
) -> Option<&'a MediaTrackConstraints> {
    match value {
        BooleanOrMediaTrackConstraints::Boolean(false) => None,
        BooleanOrMediaTrackConstraints::Boolean(true) => Some(no_constraints),
        BooleanOrMediaTrackConstraints::MediaTrackConstraints(constraints) => Some(constraints),
    }
}

fn with_device_id_constraint_abi<R>(
    device_id: Option<&ConstrainDOMString>,
    steps: impl FnOnce(Option<&DeviceIdConstraintAbi<'_>>) -> R,
) -> R {
    let Some(constraint) = DeviceIdConstraint::extract(device_id) else {
        return steps(None);
    };
    let device_ids: Vec<usize> = constraint
        .device_ids
        .iter()
        .map(|device_id| device_id.raw_identity())
        .collect();
    steps(Some(&DeviceIdConstraintAbi {
        device_ids: ak::Span::new(&device_ids),
        is_required: constraint.is_required,
    }))
}

/// https://w3c.github.io/mediacapture-main/#dom-mediadevices-enumeratedevices
pub(crate) fn enumerate_devices(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    // SAFETY: The MediaDevices and the promise are live.
    unsafe { web_media_devices_enumerate_devices(this.cell().as_ptr(), promise.as_ptr().cast()) };
    Ok(())
}

/// https://w3c.github.io/mediacapture-main/#dom-mediadevices-getsupportedconstraints
pub(crate) fn get_supported_constraints(
    _: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<MediaTrackSupportedConstraints> {
    // Returns a dictionary whose members are the constrainable properties known to the User Agent.
    Ok(MediaTrackSupportedConstraints {
        aspect_ratio: true,
        auto_gain_control: true,
        background_blur: true,
        channel_count: true,
        device_id: true,
        echo_cancellation: true,
        facing_mode: true,
        frame_rate: true,
        group_id: true,
        height: true,
        latency: true,
        noise_suppression: true,
        resize_mode: true,
        sample_rate: true,
        sample_size: true,
        width: true,
    })
}

/// https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
pub(crate) fn get_user_media(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    constraints: MediaStreamConstraints,
) -> WebIdlResult<()> {
    run_get_user_media_steps(cx.vm(), &this.cell(), promise, &constraints);
    Ok(())
}

/// https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
pub(crate) fn run_get_user_media_steps(
    vm: &Vm,
    media_devices: &CppCell,
    promise: StoredPromise,
    constraints: &MediaStreamConstraints,
) {
    // 1. Let constraints be the method's first argument.

    // 2. Let requestedMediaTypes be the set of media types in constraints with either a dictionary value or a value of true.
    let no_constraints = MediaTrackConstraints::default();
    let audio = requested_constraints(&constraints.audio, &no_constraints);
    let video = requested_constraints(&constraints.video, &no_constraints);

    // 3. If requestedMediaTypes is the empty set, return a promise rejected with a TypeError. The word "optional" occurs in the WebIDL due to WebIDL rules, but the argument MUST be supplied in order for the call to succeed.
    if audio.is_none() && video.is_none() {
        promise.reject_with_exception(vm, Exception::type_error("No media types requested"));
        return;
    }

    let audio_device_id = audio.and_then(|audio| audio.parent.device_id.as_ref());
    with_device_id_constraint_abi(audio_device_id, |audio_device_id_constraint| {
        let video_device_id = video.and_then(|video| video.parent.device_id.as_ref());
        with_device_id_constraint_abi(video_device_id, |device_id_constraint| {
            let video_request = video.map(|video| {
                let width = constrain_range(video.parent.width.as_ref());
                let height = constrain_range(video.parent.height.as_ref());
                let frame_rate = constrain_range(video.parent.frame_rate.as_ref());
                VideoRequestAbi {
                    device_id_constraint,
                    stream_request: stream_request_from(width, height, frame_rate),
                    width: width.required_range(),
                    height: height.required_range(),
                    frame_rate: frame_rate.required_range(),
                }
            });
            // SAFETY: The MediaDevices and the promise are live, and the constraints are lent for the call.
            unsafe {
                web_media_devices_get_user_media(
                    media_devices.as_ptr(),
                    audio.is_some(),
                    audio_device_id_constraint,
                    video_request.as_ref(),
                    promise.raw().as_ptr().cast(),
                );
            }
        });
    });
}
