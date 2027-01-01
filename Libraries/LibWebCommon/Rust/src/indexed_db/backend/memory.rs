/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;

use super::store::{IndexKeys, KeyPath, StoredValue, Undo};
use super::{Backend, Database, Error, ErrorKind, Index, MIB, Name, ObjectStore, Operation, Transaction};
use crate::indexed_db::key::{Key, KeyValue};

thread_local! {
    // IndexedDBRegistry runs every session's backend on the hub's main thread.
    static HUB_BYTES: Cell<u64> = const { Cell::new(0) };
}

pub(super) struct Memory {
    pub(super) limit: u64,
    session: u64,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            // The allocator has room for 1 GiB of small blocks of a kind, and nearly all of a record can be one kind.
            limit: 768 * MIB,
            session: 0,
        }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        HUB_BYTES.set(HUB_BYTES.get() - self.session);
    }
}

// LibAllocator has eight size classes per doubling above 128 bytes, then runs in units of 64 bytes.
pub(super) fn block(bytes: usize) -> u64 {
    let stride = match bytes {
        0..=128 => 8,
        129..=256 => 16,
        257..=512 => 32,
        _ => 64,
    };
    bytes.next_multiple_of(stride) as u64
}

fn rc<T>() -> u64 {
    block(2 * size_of::<usize>() + size_of::<T>())
}

fn name_bytes(name: &Name) -> u64 {
    block(2 * name.0.capacity())
}

fn path_bytes(path: &KeyPath) -> u64 {
    match path {
        KeyPath::String(name) => name_bytes(name),
        KeyPath::Sequence(names) => {
            block(names.capacity() * size_of::<Name>()) + names.iter().map(name_bytes).sum::<u64>()
        }
    }
}

pub(super) fn key_bytes(key: &Key) -> u64 {
    rc::<Key>()
        + match key.value() {
            KeyValue::Double(_) => 0,
            KeyValue::String(text) => {
                let bytes = match text.as_units() {
                    ak::Utf16StringUnits::Utf16(units) => core::mem::size_of_val(units),
                    ak::Utf16StringUnits::Ascii(bytes) | ak::Utf16StringUnits::Latin1(bytes) => bytes.len(),
                };
                if bytes < size_of::<usize>() {
                    0
                } else {
                    block(16 + bytes)
                }
            }
            KeyValue::Bytes(bytes) => block(bytes.capacity()),
            KeyValue::Keys(keys) => {
                block(keys.capacity() * size_of::<usize>()) + keys.iter().map(|key| key_bytes(key)).sum::<u64>()
            }
        }
}

pub(super) fn value_bytes(value: &StoredValue) -> u64 {
    match value {
        StoredValue::InMemory(bytes) => rc::<Vec<u8>>() + block(bytes.capacity()),
        StoredValue::InProfile(row) => rc::<super::persistence::ProfileValue>() + block(row.key.capacity()),
    }
}

// A B-tree node holds 5 to 11 entries except at the root. Allow a fifth of a leaf and its share of internal
// edges per entry, and a whole leaf for each index key's set of primary keys, often just one key.
pub(super) const RECORD: u64 = 64;
pub(super) const INDEX_GROUP: u64 = 80 + 104;
pub(super) const INDEX_REFERENCE: u64 = 24;
pub(super) const REVERSE_ENTRY: u64 = 80;

pub(super) fn reverse_bytes(count: usize) -> u64 {
    if count == 0 {
        return 0;
    }
    REVERSE_ENTRY + block(count.max(4).next_power_of_two() * size_of::<usize>())
}

fn index_bytes(keys: &[Key]) -> u64 {
    if keys.is_empty() {
        return 0;
    }
    reverse_bytes(keys.len()) + keys.iter().map(|key| INDEX_GROUP + key_bytes(key)).sum::<u64>()
}

impl Operation {
    pub(super) fn put_memory(&self) -> u64 {
        let Self::Put {
            key, value, index_keys, ..
        } = self
        else {
            return 0;
        };
        let Some(value) = &value.0 else {
            return 0;
        };
        RECORD
            + key.as_ref().map_or_else(rc::<Key>, key_bytes)
            + rc::<Vec<u8>>()
            + block(value.capacity())
            + index_keys
                .iter()
                .map(|entry| match &entry.keys {
                    IndexKeys::Keys(keys) => index_bytes(keys),
                })
                .sum::<u64>()
    }
}

impl Undo {
    pub(super) fn memory(&self) -> u64 {
        match self {
            Self::KeyGenerator { store, .. } => name_bytes(store),
            Self::Record {
                key,
                previous,
                previous_index_records,
                ..
            } => {
                key_bytes(key.key())
                    + previous.as_ref().map_or(0, value_bytes)
                    + block(previous_index_records.capacity() * size_of::<(u64, Vec<super::OrderedKey>)>())
                    + previous_index_records
                        .iter()
                        .map(|(_, keys)| {
                            block(keys.capacity() * size_of::<usize>())
                                + keys.iter().map(|key| key_bytes(key.key())).sum::<u64>()
                        })
                        .sum::<u64>()
            }
        }
    }
}

impl Transaction {
    fn memory(&self) -> u64 {
        self.retained_memory
            + block(self.undo.capacity() * size_of::<Undo>())
            + 48 * self.undone.len() as u64
            + self.snapshot.as_ref().map_or(0, |snapshot| {
                snapshot.object_stores.iter().map(|store| store.memory(true)).sum()
            })
    }
}

impl Backend {
    fn session_memory(&self) -> u64 {
        self.databases
            .values()
            .flatten()
            .map(|database| {
                database_memory(&database.name)
                    + database
                        .object_stores
                        .iter()
                        .map(|store| store.memory(false))
                        .sum::<u64>()
            })
            .sum::<u64>()
            + self.transactions.values().map(Transaction::memory).sum::<u64>()
    }

    pub(super) fn update_memory(&mut self) {
        let bytes = self.session_memory();
        HUB_BYTES.set(HUB_BYTES.get() - self.memory.session + bytes);
        self.memory.session = bytes;
    }

    pub(super) fn check_memory(&self, growth: u64) -> Result<(), Error> {
        if growth != 0 && HUB_BYTES.get() - self.memory.session + self.session_memory() + growth > self.memory.limit {
            return Err(Error::new(
                ErrorKind::QuotaExceeded,
                "The IndexedDB memory limit was reached",
            ));
        }
        Ok(())
    }

    pub(super) fn check_operation_memory(
        &self,
        database: &Database,
        operation: &Operation,
        grows: bool,
    ) -> Result<(), Error> {
        let growth = match operation {
            Operation::CreateObjectStore { name, key_path, .. } => {
                288 + block(size_of::<ObjectStore>()) + schema_memory(name, key_path.as_ref())
            }
            Operation::CreateIndex { name, key_path, .. } => {
                768 + block(size_of::<Index>()) + schema_memory(name, Some(key_path))
            }
            Operation::RenameObjectStore { name, new_name } | Operation::RenameIndex { name, new_name, .. } => {
                name_bytes(new_name).saturating_sub(name_bytes(name))
            }
            Operation::Put { store, key, .. } => {
                let store = database.store(store)?;
                let added = operation.put_memory();
                let replaced = key.as_ref().map_or(0, |key| store.record_memory(key));
                if !grows && added <= replaced {
                    return Ok(());
                }
                added
                    + 2 * size_of::<Undo>() as u64
                    + 48
                    + block(store.indexes.len() * size_of::<(u64, Vec<super::OrderedKey>)>())
                    + if store.key_generator.is_some() {
                        2 * size_of::<Undo>() as u64 + name_bytes(&store.name)
                    } else {
                        0
                    }
            }
            Operation::AddIndexKeys { entries, .. } => entries.iter().map(|entry| index_bytes(&entry.keys)).sum(),
            _ => return Ok(()),
        };
        self.check_memory(growth.max(u64::from(grows)))
    }
}

pub(super) fn database_memory(name: &Name) -> u64 {
    block(size_of::<Database>()) + name_bytes(name)
}

pub(super) fn schema_memory(name: &Name, path: Option<&KeyPath>) -> u64 {
    name_bytes(name) + path.map_or(0, path_bytes)
}
