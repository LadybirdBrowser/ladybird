/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::harness::{TIMEOUT, default_options, run_test};
use crate::ipc_types::request_server_control;
use crate::server::Options;

#[test]
fn clearing_a_disabled_disk_cache_succeeds_but_an_unavailable_one_fails() {
    for failed in [false, true] {
        let options = Options {
            disk_cache_initialization_failed: failed,
            ..default_options()
        };
        run_test(options, async |mut service| {
            let clear = request_server_control::messages::RemoveCacheEntriesAccessedSince {
                since: ak::time::UnixDateTime::epoch(),
            };
            assert_eq!(service.call(TIMEOUT, clear).await.success, !failed);
        });
    }
}
