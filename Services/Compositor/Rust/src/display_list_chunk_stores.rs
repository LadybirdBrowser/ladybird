/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The chunks of the display lists each WebContent client sent for each of its contexts. A client sends the chunks of
//! a display list that the latest lists of the context do not name, and names the rest: both ends keep the chunks of
//! the latest lists by the same rule, so neither tells the other what it keeps.

use crate::host::WebContentClientId;
use libcompositing_rust::display_list::chunks::{ChunkId, KeptChunks};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::display_list::storage::ListChunk;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct ContextChunks {
    kept: KeptChunks,
    chunks: HashMap<ChunkId, Arc<ListChunk>>,
}

#[derive(Default)]
pub struct DisplayListChunkStores {
    state: Mutex<StoreState>,
}

#[derive(Default)]
struct StoreState {
    clients: HashMap<WebContentClientId, ClientChunks>,
}

#[derive(Default)]
struct ClientChunks {
    contexts: HashMap<CompositorContextId, ContextChunks>,
    // A replacement connection can send chunks for the same ID before the Hub recreates the context.
    destroyed_contexts: HashSet<CompositorContextId>,
}

impl StoreState {
    fn contexts_of_live_client(
        &mut self,
        client: WebContentClientId,
        context: CompositorContextId,
    ) -> Option<&mut HashMap<CompositorContextId, ContextChunks>> {
        let client = self.clients.get_mut(&client)?;
        if client.destroyed_contexts.contains(&context) {
            return None;
        }
        Some(&mut client.contexts)
    }
}

impl DisplayListChunkStores {
    /// Starts keeping what `client` sends. What comes from a client nothing is kept for, as one that is gone, goes
    /// nowhere.
    pub fn register_client(&self, client: WebContentClientId) {
        self.state.lock().unwrap().clients.entry(client).or_default();
    }

    pub fn clients(&self) -> Vec<WebContentClientId> {
        self.state.lock().unwrap().clients.keys().copied().collect()
    }

    pub fn has_client(&self, client: WebContentClientId) -> bool {
        self.state.lock().unwrap().clients.contains_key(&client)
    }

    /// Forgets the chunks `client` sent, which is gone.
    pub fn forget_client(&self, client: WebContentClientId) {
        let chunks = self.state.lock().unwrap().clients.remove(&client);
        drop(chunks);
    }

    pub fn context_was_destroyed(&self, client: WebContentClientId, context: CompositorContextId) -> bool {
        self.state
            .lock()
            .unwrap()
            .clients
            .get(&client)
            .is_none_or(|client| client.destroyed_contexts.contains(&context))
    }

    /// Takes in the display list `client` sent for `context`, which names `chunks_in_paint_order` and carries `sent`:
    /// keeps what it sent and answers the chunks it names in paint order, or none for a context or a client that is
    /// gone. A list that names a chunk it did not send and the context does not keep is a protocol error. The lists of
    /// one client are taken in one at a time, on whichever thread.
    pub fn take_in(
        &self,
        client: WebContentClientId,
        context: CompositorContextId,
        sent: Vec<ListChunk>,
        chunks_in_paint_order: &[ChunkId],
    ) -> Result<Option<Vec<Arc<ListChunk>>>, &'static str> {
        let mut chunks = {
            let mut state = self.state.lock().unwrap();
            let Some(contexts) = state.contexts_of_live_client(client, context) else {
                return Ok(None);
            };
            contexts.remove(&context).unwrap_or_default()
        };
        // What is done per chunk is done outside the lock, so forgetting a client or a context never waits for it.
        let result = chunks.take_in(sent, chunks_in_paint_order);
        let mut state = self.state.lock().unwrap();
        let Some(contexts) = state.contexts_of_live_client(client, context) else {
            return Ok(None);
        };
        contexts.insert(context, chunks);
        result.map(Some)
    }

    pub fn begin_context(&self, client: WebContentClientId, context: CompositorContextId) {
        if let Some(client) = self.state.lock().unwrap().clients.get_mut(&client) {
            client.destroyed_contexts.remove(&context);
        }
    }

    pub fn forget_context(&self, client: WebContentClientId, context: CompositorContextId) {
        let removed = {
            let mut state = self.state.lock().unwrap();
            let Some(client) = state.clients.get_mut(&client) else {
                return;
            };
            client.destroyed_contexts.insert(context);
            client.contexts.remove(&context)
        };
        drop(removed);
    }
}

impl ContextChunks {
    fn take_in(
        &mut self,
        sent: Vec<ListChunk>,
        chunks_in_paint_order: &[ChunkId],
    ) -> Result<Vec<Arc<ListChunk>>, &'static str> {
        let sent_ids: Vec<ChunkId> = sent.iter().map(|chunk| chunk.id).collect();
        for chunk in sent {
            // The bytes a name was first received with are the ones it stands for from then on.
            self.chunks.entry(chunk.id).or_insert_with(|| Arc::new(chunk));
        }
        let list = chunks_in_paint_order
            .iter()
            .map(|id| self.chunks.get(id).cloned())
            .collect::<Option<Vec<_>>>()
            .ok_or("WebContent published a display list that names a chunk the compositor does not keep");
        for dropped in self.kept.take_in(chunks_in_paint_order) {
            self.chunks.remove(&dropped);
        }
        for id in sent_ids {
            if !self.kept.keeps(id) {
                self.chunks.remove(&id);
            }
        }
        list
    }
}

/// The chunks a display list sent whole names in paint order, or an error where it names one it did not send.
pub fn chunks_of_list_sent_whole(
    sent: Vec<ListChunk>,
    chunks_in_paint_order: &[ChunkId],
) -> Result<Vec<Arc<ListChunk>>, &'static str> {
    let sent: HashMap<ChunkId, Arc<ListChunk>> = sent.into_iter().map(|chunk| (chunk.id, Arc::new(chunk))).collect();
    chunks_in_paint_order
        .iter()
        .map(|id| sent.get(id).cloned())
        .collect::<Option<Vec<_>>>()
        .ok_or("WebContent sent a display list that names a chunk it does not carry")
}

#[cfg(test)]
pub(crate) fn receive_test_chunks(chunks: &[&libcompositing_rust::display_list::chunks::Chunk]) -> Vec<ListChunk> {
    use libcompositing_rust::display_list::storage::{
        PackedChunkSize, packed_size_of_chunks, receive_packed_chunks, write_packed_chunks,
    };

    let mut packed = vec![0; packed_size_of_chunks(chunks)];
    write_packed_chunks(chunks, &mut packed);
    let sizes: Vec<PackedChunkSize> = chunks.iter().map(|chunk| PackedChunkSize::of(chunk)).collect();
    receive_packed_chunks(&packed, &sizes).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::display_list::builder::DisplayListBuilder;
    use libcompositing_rust::display_list::chunks::{Chunk, DISPLAY_LISTS_WHOSE_CHUNKS_ARE_KEPT};
    use libcompositing_rust::display_list::commands::{ContextRef, EffectNodeIndex, FillRect};
    use libgfx_rust::{Color, CompositingAndBlendingOperator, IntRect};

    fn chunk(y: i32) -> Chunk {
        let mut builder = DisplayListBuilder::new();
        builder.append(
            &FillRect {
                rect: IntRect::new(0, y, 10, 10),
                color: Color::default(),
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                background_color_animation_effect: EffectNodeIndex::NONE,
            },
            &[],
            ContextRef::default(),
        );
        builder.take_chunk()
    }

    #[test]
    fn a_list_names_what_the_latest_lists_of_its_context_kept_and_sends_the_rest() {
        let client = WebContentClientId(1);
        let context = CompositorContextId(7);
        let (first, second, third) = (chunk(0), chunk(10), chunk(20));
        let stores = DisplayListChunkStores::default();
        stores.register_client(client);

        let list = stores
            .take_in(
                client,
                context,
                receive_test_chunks(&[&first, &second]),
                &[first.id, second.id],
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            list.iter().map(|chunk| chunk.id).collect::<Vec<_>>(),
            [first.id, second.id]
        );

        // The next list sends only what is new to the context.
        let list = stores
            .take_in(client, context, receive_test_chunks(&[&third]), &[third.id, first.id])
            .unwrap()
            .unwrap();
        assert_eq!(
            list.iter().map(|chunk| chunk.id).collect::<Vec<_>>(),
            [third.id, first.id]
        );

        // Another client, or another context, keeps nothing of it.
        stores.register_client(WebContentClientId(2));
        assert!(
            stores
                .take_in(WebContentClientId(2), context, Vec::new(), &[first.id])
                .is_err()
        );
        assert!(
            stores
                .take_in(client, CompositorContextId(8), Vec::new(), &[first.id])
                .is_err()
        );

        // A chunk no kept list names is gone.
        for _ in 0..DISPLAY_LISTS_WHOSE_CHUNKS_ARE_KEPT {
            stores.take_in(client, context, Vec::new(), &[third.id]).unwrap();
        }
        assert!(stores.take_in(client, context, Vec::new(), &[second.id]).is_err());
    }

    #[test]
    fn what_a_client_sends_for_a_destroyed_context_goes_nowhere() {
        let client = WebContentClientId(1);
        let context = CompositorContextId(7);
        let first = chunk(0);
        let stores = DisplayListChunkStores::default();
        stores.register_client(client);
        stores
            .take_in(client, context, receive_test_chunks(&[&first]), &[first.id])
            .unwrap();
        stores.forget_context(client, context);
        assert!(
            stores
                .take_in(client, context, Vec::new(), &[first.id])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_replacement_client_can_send_chunks_before_the_context_is_recreated() {
        let client = WebContentClientId(1);
        let replacement = WebContentClientId(2);
        let context = CompositorContextId(7);
        let stores = DisplayListChunkStores::default();
        stores.register_client(client);
        stores.forget_context(client, context);
        stores.register_client(replacement);
        let first = chunk(0);
        let received = stores
            .take_in(replacement, context, receive_test_chunks(&[&first]), &[first.id])
            .unwrap();
        assert!(received.is_some());
        stores.begin_context(replacement, context);
        assert!(stores.context_was_destroyed(client, context));
        assert!(!stores.context_was_destroyed(replacement, context));
        assert!(
            stores
                .take_in(replacement, context, Vec::new(), &[first.id])
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_list_sent_whole_names_only_what_it_carries() {
        let (first, second) = (chunk(0), chunk(10));
        let list = chunks_of_list_sent_whole(receive_test_chunks(&[&first, &second]), &[second.id, first.id]).unwrap();
        assert_eq!(
            list.iter().map(|chunk| chunk.id).collect::<Vec<_>>(),
            [second.id, first.id]
        );
        assert!(chunks_of_list_sent_whole(receive_test_chunks(&[&first]), &[second.id]).is_err());
    }
}
