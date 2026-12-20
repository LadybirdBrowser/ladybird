/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::VecDeque;

// The outputs a decoder may hand out now, in the order they are to come out in.
pub struct ReadyOutputs<T> {
    outputs: VecDeque<T>,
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
        self.outputs.push_back(output);
    }

    pub fn return_to_front(&mut self, output: T) {
        self.outputs.push_front(output);
    }

    pub fn pop_front(&mut self) -> Option<T> {
        self.outputs.pop_front()
    }

    pub fn front(&self) -> Option<&T> {
        self.outputs.front()
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        self.outputs.get(index)
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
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
