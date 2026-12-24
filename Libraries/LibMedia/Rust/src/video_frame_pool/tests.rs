/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use crate::color::color_metadata::ColorMetadata;
use crate::gfx::Size;
use crate::test_support::{create_test_frame, create_test_frame_pixels, create_test_frame_with_release_callback};
use ak::time::Duration;
use libcore_rust::anonymous_buffer::duplicate_anonymous_buffer;
use libipc_rust::wire::{Decoder, Encoder, File};
use std::sync::atomic::{AtomicUsize, Ordering};

fn metadata(size: IntSize) -> VideoFrameMetadata {
    VideoFrameMetadata {
        timestamp: Duration::from_milliseconds(40),
        duration: Duration::from_milliseconds(40),
        size,
        bit_depth: 8,
        subsampling: Subsampling::yuv420(),
        color_metadata: ColorMetadata::default(),
        alpha_type: None,
        attached_alpha_bit_depth: None,
    }
}

fn buffer_pixels(size: usize) -> VideoFramePixels {
    VideoFramePixels::SharedMemory(AnonymousBuffer::create(size).unwrap())
}

fn counting_release_callback() -> (Arc<AtomicUsize>, Option<VideoFrameReleaseCallback>) {
    let releases = Arc::new(AtomicUsize::new(0));
    let counted_releases = releases.clone();
    (
        releases,
        Some(Box::new(move || {
            counted_releases.fetch_add(1, Ordering::SeqCst);
        })),
    )
}

fn error_of(result: ErrorOr<Arc<VideoFrame>>) -> &'static str {
    result.err().expect("the frame to be refused").string_literal()
}

#[test]
fn storage_is_released_once_when_the_last_frame_sharing_it_is_dropped() {
    let (releases, on_release) = counting_release_callback();
    let frame = create_test_frame_with_release_callback(Duration::zero(), Duration::from_milliseconds(40), on_release);
    let recolored_frame = frame.with_color_metadata(ColorMetadata::default());
    assert_ne!(frame.id(), recolored_frame.id());
    assert!(Arc::ptr_eq(frame.storage(), recolored_frame.storage()));

    drop(frame);
    assert_eq!(releases.load(Ordering::SeqCst), 0);
    std::thread::scope(|scope| {
        scope.spawn(move || drop(recolored_frame));
    });
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}

#[test]
fn frames_describe_when_they_are_shown() {
    let frame = create_test_frame(Duration::from_milliseconds(40), Duration::from_milliseconds(40));
    assert_eq!(frame.timestamp(), Duration::from_milliseconds(40));
    assert_eq!(frame.duration(), Duration::from_milliseconds(40));
    assert_eq!(frame.end(), Duration::from_milliseconds(80));
    assert_eq!(frame.conservative_end(), Duration::from_milliseconds(100));
    assert_eq!(
        VideoFrame::conservative_end_of(Duration::from_milliseconds(40), Duration::from_milliseconds(40)),
        Duration::from_milliseconds(100)
    );
    assert!(frame.contains_timestamp(Duration::from_milliseconds(40)));
    assert!(frame.contains_timestamp(Duration::from_milliseconds(79)));
    assert!(!frame.contains_timestamp(Duration::from_milliseconds(80)));
    assert!(!frame.contains_timestamp(Duration::from_milliseconds(39)));
    assert_eq!(frame.size(), Size::new(2, 2));
    assert_eq!((frame.width(), frame.height()), (2, 2));
    assert_eq!(frame.bit_depth(), 8);
    assert_eq!(frame.subsampling(), Subsampling::yuv420());
    assert_eq!(frame.alpha_type(), None);
    assert!(frame.surface().is_none());
    assert!(frame.pixel_buffer().is_some());
    assert_eq!(frame.storage().sender_id(), 0);
    assert_eq!(frame.plane_layout_in_buffer().unwrap().total_byte_count, 129);

    let other_frame = create_test_frame(Duration::zero(), Duration::zero());
    assert_ne!(frame.id(), other_frame.id());
}

#[test]
fn an_identity_matrix_on_subsampled_planes_is_a_mislabel() {
    let mut color_metadata = ColorMetadata::default();
    color_metadata
        .cicp
        .set_matrix_coefficients(MatrixCoefficients::Identity);
    let frame = create_test_frame(Duration::zero(), Duration::zero()).with_color_metadata(color_metadata);
    assert_eq!(frame.cicp().matrix_coefficients(), MatrixCoefficients::Unspecified);

    let frame_of_subsampling = |subsampling: Subsampling| {
        let storage = Arc::new(VideoFrameStorage::new(buffer_pixels(12), 0, None));
        VideoFrame::new(
            Duration::zero(),
            Duration::zero(),
            Size::new(2, 2),
            8,
            subsampling,
            color_metadata,
            storage,
            None,
        )
    };
    assert_eq!(
        frame_of_subsampling(Subsampling::yuv444()).cicp().matrix_coefficients(),
        MatrixCoefficients::Identity
    );
    assert_eq!(
        frame_of_subsampling(Subsampling::yuv422()).cicp().matrix_coefficients(),
        MatrixCoefficients::Unspecified
    );
}

#[test]
fn a_received_frame_is_made_of_a_buffer_that_holds_its_planes() {
    let sent_buffer = AnonymousBuffer::create(129).unwrap();
    let sent_mapping = sent_buffer.map_read_write().unwrap();
    sent_mapping.copy_from(0, &[0x33; 129]).unwrap();
    let received_pixels = VideoFramePixels::SharedMemory(duplicate_anonymous_buffer(&sent_buffer).unwrap());

    let (releases, on_release) = counting_release_callback();
    let frame =
        create_received_video_frame(&metadata(IntSize::new(2, 2)), received_pixels, None, 7, on_release).unwrap();
    assert_eq!(frame.storage().sender_id(), 7);
    let pixel_mapping = frame.storage().pixel_mapping().unwrap();
    assert_eq!(pixel_mapping.len(), 129);
    assert_ne!(pixel_mapping.as_ptr(), sent_mapping.as_ptr());
    let mut first_luma_sample = [0];
    pixel_mapping.copy_to(0, &mut first_luma_sample).unwrap();
    assert_eq!(first_luma_sample, [0x33]);
    assert_eq!(frame.timestamp(), Duration::from_milliseconds(40));
    assert_eq!(frame.size(), Size::new(2, 2));
    assert_eq!(VideoFrameMetadata::for_frame(&frame), metadata(IntSize::new(2, 2)));
    assert_eq!(releases.load(Ordering::SeqCst), 0);
    drop(frame);
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}

#[test]
fn a_received_frame_keeps_reserved_color_code_points() {
    let mut reserved_metadata = metadata(IntSize::new(2, 2));
    reserved_metadata.color_metadata.cicp = CodingIndependentCodePoints::new(
        ColorPrimaries::Reserved,
        TransferCharacteristics::Reserved,
        MatrixCoefficients::Reserved,
        VideoFullRangeFlag::Unknown,
    );
    let frame = create_received_video_frame(&reserved_metadata, buffer_pixels(129), None, 1, None).unwrap();
    assert_eq!(VideoFrameMetadata::for_frame(&frame), reserved_metadata);
}

#[test]
fn a_received_frame_that_its_pixels_could_not_hold_is_refused_and_released() {
    let refused = |metadata: VideoFrameMetadata, pixels: VideoFramePixels, alpha: Option<VideoFramePixels>| {
        let (releases, on_release) = counting_release_callback();
        let error = error_of(create_received_video_frame(&metadata, pixels, alpha, 1, on_release));
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        error
    };

    assert_eq!(
        refused(metadata(IntSize::new(2, 2)), buffer_pixels(128), None),
        "Video frame format does not fit its buffer"
    );
    assert_eq!(
        refused(metadata(IntSize::new(1920, 1080)), buffer_pixels(129), None),
        "Video frame format does not fit its buffer"
    );
    assert_eq!(
        refused(
            metadata(IntSize::new(2, 2)),
            VideoFramePixels::SharedMemory(AnonymousBuffer::empty()),
            None
        ),
        "Invalid video frame buffer"
    );

    let mut invalid_metadata = metadata(IntSize::new(2, 2));
    invalid_metadata.bit_depth = 9;
    assert_eq!(
        refused(invalid_metadata, buffer_pixels(129), None),
        "Video frame metadata describes a frame that could not have been decoded"
    );

    assert_eq!(
        refused(metadata(IntSize::new(2, 2)), buffer_pixels(129), Some(buffer_pixels(4))),
        "Video frame metadata and its pixels disagree on attached alpha"
    );
    let mut metadata_with_attached_alpha = metadata(IntSize::new(2, 2));
    metadata_with_attached_alpha.alpha_type = Some(AlphaType::Premultiplied);
    metadata_with_attached_alpha.attached_alpha_bit_depth = Some(8);
    assert_eq!(
        refused(metadata_with_attached_alpha, buffer_pixels(129), None),
        "Video frame metadata and its pixels disagree on attached alpha"
    );
    assert_eq!(
        refused(metadata_with_attached_alpha, buffer_pixels(129), Some(buffer_pixels(3))),
        "Video frame alpha does not fit its buffer"
    );

    // Alpha that is a plane of the frame's own buffer needs room after the color.
    let mut metadata_with_alpha_plane = metadata(IntSize::new(2, 2));
    metadata_with_alpha_plane.alpha_type = Some(AlphaType::Unpremultiplied);
    assert_eq!(
        refused(metadata_with_alpha_plane, buffer_pixels(129), None),
        "Video frame format does not fit its buffer"
    );
    let frame = create_received_video_frame(&metadata_with_alpha_plane, buffer_pixels(192 + 4), None, 1, None).unwrap();
    assert_eq!(frame.alpha_type_in_storage(), Some(AlphaType::Unpremultiplied));
}

#[test]
fn a_received_buffer_that_claims_more_memory_than_it_has_is_refused() {
    let AnonymousBuffer {
        shared_memory: Some((size, file)),
    } = AnonymousBuffer::create(129).unwrap()
    else {
        panic!("a created buffer has memory");
    };
    let lying_buffer = AnonymousBuffer {
        shared_memory: Some((size + (1 << 30), file)),
    };
    let (releases, on_release) = counting_release_callback();
    let error = error_of(create_received_video_frame(
        &metadata(IntSize::new(8192, 8192)),
        VideoFramePixels::SharedMemory(lying_buffer),
        None,
        1,
        on_release,
    ));
    assert_eq!(error, "Invalid video frame buffer");
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}

#[test]
fn attached_alpha_is_released_along_with_the_color_it_belongs_to() {
    let (releases, on_release) = counting_release_callback();
    let mut metadata = metadata(IntSize::new(2, 2));
    metadata.alpha_type = Some(AlphaType::Premultiplied);
    metadata.attached_alpha_bit_depth = Some(8);
    let frame =
        create_received_video_frame(&metadata, buffer_pixels(129), Some(buffer_pixels(4)), 3, on_release).unwrap();
    assert_eq!(frame.alpha_type(), Some(AlphaType::Premultiplied));
    assert_eq!(frame.alpha_type_in_storage(), None);
    let attached_alpha = frame.attached_alpha().unwrap().clone();
    assert_eq!(attached_alpha.bit_depth, 8);
    assert_eq!(attached_alpha.storage.sender_id(), 3);
    assert_eq!(VideoFrameMetadata::for_frame(&frame), metadata);

    // The alpha keeps the color held, as the sender releases both at once.
    drop(frame);
    assert_eq!(releases.load(Ordering::SeqCst), 0);
    drop(attached_alpha);
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}

#[test]
fn alpha_is_attached_from_a_frame_of_the_same_size_once() {
    let color_frame = create_test_frame(Duration::zero(), Duration::from_milliseconds(40));
    let alpha_frame = create_test_frame(Duration::zero(), Duration::from_milliseconds(40));
    let frame = color_frame
        .with_alpha_from(&alpha_frame, AlphaType::Unpremultiplied)
        .unwrap();
    assert_ne!(frame.id(), color_frame.id());
    assert!(Arc::ptr_eq(frame.storage(), color_frame.storage()));
    assert!(Arc::ptr_eq(
        &frame.attached_alpha().unwrap().storage,
        alpha_frame.storage()
    ));
    assert_eq!(frame.alpha_type(), Some(AlphaType::Unpremultiplied));

    assert_eq!(
        error_of(frame.with_alpha_from(&alpha_frame, AlphaType::Unpremultiplied)),
        "Video frame has alpha already"
    );

    let larger_storage = Arc::new(VideoFrameStorage::new(buffer_pixels(1024), 0, None));
    let larger_frame = VideoFrame::new(
        Duration::zero(),
        Duration::zero(),
        Size::new(4, 4),
        8,
        Subsampling::yuv420(),
        ColorMetadata::default(),
        larger_storage,
        None,
    );
    assert_eq!(
        error_of(color_frame.with_alpha_from(&larger_frame, AlphaType::Unpremultiplied)),
        "A video frame and its alpha differ in size"
    );

    let small_alpha = AttachedAlpha {
        storage: Arc::new(VideoFrameStorage::new(buffer_pixels(3), 0, None)),
        bit_depth: 8,
    };
    assert_eq!(
        error_of(color_frame.with_attached_alpha(small_alpha, AlphaType::Unpremultiplied)),
        "Video frame alpha does not fit its buffer"
    );
}

#[test]
fn pixels_in_a_buffer_go_as_the_first_alternative_of_the_variant() {
    let pixels = create_test_frame_pixels();
    let mut encoder = Encoder::new();
    encoder.encode(&pixels).unwrap();
    let (bytes, attachments) = encoder.finish();
    // The variant's index, then the buffer: that it is valid, and its size.
    let mut expected = vec![0u8, 1];
    expected.extend_from_slice(&129u64.to_ne_bytes());
    assert_eq!(bytes, expected);
    assert_eq!(attachments.len(), 1);

    let received = Decoder::new(&bytes, attachments).decode::<VideoFramePixels>().unwrap();
    let VideoFramePixels::SharedMemory(buffer) = &received else {
        panic!("the pixels arrive in a buffer");
    };
    assert_eq!(buffer.size(), 129);
    create_received_video_frame(&metadata(IntSize::new(2, 2)), received, None, 1, None).unwrap();

    // The pixels that were sent are still held here, and can be sent again.
    let duplicate = pixels.duplicate().unwrap();
    let mut encoder = Encoder::new();
    encoder.encode_owned(duplicate).unwrap();
    assert_eq!(encoder.finish().0, expected);

    assert!(Decoder::new(&[2], []).decode::<VideoFramePixels>().is_err());
    let _: Option<File> = None;
}

#[cfg(target_os = "macos")]
mod surfaces {
    use super::*;
    use crate::test_support::io_surface::create_test_io_surface;
    use crate::video_surface::{IOSurfaceHandle, validate_video_surface};
    use libipc_rust::mach::{MachPort, PortRight};

    fn test_surface(width: usize, height: usize, pixel_format: &[u8; 4]) -> Option<IOSurfaceHandle> {
        let surface = create_test_io_surface(width, height, pixel_format);
        if surface.is_none() {
            eprintln!("Skipping: the system made no IOSurface for this test");
        }
        surface
    }

    #[test]
    fn a_surface_goes_as_a_send_right_and_arrives_as_the_same_surface() {
        let Some(io_surface) = test_surface(64, 48, b"420v") else {
            return;
        };
        validate_video_surface(&io_surface).unwrap();
        let surface = Arc::new(VideoSurface::create(io_surface).unwrap());
        assert_eq!(surface.size(), IntSize::new(64, 48));
        assert_eq!(surface.subsampling(), Subsampling::yuv420());
        assert!(!surface.has_alpha());
        assert_eq!(surface.describe_format(), "IOSurface 420v");

        let pixels = VideoFramePixels::Surface(surface.clone());
        for _ in 0..2 {
            let mut encoder = Encoder::new();
            encoder.encode(&pixels).unwrap();
            let (bytes, attachments) = encoder.finish();
            // The variant's index alone: the surface is the attachment.
            assert_eq!(bytes, [1]);
            assert_eq!(attachments.len(), 1);

            let received = Decoder::new(&bytes, attachments).decode::<VideoFramePixels>().unwrap();
            let VideoFramePixels::Surface(received_surface) = &received else {
                panic!("the pixels arrive in a surface");
            };
            assert_eq!(received_surface.id(), surface.id());
            assert_eq!(received_surface.size(), IntSize::new(64, 48));

            let (releases, on_release) = counting_release_callback();
            let frame =
                create_received_video_frame(&metadata(IntSize::new(64, 48)), received, None, 1, on_release).unwrap();
            assert!(frame.surface().is_some());
            assert!(frame.pixel_buffer().is_none());
            drop(frame);
            assert_eq!(releases.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn a_frame_that_its_surface_could_not_hold_is_refused() {
        let Some(io_surface) = test_surface(64, 48, b"420v") else {
            return;
        };
        let surface = Arc::new(VideoSurface::create(io_surface).unwrap());
        let refused = |metadata: VideoFrameMetadata| {
            error_of(create_received_video_frame(
                &metadata,
                VideoFramePixels::Surface(surface.clone()),
                None,
                1,
                None,
            ))
        };

        assert_eq!(
            refused(metadata(IntSize::new(65, 48))),
            "Video frame metadata does not match its surface"
        );
        assert_eq!(
            refused(metadata(IntSize::new(64, 49))),
            "Video frame metadata does not match its surface"
        );
        let mut metadata_of_other_subsampling = metadata(IntSize::new(64, 48));
        metadata_of_other_subsampling.subsampling = Subsampling::yuv444();
        assert_eq!(
            refused(metadata_of_other_subsampling),
            "Video frame metadata does not match its surface"
        );
        let mut metadata_with_alpha = metadata(IntSize::new(64, 48));
        metadata_with_alpha.alpha_type = Some(AlphaType::Premultiplied);
        assert_eq!(
            refused(metadata_with_alpha),
            "Video frame metadata and its surface disagree on alpha"
        );

        // A smaller picture fits a larger surface, as a decoder's surfaces are padded.
        create_received_video_frame(
            &metadata(IntSize::new(60, 40)),
            VideoFramePixels::Surface(surface.clone()),
            None,
            1,
            None,
        )
        .unwrap();
    }

    #[test]
    fn attached_alpha_must_use_the_same_kind_of_storage_and_surface_size() {
        let Some(surface) = test_surface(64, 48, b"420v") else {
            return;
        };
        let Some(taller_surface) = test_surface(64, 64, b"420v") else {
            return;
        };

        // Both surfaces hold the same picture size, but one has more rows of padding.
        let metadata = metadata(IntSize::new(64, 48));
        let receive = |pixels| create_received_video_frame(&metadata, pixels, None, 1, None).unwrap();
        let receive_surface = |surface| {
            receive(VideoFramePixels::Surface(Arc::new(
                VideoSurface::create(surface).unwrap(),
            )))
        };
        let in_surface = receive_surface(surface);
        let in_taller_surface = receive_surface(taller_surface);
        let layout = frame_plane_layout(metadata.size, metadata.bit_depth, metadata.subsampling, false).unwrap();
        let in_buffer = receive(buffer_pixels(layout.total_byte_count));

        let refused =
            |color: &VideoFrame, alpha: &VideoFrame| error_of(color.with_alpha_from(alpha, AlphaType::Unpremultiplied));
        for (color, alpha) in [(&in_surface, &in_buffer), (&in_buffer, &in_surface)] {
            assert_eq!(
                refused(color, alpha),
                "A video frame and its alpha are not stored alike"
            );
        }
        for (color, alpha) in [(&in_surface, &in_taller_surface), (&in_taller_surface, &in_surface)] {
            assert_eq!(
                refused(color, alpha),
                "A video frame and its alpha are in surfaces of different sizes"
            );
        }
    }

    #[test]
    fn a_surface_in_a_format_no_decoder_hands_back_is_refused() {
        let Some(io_surface) = test_surface(64, 48, b"BGRA") else {
            return;
        };
        assert_eq!(
            validate_video_surface(&io_surface).unwrap_err().string_literal(),
            "Video surface is not in a supported format"
        );

        let port = MachPort::adopt(io_surface.create_send_right(), PortRight::Send);
        assert!(VideoSurface::create_from_mach_port(&port).is_err());
        let mut encoder = Encoder::new();
        encoder.append_attachment(libipc_rust::Attachment::from_mach_port(
            port,
            libipc_rust::mach::MACH_MSG_TYPE_MOVE_SEND,
        ));
        let (_, attachments) = encoder.finish();
        assert!(Decoder::new(&[1], attachments).decode::<VideoFramePixels>().is_err());
        assert!(Decoder::new(&[1], []).decode::<VideoFramePixels>().is_err());
    }
}
