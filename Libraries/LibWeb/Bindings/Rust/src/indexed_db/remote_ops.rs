/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use ak::Utf16String;

use libjs_rust::api::{Array, Gc, Must, PropertyKey, Realm, Value, Vm};
use libwebcommon_rust::indexed_db::Name;
use libwebcommon_rust::indexed_db::backend::cursor::{Direction, FoundRecord, Source};
use libwebcommon_rust::indexed_db::backend::store::{GENERATED_KEY_PLACEHOLDER, IndexKeys, NamedIndexKeys};
use libwebcommon_rust::indexed_db::backend::{IndexKeyEntry, OperationResult, Retrieve};
use libwebcommon_rust::indexed_db::key_range::KeyRange;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::indexed_db::idb_cursor::{AnyIDBCursor, IDBCursorDirection, IteratedRecord};
use crate::indexed_db::idb_key_range::IDBKeyRange;
use crate::indexed_db::idb_object_store::idb_cursor_result;
use crate::indexed_db::idb_record::{IDBRecord, StorageSerializationRecord};
use crate::indexed_db::internal::algorithms::{
    KeyPath, RecordKind, RecordSource, check_that_a_key_could_be_injected_into_a_value, convert_a_key_to_a_value,
    deserialize_a_stored_record, extract_a_key_from_a_value_using_a_key_path,
    inject_a_key_into_a_value_using_a_key_path,
};
use crate::indexed_db::internal::function::{Conversion, NoCells, create_conversion};
use crate::indexed_db::internal::index::IndexRef;
use crate::indexed_db::internal::key::{Key, KeyType};
use crate::indexed_db::internal::object_store::ObjectStoreRef;
use crate::indexed_db::remote::name_from;

pub(crate) fn backend_range(range: &IDBKeyRange) -> KeyRange {
    KeyRange {
        lower: range.lower_key().map(|key| key.as_ref().clone()),
        upper: range.upper_key().map(|key| key.as_ref().clone()),
        lower_open: range.is_lower_open(),
        upper_open: range.is_upper_open(),
    }
}

pub(crate) fn store_source(store: ObjectStoreRef) -> Source {
    Source::ObjectStore(name_from(&store.name()))
}

pub(crate) fn index_source(index: IndexRef) -> Source {
    Source::Index {
        store: name_from(&index.object_store().name()),
        index: name_from(&index.name()),
    }
}

pub(crate) fn backend_direction(direction: IDBCursorDirection) -> Direction {
    match direction {
        IDBCursorDirection::Next => Direction::Next,
        IDBCursorDirection::Nextunique => Direction::NextUnique,
        IDBCursorDirection::Prev => Direction::Prev,
        IDBCursorDirection::Prevunique => Direction::PrevUnique,
    }
}

pub(crate) fn backend_retrieve(kind: RecordKind) -> Retrieve {
    match kind {
        RecordKind::Key => Retrieve::Keys,
        RecordKind::Value => Retrieve::Values,
        RecordKind::Record => Retrieve::Records,
    }
}

// https://w3c.github.io/IndexedDB/#store-a-record-into-an-object-store
// NB: The backend generates keys, checks constraints and stores records in steps 1 to 4 and 5.3 to 6.
pub(crate) fn index_keys_of(
    cx: &BrandedCallContext<'_>,
    store: ObjectStoreRef,
    value: Value,
    key_is_generated: bool,
) -> Vec<NamedIndexKeys> {
    let vm = cx.vm();

    // NB: The serialized value excludes the placeholder; the backend replaces it only in index keys.
    // AD-HOC: The spec injects the key before it extracts the index keys, so another key path reaches the key too
    //         where the value holds one object at both. For web compatibility, such an index key is extracted as if
    //         the key weren't there, so the record has none. Injecting a second, different placeholder shows which
    //         index keys the injection reached.
    let injected_at = if key_is_generated
        && store.uses_inline_keys()
        && let Some(key_path) = store.key_path()
        && check_that_a_key_could_be_injected_into_a_value(cx, value, key_path)
    {
        Some(key_path)
    } else {
        None
    };
    let inject = |bytes: &[u8]| {
        if let Some(key_path) = injected_at {
            inject_a_key_into_a_value_using_a_key_path(cx, value, &Key::create_binary(bytes.to_vec()), key_path);
        }
    };
    // 5. For each index which references store:
    let extract_all = || -> Vec<(Name, Vec<Key>)> {
        store
            .indexes(vm)
            .values()
            .iter()
            .map(|index| {
                // 5.1. Let index key be the result of extracting a key from a value using a key path with value,
                //      index’s key path, and index’s multiEntry flag.
                // 5.2. If index key is an exception, or invalid, or failure, take no further actions for index, and
                //      continue these steps for the next index.
                let keys =
                    match extract_a_key_from_a_value_using_a_key_path(cx, value, index.key_path(), index.multi_entry())
                    {
                        // NB: The backend stores these keys in steps 5.5 and 5.6.
                        Ok(Ok(key)) if !key.is_invalid() => {
                            if index.multi_entry() && key.r#type() == KeyType::Array {
                                key.subkeys().iter().map(|subkey| subkey.as_ref().clone()).collect()
                            } else {
                                vec![key.as_ref().clone()]
                            }
                        }
                        _ => Vec::new(),
                    };
                (name_from(&index.name()), keys)
            })
            .collect()
    };

    inject(GENERATED_KEY_PLACEHOLDER);
    let entries = extract_all();
    let probes = match injected_at {
        Some(_) => {
            inject(OTHER_GENERATED_KEY_PLACEHOLDER);
            extract_all()
        }
        None => Vec::new(),
    };
    let store_key_path = match injected_at {
        Some(KeyPath::String(path)) => Some(path),
        _ => None,
    };
    let indexes = store.indexes(vm);
    entries
        .into_iter()
        .enumerate()
        .map(|(position, (index, keys))| {
            let reached_elsewhere = probes.get(position).is_some_and(|(_, probe_keys)| {
                injection_reached_elsewhere(indexes.values()[position].key_path(), store_key_path, &keys, probe_keys)
            });
            NamedIndexKeys {
                index,
                keys: IndexKeys::Keys(if reached_elsewhere { Vec::new() } else { keys }),
            }
        })
        .collect()
}

/// A second key to inject in place of the generated one, which shows where an index key holds the injected key.
const OTHER_GENERATED_KEY_PLACEHOLDER: &[u8] = b"\xff\xfe\x00Ladybird generated key probe\x00\xfe\xff";

/// Detects indirect injection through aliases or derived properties such as byteLength.
fn injection_reached_elsewhere(
    index_key_path: &KeyPath,
    store_key_path: Option<&Utf16String>,
    keys: &[Key],
    probe_keys: &[Key],
) -> bool {
    if keys.len() != probe_keys.len() {
        return true;
    }
    match index_key_path {
        KeyPath::String(path) => {
            Some(path) != store_key_path && keys.iter().zip(probe_keys).any(|(key, probe)| !Key::equals(key, probe))
        }
        KeyPath::Sequence(paths) => keys.iter().zip(probe_keys).any(|(key, probe)| {
            if key.r#type() != KeyType::Array
                || probe.r#type() != KeyType::Array
                || key.subkeys().len() != probe.subkeys().len()
            {
                return !Key::equals(key, probe);
            }
            key.subkeys()
                .iter()
                .zip(probe.subkeys())
                .zip(paths)
                .any(|((subkey, probe_subkey), path)| {
                    Some(path) != store_key_path && !Key::equals(subkey, probe_subkey)
                })
        }),
    }
}

/// Deserializes the value and injects a generated key, which the backend can't put into the serialized value.
pub(crate) fn read_record_value(
    cx: &BrandedCallContext<'_>,
    store: ObjectStoreRef,
    record: &FoundRecord,
) -> WebIdlResult<Value> {
    let serialized: StorageSerializationRecord = Rc::from(record.value.as_deref().unwrap_or_default());
    let value = deserialize_a_stored_record(cx, &serialized)?;
    if store.uses_inline_keys()
        && store.uses_a_key_generator()
        && let Some(key_path) = store.key_path()
    {
        inject_a_generated_key(cx, value, key_path, &record.primary_key);
    }
    Ok(value)
}

/// Gives the value of a record of an object store with a key generator and in-line keys the key the backend generated
/// for it, unless it has a key at the key path already, which means it wasn't given a generated one.
pub(crate) fn inject_a_generated_key(cx: &BrandedCallContext<'_>, value: Value, key_path: &KeyPath, primary_key: &Key) {
    let has_key = matches!(
        extract_a_key_from_a_value_using_a_key_path(cx, value, key_path, false),
        Ok(Ok(key)) if !key.is_invalid()
    );
    if !has_key && check_that_a_key_could_be_injected_into_a_value(cx, value, key_path) {
        // https://w3c.github.io/IndexedDB/#store-a-record-into-an-object-store
        // 1.1.3. If store also uses in-line keys, then run inject a key into a value using a key path with value,
        //        key and store’s key path.
        inject_a_key_into_a_value_using_a_key_path(cx, value, &Rc::new(primary_key.clone()), key_path);
    }
}

fn in_realm<R>(vm: &Vm, realm: Gc<Realm>, steps: impl FnOnce(&BrandedCallContext<'_>) -> R) -> R {
    with_temporary_execution_context_and_callbacks(realm, || with_call_context(vm, realm, |cx| steps(cx)))
}

// https://w3c.github.io/IndexedDB/#delete-records-from-an-object-store
// https://w3c.github.io/IndexedDB/#clear-an-object-store
pub(crate) fn undefined_conversion(vm: &Vm) -> Conversion {
    // NB: The backend removes the records in steps 1 and 2.
    // 3. Return undefined.
    create_conversion(vm, (), |_, (), _| Ok(Value::UNDEFINED))
}

// https://w3c.github.io/IndexedDB/#count-the-records-in-a-range
// NB: The backend counts the records and returns count in steps 1 and 2.
pub(crate) fn count_conversion(vm: &Vm) -> Conversion {
    create_conversion(vm, (), |_, (), result| match result {
        #[allow(clippy::cast_precision_loss, reason = "a count of records fits a double")]
        OperationResult::Count(count) => Ok(Value::from_f64(count as f64)),
        _ => Ok(Value::UNDEFINED),
    })
}

// https://w3c.github.io/IndexedDB/#retrieve-a-key-from-an-object-store
// https://w3c.github.io/IndexedDB/#retrieve-a-value-from-an-index
// NB: The backend finds the first record in step 1; put() and add() instead supply the key returned by storage.
pub(crate) fn key_conversion(vm: &Vm, realm: Gc<Realm>) -> Conversion {
    create_conversion(vm, realm, |vm, &realm, result| {
        let key = match result {
            OperationResult::Key(key) => Some(key),
            OperationResult::OptionalKey(key) => key,
            _ => None,
        };
        // https://w3c.github.io/IndexedDB/#retrieve-a-key-from-an-object-store
        // 2. If record was not found, return undefined.
        // 3. Return the result of converting a key to a value with record’s key.
        // https://w3c.github.io/IndexedDB/#retrieve-a-value-from-an-index
        // 2. If record was not found, return undefined.
        // 3. Return the result of converting a key to a value with record’s value.
        Ok(match key {
            Some(key) => in_realm(vm, realm, |cx| {
                cx.with_brand(|cx| convert_a_key_to_a_value(cx, &Rc::new(key)))
            }),
            None => Value::UNDEFINED,
        })
    })
}

// https://w3c.github.io/IndexedDB/#retrieve-a-value-from-an-object-store
// https://w3c.github.io/IndexedDB/#retrieve-a-referenced-value-from-an-index
// NB: The backend selects the record and serialized value in steps 1 and 3.
pub(crate) fn value_conversion(vm: &Vm, realm: Gc<Realm>, store: ObjectStoreRef) -> Conversion {
    // 2. If record was not found, return undefined.
    // 4. Return ! StructuredDeserialize(serialized, targetRealm).
    create_conversion(vm, (realm, store), |vm, &(realm, store), result| match result {
        OperationResult::Value(Some(record)) => in_realm(vm, realm, |cx| {
            cx.with_brand(|cx| read_record_value(cx, store, &record))
        }),
        _ => Ok(Value::UNDEFINED),
    })
}

// https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
// https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
// NB: The backend selects records in object store steps 1 to 4 or index steps 1 to 3.
pub(crate) fn records_conversion(
    vm: &Vm,
    realm: Gc<Realm>,
    store: ObjectStoreRef,
    kind: RecordKind,
    from_index: bool,
) -> Conversion {
    create_conversion(
        vm,
        (realm, store, NoCells((kind, from_index))),
        |vm, &(realm, store, NoCells((kind, from_index))), result| {
            let OperationResult::Records(records) = result else {
                return Ok(Value::UNDEFINED);
            };
            in_realm(vm, realm, |cx| {
                // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
                // 5. Let list be an empty list.
                // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
                // 4. Let list be an empty list.
                let list = Array::create(vm, realm, records.len() as u64, None).must();
                // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
                // 6. For each record of records, switching on kind:
                // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
                // 5. For each record of records, switching on kind:
                for (position, record) in records.iter().enumerate() {
                    let property_key = PropertyKey::from_number(position as u64);
                    let entry = match kind {
                        RecordKind::Key => {
                            // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
                            // 6.1 ("key"): Let key be the result of converting a key to a value with record’s key.
                            // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
                            // 5.1 ("key"): Let key be the result of converting a key to a value with record’s value.
                            let key = if from_index { &record.primary_key } else { &record.key };
                            cx.with_brand(|cx| convert_a_key_to_a_value(cx, &Rc::new(key.clone())))
                        }
                        // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
                        // 6.1 ("value"): Let serialized be record’s value.
                        // 6.2 ("value"): Let value be ! StructuredDeserialize(serialized, targetRealm).
                        // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
                        // 5.1 ("value"): Let serialized be record’s referenced value.
                        // 5.2 ("value"): Let value be ! StructuredDeserialize(serialized, targetRealm).
                        RecordKind::Value => cx.with_brand(|cx| read_record_value(cx, store, record))?,
                        RecordKind::Record => {
                            // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
                            // 6.1 ("record"): Let key be the record’s key.
                            // 6.2 ("record"): Let serialized be record’s value.
                            // 6.3 ("record"): Let value be ! StructuredDeserialize(serialized, targetRealm).
                            // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
                            // 5.1 ("record"): Let index key be the record’s key.
                            // 5.2 ("record"): Let key be the record’s value.
                            // 5.3 ("record"): Let serialized be record’s referenced value.
                            // 5.4 ("record"): Let value be ! StructuredDeserialize(serialized, targetRealm).
                            let value = cx.with_brand(|cx| read_record_value(cx, store, record))?;
                            // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
                            // 6.4 ("record"): Let recordSnapshot be a new record snapshot with its key set to key,
                            //                 value set to value, and primary key set to key.
                            // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
                            // 5.5 ("record"): Let recordSnapshot be a new record snapshot with its key set to index
                            //                 key, value set to value, and primary key set to key.
                            cx.with_brand(|cx| {
                                IDBRecord::create(
                                    vm,
                                    Rc::new(record.key.clone()),
                                    value.into(),
                                    Rc::new(record.primary_key.clone()),
                                )
                                .to_js(cx)
                            })?
                        }
                    };
                    // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
                    // 6.2 ("key"): Append key to list.
                    // 6.3 ("value"): Append value to list.
                    // 6.5 ("record"): Append recordSnapshot to list.
                    // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
                    // 5.2 ("key"): Append key to list.
                    // 5.3 ("value"): Append value to list.
                    // 5.6 ("record"): Append recordSnapshot to list.
                    list.create_data_property_or_throw(vm, &property_key, entry).must();
                }
                // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store
                // 7. Return list.
                // https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index
                // 6. Return list.
                Ok(Value::from_object(list))
            })
        },
    )
}

pub(crate) fn backend_key(key: &Rc<Key>) -> Key {
    key.as_ref().clone()
}

// https://w3c.github.io/IndexedDB/#iterate-a-cursor
// NB: The backend selects records in steps 1 to 11 and 13.1; the agent applies the state changes of step 9.2.
pub(crate) fn cursor_conversion(vm: &Vm, realm: Gc<Realm>, cursor: AnyIDBCursor) -> Conversion {
    create_conversion(vm, (realm, cursor), |vm, &(realm, cursor), result| {
        let OperationResult::Cursor(found) = result else {
            return Ok(Value::UNDEFINED);
        };
        let source_is_index = matches!(cursor.internal_source(), RecordSource::Index(_));
        in_realm(vm, realm, |cx| {
            // 9.2. If found record is not defined, then:
            let Some(record) = found else {
                cursor.set_found(None, None);

                // 9.2.4. Return null.
                return Ok(cx.with_brand(|cx| idb_cursor_result(cx, None)));
            };
            // 13. If cursor’s key only flag is false, then:
            // 13.2. Set cursor’s value to ! StructuredDeserialize(serialized, targetRealm)
            // NB: The deserialized value is applied in take_on_found_record().
            let value = if cursor.key_only() {
                None
            } else {
                Some(cx.with_brand(|cx| read_record_value(cx, cursor.effective_object_store(), &record))?)
            };
            cursor.set_found(
                Some(IteratedRecord {
                    key: Rc::new(record.key.clone()),
                    object_store_position: source_is_index.then(|| Rc::new(record.primary_key.clone())),
                }),
                value,
            );

            // 15. Return cursor.
            Ok(cx.with_brand(|cx| idb_cursor_result(cx, Some(cursor))))
        })
    })
}

pub(crate) struct IndexKeyEntryOf;

impl IndexKeyEntryOf {
    pub(crate) fn entry(
        cx: &BrandedCallContext<'_>,
        index: IndexRef,
        value: Value,
        primary_key: &Key,
    ) -> IndexKeyEntry {
        let keys = match extract_a_key_from_a_value_using_a_key_path(cx, value, index.key_path(), index.multi_entry()) {
            Ok(Ok(key)) if !key.is_invalid() => {
                if index.multi_entry() && key.r#type() == KeyType::Array {
                    key.subkeys().iter().map(|subkey| subkey.as_ref().clone()).collect()
                } else {
                    vec![key.as_ref().clone()]
                }
            }
            _ => Vec::new(),
        };
        IndexKeyEntry {
            primary_key: primary_key.clone(),
            keys,
        }
    }
}
