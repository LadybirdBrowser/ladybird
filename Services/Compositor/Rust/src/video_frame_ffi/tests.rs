/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use ak::time::Duration;
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use libmedia_rust::color::color_metadata::{
    Chromaticity, ColorMetadata, ContentLightLevelInformation, MasteringDisplayColorVolume,
};
use libmedia_rust::gfx::{AlphaType, IntSize};
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::test_support::{create_test_frame, create_test_frame_with_release_callback};
use libmedia_rust::video_frame::VideoFramePixels;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use libmedia_rust::video_frame_pool::create_received_video_frame;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};

fn view_of(frame: &Arc<VideoFrame>) -> VideoFrameView {
    let mut view = MaybeUninit::<VideoFrameView>::uninit();
    // SAFETY: `frame` borrows an `Arc` of the frame for the call, and the function writes the view.
    unsafe {
        ladybird_media_rust_video_frame_view(Arc::as_ptr(frame), view.as_mut_ptr());
        view.assume_init()
    }
}

fn buffer_pixels(size: usize) -> VideoFramePixels {
    VideoFramePixels::SharedMemory(AnonymousBuffer::create(size).unwrap())
}

fn duration_of(representation: DurationRepresentation) -> Duration {
    Duration::from_shared_memory_representation(representation).unwrap()
}

#[test]
fn a_reference_that_cpp_holds_keeps_the_frame_alive() {
    let release_count = Arc::new(AtomicUsize::new(0));
    let frame = create_test_frame_with_release_callback(
        Duration::zero(),
        Duration::from_milliseconds(40),
        Some(Box::new({
            let release_count = release_count.clone();
            move || {
                release_count.fetch_add(1, Ordering::SeqCst);
            }
        })),
    );

    let handed_over = Arc::into_raw(frame.clone());
    assert_eq!(Arc::strong_count(&frame), 2);
    // SAFETY: `handed_over` came from Arc::into_raw(), and `frame` still holds a reference to the frame.
    unsafe { ladybird_media_rust_video_frame_retain(handed_over) };
    assert_eq!(Arc::strong_count(&frame), 3);
    drop(frame);
    assert_eq!(release_count.load(Ordering::SeqCst), 0);

    // SAFETY: The test holds the two references that it gives up, one of them on another thread.
    unsafe { ladybird_media_rust_video_frame_release(handed_over) };
    assert_eq!(release_count.load(Ordering::SeqCst), 0);
    let handed_over = handed_over.addr();
    // SAFETY: The other reference that the test gives up is released here, once.
    std::thread::spawn(move || unsafe {
        ladybird_media_rust_video_frame_release(std::ptr::with_exposed_provenance(handed_over));
    })
    .join()
    .unwrap();
    assert_eq!(release_count.load(Ordering::SeqCst), 1);
}

#[test]
fn a_frame_made_in_this_process_is_viewed_with_its_buffer_and_no_mapping() {
    let frame = create_test_frame(Duration::from_milliseconds(80), Duration::from_milliseconds(40));
    let view = view_of(&frame);
    assert_eq!(view.id, frame.id());
    assert_eq!(view.sender_id, 0);
    assert_eq!(duration_of(view.timestamp), Duration::from_milliseconds(80));
    assert_eq!(duration_of(view.duration), Duration::from_milliseconds(40));
    assert_eq!((view.width, view.height), (2, 2));
    assert_eq!(view.bit_depth, 8);
    assert!(view.subsampling_x);
    assert!(view.subsampling_y);
    assert!(!view.has_alpha_type);
    assert!(!view.has_attached_alpha);
    assert_eq!(view.color_metadata.color_primaries, 2);
    assert_eq!(view.color_metadata.transfer_characteristics, 2);
    assert_eq!(view.color_metadata.matrix_coefficients, 2);
    assert!(!view.color_metadata.has_mastering_display_color_volume);
    assert!(!view.color_metadata.has_content_light_level_information);
    assert!(!view.color_metadata.has_maximum_scene_luminance);

    assert!(view.pixels.shared_memory >= 0);
    assert_eq!(view.pixels.shared_memory_size, frame.pixel_buffer().unwrap().size());
    assert!(view.pixels.mapping.is_null());
    assert_eq!(view.pixels.mapping_size, 0);
    assert_eq!(view.pixels.surface_id, 0);
    assert_eq!(view.attached_alpha_pixels.shared_memory, -1);
    assert_eq!(view.attached_alpha_pixels.shared_memory_size, 0);
}

#[test]
fn a_received_frame_is_viewed_with_its_mapping_metadata_and_attached_alpha() {
    let color_metadata = ColorMetadata {
        cicp: CodingIndependentCodePoints::new(
            ColorPrimaries::BT2020,
            TransferCharacteristics::SMPTE2084,
            MatrixCoefficients::BT2020NonConstantLuminance,
            VideoFullRangeFlag::Studio,
        ),
        mastering_display_color_volume: Some(MasteringDisplayColorVolume {
            red: Chromaticity { x: 0.1, y: 0.2 },
            green: Chromaticity { x: 0.3, y: 0.4 },
            blue: Chromaticity { x: 0.5, y: 0.6 },
            white_point: Chromaticity { x: 0.7, y: 0.8 },
            maximum_luminance: 1000.0,
            minimum_luminance: 0.005,
        }),
        content_light_level_information: Some(ContentLightLevelInformation {
            maximum_content_light_level: 800,
            maximum_frame_average_light_level: 200,
        }),
        maximum_scene_luminance: Some(650.0),
    };
    let metadata = VideoFrameMetadata {
        timestamp: Duration::from_milliseconds(120),
        duration: Duration::from_milliseconds(40),
        size: IntSize::new(2, 2),
        bit_depth: 10,
        subsampling: Subsampling::yuv422(),
        color_metadata,
        alpha_type: Some(AlphaType::Unpremultiplied),
        attached_alpha_bit_depth: Some(8),
    };
    let frame = create_received_video_frame(&metadata, buffer_pixels(256), Some(buffer_pixels(64)), 7, None).unwrap();

    let view = view_of(&frame);
    assert_eq!(view.id, frame.id());
    assert_eq!(view.sender_id, 7);
    assert_eq!(duration_of(view.timestamp), Duration::from_milliseconds(120));
    assert_eq!(view.bit_depth, 10);
    assert!(view.subsampling_x);
    assert!(!view.subsampling_y);
    assert!(view.has_alpha_type);
    assert_eq!(view.alpha_type, AlphaType::Unpremultiplied as u8);
    assert!(view.has_attached_alpha);
    assert_eq!(view.attached_alpha_bit_depth, 8);

    assert_eq!(view.color_metadata.color_primaries, 9);
    assert_eq!(view.color_metadata.transfer_characteristics, 16);
    assert_eq!(view.color_metadata.matrix_coefficients, 9);
    assert_eq!(view.color_metadata.video_full_range_flag, 0);
    assert!(view.color_metadata.has_mastering_display_color_volume);
    assert_eq!(
        view.color_metadata.mastering_display_color_volume,
        [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 1000.0, 0.005]
    );
    assert!(view.color_metadata.has_content_light_level_information);
    assert_eq!(view.color_metadata.maximum_content_light_level, 800);
    assert_eq!(view.color_metadata.maximum_frame_average_light_level, 200);
    assert!(view.color_metadata.has_maximum_scene_luminance);
    assert_eq!(view.color_metadata.maximum_scene_luminance, 650.0);

    let mapping = frame.storage().pixel_mapping().unwrap();
    assert!(view.pixels.shared_memory >= 0);
    assert_eq!(view.pixels.shared_memory_size, 256);
    assert_eq!(view.pixels.mapping, mapping.as_ptr());
    assert_eq!(view.pixels.mapping_size, 256);

    let alpha_mapping = frame.attached_alpha().unwrap().storage.pixel_mapping().unwrap();
    assert!(view.attached_alpha_pixels.shared_memory >= 0);
    assert_ne!(view.attached_alpha_pixels.shared_memory, view.pixels.shared_memory);
    assert_eq!(view.attached_alpha_pixels.shared_memory_size, 64);
    assert_eq!(view.attached_alpha_pixels.mapping, alpha_mapping.as_ptr());
    assert_eq!(view.attached_alpha_pixels.mapping_size, 64);
}

#[cfg(target_os = "macos")]
#[test]
fn a_frame_in_a_surface_is_viewed_with_the_surface() {
    use libmedia_rust::test_support::io_surface::create_test_io_surface;
    use libmedia_rust::video_surface::VideoSurface;

    let Some(io_surface) = create_test_io_surface(64, 48, b"420v") else {
        eprintln!("Skipping: the system made no IOSurface for this test");
        return;
    };
    let surface = Arc::new(VideoSurface::create(io_surface).unwrap());
    let metadata = VideoFrameMetadata {
        timestamp: Duration::zero(),
        duration: Duration::from_milliseconds(40),
        size: IntSize::new(64, 48),
        bit_depth: 8,
        subsampling: Subsampling::yuv420(),
        color_metadata: ColorMetadata::default(),
        alpha_type: None,
        attached_alpha_bit_depth: None,
    };
    let frame =
        create_received_video_frame(&metadata, VideoFramePixels::Surface(surface.clone()), None, 3, None).unwrap();

    let view = view_of(&frame);
    assert_eq!(view.sender_id, 3);
    assert_eq!(view.pixels.shared_memory, -1);
    assert_eq!(view.pixels.shared_memory_size, 0);
    assert!(view.pixels.mapping.is_null());
    assert_eq!(view.pixels.surface_id, surface.id());
    assert_eq!((view.pixels.surface_width, view.pixels.surface_height), (64, 48));
    assert_eq!(view.pixels.io_surface, surface.io_surface().core_foundation_pointer());
}

#[test]
fn a_frame_made_in_a_new_buffer_is_viewed_with_its_mapping() {
    let frame = ladybird_media_rust_video_frame_create_in_new_buffer(4, 2, 8, true, true, 5);
    assert!(!frame.is_null());
    // SAFETY: The function handed over one reference to the frame.
    let frame = unsafe { Arc::from_raw(frame) };

    let view = view_of(&frame);
    assert_eq!(view.sender_id, 5);
    assert_eq!((view.width, view.height), (4, 2));
    assert_eq!(view.bit_depth, 8);
    assert!(view.subsampling_x && view.subsampling_y);
    assert!(!view.has_alpha_type);
    assert!(!view.pixels.mapping.is_null());
    assert_eq!(view.pixels.mapping_size, frame.storage().pixel_mapping().unwrap().len());

    assert!(ladybird_media_rust_video_frame_create_in_new_buffer(0, 0, 8, true, true, 5).is_null());
}
