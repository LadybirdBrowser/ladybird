/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::decoder_error::{DecoderError, DecoderErrorOr};
use std::collections::VecDeque;

// The outputs a decoder may hand out now, in the order they are to come out in.
pub struct ReadyOutputs<T> {
    outputs: VecDeque<DecoderErrorOr<T>>,
    reached_end_of_stream: bool,
}

impl<T> Default for ReadyOutputs<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ReadyOutputs<T> {
    pub fn new() -> Self {
        Self {
            outputs: VecDeque::new(),
            reached_end_of_stream: false,
        }
    }

    pub fn push(&mut self, output: T) {
        self.outputs.push_back(Ok(output));
    }

    pub fn push_failure(&mut self, error: DecoderError) {
        self.outputs.push_back(Err(error));
    }

    pub fn return_to_front(&mut self, output: T) {
        self.outputs.push_front(Ok(output));
    }

    pub fn pop_front(&mut self) -> Option<DecoderErrorOr<T>> {
        self.outputs.pop_front()
    }

    pub fn take_failure_at_front(&mut self) -> Option<DecoderError> {
        if !matches!(self.outputs.front(), Some(Err(_))) {
            return None;
        }
        self.outputs.pop_front()?.err()
    }

    pub fn front(&self) -> Option<&DecoderErrorOr<T>> {
        self.outputs.front()
    }

    pub fn get(&self, index: usize) -> Option<&DecoderErrorOr<T>> {
        self.outputs.get(index)
    }

    pub fn iter(&self) -> impl Iterator<Item = &DecoderErrorOr<T>> {
        self.outputs.iter()
    }

    pub fn len(&self) -> usize {
        self.outputs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.outputs.is_empty()
    }

    pub fn mark_end_of_stream(&mut self) {
        self.reached_end_of_stream = true;
    }

    pub fn reached_end_of_stream(&self) -> bool {
        self.reached_end_of_stream
    }
}
