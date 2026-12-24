/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection_from_client::ProcessHooks;
use crate::connection_from_controller::{ConnectionFromController, find_controller};
use crate::decoder_registrations::install_media_server_decoders;
use crate::remote_video_decoder::RemoteVideoDecoder;
use crate::rust_panic::abort_on_panic;
use crate::sinks::audio_output_factory::AudioOutputFactory;
use ak::error::Error;
use libaudio_rust::client_connection::ClientConnection;
use libaudio_rust::output_session::OutputSession;
use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::startup_transport::take_over_startup_transport;
use libipc_rust::transport::TransportCallback;
use std::sync::Arc;

fn terminate_immediately(status: i32) {
    libcore_rust::process::terminate_immediately(status)
}

fn create_audio_output_factory(audio_output_session: &Arc<OutputSession>) -> Arc<AudioOutputFactory> {
    AudioOutputFactory::create_for_session(audio_output_session.clone())
}

fn initialize(mach_server_name: &str) -> Result<(), String> {
    let event_loop = CoreEventLoop::current();

    install_media_server_decoders();

    ConnectionFromController::create(
        take_over_startup_transport(mach_server_name)?,
        event_loop.clone(),
        ProcessHooks {
            terminate_immediately,
            create_audio_output_factory,
        },
    );

    // Every playback stream opens through the AudioServer; this process never reaches a device itself.
    ClientConnection::set_server_connector(
        &event_loop,
        Some(Box::new(|client| {
            if let Some(controller) = find_controller() {
                controller.connect_to_audio_server(client);
            }
        })),
    );
    RemoteVideoDecoder::set_server_broker(
        event_loop,
        Some(Box::new(move |callback: TransportCallback| {
            let Some(controller) = find_controller() else {
                callback(Err(Error::from_string_literal("The Browser's connection is gone")));
                return;
            };
            controller.request_video_decoder_server_transport(callback);
        })),
        Some(Box::new(move || {
            if let Some(controller) = find_controller() {
                controller.report_unresponsive_video_decoder_server();
            }
        })),
        Some(Box::new(|callback| {
            if let Some(controller) = find_controller() {
                controller.request_video_decoder_capabilities(callback);
            }
        })),
    );
    Ok(())
}

// Serves the UI process's controller connection, and the renderer connections it brokers, on the Core::EventLoop of
// the calling thread, which the caller runs once this returns 0.
#[unsafe(no_mangle)]
pub extern "C" fn media_server_initialize(mach_server_name: ak::Span<'_, u8>) -> i32 {
    abort_on_panic(|| {
        let mach_server_name = String::from_utf8_lossy(mach_server_name.as_slice());
        match initialize(&mach_server_name) {
            Ok(()) => 0,
            Err(error) => {
                ak::warnln!("MediaServer: {error}");
                ak::report_main_returned_error(&error);
                1
            }
        }
    })
}
