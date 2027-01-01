/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Persist index keys with records: Recomputing them requires the agent to run script.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::row_format::{
    FORMAT, PersistedDatabase, PersistedIndex, PersistedIndexKeys, PersistedObjectStore, decode, encode,
};
use super::store::{Index, ObjectStore, StoredValue, Undo, Value};
use super::{Backend, Database, Error, ErrorKind, Transaction};
use crate::indexed_db::Name;
use crate::indexed_db::key::Key;
use crate::indexed_db::key_range::OrderedKey;

/// The largest value of a record that is kept in memory if the profile has it too, in bytes. A larger one is read from
/// the profile each time it is asked for, next to which the time that a query takes is small.
pub const LARGEST_VALUE_IN_MEMORY: usize = 64 * 1024;

pub enum Write {
    Metadata(Vec<u8>),
    Record {
        store: u64,
        key: Vec<u8>,
        value: Value,
        index_keys: Vec<u8>,
    },
    DeleteRecord {
        store: u64,
        key: Vec<u8>,
    },
    DeleteStore(u64),
    DeleteDatabase,
}

/// What receives a database's row as it loads: its name, and its shape.
pub type DatabaseRowSink<'a> = dyn FnMut(&[u8], &[u8]) + 'a;

/// The value of a record's row as it loads: its bytes, or only how many there are.
#[derive(Clone, Copy)]
pub enum RowValue<'a> {
    Bytes(&'a [u8]),
    Length(usize),
}

/// What receives a record's row as it loads: its database's name, its object store's id, its key, its value, and its
/// index keys.
pub type RecordRowSink<'a> = dyn FnMut(&[u8], u64, &[u8], RowValue<'_>, &[u8]) + 'a;

pub trait Persistence {
    /// Hands over the rows of every database of a storage key: each database's name and shape, and then each record
    /// with the name of its database. Of a value that is larger than `largest_value`, it only hands over the length.
    /// Returns whether every row could be read; it hands over none if not.
    fn load(
        &mut self,
        storage_key: &str,
        largest_value: usize,
        on_database: &mut DatabaseRowSink<'_>,
        on_record: &mut RecordRowSink<'_>,
    ) -> bool;

    /// The value of a record's row, if there is one that could be read.
    fn read_value(&mut self, storage_key: &str, database: &[u8], store: u64, key: &[u8]) -> Option<Vec<u8>>;

    /// Deletes the databases and records of a storage key in one transaction.
    fn delete_storage_key(&mut self, storage_key: &str) -> bool;

    /// Applies the changes to one database's rows, all or none, and returns whether it did.
    fn write(&mut self, storage_key: &str, database: &[u8], writes: Vec<Write>, durable: bool) -> bool;
}

/// A persistence that the values which are only in the profile are read from, too.
pub type SharedPersistence = Rc<RefCell<Box<dyn Persistence>>>;

/// Where the profile has the value of a record.
// NB: The row changes only as a transaction that changed the record commits, which then has no use for what the record
//     was before, so the row has the value for as long as a record or an undo entry refers to it.
pub struct ProfileValue {
    persistence: SharedPersistence,
    storage_key: Rc<str>,
    database: Rc<[u8]>,
    store: u64,
    pub(super) key: Vec<u8>,
    pub(super) length: usize,
}

impl ProfileValue {
    pub(super) fn read(&self) -> Result<Vec<u8>, Error> {
        self.persistence
            .borrow_mut()
            .read_value(&self.storage_key, &self.database, self.store, &self.key)
            .filter(|value| value.len() == self.length)
            .ok_or_else(|| Error::new(ErrorKind::NotReadable, "The value couldn't be read"))
    }
}

struct LoadedRecord {
    database: Vec<u8>,
    store: u64,
    key: Key,
    value: StoredValue,
    index_keys: Vec<(u64, Vec<Key>)>,
}

fn metadata_of(database: &Database, committed: &HashMap<Name, u64>) -> Option<Vec<u8>> {
    encode(&PersistedDatabase {
        format: FORMAT,
        version: database.version,
        next_id: database.next_id,
        object_stores: database
            .object_stores
            .iter()
            .map(|store| PersistedObjectStore {
                id: store.id,
                name: store.name.clone(),
                key_path: store.key_path.clone(),
                key_generator: store.key_generator.as_ref().map(|generator| {
                    committed
                        .get(&store.name)
                        .copied()
                        .unwrap_or(generator.current_number())
                }),
                indexes: store
                    .indexes
                    .iter()
                    .map(|index| PersistedIndex {
                        id: index.id,
                        name: index.name.clone(),
                        key_path: index.key_path.clone(),
                        unique: index.unique,
                        multi_entry: index.multi_entry,
                    })
                    .collect(),
            })
            .collect(),
    })
}

fn database_from_metadata(name: Name, bytes: &[u8]) -> Option<Database> {
    let persisted = decode::<PersistedDatabase>(bytes)?;
    if persisted.format != FORMAT {
        return None;
    }
    let mut database = Database::new(name);
    database.version = persisted.version;
    database.next_id = persisted.next_id;
    for persisted_store in persisted.object_stores {
        let mut store = ObjectStore::new(
            persisted_store.id,
            persisted_store.name,
            persisted_store.key_path,
            persisted_store.key_generator.is_some(),
        );
        if let (Some(generator), Some(current_number)) = (store.key_generator.as_mut(), persisted_store.key_generator) {
            generator.set(current_number);
        }
        for index in persisted_store.indexes {
            store.indexes.push(Index::new(
                index.id,
                index.name,
                index.key_path,
                index.unique,
                index.multi_entry,
            ));
        }
        database.object_stores.push(store);
    }
    Some(database)
}

fn record_write(store: &ObjectStore, key: &OrderedKey) -> Option<Write> {
    Some(match store.records.get_key_value(key) {
        // NB: The key that the store holds is the one to persist: An equal key can differ in its bytes (0 and -0).
        Some((stored_key, value)) => Write::Record {
            store: store.id,
            key: encode(stored_key.key().as_ref())?,
            // NB: This reads a value that is only in the profile before any of the writes replaces its row.
            value: value.read().ok()?,
            index_keys: encode(
                &store
                    .index_keys_by_id(stored_key)
                    .into_iter()
                    .map(|(index, keys)| PersistedIndexKeys { index, keys })
                    .collect::<Vec<_>>(),
            )?,
        },
        None => Write::DeleteRecord {
            store: store.id,
            key: encode(key.key().as_ref())?,
        },
    })
}

fn touched_record_writes(
    database: &Database,
    undo: &[Undo],
    skip_stores: &HashSet<u64>,
    writes: &mut Vec<Write>,
) -> Option<()> {
    let mut seen: BTreeSet<(u64, OrderedKey)> = BTreeSet::new();
    for entry in undo {
        let Undo::Record { store_id, key, .. } = entry else {
            continue;
        };
        if skip_stores.contains(store_id) || !seen.insert((*store_id, key.clone())) {
            continue;
        }
        if let Some(store) = database.object_stores.iter().find(|store| store.id == *store_id) {
            // NB: The first undo entry of a key holds the key as it was before, if the record existed. An equal key
            //     can differ in its bytes (0 and -0), so a record that's now under the other one leaves its old row.
            let old_key = encode(key.key().as_ref())?;
            if let Some((stored_key, _)) = store.records.get_key_value(key)
                && encode(stored_key.key().as_ref())? != old_key
            {
                writes.push(Write::DeleteRecord {
                    store: store.id,
                    key: old_key,
                });
            }
            writes.push(record_write(store, key)?);
        }
    }
    Some(())
}

impl Backend {
    pub(super) fn load_storage_key(&mut self, storage_key: &str) {
        if self.loaded.contains(storage_key) {
            return;
        }
        let Some(persistence) = self.persistence.clone() else {
            self.loaded.insert(storage_key.to_owned());
            return;
        };
        let mut databases: Vec<(Vec<u8>, Database)> = Vec::new();
        let mut unreadable: Vec<Name> = Vec::new();
        let mut records: Vec<LoadedRecord> = Vec::new();
        let mut broken: HashSet<Vec<u8>> = HashSet::new();
        let shared_storage_key: Rc<str> = storage_key.into();
        let mut shared_names: HashMap<Vec<u8>, Rc<[u8]>> = HashMap::new();
        let loaded = persistence.borrow_mut().load(
            storage_key,
            LARGEST_VALUE_IN_MEMORY,
            &mut |name, metadata| {
                let Some(name_value) = decode::<Name>(name) else {
                    return;
                };
                match database_from_metadata(name_value.clone(), metadata) {
                    Some(database) => databases.push((name.to_vec(), database)),
                    // NB: A database that another version of Ladybird wrote, in a format this one can't read, stays
                    //     where it is: Opening it fails, so nothing here replaces it, though deleting it removes its rows.
                    None => unreadable.push(name_value),
                }
            },
            &mut |database, store, key, value, index_keys| {
                let row_key = key;
                let (Some(key), Some(index_keys)) = (decode::<Key>(key), decode::<Vec<PersistedIndexKeys>>(index_keys))
                else {
                    // NB: A database missing a record it has in the profile would replace the record's row on its
                    //     next write, so it's left alone like one whose shape can't be read.
                    broken.insert(database.to_vec());
                    return;
                };
                let index_keys = index_keys.into_iter().map(|entry| (entry.index, entry.keys)).collect();
                let value = match value {
                    RowValue::Bytes(bytes) => StoredValue::InMemory(Rc::new(bytes.to_vec())),
                    RowValue::Length(length) => StoredValue::InProfile(Rc::new(ProfileValue {
                        persistence: Rc::clone(&persistence),
                        storage_key: Rc::clone(&shared_storage_key),
                        database: Rc::clone(
                            shared_names
                                .entry(database.to_vec())
                                .or_insert_with(|| Rc::from(database)),
                        ),
                        store,
                        key: row_key.to_vec(),
                        length,
                    })),
                };
                records.push(LoadedRecord {
                    database: database.to_vec(),
                    store,
                    key,
                    value,
                    index_keys,
                });
            },
        );
        if !loaded {
            // NB: Nothing of the storage key's databases may change while the profile has rows this didn't read. The
            //     next client for the storage key tries again.
            self.unavailable.insert(storage_key.to_owned());
            return;
        }
        self.loaded.insert(storage_key.to_owned());
        self.unavailable.remove(storage_key);
        databases.retain(|(name, database)| {
            if broken.contains(name) {
                unreadable.push(database.name.clone());
                return false;
            }
            true
        });

        let mut by_name: HashMap<Vec<u8>, usize> = HashMap::new();
        for (position, (name, _)) in databases.iter().enumerate() {
            by_name.insert(name.clone(), position);
        }
        for record in records {
            let Some(position) = by_name.get(&record.database) else {
                continue;
            };
            let database = &mut databases[*position].1;
            if let Some(store) = database.object_stores.iter_mut().find(|store| store.id == record.store) {
                store.load_record(record.key, record.value, record.index_keys);
            }
        }
        self.databases
            .entry(storage_key.to_owned())
            .or_default()
            .extend(databases.into_iter().map(|(_, database)| database));
        self.unreadable
            .extend(unreadable.into_iter().map(|name| (storage_key.to_owned(), name)));
    }

    /// Hands the writes to the persistence, and returns whether they were made: always, without a persistence.
    fn persist(&mut self, storage_key: &str, database: &Name, writes: Vec<Write>, durable: bool) -> bool {
        if writes.is_empty() {
            return true;
        }
        let Some(database) = encode(database) else {
            return false;
        };
        match self.persistence.as_ref() {
            Some(persistence) => persistence.borrow_mut().write(storage_key, &database, writes, durable),
            None => true,
        }
    }

    pub(super) fn persist_commit(&mut self, transaction: &Transaction) -> bool {
        if self.persistence.is_none() || transaction.mode == super::Mode::ReadOnly {
            return true;
        }
        let Some(database) = self.database(&transaction.storage_key, &transaction.database) else {
            return true;
        };
        // NB: Another transaction that's under way may have moved a key generator of an object store outside this
        //     one's scope; what's written is the number it had before, which its first undo entry for it holds.
        let mut committed: HashMap<Name, u64> = HashMap::new();
        for id in &database.transactions {
            let Some(other) = self.transactions.get(id) else {
                continue;
            };
            for undo in &other.undo {
                if let Undo::KeyGenerator { store, current_number } = undo {
                    committed.entry(store.clone()).or_insert(*current_number);
                }
            }
        }
        let Some(writes) = Self::commit_writes(database, transaction, &committed) else {
            return false;
        };
        let (storage_key, name) = (transaction.storage_key.clone(), transaction.database.clone());
        if !self.persist(&storage_key, &name, writes, transaction.strict) {
            return false;
        }
        self.leave_large_values_in_profile(transaction);
        true
    }

    /// Lets go of the large values that a transaction wrote, now that the profile has them.
    fn leave_large_values_in_profile(&mut self, transaction: &Transaction) {
        let (Some(persistence), Some(database_name)) = (self.persistence.clone(), encode(&transaction.database)) else {
            return;
        };
        let storage_key: Rc<str> = transaction.storage_key.as_str().into();
        let database_name: Rc<[u8]> = database_name.into();
        let value_in_profile = |store: u64, key: &OrderedKey, length: usize| {
            Some(ProfileValue {
                persistence: Rc::clone(&persistence),
                storage_key: Rc::clone(&storage_key),
                database: Rc::clone(&database_name),
                store,
                key: encode(key.key().as_ref())?,
                length,
            })
        };
        let Some(database) = self.database_mut(&transaction.storage_key, &transaction.database) else {
            return;
        };
        for undo in &transaction.undo {
            if let Undo::Record { store_id, key, .. } = undo
                && let Some(store) = database.object_stores.iter_mut().find(|store| store.id == *store_id)
            {
                store.leave_large_value_in_profile(key, value_in_profile);
            }
        }
    }

    fn commit_writes(
        database: &Database,
        transaction: &Transaction,
        committed: &HashMap<Name, u64>,
    ) -> Option<Vec<Write>> {
        let mut writes = Vec::new();
        let moved_a_key_generator = transaction
            .undo
            .iter()
            .any(|undo| matches!(undo, Undo::KeyGenerator { .. }));
        if transaction.snapshot.is_some() || moved_a_key_generator {
            writes.push(Write::Metadata(metadata_of(database, committed)?));
        }
        let mut rewritten: HashSet<u64> = HashSet::new();
        if let Some(snapshot) = &transaction.snapshot {
            // NB: An upgrade can create, delete and rename object stores and indexes. An object store that's new, or
            //     whose set of indexes changed, gets all of its rows again, since its records' index keys changed.
            for store in &database.object_stores {
                let before = snapshot.object_stores.iter().find(|before| before.id == store.id);
                let same_indexes = before.is_some_and(|before| {
                    let ids = |store: &ObjectStore| store.indexes.iter().map(|index| index.id).collect::<HashSet<_>>();
                    ids(before) == ids(store)
                });
                if same_indexes {
                    continue;
                }
                rewritten.insert(store.id);
                writes.push(Write::DeleteStore(store.id));
                for key in store.records.keys() {
                    writes.push(record_write(store, key)?);
                }
            }
            for before in &snapshot.object_stores {
                if !database.object_stores.iter().any(|store| store.id == before.id) {
                    rewritten.insert(before.id);
                    writes.push(Write::DeleteStore(before.id));
                }
            }
        }
        touched_record_writes(database, &transaction.undo, &rewritten, &mut writes)?;
        Some(writes)
    }

    pub(super) fn persist_records(&mut self, storage_key: &str, name: &Name, undo: &[Undo]) -> bool {
        if self.persistence.is_none() {
            return true;
        }
        let Some(database) = self.database(storage_key, name) else {
            return true;
        };
        let mut writes = Vec::new();
        if touched_record_writes(database, undo, &HashSet::new(), &mut writes).is_none() {
            return false;
        }
        self.persist(storage_key, name, writes, false)
    }

    pub(super) fn persist_deletion(&mut self, storage_key: &str, name: &Name) -> bool {
        self.persist(storage_key, name, vec![Write::DeleteDatabase], false)
    }
}
