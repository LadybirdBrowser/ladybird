/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The ordered maps of callbacks keyed by handle that the animation frame and idle callbacks of a global object keep.

use std::collections::{HashMap, VecDeque};

use libjs_rust::api::Trace;

/// Callbacks keyed by handle, so that cancelling one finds it without walking past every other one, and in the order
/// they were added, so that running them takes them first-in first-out.
#[derive(Trace)]
pub(crate) struct CallbackMap<T: Trace + 'static> {
    callbacks: HashMap<u32, T>,
    /// The handles in the order they were added, including those of callbacks that were taken since.
    #[gc(untraced)]
    order: VecDeque<u32>,
}

impl<T: Trace + 'static> Default for CallbackMap<T> {
    fn default() -> Self {
        Self {
            callbacks: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<T: Trace + 'static> CallbackMap<T> {
    pub(crate) fn is_empty(&self) -> bool {
        self.callbacks.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.callbacks.len()
    }

    pub(crate) fn keys(&self) -> Vec<u32> {
        self.order
            .iter()
            .copied()
            .filter(|handle| self.callbacks.contains_key(handle))
            .collect()
    }

    pub(crate) fn push(&mut self, handle: u32, callback: T) {
        if self.callbacks.insert(handle, callback).is_none() {
            self.order.push_back(handle);
        }
    }

    pub(crate) fn get_mut(&mut self, handle: u32) -> Option<&mut T> {
        self.callbacks.get_mut(&handle)
    }

    pub(crate) fn take(&mut self, handle: u32) -> Option<T> {
        let callback = self.callbacks.remove(&handle)?;
        // NB: The handles of taken callbacks are dropped once they outnumber those of the callbacks still in the map.
        if self.order.len() > 2 * self.callbacks.len() + 16 {
            let callbacks = &self.callbacks;
            self.order.retain(|handle| callbacks.contains_key(handle));
        }
        Some(callback)
    }

    pub(crate) fn take_first(&mut self) -> Option<T> {
        while let Some(handle) = self.order.pop_front() {
            if let Some(callback) = self.callbacks.remove(&handle) {
                return Some(callback);
            }
        }
        None
    }

    pub(crate) fn append_all_of(&mut self, other: &mut Self) {
        while let Some(handle) = other.order.pop_front() {
            if let Some(callback) = other.callbacks.remove(&handle) {
                self.push(handle, callback);
            }
        }
    }
}
