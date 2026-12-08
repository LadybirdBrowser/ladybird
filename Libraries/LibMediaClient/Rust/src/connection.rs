/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(not(test))]
mod cpp;
#[cfg(not(test))]
pub(crate) use cpp::ClientConnection;

#[cfg(test)]
pub(crate) mod scripted_peer;
#[cfg(test)]
pub(crate) use scripted_peer::ClientConnection;
