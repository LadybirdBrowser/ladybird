/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Counts the bytes that each client's pages send and receive, for the performance monitor of the UI process.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use crate::ipc_types::Requests_NetworkUsage;

#[derive(Default)]
pub struct NetworkUsageMonitor {
    is_enabled: Cell<bool>,
    /// Bumped whenever the monitor is switched on or off, so that a transfer can tell that its last sample is stale.
    generation: Cell<u64>,
    usage: RefCell<HashMap<(i32, u64), Requests_NetworkUsage>>,
}

impl NetworkUsageMonitor {
    pub fn is_enabled(&self) -> bool {
        self.is_enabled.get()
    }

    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    /// Returns whether this changed anything.
    pub fn set_enabled(&self, is_enabled: bool) -> bool {
        if self.is_enabled.replace(is_enabled) == is_enabled {
            return false;
        }
        self.generation.set(self.generation.get() + 1);
        self.usage.borrow_mut().clear();
        true
    }

    pub fn add(&self, client_id: i32, page_id: u64, download_bytes: u64, upload_bytes: u64) {
        if !self.is_enabled() || client_id == 0 || (download_bytes == 0 && upload_bytes == 0) {
            return;
        }
        let mut usage = self.usage.borrow_mut();
        let total = usage.entry((client_id, page_id)).or_insert(Requests_NetworkUsage {
            client_id,
            page_id,
            download_bytes: 0,
            upload_bytes: 0,
        });
        total.download_bytes = total.download_bytes.saturating_add(download_bytes);
        total.upload_bytes = total.upload_bytes.saturating_add(upload_bytes);
    }

    /// Takes everything counted since the last call.
    pub fn take(&self) -> Vec<Requests_NetworkUsage> {
        self.usage.borrow_mut().drain().map(|(_, usage)| usage).collect()
    }
}
