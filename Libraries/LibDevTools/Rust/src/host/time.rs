/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Points in time, which cross to the host as the nanoseconds since the epoch.

use ak::time::UnixDateTime;
use serde::{Deserialize, Deserializer, Serializer};

pub(super) fn serialize<S: Serializer>(time: &UnixDateTime, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_i64(time.nanoseconds_since_epoch())
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<UnixDateTime, D::Error> {
    i64::deserialize(deserializer).map(UnixDateTime::from_nanoseconds_since_epoch)
}
