/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::registry::install_video_decoders;
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::playback_manager::{PlaybackManager, PlaybackManagerVideoEdgeRegistry};
use crate::sinks::audio_output_factory::AudioOutputFactory;
use crate::tests::streams::{create_demuxer, load_test_file};
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::video_decoder_registry::VideoDecoderSet;
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::MutexGuard;

const TEST_CLIP: &str = "big_buck_bunny_5s.webm";

fn create_playback_manager_with_test_clip(event_loop: &Arc<ManuallyPumpedEventLoop>) -> PlaybackManager {
    let manager = PlaybackManager::create(
        event_loop.handle(),
        AudioOutputFactory::create_null(),
        PlaybackMode::Default,
    );
    let metadata_parsed = Rc::new(Cell::new(false));
    {
        let metadata_parsed = metadata_parsed.clone();
        manager.add_media_source_from_demuxer(
            &create_demuxer(&load_test_file(TEST_CLIP)),
            Box::new(move |result| {
                if result.is_ok() {
                    metadata_parsed.set(true);
                }
            }),
        );
    }
    assert!(
        event_loop.pump_until(|| metadata_parsed.get(), Duration::from_seconds(2)),
        "Timed out waiting for metadata"
    );
    assert!(!manager.video_tracks().is_empty(), "Expected a video track");
    manager
}

fn install_test_clip_decoders() -> MutexGuard<'static, ()> {
    let installed_decoders = lock_installed_decoders_for_test();
    load_bundled_ffmpeg().unwrap();
    install_video_decoders(vec![VideoDecoderSet::Registrations(ffmpeg_video_decoders())]);
    installed_decoders
}

#[test]
fn video_presentation_server_releases_playback_edge_when_connection_dies() {
    let _installed_decoders = install_test_clip_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_playback_manager_with_test_clip(&event_loop);

    let track = manager.video_tracks()[0].clone();
    let handle = manager.reserve_video_sink_handle(&track);

    let mut channel = TestChannel::create_for(event_loop, Box::new(PlaybackManagerVideoEdgeRegistry));
    channel.client.create_edge(handle).unwrap();
    assert!(
        channel.spin_until(|channel| channel.ready_sinks.contains_key(&handle)),
        "Timed out waiting for video edge"
    );
    assert!(manager.track_is_enabled(&track));

    channel.server.shutdown();
    assert!(!manager.track_is_enabled(&track));
}

// The playback manager decides on ticking for a sink, and the sink hears of it across its edge, both of a decision made
// before the edge existed and of later ones.
#[test]
fn video_presentation_edge_carries_the_ticking_decision_to_its_sink() {
    let _installed_decoders = install_test_clip_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_playback_manager_with_test_clip(&event_loop);

    let handle = manager.reserve_video_sink_handle(&manager.video_tracks()[0]);
    PlaybackManager::set_video_sink_ticking(handle, true);

    let mut channel = TestChannel::create_for(event_loop, Box::new(PlaybackManagerVideoEdgeRegistry));
    channel.client.create_edge(handle).unwrap();
    assert!(
        channel.spin_until(|channel| channel.sink_is_ticking(handle)),
        "Timed out waiting for a ticking video edge"
    );

    PlaybackManager::set_video_sink_ticking(handle, false);
    assert!(channel.spin_until(|channel| !channel.sink_is_ticking(handle)));
    PlaybackManager::set_video_sink_ticking(handle, true);
    assert!(channel.spin_until(|channel| channel.sink_is_ticking(handle)));

    channel.server.shutdown();
}
