/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::encoded_audio_reader::{self, messages::PacketEncoded};
use crate::ipc_types::encoded_audio_writer::{self, messages::PacketTaken};
use libipc_rust::wire::Misbehavior;
use libipc_rust::{ChannelEnd, Connection, DispatcherSlot};
use std::sync::{Arc, OnceLock, Weak, mpsc};

type PacketConnection = Connection<encoded_audio_reader::Endpoint, encoded_audio_writer::Endpoint>;
type PacketDispatcher = DispatcherSlot<encoded_audio_reader::Endpoint, encoded_audio_writer::Endpoint>;

pub type PacketCallback = Box<dyn Fn(u64, &[u8]) + Send + Sync>;

/// Receives the packets of one encoder. The callback runs on a thread that all the encoders of the process share, and
/// that waits for no event loop.
pub(crate) struct EncodedAudioReceiver {
    connection: Arc<PacketConnection>,
    dispatcher: PacketDispatcher,
    on_packet: PacketCallback,
}

impl EncodedAudioReceiver {
    pub(crate) fn create(
        on_packet: PacketCallback,
    ) -> std::io::Result<(Arc<Self>, ChannelEnd<{ encoded_audio_writer::ENDPOINT_MAGIC }>)> {
        let (transport, writer) = ChannelEnd::with_transport_of_peer()?;
        let receiver = Arc::new_cyclic(|receiver: &Weak<Self>| {
            let receiver = receiver.clone();
            let (connection, dispatcher) = PacketDispatcher::connect(transport, move || {
                let _ = receivers_with_arrivals().send(receiver.clone());
            });
            Self {
                connection,
                dispatcher,
                on_packet,
            }
        });
        Ok((receiver, writer))
    }
}

impl encoded_audio_reader::Handler for Arc<EncodedAudioReceiver> {
    fn packet_encoded(&mut self, message: PacketEncoded) -> Result<(), Misbehavior> {
        let _ = self.connection.post(PacketTaken {});
        (self.on_packet)(message.first_sample_index, &message.data);
        Ok(())
    }
}

fn receivers_with_arrivals() -> &'static mpsc::Sender<Weak<EncodedAudioReceiver>> {
    static RECEIVERS: OnceLock<mpsc::Sender<Weak<EncodedAudioReceiver>>> = OnceLock::new();
    RECEIVERS.get_or_init(|| {
        let (sender, receivers) = mpsc::channel::<Weak<EncodedAudioReceiver>>();
        std::thread::Builder::new()
            .name("Audio Sending".into())
            .spawn(move || {
                #[cfg(target_vendor = "apple")]
                libipc_rust::mach::set_current_thread_qos_to_user_interactive();
                for receiver in receivers {
                    if let Some(receiver) = receiver.upgrade() {
                        let mut handler = receiver.clone();
                        receiver.dispatcher.dispatch_arrived(&mut handler);
                    }
                }
            })
            .expect("the audio sending thread starts");
        sender
    })
}
