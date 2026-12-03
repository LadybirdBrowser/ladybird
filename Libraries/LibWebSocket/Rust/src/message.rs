/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// A message that was received from the server, or that is to be sent to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub is_text: bool,
    pub data: Vec<u8>,
}

impl Message {
    pub fn new(data: impl Into<Vec<u8>>, is_text: bool) -> Self {
        Self {
            is_text,
            data: data.into(),
        }
    }

    pub fn text(data: impl Into<Vec<u8>>) -> Self {
        Self::new(data, true)
    }

    pub fn binary(data: impl Into<Vec<u8>>) -> Self {
        Self::new(data, false)
    }
}
