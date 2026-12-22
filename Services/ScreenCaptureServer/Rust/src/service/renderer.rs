/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The renderer may be compromised, so naming a session it was not granted or a stream it never opened closes it.
// A session that this server never started was granted on a server that this one replaced, so it is taken as ended.

use super::{
    FrameDelivery, MAX_STREAMS_PER_SESSION, Service, Session, SessionEndReason, Stream, StreamSinkToService,
    session_end_reason_for, take_stream,
};
use crate::backend::{OpenStreamError, StreamConfiguration, SurfaceKind};
use crate::frame_rate::frame_rate;
use crate::ipc_types::{
    ScreenCapture_OpenResult, ScreenCapture_StreamInfo, ScreenCapture_StreamOpenFailure, screen_capture_server,
    screen_capture_server::messages,
};
use libipc_rust::Reply;
use libipc_rust::wire::Misbehavior;
use std::rc::Rc;
use std::sync::Arc;

pub(super) struct RendererMessages(pub(super) Rc<Service>);

enum Opening {
    Opened(SurfaceKind),
    Failed {
        failure: ScreenCapture_StreamOpenFailure,
        ends_session_for: Option<SessionEndReason>,
    },
}

fn configuration_makes_sense(configuration: &StreamConfiguration) -> bool {
    configuration.max_width != Some(0)
        && configuration.max_height != Some(0)
        && configuration
            .max_frame_rate
            .is_none_or(|frame_rate| frame_rate.is_finite() && frame_rate > 0.0)
}

impl Service {
    fn was_stream_id_used(&self, stream_id: u64) -> bool {
        self.state
            .borrow()
            .newest_stream_id
            .is_some_and(|newest_stream_id| stream_id <= newest_stream_id)
    }

    fn open_stream(
        &self,
        stream_id: u64,
        session_id: u64,
        configuration: &StreamConfiguration,
        reply: Reply<messages::OpenStreamResponse>,
    ) -> Result<(), Misbehavior> {
        if !configuration_makes_sense(configuration) {
            return Err(Misbehavior("open_stream: the configuration makes no sense"));
        }
        if self.was_stream_id_used(stream_id) {
            return Err(Misbehavior(
                "open_stream: the stream id is not greater than the one before",
            ));
        }

        let opening = {
            let mut state = self.state.borrow_mut();
            let state = &mut *state;
            state.newest_stream_id = Some(stream_id);
            match state.sessions.get_mut(&session_id) {
                Some(Session::Selecting(..) | Session::CancelledWithPickerUp(_) | Session::NotSelected) => {
                    return Err(Misbehavior("open_stream: Hub granted the session to no renderer"));
                }
                None | Some(Session::Ended) => Opening::Failed {
                    failure: ScreenCapture_StreamOpenFailure::SessionEnded,
                    ends_session_for: None,
                },
                Some(Session::Selected(session)) if session.stream_ids.len() >= MAX_STREAMS_PER_SESSION => {
                    Opening::Failed {
                        failure: ScreenCapture_StreamOpenFailure::TooManyStreams,
                        ends_session_for: None,
                    }
                }
                Some(Session::Selected(session)) => {
                    let frame_delivery =
                        FrameDelivery::create(self.weak_self.clone(), self.event_loop.clone(), stream_id);
                    let sink = Arc::new(StreamSinkToService(frame_delivery.clone()));
                    match session.source.open_stream(configuration, sink) {
                        Ok(capture) => {
                            session.stream_ids.push(stream_id);
                            state.streams.insert(
                                stream_id,
                                Stream {
                                    session_id,
                                    capture,
                                    frame_delivery,
                                    muted: false,
                                    size_told_to_renderer: None,
                                    latest_frame: None,
                                    reader: None,
                                },
                            );
                            Opening::Opened(session.kind)
                        }
                        Err(OpenStreamError::SourceEnded(end)) => Opening::Failed {
                            failure: ScreenCapture_StreamOpenFailure::SessionEnded,
                            ends_session_for: Some(session_end_reason_for(end)),
                        },
                        Err(OpenStreamError::Failed(error)) => {
                            ak::warnln!("ScreenCaptureServer: Could not open a stream: {error}");
                            // The renderer ends a session only by closing its last stream, so a failure that leaves
                            // the session without any ends it.
                            let leaves_session_without_streams = session.stream_ids.is_empty();
                            Opening::Failed {
                                failure: ScreenCapture_StreamOpenFailure::Failed,
                                ends_session_for: leaves_session_without_streams.then_some(SessionEndReason::Failed),
                            }
                        }
                    }
                }
            }
        };

        match opening {
            Opening::Opened(kind) => {
                reply.send(messages::OpenStreamResponse {
                    result: ScreenCapture_OpenResult::Opened(ScreenCapture_StreamInfo {
                        kind,
                        frame_rate: frame_rate(configuration),
                    }),
                });
            }
            Opening::Failed {
                failure,
                ends_session_for,
            } => {
                reply.send(messages::OpenStreamResponse {
                    result: ScreenCapture_OpenResult::Failed(failure),
                });
                if let Some(reason) = ends_session_for {
                    self.end_selected_session(session_id, reason);
                }
            }
        }
        Ok(())
    }

    fn close_stream(&self, stream_id: u64) -> Result<(), Misbehavior> {
        if !self.was_stream_id_used(stream_id) {
            return Err(Misbehavior("close_stream: the stream was never opened"));
        }
        let mut state = self.state.borrow_mut();
        let Some(mut stream) = take_stream(&mut state, stream_id) else {
            return Ok(());
        };
        let session_id = stream.session_id;
        let session_has_no_streams = match state.sessions.get_mut(&session_id) {
            Some(Session::Selected(session)) => {
                session
                    .stream_ids
                    .retain(|session_stream_id| *session_stream_id != stream_id);
                session.stream_ids.is_empty()
            }
            _ => false,
        };
        drop(state);

        stream.capture.stop();
        drop(stream);
        if session_has_no_streams {
            self.end_selected_session(session_id, SessionEndReason::LastStreamClosed);
        }
        Ok(())
    }

    fn renderer_disconnected(&self) {
        self.renderer_is_gone.set(true);
        if let Some(misbehavior) = self
            .renderer
            .get()
            .and_then(|renderer| renderer.connection.peer_misbehavior())
        {
            ak::warnln!("ScreenCaptureServer: The renderer misbehaved: {misbehavior}");
        }
        let mut selected_session_ids: Vec<u64> = self
            .state
            .borrow()
            .sessions
            .iter()
            .filter(|(_, session)| matches!(session, Session::Selected(_)))
            .map(|(session_id, _)| *session_id)
            .collect();
        selected_session_ids.sort_unstable();
        for session_id in selected_session_ids {
            self.end_selected_session(session_id, SessionEndReason::RendererDisconnected);
        }
    }
}

impl screen_capture_server::Handler for RendererMessages {
    fn open_stream(
        &mut self,
        message: messages::OpenStream,
        reply: Reply<messages::OpenStreamResponse>,
    ) -> Result<(), Misbehavior> {
        self.0
            .open_stream(message.stream_id, message.session_id, &message.configuration, reply)
    }

    fn close_stream(&mut self, message: messages::CloseStream) -> Result<(), Misbehavior> {
        self.0.close_stream(message.stream_id)
    }

    fn attach_stream_reader(&mut self, message: messages::AttachStreamReader) -> Result<(), Misbehavior> {
        if !self.0.was_stream_id_used(message.stream_id) {
            return Err(Misbehavior("attach_stream_reader: the stream was never opened"));
        }
        // NB: The reader of a stream that closed or ended is dropped.
        self.0.attach_stream_reader(message.stream_id, message.reader);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.0.renderer_disconnected();
    }
}
