/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(non_camel_case_types)]

pub use crate::audio_devices::AudioDeviceInfo as Audio_AudioDeviceInfo;
pub use crate::playback_group_id::PlaybackGroupId as Audio_PlaybackGroupId;
pub use crate::record_stream_failure::RecordStreamFailure as Audio_RecordStreamFailure;
pub use crate::sample_specification::SampleSpecification as Audio_SampleSpecification;
pub use crate::shared_audio_frame_ring::SharedAudioFrameRing as Audio_SharedAudioFrameRing;

include!(concat!(env!("OUT_DIR"), "/AudioClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/AudioServerEndpoint.rs"));
