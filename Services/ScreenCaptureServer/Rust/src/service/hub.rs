/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What Hub asks of the server over the control connection, which only Hub speaks. Hub is trusted, so what it gets
//! wrong is a bug of Hub's, which closes the connection and so ends the server.

use super::{
    MAX_LIVE_SESSIONS, RendererDispatcherSlot, RendererLink, SelectionReply, Service, Session, SessionEndReason,
};
use crate::backend::{
    Backend, CancelledSelection, CompletedSelection, PendingSelection, SelectedSource, SelectionCompletion, TestHooks,
};
use crate::ipc_types::{
    ScreenCapture_SelectionFailure, ScreenCapture_SelectionResult, screen_capture_server,
    screen_capture_server_control, screen_capture_server_control::messages,
};
use libipc_rust::wire::Misbehavior;
use libipc_rust::{ChannelEnd, Reply};
use libmedia_rust::limits::video_frame_exceeds_limits;
use std::rc::Rc;

pub(super) struct HubMessages(pub(super) Rc<Service>);

impl Service {
    fn connect_renderer(
        &self,
        client: ChannelEnd<{ screen_capture_server::ENDPOINT_MAGIC }>,
    ) -> Result<(), Misbehavior> {
        if self.renderer.get().is_some() {
            return Err(Misbehavior("The screen capture server serves only one renderer"));
        }
        let dispatching_service = self.weak_self.clone();
        match RendererDispatcherSlot::take_up(client, move || {
            dispatching_service.post(|service| service.dispatch_renderer());
        }) {
            Ok((connection, dispatcher)) => {
                let _ = self.renderer.set(RendererLink { connection, dispatcher });
            }
            // The renderer's one client is lost, so another server has to take the next.
            Err(error) => {
                ak::warnln!("Failed to connect a screen capture client: {}", error);
                (self.terminate_immediately)(1);
            }
        }
        Ok(())
    }

    // Starts a session whose source the backend is to select or take, unless the server has as many live sessions as it
    // may have, in which case the session fails at once.
    fn start_session(
        &self,
        session_id: u64,
        reply: SelectionReply,
        reused_session_id: &'static str,
        select: impl FnOnce(&mut dyn Backend, SelectionCompletion) -> Box<dyn PendingSelection>,
    ) -> Result<(), Misbehavior> {
        {
            let mut state = self.state.borrow_mut();
            if state.sessions.contains_key(&session_id) {
                return Err(Misbehavior(reused_session_id));
            }
            let live_session_count = state
                .sessions
                .values()
                .filter(|session| matches!(session, Session::Selecting(..) | Session::Selected(_)))
                .count();
            if live_session_count >= MAX_LIVE_SESSIONS {
                state.sessions.insert(session_id, Session::NotSelected);
                drop(state);
                reply(ScreenCapture_SelectionResult::Failure(
                    ScreenCapture_SelectionFailure::Failed,
                ));
                return Ok(());
            }
        }

        // NB: The completion posts what it is called with, so the session is selecting by the time that is looked at.
        let service = self.weak_self.clone();
        let completion: SelectionCompletion = Box::new(move |result| {
            service.post(move |service| service.selection_finished(session_id, result));
        });
        let pending_selection = select(self.backend.borrow_mut().as_mut(), completion);
        self.state
            .borrow_mut()
            .sessions
            .insert(session_id, Session::Selecting(pending_selection, reply));
        Ok(())
    }

    fn cancel_selection(&self, session_id: u64) {
        let mut state = self.state.borrow_mut();
        let Some(session @ Session::Selecting(..)) = state.sessions.get_mut(&session_id) else {
            return;
        };
        let Session::Selecting(mut pending, reply) = std::mem::replace(session, Session::NotSelected) else {
            unreachable!();
        };
        if pending.cancel() == CancelledSelection::StillAsksTheUser {
            *session = Session::CancelledWithPickerUp(reply);
            return;
        }
        drop(state);
        reply(ScreenCapture_SelectionResult::Failure(
            ScreenCapture_SelectionFailure::CancelledByHub,
        ));
    }

    fn end_session(&self, session_id: u64) {
        let is_selecting = matches!(
            self.state.borrow().sessions.get(&session_id),
            Some(Session::Selecting(..))
        );
        if is_selecting {
            self.cancel_selection(session_id);
            return;
        }
        self.end_selected_session(session_id, SessionEndReason::EndedByHub);
    }

    fn with_test_hooks(&self, hook: impl FnOnce(&mut dyn TestHooks)) -> Result<(), Misbehavior> {
        let mut backend = self.backend.borrow_mut();
        let Some(test_hooks) = backend.test_hooks() else {
            return Err(Misbehavior(
                "Only a screen capture server with synthetic sources takes test hooks",
            ));
        };
        hook(test_hooks);
        Ok(())
    }

    // A session whose source is not selected, or ended, has no source for the hook to act on.
    fn with_test_hooks_for_source(
        &self,
        session_id: u64,
        hook: impl FnOnce(&mut dyn TestHooks, &mut dyn SelectedSource),
    ) -> Result<(), Misbehavior> {
        self.with_test_hooks(|test_hooks| {
            if let Some(Session::Selected(session)) = self.state.borrow_mut().sessions.get_mut(&session_id) {
                hook(test_hooks, session.source.as_mut());
            }
        })
    }
}

impl screen_capture_server_control::Handler for HubMessages {
    fn connect_new_client(
        &mut self,
        message: messages::ConnectNewClient,
        reply: Reply<messages::ConnectNewClientResponse>,
    ) -> Result<(), Misbehavior> {
        self.0.connect_renderer(message.client)?;
        reply.send(messages::ConnectNewClientResponse);
        Ok(())
    }

    fn start_selection(
        &mut self,
        message: messages::StartSelection,
        reply: Reply<messages::StartSelectionResponse>,
    ) -> Result<(), Misbehavior> {
        if !message.options.offer_monitors && !message.options.offer_windows {
            return Err(Misbehavior("start_selection: no kind of source is offered"));
        }
        self.0.start_session(
            message.session_id,
            Box::new(move |result| reply.send(messages::StartSelectionResponse { result })),
            "start_selection: the session id was used before",
            |backend, completion| backend.select_source(&message.options, completion),
        )
    }

    fn use_chosen_source(
        &mut self,
        message: messages::UseChosenSource,
        reply: Reply<messages::UseChosenSourceResponse>,
    ) -> Result<(), Misbehavior> {
        self.0.start_session(
            message.session_id,
            Box::new(move |result| reply.send(messages::UseChosenSourceResponse { result })),
            "use_chosen_source: the session id was used before",
            |backend, completion| {
                completion(backend.use_chosen_source(&message.source, message.platform_file));
                Box::new(CompletedSelection)
            },
        )
    }

    fn cancel_selection(&mut self, message: messages::CancelSelection) -> Result<(), Misbehavior> {
        self.0.cancel_selection(message.session_id);
        Ok(())
    }

    fn end_session(&mut self, message: messages::EndSession) -> Result<(), Misbehavior> {
        self.0.end_session(message.session_id);
        Ok(())
    }

    fn set_next_synthetic_selection(
        &mut self,
        message: messages::SetNextSyntheticSelection,
    ) -> Result<(), Misbehavior> {
        self.0
            .with_test_hooks(|test_hooks| test_hooks.set_next_selection(message.selection))
    }

    fn end_synthetic_source(&mut self, message: messages::EndSyntheticSource) -> Result<(), Misbehavior> {
        self.0
            .with_test_hooks_for_source(message.session_id, |test_hooks, source| {
                test_hooks.end_source(source, message.end);
            })
    }

    fn set_synthetic_source_muted(&mut self, message: messages::SetSyntheticSourceMuted) -> Result<(), Misbehavior> {
        self.0
            .with_test_hooks_for_source(message.session_id, |test_hooks, source| {
                test_hooks.set_source_muted(source, message.muted);
            })
    }

    fn resize_synthetic_source(&mut self, message: messages::ResizeSyntheticSource) -> Result<(), Misbehavior> {
        if message.width == 0
            || message.height == 0
            || video_frame_exceeds_limits(u64::from(message.width), u64::from(message.height))
        {
            return Err(Misbehavior("resize_synthetic_source: no frame can have the size"));
        }
        self.0
            .with_test_hooks_for_source(message.session_id, |test_hooks, source| {
                test_hooks.resize_source(source, message.width, message.height);
            })
    }

    fn peer_disconnected(&mut self) {
        (self.0.terminate_immediately)(0);
    }
}
