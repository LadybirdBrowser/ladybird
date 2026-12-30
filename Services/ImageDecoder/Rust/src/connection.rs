/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decode::{Animation, FrameRequest, decode_image};
use crate::ipc_types::image_decoder_server::{self, messages};
use crate::ipc_types::{ImageDecoder_FrameResult, image_decoder_client};
use crate::server::Server;
use crate::thread_pool;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libimagedecoders_rust::memory::Budget;
use libipc_rust::transport::Transport;
use libipc_rust::wire::{EndpointMessage, Misbehavior};
use libipc_rust::{DispatcherSlot, Reply};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Connection {
    server: Rc<Server>,
    dispatcher: DispatcherSlot<image_decoder_server::Endpoint, image_decoder_client::Endpoint>,
    /// Decodes for the client that connected it. It goes along with that client, and does not keep the decoder running.
    frame_client: RefCell<Option<Rc<Connection>>>,
    animations: RefCell<HashMap<u64, Arc<Animation>>>,
    /// What the decoders that run for the client hold counts against this, as does what they hold for its frame client.
    memory_budget: Arc<Budget>,
}

/// Tells whether the sender of a request has given up on it. A client that shows many images can lose interest in one
/// before its turn comes.
fn cancellation_of<Response: EndpointMessage>(reply: &Reply<Response>) -> Arc<AtomicBool> {
    let is_cancelled = Arc::new(AtomicBool::new(false));
    let was_cancelled = is_cancelled.clone();
    reply.on_cancelled(move || was_cancelled.store(true, Ordering::Relaxed));
    is_cancelled
}

impl Connection {
    pub fn construct(server: Rc<Server>, transport: Transport, memory_budget: Arc<Budget>) -> Rc<Self> {
        Rc::new_cyclic(|weak_self: &Weak<Self>| {
            let weak_self = LoopBoundWeak::new(server.event_loop.clone(), weak_self.clone());
            let (_, dispatcher) = DispatcherSlot::connect(transport, move || {
                weak_self.post(|connection| connection.dispatch());
            });
            Self {
                server,
                dispatcher,
                frame_client: RefCell::new(None),
                animations: RefCell::new(HashMap::new()),
                memory_budget,
            }
        })
    }

    fn dispatch(self: &Rc<Self>) {
        let mut handler = MessagesFromClient(Rc::clone(self));
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    fn shutdown(self: &Rc<Self>) {
        self.dispatcher.close();
        self.die();
    }

    fn die(self: &Rc<Self>) {
        self.animations.borrow_mut().clear();
        // The process that connected it may have to leave this decoder to others, e.g. as it comes to host another site.
        let frame_client = self.frame_client.take();
        if let Some(frame_client) = frame_client {
            frame_client.shutdown();
        }
        self.server.connection_died(self);
    }
}

struct MessagesFromClient(Rc<Connection>);

impl image_decoder_server::Handler for MessagesFromClient {
    fn decode_image(
        &mut self,
        message: messages::DecodeImage,
        reply: Reply<messages::DecodeImageResponse>,
    ) -> Result<(), Misbehavior> {
        let is_cancelled = cancellation_of(&reply);
        let memory_budget = self.0.memory_budget.clone();
        thread_pool::submit(move || {
            if is_cancelled.load(Ordering::Relaxed) {
                return;
            }
            let result = memory_budget.charge_during(|| {
                decode_image(
                    message.data,
                    message.ideal_size,
                    message.still_frame_byte_limit,
                    message.premultiply_alpha,
                )
            });
            reply.send(messages::DecodeImageResponse { result });
        });
        Ok(())
    }

    fn decode_first_frame_synchronously(
        &mut self,
        message: messages::DecodeFirstFrameSynchronously,
    ) -> Result<messages::DecodeFirstFrameSynchronouslyResponse, Misbehavior> {
        // The client asks for this when it needs the pixels of an image it decoded before, either again after it
        // discarded them or at a larger size than it has, so it is waiting on the reply and the decode runs right here
        // instead of on the thread pool.
        let decode = || decode_image(message.data, None, None, message.premultiply_alpha);
        Ok(messages::DecodeFirstFrameSynchronouslyResponse {
            result: self.0.memory_budget.charge_without_waiting_during(decode),
        })
    }

    fn open_animation(&mut self, message: messages::OpenAnimation) -> Result<(), Misbehavior> {
        let animation = Animation::new(Arc::new(message.data.into_received_bytes().unwrap_or_default()));
        self.0
            .animations
            .borrow_mut()
            .insert(message.animation_id, Arc::new(animation));
        Ok(())
    }

    fn close_animation(&mut self, message: messages::CloseAnimation) -> Result<(), Misbehavior> {
        self.0.animations.borrow_mut().remove(&message.animation_id);
        Ok(())
    }

    fn decode_animation_frames(
        &mut self,
        message: messages::DecodeAnimationFrames,
        reply: Reply<messages::DecodeAnimationFramesResponse>,
    ) -> Result<(), Misbehavior> {
        let fail = |reply: Reply<messages::DecodeAnimationFramesResponse>, message: &str| {
            reply.send(messages::DecodeAnimationFramesResponse {
                result: ImageDecoder_FrameResult::Failed(message.into()),
            });
            Ok(())
        };
        let Some(animation) = self.0.animations.borrow().get(&message.animation_id).cloned() else {
            return fail(reply, "No such animation");
        };
        if !matches!(message.reduction_denominator, 1 | 2 | 4 | 8) {
            return fail(reply, "No such reduction");
        }

        let is_cancelled = cancellation_of(&reply);
        let memory_budget = self.0.memory_budget.clone();
        thread_pool::submit(move || {
            let request = FrameRequest {
                start_frame_index: message.start_frame_index,
                count: message.count,
                reduction_denominator: message.reduction_denominator,
            };
            animation.decode_frames(request, &is_cancelled, &memory_budget, |result| {
                let (result, _bitmaps) = match result {
                    Ok(decoded) => (ImageDecoder_FrameResult::Decoded(decoded.frames), decoded.bitmaps),
                    Err(error) => {
                        let message = format!("Frame decode failed: {error}");
                        (ImageDecoder_FrameResult::Failed(message.into()), Vec::new())
                    }
                };
                reply.send(messages::DecodeAnimationFramesResponse { result });
            });
        });
        Ok(())
    }

    fn connect_frame_client(&mut self, message: messages::ConnectFrameClient) -> Result<(), Misbehavior> {
        let transport = match message.client.into_transport() {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("ImageDecoder: Could not take up a frame client: {error}");
                return Ok(());
            }
        };
        let frame_client = Connection::construct(self.0.server.clone(), transport, self.0.memory_budget.clone());
        let last_frame_client = self.0.frame_client.replace(Some(frame_client));
        if let Some(last_frame_client) = last_frame_client {
            last_frame_client.shutdown();
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.0.die();
    }
}
