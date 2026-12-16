/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::take_posted;

#[test]
fn media_data_that_would_end_past_the_largest_byte_offset_is_refused() {
    let stream = RemoteMediaStream::create();
    take_posted::<media_server::messages::AddMediaStreamChunk>();

    assert!(stream.add_chunk_at(u64::MAX - 1, &[1, 2]).is_err());
    assert!(take_posted::<media_server::messages::AddMediaStreamChunk>().is_empty());

    assert!(stream.add_chunk_at(u64::MAX - 2, &[1, 2]).is_ok());
    let chunks = take_posted::<media_server::messages::AddMediaStreamChunk>();
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].offset, u64::MAX - 2);
    assert_eq!(chunks[0].data, [1, 2]);
}
