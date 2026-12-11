/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::control_connection::ControlConnection;
use crate::rust_panic::abort_on_panic;
use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::startup_transport::take_over_startup_transport;
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;
use libmediadecoders_rust::decoder_registrations::hardware_video_decoders;
use libmediadecoders_rust::ffi::{CppVideoDecoderRegistration, video_decoder_registrations};
use libmediadecoders_rust::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    static CONTROL_CONNECTION: RefCell<Option<Rc<ControlConnection>>> = const { RefCell::new(None) };
}

fn terminate_immediately(status: i32) {
    libcore_rust::process::terminate_immediately(status)
}

// Software decoders belong in the MediaServer, away from the GPU access this process will have. These are only for
// exercising the path through this process where no hardware decoder is available, as in tests.
fn software_video_decoders_for_testing() -> &'static [VideoDecoderRegistration] {
    static DECODERS: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
        capabilities: FFmpegVideoDecoder::capabilities,
        create: FFmpegVideoDecoder::try_create,
    }];
    &DECODERS
}

fn initialize(mach_server_name: &str, hosted_decoders: &'static [VideoDecoderRegistration]) -> Result<(), String> {
    let control_connection = ControlConnection::construct(
        take_over_startup_transport(mach_server_name)?,
        CoreEventLoop::current(),
        hosted_decoders,
        terminate_immediately,
    );
    CONTROL_CONNECTION.set(Some(control_connection));
    Ok(())
}

// Serves the Browser's control connection, and the client it connects, on the Core::EventLoop of the calling thread,
// which the caller runs once this returns 0. The server hosts its own hardware decoders, then the hardware decoders it
// is given, and FFmpeg's software decoders after them if it is asked to.
#[unsafe(no_mangle)]
pub extern "C" fn video_decoder_server_initialize(
    mach_server_name: ak::Span<'_, u8>,
    hardware_decoders: ak::Span<'static, CppVideoDecoderRegistration>,
    host_software_decoders: bool,
) -> i32 {
    abort_on_panic(|| {
        let mach_server_name = String::from_utf8_lossy(mach_server_name.as_slice());
        let mut hosted_decoders = hardware_video_decoders().to_vec();
        hosted_decoders.extend(video_decoder_registrations(hardware_decoders));
        if host_software_decoders {
            hosted_decoders.extend_from_slice(software_video_decoders_for_testing());
        }
        // The decoders are hosted for as long as the process runs.
        match initialize(&mach_server_name, Vec::leak(hosted_decoders)) {
            Ok(()) => 0,
            Err(error) => {
                ak::warnln!("VideoDecoderServer: {error}");
                1
            }
        }
    })
}
