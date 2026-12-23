/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaDevices, https://w3c.github.io/mediacapture-main/#mediadevices

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::Utf16String;
use libcrypto_rust::{ShaHashKind, hmac_sign};
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, MarkedVec, NativeFunction, PropertyKey, Trace,
    Value, Vm,
};
use libweb_rust::crypto::crypto::generate_random_uuid;

use super::display_media_stream_options::{DisplayMediaStreamOptions, MonitorTypeSurfacesEnum};
use super::media_device_info::{MediaDeviceInfo, MediaDeviceKind};
use super::media_stream::MediaStream;
use super::media_stream_constraints::{
    BooleanOrMediaTrackConstraints, ConstrainBoolean, ConstrainDOMString, ConstrainDouble, ConstrainULong,
    MediaStreamConstraints, MediaTrackConstraintSet, MediaTrackConstraints, MediaTrackSettings,
    MediaTrackSupportedConstraints,
};
use super::media_stream_track::{AnyMediaStreamTrack, DisplayCaptureSurface, MediaStreamTrack, MediaStreamTrackKind};
use crate::bindings::callback::CallbackInterface;
use crate::bindings::conversions::DOMStringOrDOMStringSequence;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{
    InterfaceCell, Ref, Wrappable, Wrapped, allocate, cell_into_abi, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{OnceSteps, TaskSource, deferred_invoke, queue_a_global_task};
use crate::bindings::world::{BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::event::Event;
use crate::html::visibility_state::VisibilityState;
use crate::permissions::permissions::PermissionName;
use crate::permissions_api::permission_status::PermissionState;
use crate::permissions_api::permissions::{DeviceIsNamed, permission_state, request_permission_to_use};
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;

/// Web::MediaCapture::DeviceABI.
#[repr(C)]
struct DeviceAbi {
    dom_device_id: usize,
    label: usize,
    group_id: usize,
    is_default: bool,
    sample_rate_hz: u32,
    channel_count: u32,
}

/// Camera::StreamRequest.
#[repr(C)]
#[derive(Clone, Copy, Trace)]
struct StreamRequest {
    width: u32,
    height: u32,
    frame_rate: u32,
}

/// Web::MediaCapture::DisplayMediaRequest.
#[repr(C)]
#[derive(Clone, Copy, Trace)]
struct DisplayMediaRequest {
    offers_monitors: bool,
    shows_cursor: bool,
    max_width: u32,
    max_height: u32,
    max_frame_rate: f64,
}

/// Web::MediaCapture::DeviceAccess.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "C++ makes the values")]
enum DeviceAccess {
    Granted,
    NotPermitted,
    NotReadable,
    Failed,
}

/// ScreenCapture::DisplayCaptureDenial.
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code, reason = "C++ makes the values")]
enum DisplayCaptureDenial {
    CancelledByUser,
    NotAllowed,
    NotAvailable,
    AnotherRequestPending,
    Failed,
}

/// Web::MediaCapture::DisplayCaptureVideoSource::StartFailure.
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code, reason = "C++ makes the values")]
enum DisplayCaptureStartFailure {
    SessionEnded,
    TooManyStreams,
    Failed,
    ServerGone,
}

unsafe extern "C" {
    fn web_media_devices_add_audio_device_list_listener(media_devices: *mut c_void) -> u64;
    safe fn web_media_devices_remove_audio_device_list_listener(listener_id: u64);
    safe fn web_media_devices_has_audio_device_list() -> bool;
    safe fn web_media_devices_request_fresh_audio_device_list() -> bool;

    fn web_media_devices_add_camera_list_listener(media_devices: *mut c_void) -> u64;
    safe fn web_media_devices_remove_camera_list_listener(listener_id: u64);
    safe fn web_media_devices_ensure_watching_cameras();
    safe fn web_media_devices_has_camera_list() -> bool;
    safe fn web_media_devices_request_fresh_camera_list() -> bool;

    fn web_media_devices_for_each_device(
        kind: MediaDeviceKind,
        devices: *mut c_void,
        on_device: unsafe extern "C" fn(*mut c_void, DeviceAbi),
    );
    fn web_media_devices_request_device_id_salt(
        window: *mut c_void,
        salt: *mut c_void,
        on_salt: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );

    fn web_media_devices_tie_track(
        track_media: *mut c_void,
        media_devices: *mut c_void,
        kind: CaptureDeviceKind,
        platform_device_id: usize,
    );
    fn web_media_devices_capture_device_kind(track_media: *mut c_void) -> CaptureDeviceKind;
    fn web_media_devices_platform_device_id(track_media: *mut c_void) -> usize;

    fn web_media_devices_start_audio_capture(
        track_media: *mut c_void,
        opening: *mut c_void,
        on_opened: unsafe extern "C" fn(*mut c_void, DeviceAccess),
    );
    fn web_media_devices_open_camera(
        window: *mut c_void,
        platform_device_id: usize,
        request: &StreamRequest,
        opening: *mut c_void,
        on_opened: unsafe extern "C" fn(*mut c_void, DeviceAccess, *mut c_void, StreamRequest),
    );
    fn web_media_devices_set_camera_source(track_media: *mut c_void, source: *mut c_void);

    fn web_media_devices_request_display_capture(
        window: *mut c_void,
        request: &DisplayMediaRequest,
        selection: *mut c_void,
        on_granted: unsafe extern "C" fn(*mut c_void, u64, DisplayCaptureSurface, bool),
        on_denied: unsafe extern "C" fn(*mut c_void, DisplayCaptureDenial),
    );
    fn web_media_devices_start_display_capture(
        window: *mut c_void,
        session_id: u64,
        surface: DisplayCaptureSurface,
        request: &DisplayMediaRequest,
        track_media: *mut c_void,
        capture: *mut c_void,
        on_started: unsafe extern "C" fn(*mut c_void, *mut c_void),
        on_failed: unsafe extern "C" fn(*mut c_void, DisplayCaptureStartFailure),
    ) -> usize;
    fn web_media_devices_apply_display_capture_settings(source: *mut c_void, track: *mut c_void);
    fn web_media_devices_did_fail_to_start_display_capture(window: *mut c_void, session_id: u64);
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

    fn names_min_or_exact(self) -> bool {
        self.min.is_some() || self.exact.is_some()
    }

    // What the frames of a display are scaled down to, but never up, or zero for no limit: the smaller of the maximum
    // and the value that the constraint would like, which a bare value is, no lower than the floor value.
    fn display_capture_limit(self) -> f64 {
        [self.max, self.ideal]
            .into_iter()
            .flatten()
            .reduce(f64::min)
            .map_or(0.0, |limit| limit.max(DISPLAY_CAPTURE_FLOOR_VALUE))
    }
}

fn constrain_range<'a, T>(constraint: Option<&'a T>) -> ConstrainRange
where
    ConstrainRange: From<&'a T>,
{
    constraint.map(ConstrainRange::from).unwrap_or_default()
}

#[derive(Clone, Copy, Trace)]
struct RequiredRange {
    min: f64,
    max: f64,
}

impl RequiredRange {
    fn contains(self, value: f64) -> bool {
        value >= self.min && value <= self.max
    }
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

#[derive(Clone, Trace)]
struct DeviceIdConstraint {
    device_ids: Vec<Utf16String>,
    // Only an exact constraint rules other devices out. Any other is a preference that falls back to them.
    is_required: bool,
}

impl DeviceIdConstraint {
    fn extract(device_id: Option<&ConstrainDOMString>) -> Option<Self> {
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
        let device_ids: Vec<_> = device_ids
            .iter()
            .filter(|device_id| !device_id.is_empty())
            .cloned()
            .collect();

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

    fn matches(&self, device_id_salt: &[u8], device: &Device) -> bool {
        self.device_ids
            .contains(&salted_identifier(device_id_salt, &device.dom_device_id))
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

// What a getUserMedia() call wants of its "video": which camera, and what to ask it for.
#[derive(Clone, Trace)]
struct VideoRequest {
    device_id_constraint: Option<DeviceIdConstraint>,
    stream_request: StreamRequest,
    // What the constraints require of the track's settings, which the camera is only asked to come close to.
    width: RequiredRange,
    height: RequiredRange,
    frame_rate: RequiredRange,
}

impl VideoRequest {
    fn from_constraints(constraints: &MediaTrackConstraints) -> Self {
        let width = constrain_range(constraints.parent.width.as_ref());
        let height = constrain_range(constraints.parent.height.as_ref());
        let frame_rate = constrain_range(constraints.parent.frame_rate.as_ref());
        Self {
            device_id_constraint: DeviceIdConstraint::extract(constraints.parent.device_id.as_ref()),
            stream_request: stream_request_from(width, height, frame_rate),
            width: width.required_range(),
            height: height.required_range(),
            frame_rate: frame_rate.required_range(),
        }
    }

    fn unsatisfied_required_constraint(&self, settings: StreamRequest) -> Option<&'static str> {
        if !self.width.contains(f64::from(settings.width)) {
            return Some("width");
        }
        if !self.height.contains(f64::from(settings.height)) {
            return Some("height");
        }
        if !self.frame_rate.contains(f64::from(settings.frame_rate)) {
            return Some("frameRate");
        }
        None
    }
}

// https://w3c.github.io/mediacapture-screen-share/#dfn-floor-value
// NB: A frame is at least a pixel in each dimension, and is captured at least once a second.
const DISPLAY_CAPTURE_FLOOR_VALUE: f64 = 1.0;

// https://w3c.github.io/mediacapture-screen-share/#constrainable-properties
fn names_min_or_exact_of_a_display_surface_property(constraints: &MediaTrackConstraintSet) -> bool {
    let names_exact = |constraint: &Option<ConstrainDOMString>| match constraint {
        Some(ConstrainDOMString::ConstrainDOMStringParameters(parameters)) => parameters.exact.is_some(),
        _ => false,
    };
    let logical_surface_names_exact = match &constraints.logical_surface {
        Some(ConstrainBoolean::ConstrainBooleanParameters(parameters)) => parameters.exact.is_some(),
        _ => false,
    };
    constrain_range(constraints.width.as_ref()).names_min_or_exact()
        || constrain_range(constraints.height.as_ref()).names_min_or_exact()
        || constrain_range(constraints.frame_rate.as_ref()).names_min_or_exact()
        || constrain_range(constraints.aspect_ratio.as_ref()).names_min_or_exact()
        || names_exact(&constraints.resize_mode)
        || names_exact(&constraints.device_id)
        || names_exact(&constraints.display_surface)
        || names_exact(&constraints.cursor)
        || logical_surface_names_exact
}

// The name of a constraint whose maximum is below the floor value of its property, which no frame could satisfy.
fn constraint_below_its_floor_value(constraints: &MediaTrackConstraintSet) -> Option<&'static str> {
    [
        ("width", constrain_range(constraints.width.as_ref())),
        ("height", constrain_range(constraints.height.as_ref())),
        ("frameRate", constrain_range(constraints.frame_rate.as_ref())),
    ]
    .into_iter()
    .find(|(_, range)| range.max.is_some_and(|max| max < DISPLAY_CAPTURE_FLOOR_VALUE))
    .map(|(name, _)| name)
}

// The values that a constraint on a display would like, in its order. Such a constraint names none as exact.
fn ideal_values(constraint: Option<&ConstrainDOMString>) -> impl Iterator<Item = &Utf16String> {
    let values = match constraint {
        Some(ConstrainDOMString::DOMString(value)) => core::slice::from_ref(value),
        Some(ConstrainDOMString::Sequence(values)) => values.as_slice(),
        Some(ConstrainDOMString::ConstrainDOMStringParameters(parameters)) => {
            parameters.ideal.as_ref().map_or(&[][..], strings_of)
        }
        None => &[],
    };
    values.iter().filter(|value| !value.is_empty())
}

/// Web::MediaCapture::CaptureDeviceKind.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureDeviceKind {
    Microphone,
    Camera,
    Display,
}

impl CaptureDeviceKind {
    // NB: The user's choice in the picker is the consent to capture a display, so no permission is kept for one.
    fn permission_name(self) -> Option<PermissionName> {
        match self {
            Self::Microphone => Some(PermissionName::Microphone),
            Self::Camera => Some(PermissionName::Camera),
            Self::Display => None,
        }
    }

    // NB: A display is not a device that a page may list.
    fn media_device_kind(self) -> Option<MediaDeviceKind> {
        match self {
            Self::Microphone => Some(MediaDeviceKind::Audioinput),
            Self::Camera => Some(MediaDeviceKind::Videoinput),
            Self::Display => None,
        }
    }
}

#[derive(Clone)]
struct Device {
    kind: MediaDeviceKind,
    dom_device_id: Utf16String,
    label: Utf16String,
    group_id: Utf16String,
    is_default: bool,
    sample_rate_hz: u32,
    channel_count: u32,
}

fn append_devices_of_kind(devices: &mut Vec<Device>, kind: MediaDeviceKind) {
    struct Devices<'a> {
        kind: MediaDeviceKind,
        list: &'a mut Vec<Device>,
    }
    unsafe extern "C" fn on_device(devices: *mut c_void, device: DeviceAbi) {
        // SAFETY: devices is the context below, and LibWeb hands over the strings.
        unsafe {
            let devices = &mut *devices.cast::<Devices<'_>>();
            devices.list.push(Device {
                kind: devices.kind,
                dom_device_id: Utf16String::from_raw_owned(device.dom_device_id),
                label: Utf16String::from_raw_owned(device.label),
                group_id: Utf16String::from_raw_owned(device.group_id),
                is_default: device.is_default,
                sample_rate_hz: device.sample_rate_hz,
                channel_count: device.channel_count,
            });
        }
    }
    let mut devices = Devices { kind, list: devices };
    // SAFETY: The context outlives the call.
    unsafe { web_media_devices_for_each_device(kind, (&raw mut devices).cast(), on_device) };
}

fn devices_of_kind(kind: MediaDeviceKind) -> Vec<Device> {
    let mut devices = Vec::new();
    append_devices_of_kind(&mut devices, kind);
    devices
}

fn current_device_snapshot() -> Vec<Device> {
    let mut devices = Vec::new();
    append_devices_of_kind(&mut devices, MediaDeviceKind::Audioinput);
    append_devices_of_kind(&mut devices, MediaDeviceKind::Audiooutput);

    // NB: Empty until some page of the process has looked for a camera.
    append_devices_of_kind(&mut devices, MediaDeviceKind::Videoinput);
    devices
}

fn default_or_first_device(devices: &[Device]) -> Option<&Device> {
    devices
        .iter()
        .find(|device| device.is_default)
        .or_else(|| devices.first())
}

fn generate_salt() -> String {
    String::from_utf16_lossy(&generate_random_uuid().to_utf16())
}

fn salted_identifier(salt: &[u8], identifier: &Utf16String) -> Utf16String {
    if identifier.is_empty() {
        return Utf16String::default();
    }
    let identifier = String::from_utf16_lossy(&identifier.to_utf16());
    let digest = hmac_sign(ShaHashKind::Sha256, salt, identifier.as_bytes()).expect("HMAC-SHA256 takes any input");
    let encoded: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Utf16String::from_ascii(encoded.as_bytes())
}

// https://w3c.github.io/mediacapture-screen-share/#dom-mediadevices-getdisplaymedia
fn exception_for_denial(denial: DisplayCaptureDenial) -> Exception {
    match denial {
        // 13.3 If the result is "denied", jump to the step labeled Permission Failure below.
        DisplayCaptureDenial::CancelledByUser => Exception::Dom(
            "NotAllowedError",
            Utf16String::from_utf8("The user selected no display"),
        ),
        DisplayCaptureDenial::NotAllowed => Exception::Dom(
            "NotAllowedError",
            Utf16String::from_utf8("The document may not capture a display"),
        ),
        // 13.2 Optionally, e.g., based on a previously-established user preference, for security reasons, or due to
        //      platform limitations, jump to the step labeled Permission Failure below.
        // NB: The system may have no way to capture a display, or may not let the browser, and its picker is shown once
        //     at a time.
        DisplayCaptureDenial::NotAvailable => {
            Exception::Dom("NotAllowedError", Utf16String::from_utf8("No display can be captured"))
        }
        DisplayCaptureDenial::AnotherRequestPending => Exception::Dom(
            "NotAllowedError",
            Utf16String::from_utf8("Another selection of a display is under way"),
        ),
        // AD-HOC: The picker failed, which is neither the user's refusal nor a failure to capture what they selected.
        DisplayCaptureDenial::Failed => {
            Exception::Dom("AbortError", Utf16String::from_utf8("No display could be selected"))
        }
    }
}

// https://w3c.github.io/mediacapture-screen-share/#dom-mediadevices-getdisplaymedia
fn exception_for_start_failure(failure: DisplayCaptureStartFailure) -> Exception {
    match failure {
        // 13.3 If the user grants permission but a hardware error such as an OS/program/webpage lock prevents access,
        //      queue a task on the user interaction task source to reject p with a new DOMException object whose name
        //      attribute has the value NotReadableError, and abort these steps.
        DisplayCaptureStartFailure::Failed => Exception::Dom(
            "NotReadableError",
            Utf16String::from_utf8("The display could not be captured"),
        ),
        // 13.3 If the result is "granted" but device access fails for any reason other than those listed above, queue a
        //      task on the user interaction task source to reject p with a new DOMException object whose name attribute
        //      has the value AbortError, and abort these steps.
        DisplayCaptureStartFailure::SessionEnded => Exception::Dom(
            "AbortError",
            Utf16String::from_utf8("The capture of the display ended before it started"),
        ),
        DisplayCaptureStartFailure::TooManyStreams => Exception::Dom(
            "AbortError",
            Utf16String::from_utf8("The display is captured too many times"),
        ),
        DisplayCaptureStartFailure::ServerGone => Exception::Dom(
            "AbortError",
            Utf16String::from_utf8("The screen capture server went away"),
        ),
    }
}

#[derive(Trace)]
struct TracksToEnd(Vec<Ref<MediaStreamTrack>>);

static TRACKS_TO_END_CLASS: EmbedderClass<TracksToEnd> = EmbedderClass::new("MediaStreamTracksToEnd");

impl EmbedderValue for TracksToEnd {
    const CLASS: &'static EmbedderClass<Self> = &TRACKS_TO_END_CLASS;
}

#[derive(Trace)]
struct MicrophoneOpening {
    media_devices: Ref<MediaDevices>,
    promise: StoredPromise,
    stream: Ref<MediaStream>,
    track: Ref<MediaStreamTrack>,
    granted_device_id: Utf16String,
    video_request: Option<VideoRequest>,
}

static MICROPHONE_OPENING_CLASS: EmbedderClass<MicrophoneOpening> = EmbedderClass::new("MicrophoneOpening");

impl EmbedderValue for MicrophoneOpening {
    const CLASS: &'static EmbedderClass<Self> = &MICROPHONE_OPENING_CLASS;
}

#[derive(Trace)]
struct CameraOpening {
    media_devices: Ref<MediaDevices>,
    promise: StoredPromise,
    stream: Ref<MediaStream>,
    granted_device_id: Utf16String,
    label: Utf16String,
    video_request: VideoRequest,
}

static CAMERA_OPENING_CLASS: EmbedderClass<CameraOpening> = EmbedderClass::new("CameraOpening");

impl EmbedderValue for CameraOpening {
    const CLASS: &'static EmbedderClass<Self> = &CAMERA_OPENING_CLASS;
}

#[derive(Trace)]
struct DisplaySelection {
    media_devices: Ref<MediaDevices>,
    promise: StoredPromise,
    request: DisplayMediaRequest,
}

static DISPLAY_SELECTION_CLASS: EmbedderClass<DisplaySelection> = EmbedderClass::new("DisplaySelection");

impl EmbedderValue for DisplaySelection {
    const CLASS: &'static EmbedderClass<Self> = &DISPLAY_SELECTION_CLASS;
}

#[derive(Trace)]
struct DisplayOpening {
    media_devices: Ref<MediaDevices>,
    promise: StoredPromise,
    session_id: u64,
    track: Ref<MediaStreamTrack>,
}

static DISPLAY_OPENING_CLASS: EmbedderClass<DisplayOpening> = EmbedderClass::new("DisplayOpening");

impl EmbedderValue for DisplayOpening {
    const CLASS: &'static EmbedderClass<Self> = &DISPLAY_OPENING_CLASS;
}

/// # Safety
///
/// `cell` must be the live cell of a T that this file passed to LibWeb.
unsafe fn embedder_cell_from_abi<T: EmbedderValue>(cell: *mut c_void) -> Gc<EmbedderCell<T>> {
    // SAFETY: The caller passes a live cell of an embedder class.
    unsafe { T::CLASS.downcast(NonNull::new(cell).expect("LibWeb passes the cell")) }
        .expect("LibWeb passes the cell it was given")
}

unsafe extern "C" fn on_microphone_opened(opening: *mut c_void, access: DeviceAccess) {
    // SAFETY: LibWeb kept the cell alive.
    let opening = unsafe { embedder_cell_from_abi::<MicrophoneOpening>(opening) };
    MediaDevices::finish_opening_microphone(Vm::of_this_thread(), &opening, access);
}

unsafe extern "C" fn on_camera_opened(
    opening: *mut c_void,
    access: DeviceAccess,
    source: *mut c_void,
    settings: StreamRequest,
) {
    // SAFETY: LibWeb kept the cell alive.
    let opening = unsafe { embedder_cell_from_abi::<CameraOpening>(opening) };
    MediaDevices::finish_opening_camera(Vm::of_this_thread(), &opening, access, source, settings);
}

unsafe extern "C" fn on_display_granted(
    selection: *mut c_void,
    session_id: u64,
    surface: DisplayCaptureSurface,
    shows_cursor: bool,
) {
    // SAFETY: LibWeb kept the cell alive.
    let selection = unsafe { embedder_cell_from_abi::<DisplaySelection>(selection) };
    let request = DisplayMediaRequest {
        shows_cursor,
        ..selection.request
    };
    MediaDevices::start_display_capture(
        selection.media_devices,
        Vm::of_this_thread(),
        selection.promise,
        session_id,
        surface,
        request,
    );
}

unsafe extern "C" fn on_display_denied(selection: *mut c_void, denial: DisplayCaptureDenial) {
    // SAFETY: LibWeb kept the cell alive.
    let selection = unsafe { embedder_cell_from_abi::<DisplaySelection>(selection) };
    reject(Vm::of_this_thread(), selection.promise, exception_for_denial(denial));
}

unsafe extern "C" fn on_display_capture_started(opening: *mut c_void, source: *mut c_void) {
    // SAFETY: LibWeb kept the cell alive.
    let opening = unsafe { embedder_cell_from_abi::<DisplayOpening>(opening) };
    MediaDevices::finish_display_capture(Vm::of_this_thread(), &opening, Ok(source));
}

unsafe extern "C" fn on_display_capture_failed(opening: *mut c_void, failure: DisplayCaptureStartFailure) {
    // SAFETY: LibWeb kept the cell alive.
    let opening = unsafe { embedder_cell_from_abi::<DisplayOpening>(opening) };
    MediaDevices::finish_display_capture(Vm::of_this_thread(), &opening, Err(failure));
}

fn reject(vm: &Vm, promise: StoredPromise, exception: Exception) {
    with_temporary_execution_context_and_callbacks(promise.realm(), || promise.reject_with_exception(vm, exception));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeviceListAge {
    Any,
    Fresh,
}

#[derive(Clone, Trace)]
struct PendingGetUserMediaRequest {
    promise: StoredPromise,
    audio_requested: bool,
    device_id_constraint: Option<DeviceIdConstraint>,
    video_request: Option<VideoRequest>,
}

type WeakMediaStreamTrack = GcWeak<EmbedderCell<Wrapped<MediaStreamTrack>>>;

// https://w3c.github.io/mediacapture-main/#mediadevices
#[derive(Trace)]
pub(crate) struct MediaDevices {
    event_target: CppEventTarget,
    window: CppWindow,

    #[gc(untraced)]
    fallback_device_id_salt: OnceCell<String>,
    #[gc(untraced)]
    group_id_salt: String,

    // [[devicesLiveMap]]
    #[gc(untraced)]
    devices_live_map: RefCell<HashMap<Utf16String, bool>>,

    // [[devicesAccessibleMap]]
    #[gc(untraced)]
    devices_accessible_map: RefCell<HashMap<Utf16String, bool>>,

    // [[storedDeviceList]]
    #[gc(untraced)]
    stored_device_list: RefCell<Vec<Device>>,

    // [[canExposeCameraInfo]]
    can_expose_camera_info: Cell<bool>,

    // [[canExposeMicrophoneInfo]]
    can_expose_microphone_info: Cell<bool>,

    // [[mediaStreamTrackSources]]
    // FIXME: Replace the tracks with concrete source objects when MediaCapture source modeling lands.
    #[gc(untraced)]
    media_stream_track_sources: RefCell<Vec<WeakMediaStreamTrack>>,

    pending_enumerate_devices_requests: GcRefCell<Vec<StoredPromise>>,
    pending_get_user_media_requests: GcRefCell<Vec<PendingGetUserMediaRequest>>,
    awaiting_fresh_audio_device_list: GcRefCell<Vec<OnceSteps>>,
    awaiting_camera_list: GcRefCell<Vec<OnceSteps>>,

    audio_device_list_listener: Cell<u64>,
    camera_list_listener: Cell<u64>,
}

impl Wrappable for MediaDevices {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }

    const FINALIZES: bool = true;

    fn finalize(media_devices: Ref<Self>) {
        web_media_devices_remove_audio_device_list_listener(media_devices.audio_device_list_listener.get());
        web_media_devices_remove_camera_list_listener(media_devices.camera_list_listener.get());
    }
}

impl GetTheParent for MediaDevices {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

fn take_list<'vm, T: Trace + Clone + 'static>(vm: &'vm Vm, list: &GcRefCell<Vec<T>>) -> MarkedVec<'vm, T> {
    let taken = MarkedVec::with_capacity(vm, list.borrow().len());
    taken.extend_from_slice(&list.borrow());
    list.borrow_mut(vm).clear();
    taken
}

impl MediaDevices {
    fn create(vm: &Vm, window: CppWindow) -> Ref<Self> {
        let media_devices = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            window,
            fallback_device_id_salt: OnceCell::new(),
            group_id_salt: generate_salt(),
            devices_live_map: RefCell::default(),
            devices_accessible_map: RefCell::default(),
            stored_device_list: RefCell::default(),
            can_expose_camera_info: Cell::new(false),
            can_expose_microphone_info: Cell::new(false),
            media_stream_track_sources: RefCell::default(),
            pending_enumerate_devices_requests: GcRefCell::new(Vec::new()),
            pending_get_user_media_requests: GcRefCell::new(Vec::new()),
            awaiting_fresh_audio_device_list: GcRefCell::new(Vec::new()),
            awaiting_camera_list: GcRefCell::new(Vec::new()),
            audio_device_list_listener: Cell::new(0),
            camera_list_listener: Cell::new(0),
        });
        media_devices.event_target.set_owner(media_devices);

        let cell = cell_into_abi(media_devices);
        // SAFETY: The MediaDevices is live, and removes the listeners when it is finalized.
        unsafe {
            media_devices
                .audio_device_list_listener
                .set(web_media_devices_add_audio_device_list_listener(cell));

            // NB: Listening asks for nothing: the CameraServer is first asked for its cameras when a page looks for one.
            media_devices
                .camera_list_listener
                .set(web_media_devices_add_camera_list_listener(cell));
        }
        Self::audio_device_list_changed(media_devices, vm);
        Self::listen_for_request_state_changes(media_devices, vm);
        media_devices
    }

    fn listen_for_request_state_changes(this: Ref<Self>, vm: &Vm) {
        let function = NativeFunction::create(
            vm,
            this,
            |vm, this: &Ref<Self>| {
                Self::process_pending_enumerate_devices_requests(*this, vm);
                Self::process_pending_get_user_media_requests(*this, vm);
                Ok(Value::UNDEFINED)
            },
            0,
            const { &PropertyKey::from_constant_string("") },
            Some(this.window.realm()),
            None,
            None,
        );
        let listener = CallbackInterface::create(vm, function.upcast(), &this.settings_object());

        // SAFETY: The Document is live, and is an EventTarget whose cell starts where the Document's does, as
        //         EventTarget is its primary base class.
        let document = unsafe { CppEventTarget::from_raw(this.window.associated_document().as_ptr()) };
        document.add_event_listener_without_options("visibilitychange", &listener);
        let window = this.window.as_event_target();
        window.add_event_listener_without_options("focus", &listener);
        window.add_event_listener_without_options("blur", &listener);
    }

    fn settings_object(&self) -> CppEnvironmentSettingsObject {
        relevant_settings_object(self.window.realm().global_object())
    }

    fn permission_is_granted(&self, name: PermissionName) -> bool {
        permission_state(name, &self.settings_object()) == PermissionState::Granted
    }

    // https://w3c.github.io/mediacapture-main/#device-information-can-be-exposed
    fn device_information_can_be_exposed(&self) -> bool {
        // 1. If camera information can be exposed on mediaDevices, return true.
        if self.camera_information_can_be_exposed() {
            return true;
        }

        // 2. If microphone information can be exposed on mediaDevices, return true.
        if self.microphone_information_can_be_exposed() {
            return true;
        }

        // 3. Return false.
        false
    }

    // https://w3c.github.io/mediacapture-main/#camera-information-can-be-exposed
    fn camera_information_can_be_exposed(&self) -> bool {
        // 1. If any of the local devices of kind "videoinput" are attached to a live MediaStreamTrack in mediaDevices's
        //    relevant global object's associated Document, return true.
        if self.has_live_device_of_kind(MediaDeviceKind::Videoinput) {
            return true;
        }

        // 2. Return mediaDevices.[[canExposeCameraInfo]].
        self.can_expose_camera_info.get()
    }

    // https://w3c.github.io/mediacapture-main/#microphone-information-can-be-exposed
    fn microphone_information_can_be_exposed(&self) -> bool {
        // 1. If any of the local devices of kind "audioinput" are attached to a live MediaStreamTrack in the relevant
        //    global object's associated Document, return true.
        if self.has_live_device_of_kind(MediaDeviceKind::Audioinput) {
            return true;
        }

        // 2. Return mediaDevices.[[canExposeMicrophoneInfo]].
        self.can_expose_microphone_info.get()
    }

    // https://w3c.github.io/mediacapture-main/#device-enumeration-can-proceed
    fn device_enumeration_can_proceed(&self) -> bool {
        // 1. The User Agent MAY return true if device information can be exposed on mediaDevices.
        if self.device_information_can_be_exposed() {
            return true;
        }

        // 2. Return the result of is in view with mediaDevices.
        self.is_in_view()
    }

    // https://w3c.github.io/mediacapture-main/#dfn-is-in-view
    fn is_in_view(&self) -> bool {
        // 1. If mediaDevices's relevant global object's associated Document is fully active and its visibility state is
        //    "visible", return true. Otherwise, return false.
        let document = self.window.associated_document();
        document.is_fully_active() && document.visibility_state() == VisibilityState::Visible
    }

    fn get_user_media_can_proceed(&self) -> bool {
        self.is_in_view() && self.window.associated_document().has_focus()
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    fn system_focus_changed(this: Ref<Self>, vm: &Vm) {
        // 11.7 While hasSystemFocus is false, the User Agent MUST wait to proceed to the next step until a task queued to set
        //      hasSystemFocus to the result of the has system focus algorithm, would set hasSystemFocus to true.
        queue_a_global_task(
            vm,
            this.window.realm().global_object(),
            TaskSource::UserInteraction,
            this,
            |vm, this| {
                Self::process_pending_enumerate_devices_requests(this, vm);
                Self::process_pending_get_user_media_requests(this, vm);
            },
        );
    }

    fn is_capturing(&self) -> bool {
        self.media_stream_track_sources
            .borrow()
            .iter()
            .filter_map(GcWeak::get)
            .any(|track| track.is_live())
    }

    fn has_live_device_of_kind(&self, kind: MediaDeviceKind) -> bool {
        self.media_stream_track_sources
            .borrow()
            .iter()
            .filter_map(GcWeak::get)
            .any(|track| track.is_live() && capture_device_kind(&track).media_device_kind() == Some(kind))
    }

    fn tie_track_source(&self, vm: &Vm, track: Ref<MediaStreamTrack>) {
        self.media_stream_track_sources
            .borrow_mut()
            .push(GcWeak::new(vm.heap(), track));
    }

    // https://w3c.github.io/mediacapture-main/#set-device-information-exposure-0
    fn set_device_information_exposure(
        this: Ref<Self>,
        vm: &Vm,
        audio_requested: bool,
        video_requested: bool,
        value: bool,
    ) {
        let previous_devices = this.stored_device_info_objects(vm);

        // 1. If "video" is in requestedTypes, run the following sub-steps.
        if video_requested {
            // 1.1 Set mediaDevices.[[canExposeCameraInfo]] to value.
            this.can_expose_camera_info.set(value);

            // 1.2 If value is true and if device exposure can be extended with "microphone", set mediaDevices.[[canExposeMicrophoneInfo]] to true.
            if value && this.permission_is_granted(PermissionName::Microphone) {
                this.can_expose_microphone_info.set(true);
            }
        }

        // 2. If "audio" is in requestedTypes, run the following sub-steps.
        if audio_requested {
            // 2.1 Set mediaDevices.[[canExposeMicrophoneInfo]] to value.
            this.can_expose_microphone_info.set(value);

            // 2.2 If value is true and if device exposure can be extended with "camera", set mediaDevices.[[canExposeCameraInfo]] to true.
            if value && this.permission_is_granted(PermissionName::Camera) {
                this.can_expose_camera_info.set(true);
            }
        }

        Self::run_device_change_notification_steps(this, vm, current_device_snapshot(), &previous_devices);
        Self::process_pending_enumerate_devices_requests(this, vm);
        Self::process_pending_get_user_media_requests(this, vm);
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-enumeratedevices
    pub(crate) fn enumerate_devices(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();

        // AD-HOC: The exposure flags initially hide device details until capture. With a grant for this origin,
        //         expose that kind on the first enumeration so the page can select a device before opening it.
        let settings = this.settings_object();
        if settings
            .top_level_origin()
            .is_some_and(|top_level_origin| top_level_origin.is_same_origin(&settings.origin()))
        {
            if this.permission_is_granted(PermissionName::Camera) {
                this.can_expose_camera_info.set(true);
            }
            if this.permission_is_granted(PermissionName::Microphone) {
                this.can_expose_microphone_info.set(true);
            }
        }

        // 1. Let p be a new promise.

        // 2. Let proceed be the result of device enumeration can proceed with this.
        let proceed = this.device_enumeration_can_proceed();

        // 3. Let mediaDevices be this.

        // 4. Run the following steps in parallel:
        // 4.1 While proceed is false, the User Agent MUST wait to proceed to the next step until a task queued to set
        //     proceed to the result of device enumeration can proceed with mediaDevices, would set proceed to true.
        if !proceed {
            this.pending_enumerate_devices_requests.borrow_mut(vm).push(promise);
            return Ok(());
        }

        // AD-HOC: The cameras are the CameraServer's to list, and it is first asked when a page wants to know.
        web_media_devices_ensure_watching_cameras();
        if !web_media_devices_has_audio_device_list() || !web_media_devices_has_camera_list() {
            this.pending_enumerate_devices_requests.borrow_mut(vm).push(promise);
            return Ok(());
        }

        *this.stored_device_list.borrow_mut() = current_device_snapshot();

        Self::queue_enumerate_devices_task(*this, vm, promise);

        // 5. Return p.
        Ok(())
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-enumeratedevices
    fn queue_enumerate_devices_task(this: Ref<Self>, vm: &Vm, promise: StoredPromise) {
        deferred_invoke(vm, (this, promise), |vm, (this, promise)| {
            with_temporary_execution_context_and_callbacks(promise.realm(), || {
                // 4.2 Let resultList be the result of creating a list of device info objects with mediaDevices and
                //     mediaDevices.[[storedDeviceList]].
                let result_list = this.stored_device_info_objects(vm);

                // 4.3 resolve p with resultList.
                promise.resolve(vm, &result_list);
            });
        });
    }

    fn device_id_salt(&self) -> Vec<u8> {
        unsafe extern "C" fn on_salt(salt: *mut c_void, bytes: ak::Span<'_, u8>) {
            // SAFETY: salt is the vector below, and LibWeb lends the bytes for the call.
            unsafe { (*salt.cast::<Vec<u8>>()).extend_from_slice(bytes.as_slice()) };
        }
        let mut salt: Vec<u8> = Vec::new();
        // SAFETY: The Window is live, and the vector outlives the call.
        unsafe { web_media_devices_request_device_id_salt(self.window.as_ptr(), (&raw mut salt).cast(), on_salt) };
        if !salt.is_empty() {
            return salt;
        }
        self.fallback_device_id_salt
            .get_or_init(generate_salt)
            .clone()
            .into_bytes()
    }

    // https://w3c.github.io/mediacapture-main/#creating-a-device-info-object
    fn create_device_info_object(
        &self,
        vm: &Vm,
        device: &Device,
        device_id_salt: &OnceCell<Vec<u8>>,
    ) -> Ref<MediaDeviceInfo> {
        // 1. Let deviceInfo be a new MediaDeviceInfo object to represent device.
        // 2. Initialize deviceInfo.kind for device.
        let mut device_info = MediaDeviceInfo::new(device.kind);

        // 3. If deviceInfo.kind is equal to "videoinput" and camera information can be exposed on mediaDevices is
        //    false, return deviceInfo.
        if device_info.kind == MediaDeviceKind::Videoinput && !self.camera_information_can_be_exposed() {
            return allocate(vm, |_| device_info);
        }

        // 4. If deviceInfo.kind is equal to "audioinput" and microphone information can be exposed on mediaDevices is
        //    false, return deviceInfo.
        if device_info.kind == MediaDeviceKind::Audioinput && !self.microphone_information_can_be_exposed() {
            return allocate(vm, |_| device_info);
        }

        // 5. Initialize deviceInfo.label for device.
        device_info.label = device.label.clone();

        // NB: A device has no id in a process that may not open it.
        if !device.dom_device_id.is_empty() {
            // 6. If a stored deviceId exists for device, initialize deviceInfo.deviceId to that value. Otherwise, let
            //    deviceInfo.deviceId be a newly generated unique identifier as described under deviceId.
            let salt = device_id_salt.get_or_init(|| self.device_id_salt());
            device_info.device_id = salted_identifier(salt, &device.dom_device_id);

            // 7. If device belongs to the same physical device as a device already represented for document, initialize
            //    deviceInfo.groupId to the groupId value of the existing MediaDeviceInfo object. Otherwise, let
            //    deviceInfo.groupId be a newly generated unique identifier as described under groupId.
            let group_id = if device.group_id.is_empty() {
                &device.dom_device_id
            } else {
                &device.group_id
            };
            device_info.group_id = salted_identifier(self.group_id_salt.as_bytes(), group_id);
        }

        // 8. Return deviceInfo
        allocate(vm, |_| device_info)
    }

    // https://w3c.github.io/mediacapture-main/#creating-a-list-of-device-info-objects
    fn create_list_of_device_info_objects<'vm>(
        &self,
        vm: &'vm Vm,
        device_list: &[Device],
    ) -> MarkedVec<'vm, Ref<MediaDeviceInfo>> {
        // 1. Let resultList be an empty list.
        let result_list = MarkedVec::new(vm);

        // 2. Let microphoneList, cameraList and otherDeviceList be empty lists.
        let microphone_list = MarkedVec::new(vm);
        let camera_list = MarkedVec::new(vm);
        let other_device_list = MarkedVec::new(vm);

        // 3. Let document be mediaDevices's relevant global object's associated Document.
        let document = self.window.associated_document();

        let device_id_salt = OnceCell::new();

        // 4. Run the following sub steps for each discovered device in deviceList, device:
        for device in device_list {
            // 4.1 If device is not a microphone, or document is not allowed to use the feature identified by
            //     "microphone", abort these sub steps and continue with the next device (if any).
            if device.kind != MediaDeviceKind::Audioinput
                || !document.is_allowed_to_use_feature(PolicyControlledFeature::Microphone)
            {
                continue;
            }

            // 4.2 Let deviceInfo be the result of creating a device info object to represent device, with mediaDevices.
            let device_info = self.create_device_info_object(vm, device, &device_id_salt);

            // 4.3 If device is the system default microphone, prepend deviceInfo to microphoneList. Otherwise, append deviceInfo to microphoneList.
            if device.is_default {
                microphone_list.insert(0, device_info);
            } else {
                microphone_list.push(device_info);
            }
        }

        // 5. Run the following sub steps for each discovered device in deviceList, device:
        for device in device_list {
            // 5.1 If device is not a camera, or document is not allowed to use the feature identified by "camera",
            //     abort these sub steps and continue with the next device (if any).
            if device.kind != MediaDeviceKind::Videoinput
                || !document.is_allowed_to_use_feature(PolicyControlledFeature::Camera)
            {
                continue;
            }

            // 5.2 Let deviceInfo be the result of creating a device info object to represent device, with mediaDevices.
            let device_info = self.create_device_info_object(vm, device, &device_id_salt);

            // 5.3 If device is the system default camera, prepend deviceInfo to cameraList. Otherwise, append deviceInfo to cameraList.
            if device.is_default {
                camera_list.insert(0, device_info);
            } else {
                camera_list.push(device_info);
            }
        }

        // 6. If microphone information can be exposed on mediaDevices is false, truncate microphoneList to its first item.
        if !self.microphone_information_can_be_exposed() {
            while microphone_list.len() > 1 {
                microphone_list.pop();
            }
        }

        // 7. If camera information can be exposed on mediaDevices is false, truncate cameraList to its first item.
        if !self.camera_information_can_be_exposed() {
            while camera_list.len() > 1 {
                camera_list.pop();
            }
        }

        // 8. Run the following sub steps for each discovered device in deviceList, device:
        for device in device_list {
            // 8.1 If device is a microphone or device is a camera, abort these sub steps and continue with the next
            //     device (if any).
            if device.kind != MediaDeviceKind::Audiooutput {
                continue;
            }

            // 8.2 Run the exposure decision algorithm for devices other than camera and microphone, with device,
            //     microphoneList, cameraList and mediaDevices as input. If the result of this algorithm is false, abort
            //     these sub steps and continue with the next device (if any).
            // FIXME: Implement the exact exposure decision algorithm from the relevant output-device spec.
            if !self.device_information_can_be_exposed() {
                continue;
            }

            // 8.3 Let deviceInfo be the result of creating a device info object to represent device, with mediaDevices.
            let device_info = self.create_device_info_object(vm, device, &device_id_salt);

            // 8.4 Append deviceInfo to otherDeviceList.
            // FIXME: 8.5 If device is the system default audio output, run the following sub steps:
            //        8.5.1 Let defaultAudioOutputInfo be the result of creating a device info object to represent
            //              device, with mediaDevices.
            //        8.5.2 Set defaultAudioOutputInfo's deviceId to "default".
            //        8.5.3 The user agent SHOULD update defaultAudioOutputInfo's label to make it explicit that this is
            //              the system default audio output.
            //        8.5.4 Prepend defaultAudioOutputInfo to otherDeviceList.
            // AD-HOC: The system default audio output itself is prepended instead.
            if device.is_default {
                other_device_list.insert(0, device_info);
            } else {
                other_device_list.push(device_info);
            }
        }

        // 9. Append to resultList all devices of microphoneList in order.
        result_list.extend_from_slice(&microphone_list.values());

        // 10. Append to resultList all devices of cameraList in order.
        result_list.extend_from_slice(&camera_list.values());

        // 11. Append to resultList all devices of otherDeviceList in order.
        result_list.extend_from_slice(&other_device_list.values());

        // 12. Return resultList.
        result_list
    }

    fn stored_device_info_objects<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<MediaDeviceInfo>> {
        let stored_device_list = self.stored_device_list.borrow().clone();
        self.create_list_of_device_info_objects(vm, &stored_device_list)
    }

    // https://w3c.github.io/mediacapture-main/#dfn-device-change-notification-steps
    fn run_device_change_notification_steps(
        this: Ref<Self>,
        vm: &Vm,
        device_list: Vec<Device>,
        last_exposed_devices: &MarkedVec<'_, Ref<MediaDeviceInfo>>,
    ) {
        // When new media input and/or output devices are made available to the User Agent, or any available
        // input and/or output device becomes unavailable, or the system default for input and/or output
        // devices of a MediaDeviceKind changed, the User Agent MUST run the following device change
        // notification steps for each MediaDevices object, mediaDevices, for which device enumeration can
        // proceed is true, but for no other MediaDevices object:

        if !this.device_enumeration_can_proceed() {
            return;
        }

        // 1. Let lastExposedDevices be the result of creating a list of device info objects with mediaDevices and mediaDevices.[[storedDeviceList]].
        // 2. Let deviceList be the list of all media input and/or output devices available to the User Agent.
        // NB: The caller passes both.

        // 3. Let newExposedDevices be the result of creating a list of device info objects with mediaDevices and deviceList.
        let new_exposed_devices = this.create_list_of_device_info_objects(vm, &device_list);

        // 4. If the MediaDeviceInfo objects in newExposedDevices match those in lastExposedDevices and have
        //    the same order, then abort these steps.
        if new_exposed_devices.len() == last_exposed_devices.len()
            && new_exposed_devices
                .values()
                .iter()
                .zip(last_exposed_devices.values().iter())
                .all(|(new_device, last_device)| new_device.matches(last_device))
        {
            return;
        }

        // 5. Set mediaDevices.[[storedDeviceList]] to deviceList.
        *this.stored_device_list.borrow_mut() = device_list;

        // 6. Queue a task that fires an event named devicechange, using the DeviceChangeEvent constructor
        //    with devices initialized to newExposedDevices, at mediaDevices.
        // FIXME: Dispatch DeviceChangeEvent with devices once DeviceChangeEvent is implemented in LibWeb.
        queue_a_global_task(
            vm,
            this.window.realm().global_object(),
            TaskSource::DOMManipulation,
            this,
            |_, this| {
                let event = Event::create(this.window.realm(), "devicechange", false, false, false);
                this.event_target.dispatch_event(event);
            },
        );
    }

    fn process_pending_enumerate_devices_requests(this: Ref<Self>, vm: &Vm) {
        if !this.device_enumeration_can_proceed() {
            return;
        }
        if !web_media_devices_has_audio_device_list() {
            return;
        }

        // A request that waits for the cameras has them asked for now, as one made while it could not proceed hasn't.
        // NB: A server that can't be reached is reported as no cameras at once, to the listener that brings us back here,
        //     so they are asked for only while there is no list, which that report is.
        if !this.pending_enumerate_devices_requests.borrow().is_empty() && !web_media_devices_has_camera_list() {
            web_media_devices_ensure_watching_cameras();
            if !web_media_devices_has_camera_list() {
                return;
            }
        }

        let last_exposed_devices = this.stored_device_info_objects(vm);
        Self::run_device_change_notification_steps(this, vm, current_device_snapshot(), &last_exposed_devices);

        let pending_requests = take_list(vm, &this.pending_enumerate_devices_requests);
        for &promise in pending_requests.values().iter() {
            Self::queue_enumerate_devices_task(this, vm, promise);
        }
    }

    fn process_pending_get_user_media_requests(this: Ref<Self>, vm: &Vm) {
        if !this.get_user_media_can_proceed() {
            return;
        }

        let has_audio_device_list = web_media_devices_has_audio_device_list();
        let ready_requests = MarkedVec::new(vm);
        this.pending_get_user_media_requests.borrow_mut(vm).retain(|request| {
            if request.audio_requested && !has_audio_device_list {
                return true;
            }
            ready_requests.push(request.clone());
            false
        });
        for request in ready_requests.values().iter() {
            Self::start_get_user_media(this, vm, request.clone());
        }
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediadevices-getsupportedconstraints
    pub(crate) fn get_supported_constraints(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<MediaTrackSupportedConstraints> {
        Ok(MediaTrackSupportedConstraints {
            aspect_ratio: true,
            auto_gain_control: true,
            background_blur: true,
            channel_count: true,
            cursor: true,
            device_id: true,
            display_surface: true,
            echo_cancellation: true,
            facing_mode: true,
            frame_rate: true,
            group_id: true,
            height: true,
            latency: true,
            logical_surface: true,
            noise_suppression: true,
            resize_mode: true,
            sample_rate: true,
            sample_size: true,
            width: true,
        })
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    pub(crate) fn get_user_media(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        constraints: MediaStreamConstraints,
    ) -> WebIdlResult<()> {
        Self::run_get_user_media_steps(*this, cx.vm(), promise, &constraints)
    }

    /// https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    pub(crate) fn run_get_user_media_steps(
        this: Ref<Self>,
        vm: &Vm,
        promise: StoredPromise,
        constraints: &MediaStreamConstraints,
    ) -> WebIdlResult<()> {
        // 1. Let constraints be the method's first argument.

        // 2. Let requestedMediaTypes be the set of media types in constraints with either a dictionary value or a value of true.
        let no_constraints = MediaTrackConstraints::default();
        let audio = requested_constraints(&constraints.audio, &no_constraints);
        let video = requested_constraints(&constraints.video, &no_constraints);

        // 3. If requestedMediaTypes is the empty set, return a promise rejected with a TypeError. The word "optional" occurs in the WebIDL due to WebIDL rules, but the argument MUST be supplied in order for the call to succeed.
        if audio.is_none() && video.is_none() {
            return Err(Exception::type_error("No media types requested"));
        }

        // 4. Let document be the relevant global object's associated Document.
        let document = this.window.associated_document();

        // 5. If document is NOT fully active, return a promise rejected with a DOMException object whose name attribute
        //    has the value "InvalidStateError".
        if !document.is_fully_active() {
            return Err(Exception::Dom(
                "InvalidStateError",
                Utf16String::from_utf8("Document is not fully active"),
            ));
        }

        // 6. If requestedMediaTypes contains "audio" and document is not allowed to use the feature identified by the
        //    "microphone" permission name, jump to the step labeled Permission Failure below.
        if audio.is_some() && !document.is_allowed_to_use_feature(PolicyControlledFeature::Microphone) {
            return Err(Exception::Dom(
                "NotAllowedError",
                Utf16String::from_utf8("Permission denied"),
            ));
        }

        // 7. If requestedMediaTypes contains "video" and document is not allowed to use the feature identified by the
        //    "camera" permission name, jump to the step labeled Permission Failure below.
        if video.is_some() && !document.is_allowed_to_use_feature(PolicyControlledFeature::Camera) {
            return Err(Exception::Dom(
                "NotAllowedError",
                Utf16String::from_utf8("Permission denied"),
            ));
        }

        // 8. Let mediaDevices be this.
        // 9. Let isInView be the result of the is in view algorithm.

        // 10. Let p be a new promise.

        // 11. Run the following steps in parallel:
        // AD-HOC: Keep the request queued until isInView and hasSystemFocus allow the deferred task
        // to continue without spinning in the event loop.
        let request = PendingGetUserMediaRequest {
            promise,
            audio_requested: audio.is_some(),
            device_id_constraint: audio.and_then(|audio| DeviceIdConstraint::extract(audio.parent.device_id.as_ref())),
            video_request: video.map(VideoRequest::from_constraints),
        };
        if !this.get_user_media_can_proceed() || (request.audio_requested && !web_media_devices_has_audio_device_list())
        {
            this.pending_get_user_media_requests.borrow_mut(vm).push(request);
            return Ok(());
        }

        Self::start_get_user_media(this, vm, request);

        // 12. Return p.
        Ok(())
    }

    fn start_get_user_media(this: Ref<Self>, vm: &Vm, request: PendingGetUserMediaRequest) {
        if request.audio_requested {
            Self::acquire_audio_track(
                this,
                vm,
                request.promise,
                request.device_id_constraint,
                request.video_request,
            );
            return;
        }

        // 11.4 Let stream be a new and empty MediaStream object.
        Self::finish_get_user_media(
            this,
            vm,
            request.promise,
            MediaStream::create(vm),
            request.video_request,
        );
    }

    fn finish_get_user_media(
        this: Ref<Self>,
        vm: &Vm,
        promise: StoredPromise,
        stream: Ref<MediaStream>,
        video_request: Option<VideoRequest>,
    ) {
        if let Some(video_request) = video_request {
            Self::acquire_video_track(this, vm, promise, stream, video_request);
            return;
        }

        // 11.12 Resolve p with stream and abort these steps.
        with_temporary_execution_context_and_callbacks(promise.realm(), || promise.resolve(vm, stream));
    }

    fn fail_get_user_media(vm: &Vm, promise: StoredPromise, stream: Ref<MediaStream>, exception: Exception) {
        with_temporary_execution_context_and_callbacks(promise.realm(), || {
            // AD-HOC: The page never sees the stream, so nothing else would stop a microphone it already has a track of.
            for track in stream.tracks_of_kind(vm, None).values().iter() {
                track.stop_steps();
            }
            promise.reject_with_exception(vm, exception);
        });
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    fn acquire_audio_track(
        this: Ref<Self>,
        vm: &Vm,
        promise: StoredPromise,
        device_id_constraint: Option<DeviceIdConstraint>,
        video_request: Option<VideoRequest>,
    ) {
        // NB: These are the steps for "audio". Those for "video" follow them in acquire_video_track(), which adds its track
        //     to the stream made here.

        // 11. Run the following steps in parallel:
        // 11.1 While isInView is false, the User Agent MUST wait to proceed to the next step until a task queued to set isInView to the result of the is in view algorithm, would set isInView to true.
        // 11.6 Let hasSystemFocus be false.
        // 11.7 While hasSystemFocus is false, the User Agent MUST wait to proceed to the next step until a task queued to set hasSystemFocus to the result of the has system focus algorithm, would set hasSystemFocus to true.
        // AD-HOC: Requests stay pending until both conditions are true, then continue here.
        let captures = (this, promise, device_id_constraint, video_request);
        deferred_invoke(
            vm,
            captures,
            |vm, (this, promise, device_id_constraint, video_request)| {
                // 11.2 Let finalSet be an (initially) empty set.
                // NB: finalSet is gathered once the permission is granted.

                // 11.3 For each media type kind in requestedMediaTypes, run the following steps.
                // 11.3.1 For each possible configuration of each possible source device of media of type kind, conceive a candidate as a placeholder for an eventual MediaStreamTrack holding a source device and configured with a settings dictionary comprised of its specific settings.
                //      Call this set of candidates the candidateSet.
                let candidate_set = devices_of_kind(MediaDeviceKind::Audioinput);

                // 11.3.1 If candidateSet is the empty set, jump to the step labeled NotFound Failure below.
                if candidate_set.is_empty() {
                    // FIXME: 11.13.1 If getUserMedia specific failure is allowed given requestedMediaTypes returns
                    //                false, jump to the step labeled Permission Failure below.

                    // 11.13.2 Reject p with a new DOMException object whose name attribute has the value "NotFoundError".
                    reject(
                        vm,
                        promise,
                        Exception::Dom(
                            "NotFoundError",
                            Utf16String::from_utf8("No audio input devices available"),
                        ),
                    );
                    return;
                }

                // 11.3.2 If the value of the kind entry of constraints is true, set CS to the empty constraint set (no
                //        constraint). Otherwise, continue with CS set to the value of the kind entry of constraints.
                // 11.3.3 Remove any constrainable property inside of CS that are not defined for MediaStreamTrack
                //        objects of type kind. This means that audio-only constraints inside of "video" and video-only
                //        constraints inside of "audio" are simply ignored rather than causing OverconstrainedError.
                // FIXME: 11.3.4 If CS contains a member that is a required constraint and whose name is not in the list
                //               of allowed required constraints for device selection, then reject p with a TypeError,
                //               and abort these steps.
                // 11.3.5 Run the SelectSettings algorithm on each candidate in candidateSet with CS as the constraint
                //        set. If the algorithm returns undefined, remove the candidate from candidateSet. This
                //        eliminates devices unable to satisfy the constraints, by verifying that at least one settings
                //        dictionary exists that satisfies the constraints.
                //        If candidateSet is the empty set, let failedConstraint be any required constraint whose
                //        fitness distance was infinity for all settings dictionaries examined while executing the
                //        SelectSettings algorithm, or "" if there isn't one, and jump to the step labeled Constraint
                //        Failure below.
                // FIXME: Check the required constraints other than deviceId.
                if !this.may_have_required_device(&candidate_set, device_id_constraint.as_ref()) {
                    // FIXME: 11.14.1 If getUserMedia specific failure is allowed given requestedMediaTypes returns
                    //                false, jump to the step labeled Permission Failure below.
                    // FIXME: 11.14.2 Let message be either undefined or an informative human-readable message, let
                    //                constraint be failedConstraint if device information can be exposed is true, or ""
                    //                otherwise.
                    // FIXME: 11.14.3 Reject p with a new OverconstrainedError created by calling
                    //                OverconstrainedError(constraint, message).
                    reject(
                        vm,
                        promise,
                        Exception::Dom(
                            "NotFoundError",
                            Utf16String::from_utf8("Requested audio input device not found"),
                        ),
                    );
                    return;
                }

                // 11.3.6 Read the current permission state for all candidate devices in candidateSet that are not
                //        attached to a live MediaStreamTrack in the current Document. Remove from candidateSet any
                //        candidate whose device's permission state is "denied". If candidateSet is now empty,
                //        indicating that all devices of this type are in state "denied", jump to the step labeled
                //        PermissionFailure below.
                let settings = this.settings_object();
                if permission_state(PermissionName::Microphone, &settings) == PermissionState::Denied {
                    reject(
                        vm,
                        promise,
                        Exception::Dom("NotAllowedError", Utf16String::from_utf8("Permission denied")),
                    );
                    return;
                }

                // FIXME: 11.3.7 Optionally, e.g., based on a previously-established user preference, for security
                //               reasons, or due to platform limitations, jump to the step labeled Permission Failure
                //               below.

                // 11.4 Let stream be a new and empty MediaStream object.
                let stream = MediaStream::create(vm);

                // 11.5 For each media type kind in requestedMediaTypes, run the following sub steps, preferably at the same time.
                // 11.5.1 Request permission to use a PermissionDescriptor with its name member set to the permission
                //        name associated with kind (e.g. "camera" for "video", "microphone" for "audio"), while
                //        considering all devices attached to a live and same-permission MediaStreamTrack in the current
                //        Document to have permission status "granted", resulting in a set of provided media.
                let captures = (this, promise, stream, device_id_constraint, video_request);
                request_permission_to_use(
                    vm,
                    PermissionName::Microphone,
                    &settings,
                    DeviceIsNamed::No,
                    captures,
                    |vm, captures, permission| {
                        let (this, promise, stream, ..) = &captures;

                        // AD-HOC: The prompt may outlive the document, and capture must not start for one the user has left.
                        if !this.window.associated_document().is_fully_active() {
                            Self::fail_get_user_media(
                                vm,
                                *promise,
                                *stream,
                                Exception::Dom(
                                    "InvalidStateError",
                                    Utf16String::from_utf8("Document is not fully active"),
                                ),
                            );
                            return;
                        }

                        // 11.5.2 If the result of the request is "denied", jump to the step labeled Permission Failure below.
                        if permission == PermissionState::Denied {
                            // 11.15 Permission Failure: Reject p with a new DOMException object whose name attribute has the value "NotAllowedError".
                            Self::fail_get_user_media(
                                vm,
                                *promise,
                                *stream,
                                Exception::Dom("NotAllowedError", Utf16String::from_utf8("Permission denied")),
                            );
                            return;
                        }

                        // AD-HOC: The input devices' names and ids reach this process only once the Browser has told its
                        //         AudioServer of the grant, so finalSet is gathered from a list fetched after it.
                        let steps = OnceSteps::new(
                            vm,
                            captures.clone(),
                            |vm, (this, promise, stream, device_id_constraint, video_request)| {
                                Self::open_microphone(this, vm, promise, stream, device_id_constraint, video_request);
                            },
                        );
                        this.run_with_fresh_audio_device_list(vm, steps);
                    },
                );
            },
        );
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    fn open_microphone(
        this: Ref<Self>,
        vm: &Vm,
        promise: StoredPromise,
        stream: Ref<MediaStream>,
        device_id_constraint: Option<DeviceIdConstraint>,
        video_request: Option<VideoRequest>,
    ) {
        // AD-HOC: The user may have taken the permission away while the device list was fetched, and no track
        //         is created for a document that may no longer capture.
        if !this.window.associated_document().is_fully_active()
            || !this.permission_is_granted(PermissionName::Microphone)
        {
            Self::fail_get_user_media(
                vm,
                promise,
                stream,
                Exception::Dom("NotAllowedError", Utf16String::from_utf8("Permission denied")),
            );
            return;
        }

        // 11.3.8 Add all candidates from candidateSet to finalSet.
        let Some(final_set) = this.final_set(MediaDeviceKind::Audioinput, device_id_constraint.as_ref()) else {
            // FIXME: Reject with an OverconstrainedError for the deviceId constraint.
            let exception = Exception::Dom(
                "NotFoundError",
                Utf16String::from_utf8("Requested audio input device not found"),
            );
            Self::fail_get_user_media(vm, promise, stream, exception);
            return;
        };

        // 11.8 Set the device information exposure on mediaDevices with requestedMediaTypes and true.
        Self::set_device_information_exposure(this, vm, true, false, true);

        // 11.9 For each media type kind in requestedMediaTypes, run the following sub steps.
        // 11.9.1 Let finalCandidate be the provided media, which MUST be precisely one candidate of type kind from finalSet.
        let Some(final_candidate) = default_or_first_device(&final_set) else {
            let exception = Exception::Dom(
                "NotReadableError",
                Utf16String::from_utf8("No readable audio input devices available"),
            );
            Self::fail_get_user_media(vm, promise, stream, exception);
            return;
        };

        // 11.9.2 The result of the request is "granted". If a hardware error such as an OS/program/webpage lock
        //        prevents access, remove the corresponding candidate from finalSet. If finalSet has no candidates
        //        of type kind, reject p with a new DOMException object whose name attribute has the value
        //        "NotReadableError" and abort these steps. Otherwise, restart these sub steps with the updated
        //        finalSet.
        //        If device access fails for any reason other than those listed above, remove the corresponding
        //        candidate from finalSet. If finalSet has no candidates of type kind, reject p with a new
        //        DOMException object whose name attribute has the value "AbortError" and abort these steps.
        //        Otherwise, restart these sub steps with the updated finalSet.
        // AD-HOC: The device is accessed through the capture stream of the track it feeds, so the track is created
        //         first, and the page sees it only once access succeeds.
        // FIXME: Restart these sub steps with the rest of finalSet when the device fails.
        let granted_device_id = final_candidate.dom_device_id.clone();
        let track = MediaStreamTrack::create(vm, MediaStreamTrackKind::Audio, final_candidate.label.clone(), false);
        track.set_settings(MediaTrackSettings {
            device_id: Some(salted_identifier(&this.device_id_salt(), &granted_device_id)),
            sample_rate: Some(final_candidate.sample_rate_hz),
            channel_count: Some(final_candidate.channel_count),
            ..Default::default()
        });
        Self::tie_track(this, track, CaptureDeviceKind::Microphone, Some(&granted_device_id));

        let opening = MICROPHONE_OPENING_CLASS.allocate(vm, |_| MicrophoneOpening {
            media_devices: this,
            promise,
            stream,
            track,
            granted_device_id,
            video_request,
        });
        // SAFETY: The track's media and the cell are live.
        unsafe {
            web_media_devices_start_audio_capture(
                track.media().as_ptr(),
                opening.as_ptr().cast(),
                on_microphone_opened,
            );
        }
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    fn finish_opening_microphone(vm: &Vm, opening: &MicrophoneOpening, access: DeviceAccess) {
        let this = opening.media_devices;
        let (promise, stream, track) = (opening.promise, opening.stream, opening.track);

        let failure = match access {
            DeviceAccess::Granted => None,
            // AD-HOC: The Browser refuses a capture only once the permission, or the system's consent for the browser, is
            //         gone, which is a failure of permission rather than of the device.
            DeviceAccess::NotPermitted => Some(Exception::Dom(
                "NotAllowedError",
                Utf16String::from_utf8("Permission denied"),
            )),
            DeviceAccess::NotReadable => Some(Exception::Dom(
                "NotReadableError",
                Utf16String::from_utf8("The audio input device could not be opened"),
            )),
            DeviceAccess::Failed => Some(Exception::Dom(
                "AbortError",
                Utf16String::from_utf8("The audio input device could not be accessed"),
            )),
        };
        if let Some(exception) = failure {
            Self::fail_get_user_media(vm, promise, stream, exception);
            return;
        }

        // AD-HOC: The user may have left the document while the device opened, and capture does not go on for one they
        //         have left.
        if !this.window.associated_document().is_fully_active() {
            track.stop_steps();
            Self::fail_get_user_media(
                vm,
                promise,
                stream,
                Exception::Dom(
                    "InvalidStateError",
                    Utf16String::from_utf8("Document is not fully active"),
                ),
            );
            return;
        }

        // AD-HOC: The user may have taken the permission away while the device opened, which ended no track of this
        //         request since none is tied to mediaDevices yet. Another page can keep the process allowed to capture,
        //         so the device opening says nothing of this document.
        if !this.permission_is_granted(PermissionName::Microphone) {
            track.stop_steps();
            Self::fail_get_user_media(
                vm,
                promise,
                stream,
                Exception::Dom("NotAllowedError", Utf16String::from_utf8("Permission denied")),
            );
            return;
        }

        // 11.9.3 Let grantedDevice be finalCandidate's source device.
        // 11.9.4 Using grantedDevice's deviceId, deviceId, set mediaDevices.[[devicesLiveMap]][deviceId] to true, if it isn't already true, and set mediaDevices.[[devicesAccessibleMap]][deviceId] to true, if it isn't already true.
        this.set_device_live_and_accessible(&opening.granted_device_id);

        // 11.9.5 Let track be the result of creating a MediaStreamTrack with grantedDevice and mediaDevices. The source of the MediaStreamTrack MUST NOT change.
        // NB: The track was created to access the device.

        // 11.9.6 Add track to stream's track set.
        stream.add_track_steps(vm, AnyMediaStreamTrack::MediaStreamTrack(track));

        // FIXME: 11.10 Run the ApplyConstraints algorithm on all tracks in stream with the appropriate constraints. If
        //              any of them returns something other than undefined, let failedConstraint be that result and jump
        //              to the step labeled Constraint Failure below.

        // 11.11 For each track in stream, tie track source to MediaDevices with track.[[Source]] and mediaDevices.
        this.tie_track_source(vm, track);

        // 11.12 Resolve p with stream and abort these steps.
        // NB: Once the stream has its camera track, if one was asked for.
        Self::finish_get_user_media(this, vm, promise, stream, opening.video_request.clone());
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    fn acquire_video_track(
        this: Ref<Self>,
        vm: &Vm,
        promise: StoredPromise,
        stream: Ref<MediaStream>,
        video_request: VideoRequest,
    ) {
        // NB: These are the steps of getUserMedia() for the media type "video", from where the request may proceed.

        // AD-HOC: The cameras are the CameraServer's to list, and it is first asked when a page wants one.
        web_media_devices_ensure_watching_cameras();
        let captures = (this, promise, stream, video_request);
        let steps = OnceSteps::new(vm, captures, |vm, (this, promise, stream, video_request)| {
            // 11.3.1 For each possible configuration of each possible source device of media of type kind, conceive a
            //        candidate as a placeholder for an eventual MediaStreamTrack holding a source device and configured
            //        with a settings dictionary comprised of its specific settings. Call this set of candidates the
            //        candidateSet.
            //        If candidateSet is the empty set, jump to the step labeled NotFound Failure below.
            let candidate_set = devices_of_kind(MediaDeviceKind::Videoinput);
            if candidate_set.is_empty() {
                // FIXME: 11.13.1 If getUserMedia specific failure is allowed given requestedMediaTypes returns false,
                //                jump to the step labeled Permission Failure below.

                // 11.13.2 Reject p with a new DOMException object whose name attribute has the value "NotFoundError".
                Self::fail_get_user_media(
                    vm,
                    promise,
                    stream,
                    Exception::Dom("NotFoundError", Utf16String::from_utf8("No cameras available")),
                );
                return;
            }

            // 11.3.2 If the value of the kind entry of constraints is true, set CS to the empty constraint set (no
            //        constraint). Otherwise, continue with CS set to the value of the kind entry of constraints.
            // 11.3.3 Remove any constrainable property inside of CS that are not defined for MediaStreamTrack objects
            //        of type kind. This means that audio-only constraints inside of "video" and video-only constraints
            //        inside of "audio" are simply ignored rather than causing OverconstrainedError.
            // FIXME: 11.3.4 If CS contains a member that is a required constraint and whose name is not in the list of
            //               allowed required constraints for device selection, then reject p with a TypeError, and
            //               abort these steps.
            // 11.3.5 Run the SelectSettings algorithm on each candidate in candidateSet with CS as the constraint set.
            //        If the algorithm returns undefined, remove the candidate from candidateSet. This eliminates
            //        devices unable to satisfy the constraints, by verifying that at least one settings dictionary
            //        exists that satisfies the constraints.
            //        If candidateSet is the empty set, let failedConstraint be any required constraint whose fitness
            //        distance was infinity for all settings dictionaries examined while executing the SelectSettings
            //        algorithm, or "" if there isn't one, and jump to the step labeled Constraint Failure below.
            // FIXME: Check the required constraints other than deviceId.
            if !this.may_have_required_device(&candidate_set, video_request.device_id_constraint.as_ref()) {
                // FIXME: 11.14.1 If getUserMedia specific failure is allowed given requestedMediaTypes returns false,
                //                jump to the step labeled Permission Failure below.
                // FIXME: 11.14.2 Let message be either undefined or an informative human-readable message, let
                //                constraint be failedConstraint if device information can be exposed is true, or ""
                //                otherwise.
                // FIXME: 11.14.3 Reject p with a new OverconstrainedError created by calling
                //                OverconstrainedError(constraint, message).
                Self::fail_get_user_media(
                    vm,
                    promise,
                    stream,
                    Exception::Dom("NotFoundError", Utf16String::from_utf8("Requested camera not found")),
                );
                return;
            }

            // 11.3.6 Read the current permission state for all candidate devices in candidateSet that are not attached
            //        to a live MediaStreamTrack in the current Document. Remove from candidateSet any candidate whose
            //        device's permission state is "denied". If candidateSet is now empty, indicating that all devices
            //        of this type are in state "denied", jump to the step labeled PermissionFailure below.
            let settings = this.settings_object();
            if permission_state(PermissionName::Camera, &settings) == PermissionState::Denied {
                Self::fail_get_user_media(
                    vm,
                    promise,
                    stream,
                    Exception::Dom("NotAllowedError", Utf16String::from_utf8("Permission denied")),
                );
                return;
            }

            // FIXME: 11.3.7 Optionally, e.g., based on a previously-established user preference, for security reasons,
            //               or due to platform limitations, jump to the step labeled Permission Failure below.

            // 11.5.1 Request permission to use a PermissionDescriptor with its name member set to the permission name
            //        associated with kind (e.g. "camera" for "video", "microphone" for "audio"), while considering all
            //        devices attached to a live and same-permission MediaStreamTrack in the current Document to have
            //        permission status "granted", resulting in a set of provided media.
            // AD-HOC: A page that names no camera leaves the choice of one to the user, who is offered it with the prompt; the
            //         camera chosen is the default one of the list fetched once the permission is granted.
            let device_is_named = if video_request.device_id_constraint.is_some() {
                DeviceIsNamed::Yes
            } else {
                DeviceIsNamed::No
            };
            request_permission_to_use(
                vm,
                PermissionName::Camera,
                &settings,
                device_is_named,
                (this, promise, stream, video_request),
                |vm, captures, permission| {
                    let (this, promise, stream, _) = &captures;

                    // AD-HOC: The prompt may outlive the document, and capture must not start for one the user has left.
                    if !this.window.associated_document().is_fully_active() {
                        Self::fail_get_user_media(
                            vm,
                            *promise,
                            *stream,
                            Exception::Dom(
                                "InvalidStateError",
                                Utf16String::from_utf8("Document is not fully active"),
                            ),
                        );
                        return;
                    }

                    // 11.5.2 If the result of the request is "denied", jump to the step labeled Permission Failure below.
                    if permission == PermissionState::Denied {
                        // 11.15 Permission Failure: Reject p with a new DOMException object whose name attribute has the value
                        //       "NotAllowedError".
                        Self::fail_get_user_media(
                            vm,
                            *promise,
                            *stream,
                            Exception::Dom("NotAllowedError", Utf16String::from_utf8("Permission denied")),
                        );
                        return;
                    }

                    // AD-HOC: The cameras' names and ids reach this process only once the Browser has told its CameraServer of
                    //         the grant, so finalSet is gathered from a list fetched after it.
                    let steps = OnceSteps::new(vm, captures.clone(), |vm, (this, promise, stream, video_request)| {
                        Self::open_camera(this, vm, promise, stream, video_request);
                    });
                    this.run_with_camera_list(vm, DeviceListAge::Fresh, steps);
                },
            );
        });
        this.run_with_camera_list(vm, DeviceListAge::Any, steps);
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    fn open_camera(
        this: Ref<Self>,
        vm: &Vm,
        promise: StoredPromise,
        stream: Ref<MediaStream>,
        video_request: VideoRequest,
    ) {
        // AD-HOC: The user may have taken the permission away while the list was fetched, and no track is
        //         created for a document that may no longer capture.
        if !this.window.associated_document().is_fully_active() || !this.permission_is_granted(PermissionName::Camera) {
            Self::fail_get_user_media(
                vm,
                promise,
                stream,
                Exception::Dom("NotAllowedError", Utf16String::from_utf8("Permission denied")),
            );
            return;
        }

        // 11.3.8 Add all candidates from candidateSet to finalSet.
        let device_id_constraint = video_request.device_id_constraint.as_ref();
        let Some(final_set) = this.final_set(MediaDeviceKind::Videoinput, device_id_constraint) else {
            // FIXME: Reject with an OverconstrainedError for the deviceId constraint.
            Self::fail_get_user_media(
                vm,
                promise,
                stream,
                Exception::Dom("NotFoundError", Utf16String::from_utf8("Requested camera not found")),
            );
            return;
        };

        // 11.8 Set the device information exposure on mediaDevices with requestedMediaTypes and true.
        Self::set_device_information_exposure(this, vm, false, true, true);

        // 11.9.1 Let finalCandidate be the provided media, which MUST be precisely one candidate of type kind
        //        from finalSet.
        // NB: A camera with no id is one this process may not open, as before the permission.
        let Some(final_candidate) =
            default_or_first_device(&final_set).filter(|device| !device.dom_device_id.is_empty())
        else {
            Self::fail_get_user_media(
                vm,
                promise,
                stream,
                Exception::Dom(
                    "NotReadableError",
                    Utf16String::from_utf8("No readable cameras available"),
                ),
            );
            return;
        };

        // 11.9.2 The result of the request is "granted". If a hardware error such as an OS/program/webpage lock
        //        prevents access, remove the corresponding candidate from finalSet. If finalSet has no
        //        candidates of type kind, reject p with a new DOMException object whose name attribute has the
        //        value "NotReadableError" and abort these steps. Otherwise, restart these sub steps with the
        //        updated finalSet.
        // AD-HOC: The camera is opened through the source of the track it feeds, so the source is created
        //         first, and the page sees a track of it only once access succeeds.
        // FIXME: Restart these sub steps with the rest of finalSet when the camera fails.
        let opening = CAMERA_OPENING_CLASS.allocate(vm, |_| CameraOpening {
            media_devices: this,
            promise,
            stream,
            granted_device_id: final_candidate.dom_device_id.clone(),
            label: final_candidate.label.clone(),
            video_request,
        });
        // SAFETY: The Window and the cell are live, and the ID and the request are lent for the call.
        unsafe {
            web_media_devices_open_camera(
                this.window.as_ptr(),
                opening.granted_device_id.raw_identity(),
                &opening.video_request.stream_request,
                opening.as_ptr().cast(),
                on_camera_opened,
            );
        }
    }

    // https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia
    fn finish_opening_camera(
        vm: &Vm,
        opening: &CameraOpening,
        access: DeviceAccess,
        source: *mut c_void,
        settings: StreamRequest,
    ) {
        let this = opening.media_devices;
        let (promise, stream) = (opening.promise, opening.stream);

        let failure = match access {
            DeviceAccess::Granted => None,
            // AD-HOC: The Browser refuses a capture only once the permission is gone, which is a failure of permission
            //         rather than of the camera.
            DeviceAccess::NotPermitted => Some(Exception::Dom(
                "NotAllowedError",
                Utf16String::from_utf8("Permission denied"),
            )),
            DeviceAccess::NotReadable | DeviceAccess::Failed => Some(Exception::Dom(
                "NotReadableError",
                Utf16String::from_utf8("The camera could not be opened"),
            )),
        };
        if let Some(exception) = failure {
            Self::fail_get_user_media(vm, promise, stream, exception);
            return;
        }

        // AD-HOC: The user may have left the document while the camera opened, or taken the permission away; the source
        //         closes the camera as it goes, having no track.
        if !this.window.associated_document().is_fully_active() {
            Self::fail_get_user_media(
                vm,
                promise,
                stream,
                Exception::Dom(
                    "InvalidStateError",
                    Utf16String::from_utf8("Document is not fully active"),
                ),
            );
            return;
        }
        if !this.permission_is_granted(PermissionName::Camera) {
            Self::fail_get_user_media(
                vm,
                promise,
                stream,
                Exception::Dom("NotAllowedError", Utf16String::from_utf8("Permission denied")),
            );
            return;
        }

        // 11.9.3 Let grantedDevice be finalCandidate's source device.
        // 11.9.4 Using grantedDevice's deviceId, deviceId, set mediaDevices.[[devicesLiveMap]][deviceId]
        //        to true, if it isn't already true, and set
        //        mediaDevices.[[devicesAccessibleMap]][deviceId] to true, if it isn't already true.
        this.set_device_live_and_accessible(&opening.granted_device_id);

        // 11.9.5 Let track be the result of creating a MediaStreamTrack with grantedDevice and
        //        mediaDevices. The source of the MediaStreamTrack MUST NOT change.
        let track = MediaStreamTrack::create(vm, MediaStreamTrackKind::Video, opening.label.clone(), false);

        // NB: These are the CameraServer's output settings, after cropping and scaling to the request.
        let StreamRequest {
            width,
            height,
            frame_rate,
        } = settings;
        track.set_settings(MediaTrackSettings {
            device_id: Some(salted_identifier(&this.device_id_salt(), &opening.granted_device_id)),
            width: Some(width),
            height: Some(height),
            frame_rate: Some(f64::from(frame_rate)),
            aspect_ratio: (height != 0).then(|| f64::from(width) / f64::from(height)),
            ..Default::default()
        });
        Self::tie_track(this, track, CaptureDeviceKind::Camera, Some(&opening.granted_device_id));
        // SAFETY: The track's media and the source are live.
        unsafe { web_media_devices_set_camera_source(track.media().as_ptr(), source) };

        // 11.9.6 Add track to stream's track set.
        stream.add_track_steps(vm, AnyMediaStreamTrack::MediaStreamTrack(track));

        // NB: The camera gives the closest it does to what was asked for, which a required constraint may still rule out.
        if let Some(constraint) = opening.video_request.unsatisfied_required_constraint(settings) {
            // FIXME: Reject with an OverconstrainedError object, whose constraint attribute names the constraint.
            let message = format!("The camera can't satisfy the {constraint} constraint");
            let exception = Exception::Dom("OverconstrainedError", Utf16String::from_utf8(&message));
            Self::fail_get_user_media(vm, promise, stream, exception);
            return;
        }

        // FIXME: 11.10 Run the ApplyConstraints algorithm on all tracks in stream with the appropriate constraints. If
        //              any of them returns something other than undefined, let failedConstraint be that result and jump
        //              to the step labeled Constraint Failure below.

        // 11.11 For each track in stream, tie track source to MediaDevices with track.[[Source]] and
        //       mediaDevices.
        this.tie_track_source(vm, track);

        // 11.12 Resolve p with stream and abort these steps.
        Self::finish_get_user_media(this, vm, promise, stream, None);
    }

    fn may_have_required_device(
        &self,
        candidate_set: &[Device],
        device_id_constraint: Option<&DeviceIdConstraint>,
    ) -> bool {
        let Some(constraint) = device_id_constraint.filter(|constraint| constraint.is_required) else {
            return true;
        };

        // AD-HOC: Until the tab may capture, this process only learns that devices exist, not their ids, so a required
        //         device can only be looked for once the permission is granted.
        if candidate_set.iter().all(|device| device.dom_device_id.is_empty()) {
            return true;
        }

        let salt = self.device_id_salt();
        candidate_set.iter().any(|device| constraint.matches(&salt, device))
    }

    // The devices of the kind that satisfy the constraint, or all of them if none does, unless it is required.
    fn final_set(
        &self,
        kind: MediaDeviceKind,
        device_id_constraint: Option<&DeviceIdConstraint>,
    ) -> Option<Vec<Device>> {
        let mut devices = devices_of_kind(kind);
        let Some(constraint) = device_id_constraint else {
            return Some(devices);
        };
        let salt = self.device_id_salt();
        if devices.iter().any(|device| constraint.matches(&salt, device)) {
            devices.retain(|device| constraint.matches(&salt, device));
            return Some(devices);
        }
        (!constraint.is_required).then_some(devices)
    }

    fn set_device_live_and_accessible(&self, device_id: &Utf16String) {
        self.devices_live_map.borrow_mut().insert(device_id.clone(), true);
        self.devices_accessible_map.borrow_mut().insert(device_id.clone(), true);
    }

    fn tie_track(
        this: Ref<Self>,
        track: Ref<MediaStreamTrack>,
        kind: CaptureDeviceKind,
        platform_device_id: Option<&Utf16String>,
    ) {
        let platform_device_id = platform_device_id.map_or(0, |device_id| device_id.clone().into_raw());
        // SAFETY: The track's media and the MediaDevices are live, and LibWeb takes over the ID.
        unsafe {
            web_media_devices_tie_track(track.media().as_ptr(), cell_into_abi(this), kind, platform_device_id);
        }
    }

    fn audio_device_list_changed(this: Ref<Self>, vm: &Vm) {
        Self::end_tracks_of_removed_devices(this, vm);
        Self::process_pending_enumerate_devices_requests(this, vm);
        Self::process_pending_get_user_media_requests(this, vm);

        let awaiting = take_list(vm, &this.awaiting_fresh_audio_device_list);
        for steps in awaiting.values().iter() {
            steps.run(vm);
        }
    }

    fn camera_list_changed(this: Ref<Self>, vm: &Vm) {
        Self::end_tracks_of_removed_devices(this, vm);
        Self::process_pending_enumerate_devices_requests(this, vm);

        let awaiting = take_list(vm, &this.awaiting_camera_list);
        for steps in awaiting.values().iter() {
            steps.run(vm);
        }
    }

    fn run_with_camera_list(&self, vm: &Vm, age: DeviceListAge, steps: OnceSteps) {
        let must_wait = match age {
            DeviceListAge::Any => !web_media_devices_has_camera_list(),
            DeviceListAge::Fresh => web_media_devices_request_fresh_camera_list(),
        };
        if !must_wait {
            steps.run(vm);
            return;
        }
        self.awaiting_camera_list.borrow_mut(vm).push(steps);
    }

    fn run_with_fresh_audio_device_list(&self, vm: &Vm, steps: OnceSteps) {
        if !web_media_devices_request_fresh_audio_device_list() {
            steps.run(vm);
            return;
        }
        self.awaiting_fresh_audio_device_list.borrow_mut(vm).push(steps);
    }

    // https://w3c.github.io/mediacapture-main/#track-ended
    fn end_tracks_of_removed_devices(this: Ref<Self>, vm: &Vm) {
        let present_devices = current_device_snapshot();
        Self::end_tracks_that(this, vm, |track| {
            let Some(device_id) = platform_device_id(track) else {
                return false;
            };
            let Some(kind) = capture_device_kind(track).media_device_kind() else {
                return false;
            };
            !present_devices
                .iter()
                .any(|device| device.kind == kind && device.dom_device_id == device_id)
        });
    }

    // https://w3c.github.io/mediacapture-main/#dfn-device-permission-revocation-algorithm
    fn end_tracks_without_permission(this: Ref<Self>, vm: &Vm) {
        if !this.permission_is_granted(PermissionName::Microphone) {
            this.can_expose_microphone_info.set(false);
        }
        if !this.permission_is_granted(PermissionName::Camera) {
            this.can_expose_camera_info.set(false);
        }

        // 1. Let tracks be the set of all currently "live" MediaStreamTracks whose permission associated with this kind
        //    of track ("camera" or "microphone") matches permissionName.
        // 2. For each track in tracks, end the track.
        // NB: A live track of the microphone or of a camera ends once the document may no longer use the one it has. A
        //     track of a display has no permission to lose.
        Self::end_tracks_that(this, vm, |track| !this.may_capture_for(track));
    }

    fn end_tracks_that(this: Ref<Self>, vm: &Vm, must_end: impl Fn(&MediaStreamTrack) -> bool) {
        let tracks_to_end = MarkedVec::new(vm);
        this.media_stream_track_sources.borrow_mut().retain(|weak_track| {
            let Some(track) = weak_track.get().filter(|track| track.is_live()) else {
                return false;
            };
            if must_end(&track) {
                tracks_to_end.push(track);
                return false;
            }
            true
        });
        this.end_tracks(vm, &tracks_to_end);
    }

    fn may_capture_for(&self, track: &MediaStreamTrack) -> bool {
        capture_device_kind(track)
            .permission_name()
            .is_none_or(|name| self.permission_is_granted(name))
    }

    // NB: A clone of a device's track captures from the device too, so it ends with the permission like its original. A
    //     clone made once the permission is gone (from an ended listener of another track, e.g.) ends at once.
    fn track_was_cloned(&self, vm: &Vm, clone: Ref<MediaStreamTrack>) {
        if !self.may_capture_for(&clone) {
            self.end_track(vm, clone);
            return;
        }
        self.tie_track_source(vm, clone);
    }

    fn end_track(&self, vm: &Vm, track: Ref<MediaStreamTrack>) {
        let tracks_to_end = MarkedVec::new(vm);
        tracks_to_end.push(track);
        self.end_tracks(vm, &tracks_to_end);
    }

    // https://w3c.github.io/mediacapture-main/#track-ended
    fn end_tracks(&self, vm: &Vm, tracks_to_end: &MarkedVec<'_, Ref<MediaStreamTrack>>) {
        if tracks_to_end.is_empty() {
            return;
        }

        let tracks = TRACKS_TO_END_CLASS.allocate(vm, |_| TracksToEnd(tracks_to_end.to_vec()));

        // When a MediaStreamTrack track ends for any reason other than the stop() method being invoked, the User Agent
        // MUST queue a task that runs the following steps:
        queue_a_global_task(
            vm,
            self.window.realm().global_object(),
            TaskSource::DOMManipulation,
            (self.window.clone(), tracks),
            |vm, (window, tracks)| {
                with_temporary_execution_context_and_callbacks(window.realm(), || {
                    for track in &tracks.0 {
                        track.end(vm);
                    }
                });
            },
        );
    }

    // https://w3c.github.io/mediacapture-main/#dfn-stop-all-sources
    fn stop_all_sources(&self) {
        // 1. For each MediaStreamTrack object track whose relevant global object is globalObject, set track's
        //    [[ReadyState]] to "ended".
        // 2. If globalObject is a Window, then for each source in globalObject's associated
        //    MediaDevices.[[mediaStreamTrackSources]], stop source, and end every MediaStreamTrack using source,
        //    including transferred tracks.
        // NB: The tracks stand in for their sources, and stopping a track also ends it.
        // FIXME: End this global object's tracks that no MediaDevices made too.
        let weak_tracks = self.media_stream_track_sources.take();
        for track in weak_tracks.iter().filter_map(GcWeak::get) {
            track.stop_steps();
        }
    }

    /// https://w3c.github.io/mediacapture-screen-share/#dom-mediadevices-getdisplaymedia
    pub(crate) fn get_display_media(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        options: DisplayMediaStreamOptions,
    ) -> WebIdlResult<()> {
        // 1. Let mediaDevices be this.
        // FIXME: 2. Let controller be options.controller if present, or null otherwise.
        // FIXME: 3. If controller is not null, run the following steps:

        // 4. If the relevant global object of this does not have transient activation, return a promise rejected with a
        //    DOMException object whose name attribute has the value InvalidStateError.
        if !this.window.has_transient_activation() {
            return Err(Exception::Dom(
                "InvalidStateError",
                Utf16String::from_utf8("Capturing a display needs transient activation"),
            ));
        }

        // 5. Let options be the method's first argument.
        // 6. Let constraints be [options.audio, options.video].
        // 7. If constraints.video is false, return a promise rejected with a newly created TypeError.
        if matches!(options.video, BooleanOrMediaTrackConstraints::Boolean(false)) {
            return Err(Exception::type_error("A display is captured with video"));
        }

        // 8. For each existing member in constraints whose value, CS, is a dictionary, run the following steps:
        for constraints in [&options.audio, &options.video] {
            let BooleanOrMediaTrackConstraints::MediaTrackConstraints(constraint_set) = constraints else {
                continue;
            };

            // 1. If CS contains a member named advanced, return a promise rejected with a newly created TypeError.
            if constraint_set.advanced.is_some() {
                return Err(Exception::type_error(
                    "A display is captured without advanced constraints",
                ));
            }

            // 2. If CS contains a member whose name specifies a constrainable property applicable to display surfaces, and
            //    whose value in turn is a dictionary containing a member named either min or exact, return a promise
            //    rejected with a newly created TypeError.
            if names_min_or_exact_of_a_display_surface_property(&constraint_set.parent) {
                return Err(Exception::type_error(
                    "A display is captured without min or exact constraints",
                ));
            }

            // 3. If CS contains a member whose name specifies a constrainable property applicable to display surfaces, and
            //    whose value in turn is a dictionary containing a member named max, and that member's value in turn is
            //    less than the constrainable property's floor value, then let failedConstraint be the name of the member,
            //    let message be either undefined or an informative human-readable message, and return a promise rejected
            //    with a new OverconstrainedError created by calling OverconstrainedError(failedConstraint, message).
            if let Some(failed_constraint) = constraint_below_its_floor_value(&constraint_set.parent) {
                // FIXME: Reject with an OverconstrainedError object, whose constraint attribute names the constraint.
                return Err(Exception::Dom(
                    "OverconstrainedError",
                    Utf16String::from_utf8(&format!("No display can be captured at a {failed_constraint} that low")),
                ));
            }
        }

        // https://w3c.github.io/mediacapture-screen-share/#constrainable-properties
        // NB: The constraints are applied after the user selected a display: they cap the size of its frames, which keep
        //     its aspect ratio, and the rate they are captured at. Whether the frames show the cursor is what the page
        //     wants, which the grant of the selection has the last word on.
        // FIXME: Take aspectRatio and resizeMode into account.
        let no_constraints = MediaTrackConstraintSet::default();
        let video = match &options.video {
            BooleanOrMediaTrackConstraints::MediaTrackConstraints(constraints) => &constraints.parent,
            BooleanOrMediaTrackConstraints::Boolean(_) => &no_constraints,
        };
        let request = DisplayMediaRequest {
            offers_monitors: options.monitor_type_surfaces != Some(MonitorTypeSurfacesEnum::Exclude),
            shows_cursor: ideal_values(video.cursor.as_ref())
                .next()
                .is_none_or(|cursor| *cursor != "never"),
            max_width: constrain_range(video.width.as_ref()).display_capture_limit() as u32,
            max_height: constrain_range(video.height.as_ref()).display_capture_limit() as u32,
            max_frame_rate: constrain_range(video.frame_rate.as_ref()).display_capture_limit(),
        };

        // AD-HOC: A request that prefers a monitor contradicts itself if it also leaves monitors out of the choice.
        let mut preferred_surfaces = ideal_values(video.display_surface.as_ref()).peekable();
        let prefers_only_monitors =
            preferred_surfaces.peek().is_some() && preferred_surfaces.all(|surface| *surface == "monitor");
        if !request.offers_monitors && prefers_only_monitors {
            return Err(Exception::type_error(
                "A request that leaves out monitors cannot prefer one",
            ));
        }

        // 9. Let requestedMediaTypes be the set of media types in constraints with either a dictionary value or a value of
        //    true.
        // NB: The audio of a display is not captured yet, which the user agent is allowed to decline, so only video is.

        // 10. If the current settings object's relevant global object's associated Document is NOT fully active or does
        //     NOT have focus, return a promise rejected with a DOMException object whose name attribute has the value
        //     InvalidStateError.
        let document = this.window.associated_document();
        if !document.is_fully_active() || !document.has_focus() {
            return Err(Exception::Dom(
                "InvalidStateError",
                Utf16String::from_utf8("Capturing a display needs a fully active document that has focus"),
            ));
        }

        // 11. Consume user activation with this's relevant global object.
        this.window.consume_user_activation();

        // AD-HOC: The display-capture feature is enforced by the prompt the user to choose algorithm, which the browser
        //         runs. A document that may not use it is refused here, before a selection is asked for.
        if !document.is_allowed_to_use_feature(PolicyControlledFeature::DisplayCapture) {
            return Err(Exception::Dom(
                "NotAllowedError",
                Utf16String::from_utf8("The document may not capture a display"),
            ));
        }

        // 12. Let p be a new promise.
        // 13. Run the following steps in parallel:
        // 13.1 For each media type T in requestedMediaTypes,
        // FIXME: 13.1.1 If no sources of type T are available, queue a task on the user interaction task source to
        //               reject p with a new DOMException object whose name attribute has the value NotFoundError, and
        //               abort these steps.
        // 13.1.2 Read the current permission state for obtaining sources of type T in the current browsing context. If
        //        the permission state is "denied", jump to the step labeled PermissionFailure below.
        // 13.2 Optionally, e.g., based on a previously-established user preference, for security reasons, or due to
        //      platform limitations, jump to the step labeled Permission Failure below.
        // 13.3 Prompt the user to choose a display device, for a PermissionDescriptor with its name set to
        //      "display-capture", resulting in a set of provided media.
        // NB: The browser has the user select a display, which is the consent to capture it, and checks again that the
        //     document may capture one.
        let selection = DISPLAY_SELECTION_CLASS.allocate(cx.vm(), |_| DisplaySelection {
            media_devices: *this,
            promise,
            request,
        });
        // SAFETY: The Window and the cell are live, and the request is lent for the call.
        unsafe {
            web_media_devices_request_display_capture(
                this.window.as_ptr(),
                &request,
                selection.as_ptr().cast(),
                on_display_granted,
                on_display_denied,
            );
        }

        // 14. Return p.
        Ok(())
    }

    // https://w3c.github.io/mediacapture-screen-share/#dom-mediadevices-getdisplaymedia
    fn start_display_capture(
        this: Ref<Self>,
        vm: &Vm,
        promise: StoredPromise,
        session_id: u64,
        surface: DisplayCaptureSurface,
        request: DisplayMediaRequest,
    ) {
        // AD-HOC: The user may have left the document while selecting a display. The browser ends the session as the
        //         document goes away.
        if !this.window.associated_document().is_fully_active() {
            this.reject_granted_display_capture(
                vm,
                promise,
                session_id,
                Exception::Dom(
                    "InvalidStateError",
                    Utf16String::from_utf8("Document is not fully active"),
                ),
            );
            return;
        }

        // 13.5 For each source that the user granted permission to, run the following steps:
        // 13.5.1 Let track be the result of creating a MediaStreamTrack with source and mediaDevices.
        // AD-HOC: The track is the source's from the start, so that it has the source's first frame, and the page sees it
        //         once the source shows the display.
        // NB: The label says what kind of display the track is of, and never what the user selected, such as the title of
        //     a window.
        let label = match surface {
            DisplayCaptureSurface::Monitor => "Monitor",
            DisplayCaptureSurface::Window => "Window",
        };
        let track = MediaStreamTrack::create(vm, MediaStreamTrackKind::Video, Utf16String::from_utf8(label), false);
        Self::tie_track(this, track, CaptureDeviceKind::Display, None);

        let opening = DISPLAY_OPENING_CLASS.allocate(vm, |_| DisplayOpening {
            media_devices: this,
            promise,
            session_id,
            track,
        });
        // SAFETY: The Window, the track's media and the cell are live, and the request is lent for the call.
        let error = unsafe {
            web_media_devices_start_display_capture(
                this.window.as_ptr(),
                session_id,
                surface,
                &request,
                track.media().as_ptr(),
                opening.as_ptr().cast(),
                on_display_capture_started,
                on_display_capture_failed,
            )
        };
        if error != 0 {
            // SAFETY: LibWeb hands over the message.
            let message = unsafe { Utf16String::from_raw_owned(error) };
            this.reject_granted_display_capture(vm, promise, session_id, Exception::Dom("AbortError", message));
        }
    }

    // https://w3c.github.io/mediacapture-screen-share/#dom-mediadevices-getdisplaymedia
    fn finish_display_capture(
        vm: &Vm,
        opening: &DisplayOpening,
        source: Result<*mut c_void, DisplayCaptureStartFailure>,
    ) {
        let this = opening.media_devices;
        let (promise, session_id, track) = (opening.promise, opening.session_id, opening.track);

        let source = match source {
            Ok(source) => source,
            Err(failure) => {
                track.stop_steps();
                this.reject_granted_display_capture(vm, promise, session_id, exception_for_start_failure(failure));
                return;
            }
        };

        // AD-HOC: The user may have left the document while the display was being opened.
        if !this.window.associated_document().is_fully_active() {
            track.stop_steps();
            this.reject_granted_display_capture(
                vm,
                promise,
                session_id,
                Exception::Dom(
                    "InvalidStateError",
                    Utf16String::from_utf8("Document is not fully active"),
                ),
            );
            return;
        }

        // 13.4 Let stream be a MediaStream object.
        let stream = MediaStream::create(vm);

        // 13.5.2 Add track to stream's track set.
        // SAFETY: The source and the track are live.
        unsafe { web_media_devices_apply_display_capture_settings(source, cell_into_abi(track)) };
        stream.add_track_steps(vm, AnyMediaStreamTrack::MediaStreamTrack(track));

        // 13.5.3 Tie track source to MediaDevices with source and mediaDevices.
        this.tie_track_source(vm, track);

        // FIXME: 13.6 Run the ApplyConstraints algorithm on all tracks in stream with the appropriate constraints.
        //             Should this fail, let failedConstraint be the result of the algorithm that failed, and let
        //             message be either undefined or an informative human-readable message, and then queue a task on
        //             the user interaction task source to reject p with a new OverconstrainedError created by calling
        //             OverconstrainedError(failedConstraint, message), and abort these steps.

        // 13.7 This invocation of getDisplayMedia() is now considered to have produced a new capture-session.

        // 13.8 Queue a task on the user interaction task source to run the following steps:
        // NB: This runs in a task of the event loop already.
        // FIXME: 13.8.1 If controller is not null, run the following steps:

        // 13.8.2 Set the last activation timestamp to the current high resolution time.
        this.window.give_transient_activation();

        // 13.8.3 Resolve p with stream.
        with_temporary_execution_context_and_callbacks(promise.realm(), || promise.resolve(vm, stream));

        // FIXME: 13.9 If controller is not null, queue a task on the user interaction task source to run the finalize
        //             focus decision algorithm on controller.

        // 13.10 Abort these steps.
    }

    // NB: The browser keeps a granted session live until it hears that the page is done with it.
    fn reject_granted_display_capture(&self, vm: &Vm, promise: StoredPromise, session_id: u64, exception: Exception) {
        // SAFETY: The Window is live.
        unsafe { web_media_devices_did_fail_to_start_display_capture(self.window.as_ptr(), session_id) };
        reject(vm, promise, exception);
    }
}

fn capture_device_kind(track: &MediaStreamTrack) -> CaptureDeviceKind {
    // SAFETY: The track's media is live, and MediaDevices tied it to a device.
    unsafe { web_media_devices_capture_device_kind(track.media().as_ptr()) }
}

fn platform_device_id(track: &MediaStreamTrack) -> Option<Utf16String> {
    // SAFETY: The track's media is live, and LibWeb hands over the ID, or 0.
    unsafe {
        let device_id = web_media_devices_platform_device_id(track.media().as_ptr());
        (device_id != 0).then(|| Utf16String::from_raw_owned(device_id))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_create(window: &LentCppCell<cpp_class::Window>) -> *mut c_void {
    cell_into_abi(MediaDevices::create(window.vm(), CppWindow::from_lent(window)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_window(media_devices: &InterfaceCell) -> *mut c_void {
    media_devices.implementation::<MediaDevices>().window.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_audio_device_list_changed(media_devices: &InterfaceCell) {
    MediaDevices::audio_device_list_changed(media_devices.object(), Vm::of_this_thread());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_camera_list_changed(media_devices: &InterfaceCell) {
    MediaDevices::camera_list_changed(media_devices.object(), Vm::of_this_thread());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_end_tracks_without_permission(media_devices: &InterfaceCell) {
    MediaDevices::end_tracks_without_permission(media_devices.object(), Vm::of_this_thread());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_track_was_cloned(media_devices: &InterfaceCell, clone: &InterfaceCell) {
    media_devices
        .implementation::<MediaDevices>()
        .track_was_cloned(Vm::of_this_thread(), clone.object());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_track_source_ended(media_devices: &InterfaceCell, track: &InterfaceCell) {
    media_devices
        .implementation::<MediaDevices>()
        .end_track(Vm::of_this_thread(), track.object());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_system_focus_changed(media_devices: &InterfaceCell) {
    MediaDevices::system_focus_changed(media_devices.object(), Vm::of_this_thread());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_is_capturing(media_devices: &InterfaceCell) -> bool {
    media_devices.implementation::<MediaDevices>().is_capturing()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_devices_stop_all_sources(media_devices: &InterfaceCell) {
    media_devices.implementation::<MediaDevices>().stop_all_sources();
}
