/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What Hub hands a ScreenCaptureServer of a source that the user chose in the browser's own picker or through the
//! desktop's portal, which is the source's platform payload, and what Hub keeps for the server meanwhile.

#[cfg(windows)]
use std::collections::BTreeMap;
use std::fmt;

use super::SurfaceKind;
#[cfg(windows)]
use super::capture_items_windows::{HandedOutCaptureItem, hand_out_capture_item};
use super::chosen_source_payload::ChosenSourcePayload;

#[derive(Debug)]
pub enum ChosenSourceError {
    SourceIsGone,
    PayloadIsTooLarge,
    #[cfg(windows)]
    Windows(windows::core::Error),
}

#[cfg(windows)]
impl From<windows::core::Error> for ChosenSourceError {
    fn from(error: windows::core::Error) -> Self {
        Self::Windows(error)
    }
}

impl fmt::Display for ChosenSourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceIsGone => formatter.write_str("the source is gone"),
            Self::PayloadIsTooLarge => formatter.write_str("the payload is too large to hand over"),
            #[cfg(windows)]
            Self::Windows(error) => write!(formatter, "{error}"),
        }
    }
}

/// What the platform has Hub keep of the sources that it handed to servers, by session, until the state machine says
/// to release them: on Windows, the capture item that the payload of a source refers to.
#[derive(Default)]
pub struct ChosenSources {
    #[cfg(windows)]
    capture_items: BTreeMap<u64, HandedOutCaptureItem>,
}

impl ChosenSources {
    /// The platform payload of the source that the user chose for the session, which the renderer's server is handed.
    #[cfg(not(windows))]
    pub fn prepare(
        &mut self,
        _session: u64,
        _kind: SurfaceKind,
        native_handle: u64,
    ) -> Result<Vec<u8>, ChosenSourceError> {
        ChosenSourcePayload {
            native_handle,
            capture_item: &[],
        }
        .encode()
        .ok_or(ChosenSourceError::PayloadIsTooLarge)
    }

    /// The platform payload of the source that the user chose for the session, which the renderer's server is handed.
    #[cfg(windows)]
    pub fn prepare(
        &mut self,
        session: u64,
        kind: SurfaceKind,
        native_handle: u64,
    ) -> Result<Vec<u8>, ChosenSourceError> {
        let (item, marshalled_item) = hand_out_capture_item(kind, native_handle)?;
        // NB: An item that is not handed over is cut off from COM as it drops here.
        let platform_payload = ChosenSourcePayload {
            native_handle,
            capture_item: &marshalled_item,
        }
        .encode()
        .ok_or(ChosenSourceError::PayloadIsTooLarge)?;
        self.capture_items.insert(session, item);
        Ok(platform_payload)
    }

    #[cfg_attr(not(windows), allow(unused_variables))]
    pub fn release(&mut self, session: u64) {
        #[cfg(windows)]
        self.capture_items.remove(&session);
    }
}
