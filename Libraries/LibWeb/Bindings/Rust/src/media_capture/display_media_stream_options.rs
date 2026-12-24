/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dictionary and the enumerations of MediaCapture/DisplayMediaStreamOptions.idl.

use super::media_stream_constraints::BooleanOrMediaTrackConstraints;

// https://w3c.github.io/mediacapture-screen-share/#dom-displaymediastreamoptions
#[expect(
    dead_code,
    reason = "the hints about audio, the browser's own surfaces and switching surfaces are not taken yet"
)]
pub(crate) struct DisplayMediaStreamOptions {
    pub(crate) video: BooleanOrMediaTrackConstraints,
    pub(crate) audio: BooleanOrMediaTrackConstraints,
    pub(crate) self_browser_surface: Option<SelfCapturePreferenceEnum>,
    pub(crate) system_audio: Option<SystemAudioPreferenceEnum>,
    pub(crate) window_audio: Option<WindowAudioPreferenceEnum>,
    pub(crate) surface_switching: Option<SurfaceSwitchingPreferenceEnum>,
    pub(crate) monitor_type_surfaces: Option<MonitorTypeSurfacesEnum>,
    pub(crate) audio_selection: Option<AudioSelectionPreferenceEnum>,
}

// https://w3c.github.io/mediacapture-screen-share/#dom-selfcapturepreferenceenum
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelfCapturePreferenceEnum {
    Include,
    Exclude,
}

// https://w3c.github.io/mediacapture-screen-share/#dom-systemaudiopreferenceenum
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SystemAudioPreferenceEnum {
    Include,
    Exclude,
}

// https://w3c.github.io/mediacapture-screen-share/#dom-windowaudiopreferenceenum
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowAudioPreferenceEnum {
    System,
    Window,
    Exclude,
}

// https://w3c.github.io/mediacapture-screen-share/#dom-surfaceswitchingpreferenceenum
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SurfaceSwitchingPreferenceEnum {
    Include,
    Exclude,
}

// https://w3c.github.io/mediacapture-screen-share/#dom-monitortypesurfacesenum
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MonitorTypeSurfacesEnum {
    Include,
    Exclude,
}

// https://w3c.github.io/mediacapture-screen-share/#dom-audioselectionpreferenceenum
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AudioSelectionPreferenceEnum {
    Preferred,
}
