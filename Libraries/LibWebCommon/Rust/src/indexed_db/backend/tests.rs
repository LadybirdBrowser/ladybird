/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::indexed_db::backend::store::{self, IndexKeys};

const STORAGE_KEY: &str = "origin";

fn name(value: &str) -> Name {
    Name::from(value)
}

fn number(value: f64) -> Key {
    Key::create_number(value).as_ref().clone()
}

fn string(value: &str) -> Key {
    Key::create_string(ak::Utf16String::from_utf8(value)).as_ref().clone()
}

fn value(bytes: &[u8]) -> Vec<u8> {
    bytes.to_vec()
}

fn numbers(records: &[FoundRecord]) -> Vec<f64> {
    records
        .iter()
        .map(|record| record.primary_key.value_as_double())
        .collect()
}

struct Harness {
    backend: Backend,
    next_request: RequestId,
    next_client: ClientId,
}

impl Harness {
    fn new() -> Self {
        Self::with_backend(Backend::new())
    }

    fn with_backend(backend: Backend) -> Self {
        Self {
            backend,
            next_request: 0,
            next_client: 0,
        }
    }

    fn client(&mut self) -> ClientId {
        self.client_of(STORAGE_KEY)
    }

    fn client_of(&mut self, storage_key: &str) -> ClientId {
        self.next_client += 1;
        self.backend.connect_client(self.next_client, storage_key.to_owned());
        self.next_client
    }

    fn request(&mut self) -> RequestId {
        self.next_request += 1;
        self.next_request
    }

    fn events(&mut self) -> Vec<(ClientId, Event)> {
        self.backend.take_events()
    }

    fn open(
        &mut self,
        client: ClientId,
        database: &str,
        version: Option<u64>,
    ) -> (ConnectionId, Option<TransactionId>) {
        let request = self.request();
        self.backend.handle(
            client,
            Request::Open {
                request,
                name: name(database),
                version,
            },
        );
        for (target, event) in self.events() {
            assert_eq!(target, client);
            match event {
                Event::UpgradeNeeded {
                    connection,
                    transaction,
                    ..
                } => return (connection, Some(transaction)),
                Event::OpenSucceeded { connection, .. } => {
                    self.backend.handle(client, Request::OpenHandled { request });
                    return (connection, None);
                }
                _ => {}
            }
        }
        panic!("the open request neither upgraded nor succeeded");
    }

    fn operation(
        &mut self,
        client: ClientId,
        transaction: TransactionId,
        operation: Operation,
    ) -> Result<OperationResult, Error> {
        let request = self.request();
        self.backend.handle(
            client,
            Request::Operation {
                transaction,
                request,
                operation,
            },
        );
        for (target, event) in self.events() {
            match event {
                Event::OperationSucceeded {
                    transaction: answered,
                    request: id,
                    result,
                } if id == request && target == client && answered == transaction => return Ok(result),
                Event::OperationFailed {
                    transaction: answered,
                    request: id,
                    error,
                } if id == request && target == client && answered == transaction => return Err(error),
                _ => {}
            }
        }
        panic!("the operation got no answer");
    }

    fn commit(&mut self, client: ClientId, transaction: TransactionId) -> Vec<(ClientId, Event)> {
        self.backend.handle(client, Request::Commit { transaction });
        let events = self.events();
        for (target, event) in &events {
            if let Event::OpenSucceeded { request, .. } = event {
                self.backend.handle(*target, Request::OpenHandled { request: *request });
            }
        }
        events
    }

    fn create_store(&mut self, client: ClientId, transaction: TransactionId, store: &str, auto_increment: bool) {
        self.operation(
            client,
            transaction,
            Operation::CreateObjectStore {
                name: name(store),
                key_path: None,
                auto_increment,
            },
        )
        .unwrap();
    }

    fn put(
        &mut self,
        client: ClientId,
        transaction: TransactionId,
        store: &str,
        key: Option<Key>,
        bytes: &[u8],
    ) -> Result<Key, Error> {
        match self.operation(
            client,
            transaction,
            Operation::Put {
                store: name(store),
                value: value(bytes).into(),
                key,
                index_keys: Vec::new(),
                no_overwrite: false,
            },
        )? {
            OperationResult::Key(key) => Ok(key),
            _ => panic!("a put returns a key"),
        }
    }

    fn get(&mut self, client: ClientId, transaction: TransactionId, store: &str, key: Key) -> Option<Vec<u8>> {
        match self
            .operation(
                client,
                transaction,
                Operation::Get {
                    source: Source::ObjectStore(name(store)),
                    range: KeyRange::only(key),
                },
            )
            .unwrap()
        {
            OperationResult::Value(record) => record.map(|record| record.value.unwrap()),
            _ => panic!("a get returns a value"),
        }
    }

    fn transaction(
        &mut self,
        client: ClientId,
        connection: ConnectionId,
        id: TransactionId,
        scope: &[&str],
        mode: Mode,
    ) {
        self.backend.handle(
            client,
            Request::CreateTransaction {
                connection,
                transaction: id,
                scope: scope.iter().map(|store| name(store)).collect(),
                mode,
                strict: false,
            },
        );
    }

    fn database_with_records(&mut self, client: ClientId, records: &[(f64, &[u8])]) -> ConnectionId {
        let (connection, upgrade) = self.open(client, "db", Some(1));
        let upgrade = upgrade.unwrap();
        self.create_store(client, upgrade, "store", false);
        for (key, bytes) in records {
            self.put(client, upgrade, "store", Some(number(*key)), bytes).unwrap();
        }
        self.commit(client, upgrade);
        connection
    }
}

#[test]
fn a_second_client_sees_what_the_first_one_stored() {
    let mut harness = Harness::new();
    let first = harness.client();
    let connection = harness.database_with_records(first, &[(1.0, b"one")]);
    harness.backend.handle(first, Request::Close { connection });

    let second = harness.client();
    let (connection, upgrade) = harness.open(second, "db", None);
    assert!(upgrade.is_none());
    harness.transaction(second, connection, 1, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(second, 1, "store", number(1.0)), Some(b"one".to_vec()));
}

#[test]
fn a_storage_key_does_not_see_another_ones_databases() {
    let mut harness = Harness::new();
    let first = harness.client();
    harness.database_with_records(first, &[(1.0, b"one")]);

    let other = harness.client_of("other");
    let (_, upgrade) = harness.open(other, "db", None);
    assert!(upgrade.is_some(), "the other storage key gets a new database");
}

#[test]
fn opening_with_a_lower_version_fails() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(2));
    harness.commit(client, upgrade.unwrap());

    let request = harness.request();
    harness.backend.handle(
        client,
        Request::Open {
            request,
            name: name("db"),
            version: Some(1),
        },
    );
    let events = harness.events();
    assert!(matches!(
        &events[..],
        [(_, Event::OpenFailed { error, .. })] if error.kind == ErrorKind::Version
    ));
}

#[test]
fn an_aborted_first_upgrade_leaves_no_database() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    harness.backend.handle(
        client,
        Request::Abort {
            transaction: upgrade.unwrap(),
        },
    );
    let events = harness.events();
    assert!(
        events
            .iter()
            .any(|(_, event)| matches!(event, Event::TransactionAborted { .. }))
    );
    let Some(open) = events.iter().find_map(|(_, event)| match event {
        Event::OpenFailed { request, error } if error.kind == ErrorKind::Abort => Some(*request),
        _ => None,
    }) else {
        panic!("the open request fails");
    };
    harness.backend.handle(client, Request::OpenHandled { request: open });

    let request = harness.request();
    harness.backend.handle(client, Request::Databases { request });
    assert!(matches!(&harness.events()[..], [(_, Event::DatabasesListed { databases, .. })] if databases.is_empty()));
}

#[test]
fn an_aborted_upgrade_puts_the_version_and_the_stores_back() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"one")]);
    harness.backend.handle(client, Request::Close { connection });

    let (_, upgrade) = harness.open(client, "db", Some(2));
    let upgrade = upgrade.unwrap();
    harness
        .operation(client, upgrade, Operation::DeleteObjectStore { name: name("store") })
        .unwrap();
    harness.backend.handle(client, Request::Abort { transaction: upgrade });
    for (_, event) in harness.events() {
        if let Event::OpenFailed { request, .. } = event {
            harness.backend.handle(client, Request::OpenHandled { request });
        }
    }

    let (connection, upgrade) = harness.open(client, "db", Some(1));
    assert!(upgrade.is_none());
    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 1, "store", number(1.0)), Some(b"one".to_vec()));
}

#[test]
fn an_upgrade_waits_for_other_connections_and_reports_blocked() {
    let mut harness = Harness::new();
    let first = harness.client();
    let old_connection = harness.database_with_records(first, &[]);

    let second = harness.client();
    let request = harness.request();
    harness.backend.handle(
        second,
        Request::Open {
            request,
            name: name("db"),
            version: Some(2),
        },
    );
    let events = harness.events();
    assert!(matches!(
        &events[..],
        [(target, Event::VersionChange { old_version: 1, new_version: Some(2), .. })] if *target == first
    ));

    harness.backend.handle(
        first,
        Request::VersionChangeHandled {
            connection: old_connection,
        },
    );
    let events = harness.events();
    assert!(matches!(
        &events[..],
        [(target, Event::Blocked { old_version: 1, new_version: Some(2), .. })] if *target == second
    ));

    harness.backend.handle(
        first,
        Request::Close {
            connection: old_connection,
        },
    );
    let events = harness.events();
    assert!(matches!(&events[..], [(target, Event::UpgradeNeeded { old_version: 1, .. })] if *target == second));
}

#[test]
fn deleting_a_database_waits_for_its_connections() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"one")]);

    let request = harness.request();
    harness.backend.handle(
        client,
        Request::DeleteDatabase {
            request,
            name: name("db"),
        },
    );
    assert!(matches!(
        &harness.events()[..],
        [(_, Event::VersionChange { new_version: None, .. })]
    ));
    harness.backend.handle(client, Request::Close { connection });
    harness
        .backend
        .handle(client, Request::VersionChangeHandled { connection });
    assert!(matches!(
        &harness.events()[..],
        [(_, Event::DeleteSucceeded { old_version: 1, .. })]
    ));

    let (_, upgrade) = harness.open(client, "db", None);
    assert!(upgrade.is_some(), "the database is gone");
}

#[test]
fn an_aborted_transaction_puts_records_back() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"one"), (2.0, b"two")]);

    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    harness.put(client, 1, "store", Some(number(1.0)), b"changed").unwrap();
    harness.put(client, 1, "store", Some(number(3.0)), b"three").unwrap();
    harness
        .operation(
            client,
            1,
            Operation::Delete {
                store: name("store"),
                range: KeyRange::only(number(2.0)),
            },
        )
        .unwrap();
    harness.backend.handle(client, Request::Abort { transaction: 1 });
    harness.events();

    harness.transaction(client, connection, 2, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 2, "store", number(1.0)), Some(b"one".to_vec()));
    assert_eq!(harness.get(client, 2, "store", number(2.0)), Some(b"two".to_vec()));
    assert_eq!(harness.get(client, 2, "store", number(3.0)), None);
}

#[test]
fn a_key_generator_counts_on_and_reverts_with_an_abort() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", true);
    assert_eq!(
        harness
            .put(client, upgrade, "store", None, b"a")
            .unwrap()
            .value_as_double(),
        1.0
    );
    assert_eq!(
        harness
            .put(client, upgrade, "store", Some(number(10.5)), b"b")
            .unwrap()
            .value_as_double(),
        10.5
    );
    assert_eq!(
        harness
            .put(client, upgrade, "store", None, b"c")
            .unwrap()
            .value_as_double(),
        11.0
    );
    harness.commit(client, upgrade);

    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    assert_eq!(
        harness.put(client, 1, "store", None, b"d").unwrap().value_as_double(),
        12.0
    );
    harness.backend.handle(client, Request::Abort { transaction: 1 });
    harness.events();

    harness.transaction(client, connection, 2, &["store"], Mode::ReadWrite);
    assert_eq!(
        harness.put(client, 2, "store", None, b"e").unwrap().value_as_double(),
        12.0
    );
}

#[test]
fn a_unique_index_refuses_a_second_record_with_its_key() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", false);
    harness
        .operation(
            client,
            upgrade,
            Operation::CreateIndex {
                store: name("store"),
                name: name("email"),
                key_path: KeyPath::String(name("email")),
                unique: true,
                multi_entry: false,
            },
        )
        .unwrap();
    let put = |key: f64, email: &str| Operation::Put {
        store: name("store"),
        value: value(b"x").into(),
        key: Some(number(key)),
        index_keys: vec![NamedIndexKeys {
            index: name("email"),
            keys: IndexKeys::Keys(vec![string(email)]),
        }],
        no_overwrite: false,
    };
    harness.operation(client, upgrade, put(1.0, "a@x.co")).unwrap();
    harness.operation(client, upgrade, put(1.0, "a@x.co")).unwrap();
    let Err(error) = harness.operation(client, upgrade, put(2.0, "a@x.co")) else {
        panic!("the second record with the index key is refused");
    };
    assert_eq!(error.kind, ErrorKind::Constraint);
    assert_eq!(harness.get(client, upgrade, "store", number(2.0)), None);

    let found = harness
        .operation(
            client,
            upgrade,
            Operation::Get {
                source: Source::Index {
                    store: name("store"),
                    index: name("email"),
                },
                range: KeyRange::only(string("a@x.co")),
            },
        )
        .unwrap();
    assert!(matches!(found, OperationResult::Value(Some(record)) if record.primary_key.value_as_double() == 1.0));
}

#[test]
fn cursors_walk_in_each_direction() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", false);
    harness
        .operation(
            client,
            upgrade,
            Operation::CreateIndex {
                store: name("store"),
                name: name("letter"),
                key_path: KeyPath::String(name("letter")),
                unique: false,
                multi_entry: false,
            },
        )
        .unwrap();
    for (key, letter) in [(1.0, "a"), (2.0, "b"), (3.0, "a"), (4.0, "c"), (5.0, "b")] {
        harness
            .operation(
                client,
                upgrade,
                Operation::Put {
                    store: name("store"),
                    value: value(b"x").into(),
                    key: Some(number(key)),
                    index_keys: vec![NamedIndexKeys {
                        index: name("letter"),
                        keys: IndexKeys::Keys(vec![string(letter)]),
                    }],
                    no_overwrite: false,
                },
            )
            .unwrap();
    }

    let mut walk = |direction: Direction, cursor: CursorId| -> Vec<(String, f64)> {
        let source = Source::Index {
            store: name("store"),
            index: name("letter"),
        };
        let mut seen = Vec::new();
        let mut result = harness
            .operation(
                client,
                upgrade,
                Operation::OpenCursor {
                    cursor,
                    source,
                    range: KeyRange::unbounded(),
                    direction,
                    key_only: false,
                },
            )
            .unwrap();
        loop {
            assert!(seen.len() <= 5, "the walk ends after the store's records");
            let record = match result {
                OperationResult::Cursor(Some(record)) => record,
                OperationResult::Cursor(None) => break,
                _ => panic!("a cursor's iteration finds a record or none"),
            };
            seen.push((
                String::from_utf16_lossy(&record.key.value_as_string().to_utf16()),
                record.primary_key.value_as_double(),
            ));
            result = harness
                .operation(
                    client,
                    upgrade,
                    Operation::IterateCursor {
                        cursor,
                        key: None,
                        primary_key: None,
                        count: 1,
                    },
                )
                .unwrap();
        }
        seen
    };

    let entries = |list: &[(&str, f64)]| {
        list.iter()
            .map(|(letter, key)| ((*letter).to_owned(), *key))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        walk(Direction::Next, 1),
        entries(&[("a", 1.0), ("a", 3.0), ("b", 2.0), ("b", 5.0), ("c", 4.0)])
    );
    assert_eq!(
        walk(Direction::Prev, 2),
        entries(&[("c", 4.0), ("b", 5.0), ("b", 2.0), ("a", 3.0), ("a", 1.0)])
    );
    assert_eq!(
        walk(Direction::NextUnique, 3),
        entries(&[("a", 1.0), ("b", 2.0), ("c", 4.0)])
    );
    assert_eq!(
        walk(Direction::PrevUnique, 4),
        entries(&[("c", 4.0), ("b", 2.0), ("a", 1.0)])
    );
}

#[test]
fn a_cursor_continues_to_a_key_and_advances() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(
        client,
        &[(1.0, b"1"), (2.0, b"2"), (3.0, b"3"), (4.0, b"4"), (5.0, b"5")],
    );
    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    let open = harness
        .operation(
            client,
            1,
            Operation::OpenCursor {
                cursor: 1,
                source: Source::ObjectStore(name("store")),
                range: KeyRange::unbounded(),
                direction: Direction::Next,
                key_only: true,
            },
        )
        .unwrap();
    assert!(
        matches!(open, OperationResult::Cursor(Some(record)) if record.key.value_as_double() == 1.0 && record.value.is_none())
    );
    let continued = harness
        .operation(
            client,
            1,
            Operation::IterateCursor {
                cursor: 1,
                key: Some(number(3.0)),
                primary_key: None,
                count: 1,
            },
        )
        .unwrap();
    assert!(matches!(continued, OperationResult::Cursor(Some(record)) if record.key.value_as_double() == 3.0));
    let advanced = harness
        .operation(
            client,
            1,
            Operation::IterateCursor {
                cursor: 1,
                key: None,
                primary_key: None,
                count: 2,
            },
        )
        .unwrap();
    assert!(matches!(advanced, OperationResult::Cursor(Some(record)) if record.key.value_as_double() == 5.0));
    let past_the_end = harness
        .operation(
            client,
            1,
            Operation::IterateCursor {
                cursor: 1,
                key: None,
                primary_key: None,
                count: 1,
            },
        )
        .unwrap();
    assert!(matches!(past_the_end, OperationResult::Cursor(None)));
}

#[test]
fn get_all_respects_range_count_and_direction() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"1"), (2.0, b"2"), (3.0, b"3"), (4.0, b"4")]);
    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    let mut get_all = |range: KeyRange, count: Option<u32>, direction: Direction| match harness
        .operation(
            client,
            1,
            Operation::GetAll {
                source: Source::ObjectStore(name("store")),
                range,
                count,
                direction,
                retrieve: Retrieve::Values,
            },
        )
        .unwrap()
    {
        OperationResult::Records(records) => numbers(&records),
        _ => panic!("getAll returns records"),
    };
    assert_eq!(
        get_all(KeyRange::unbounded(), None, Direction::Next),
        vec![1.0, 2.0, 3.0, 4.0]
    );
    assert_eq!(get_all(KeyRange::unbounded(), Some(2), Direction::Prev), vec![4.0, 3.0]);
    let range = KeyRange {
        lower: Some(number(2.0)),
        upper: Some(number(4.0)),
        lower_open: true,
        upper_open: false,
    };
    assert_eq!(get_all(range, None, Direction::Next), vec![3.0, 4.0]);
    let empty = KeyRange {
        lower: Some(number(3.0)),
        upper: Some(number(3.0)),
        lower_open: true,
        upper_open: false,
    };
    assert_eq!(get_all(empty, None, Direction::Next), Vec::<f64>::new());
}

#[test]
fn overlapping_read_write_transactions_run_one_after_the_other() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[]);
    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    harness.transaction(client, connection, 2, &["store"], Mode::ReadWrite);

    let request = harness.request();
    harness.backend.handle(
        client,
        Request::Operation {
            transaction: 2,
            request,
            operation: Operation::Count {
                source: Source::ObjectStore(name("store")),
                range: KeyRange::unbounded(),
            },
        },
    );
    assert!(harness.events().is_empty());
    harness.put(client, 1, "store", Some(number(1.0)), b"one").unwrap();
    let events = harness.commit(client, 1);
    assert!(matches!(
        &events[..],
        [
            (_, Event::TransactionCompleted { transaction: 1 }),
            (
                _,
                Event::OperationSucceeded {
                    transaction: 2,
                    result: OperationResult::Count(1),
                    ..
                }
            ),
        ]
    ));
}

#[test]
fn a_departed_client_aborts_its_transactions_and_closes_its_connections() {
    let mut harness = Harness::new();
    let first = harness.client();
    let connection = harness.database_with_records(first, &[(1.0, b"one")]);
    harness.transaction(first, connection, 1, &["store"], Mode::ReadWrite);
    harness.put(first, 1, "store", Some(number(1.0)), b"changed").unwrap();
    harness.backend.disconnect_client(first);

    let second = harness.client();
    let (connection, upgrade) = harness.open(second, "db", Some(2));
    harness.commit(second, upgrade.unwrap());
    harness.transaction(second, connection, 1, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(second, 1, "store", number(1.0)), Some(b"one".to_vec()));
}

#[test]
fn requests_and_events_survive_the_wire() {
    use libipc_rust::wire::{Decoder, Encoder};

    let date = Key::create_date(1.5e12).as_ref().clone();
    let array = Key::create_array(vec![
        Key::create_number(1.0),
        Key::create_string(ak::Utf16String::from_utf8("x")),
    ])
    .as_ref()
    .clone();
    let request = Request::Operation {
        transaction: 7,
        request: 9,
        operation: Operation::Put {
            store: name("store"),
            value: value(b"payload").into(),
            key: Some(array.clone()),
            index_keys: vec![NamedIndexKeys {
                index: name("when"),
                keys: IndexKeys::Keys(vec![date]),
            }],
            no_overwrite: true,
        },
    };
    let encode = |request: &Request| {
        let mut encoder = Encoder::new();
        encoder.encode(request).unwrap();
        encoder.finish().0
    };
    let bytes = encode(&request);
    let decoded: Request = Decoder::new(&bytes, Vec::new()).decode().unwrap();
    assert_eq!(encode(&decoded), bytes);
    let Request::Operation {
        operation: Operation::Put { key: Some(key), .. },
        ..
    } = decoded
    else {
        panic!("the request decodes as it was");
    };
    assert_eq!(Key::compare_two_keys(&key, &array), 0);
}

#[test]
fn a_key_nested_too_deeply_is_refused() {
    use libipc_rust::wire::{Decoder, Encoder};

    let mut key = Key::create_number(1.0);
    for _ in 0..2000 {
        key = Key::create_array(vec![key]);
    }
    let mut encoder = Encoder::new();
    encoder.encode(key.as_ref()).unwrap();
    let (bytes, _) = encoder.finish();
    assert!(Decoder::new(&bytes, Vec::new()).decode::<Key>().is_err());
}

#[test]
fn an_index_population_skips_records_that_changed_meanwhile() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", false);
    harness.put(client, upgrade, "store", Some(number(1.0)), b"a").unwrap();
    harness.put(client, upgrade, "store", Some(number(2.0)), b"b").unwrap();
    harness
        .operation(
            client,
            upgrade,
            Operation::CreateIndex {
                store: name("store"),
                name: name("idx"),
                key_path: KeyPath::String(name("k")),
                unique: true,
                multi_entry: false,
            },
        )
        .unwrap();
    let snapshot = harness
        .operation(
            client,
            upgrade,
            Operation::PopulateIndex {
                store: name("store"),
                index: name("idx"),
            },
        )
        .unwrap();
    assert!(matches!(&snapshot, OperationResult::Records(records) if records.len() == 2));

    harness
        .operation(
            client,
            upgrade,
            Operation::Put {
                store: name("store"),
                value: value(b"c").into(),
                key: Some(number(2.0)),
                index_keys: vec![NamedIndexKeys {
                    index: name("idx"),
                    keys: IndexKeys::Keys(vec![string("new")]),
                }],
                no_overwrite: false,
            },
        )
        .unwrap();
    harness
        .operation(
            client,
            upgrade,
            Operation::AddIndexKeys {
                store: name("store"),
                index: name("idx"),
                entries: vec![
                    IndexKeyEntry {
                        primary_key: number(1.0),
                        keys: vec![string("old")],
                    },
                    IndexKeyEntry {
                        primary_key: number(2.0),
                        keys: vec![string("old")],
                    },
                ],
            },
        )
        .unwrap();
    let count = |harness: &mut Harness, key: &str| match harness
        .operation(
            client,
            upgrade,
            Operation::Count {
                source: Source::Index {
                    store: name("store"),
                    index: name("idx"),
                },
                range: KeyRange::only(string(key)),
            },
        )
        .unwrap()
    {
        OperationResult::Count(count) => count,
        _ => panic!("count returns a count"),
    };
    assert_eq!(count(&mut harness, "old"), 1);
    assert_eq!(count(&mut harness, "new"), 1);

    let primary_key = |harness: &mut Harness, key: &str| match harness
        .operation(
            client,
            upgrade,
            Operation::GetKey {
                source: Source::Index {
                    store: name("store"),
                    index: name("idx"),
                },
                range: KeyRange::only(string(key)),
            },
        )
        .unwrap()
    {
        OperationResult::OptionalKey(Some(key)) => key.value_as_double(),
        _ => panic!("the index has the key"),
    };
    assert_eq!(primary_key(&mut harness, "old"), 1.0);
    assert_eq!(primary_key(&mut harness, "new"), 2.0);
}

#[test]
fn a_key_generator_past_2_to_the_53_fails() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", true);
    harness
        .put(client, upgrade, "store", Some(number(9007199254740992.0)), b"a")
        .unwrap();
    let Err(error) = harness.put(client, upgrade, "store", None, b"b") else {
        panic!("the generator is exhausted");
    };
    assert_eq!(error.kind, ErrorKind::Constraint);
}

#[test]
fn a_queued_delete_waits_until_the_agent_handled_the_open_before_it() {
    let mut harness = Harness::new();
    let client = harness.client();
    let open = harness.request();
    harness.backend.handle(
        client,
        Request::Open {
            request: open,
            name: name("db"),
            version: Some(1),
        },
    );
    let delete = harness.request();
    harness.backend.handle(
        client,
        Request::DeleteDatabase {
            request: delete,
            name: name("db"),
        },
    );
    let events = harness.events();
    let Some((
        _,
        Event::UpgradeNeeded {
            connection,
            transaction,
            ..
        },
    )) = events.first().cloned()
    else {
        panic!("the open upgrades first");
    };
    harness.backend.handle(client, Request::Commit { transaction });
    let events = harness.events();
    assert!(
        events
            .iter()
            .any(|(_, event)| matches!(event, Event::OpenSucceeded { request, .. } if *request == open)),
        "the open succeeds once its upgrade commits"
    );
    assert!(
        events
            .iter()
            .all(|(_, event)| !matches!(event, Event::VersionChange { .. })),
        "the delete waits for the agent to handle the open"
    );
    harness.backend.handle(client, Request::OpenHandled { request: open });
    let events = harness.events();
    assert!(matches!(
        &events[..],
        [(_, Event::VersionChange { connection: target, new_version: None, .. })] if *target == connection
    ));
}

#[test]
fn a_generated_key_takes_the_placeholder_in_index_keys() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness
        .operation(
            client,
            upgrade,
            Operation::CreateObjectStore {
                name: name("store"),
                key_path: Some(KeyPath::String(name("id"))),
                auto_increment: true,
            },
        )
        .unwrap();
    harness
        .operation(
            client,
            upgrade,
            Operation::CreateIndex {
                store: name("store"),
                name: name("blob"),
                key_path: KeyPath::String(name("blob")),
                unique: false,
                multi_entry: false,
            },
        )
        .unwrap();
    harness
        .operation(
            client,
            upgrade,
            Operation::CreateIndex {
                store: name("store"),
                name: name("pair"),
                key_path: KeyPath::Sequence(vec![name("num"), name("id")]),
                unique: false,
                multi_entry: false,
            },
        )
        .unwrap();
    let placeholder = Key::create_binary(store::GENERATED_KEY_PLACEHOLDER.to_vec());
    let pair = Key::create_array(vec![Key::create_number(100.0), placeholder.clone()])
        .as_ref()
        .clone();
    harness
        .operation(
            client,
            upgrade,
            Operation::Put {
                store: name("store"),
                value: value(b"x").into(),
                key: None,
                index_keys: vec![
                    NamedIndexKeys {
                        index: name("pair"),
                        keys: IndexKeys::Keys(vec![pair]),
                    },
                    NamedIndexKeys {
                        index: name("blob"),
                        keys: IndexKeys::Keys(vec![placeholder.as_ref().clone()]),
                    },
                ],
                no_overwrite: false,
            },
        )
        .unwrap();
    let expected = Key::create_array(vec![Key::create_number(100.0), Key::create_number(1.0)])
        .as_ref()
        .clone();
    let found = harness
        .operation(
            client,
            upgrade,
            Operation::Get {
                source: Source::Index {
                    store: name("store"),
                    index: name("pair"),
                },
                range: KeyRange::only(expected),
            },
        )
        .unwrap();
    assert!(matches!(found, OperationResult::Value(Some(record)) if record.primary_key.value_as_double() == 1.0));
    let found = harness
        .operation(
            client,
            upgrade,
            Operation::Get {
                source: Source::Index {
                    store: name("store"),
                    index: name("blob"),
                },
                range: KeyRange::only(placeholder.as_ref().clone()),
            },
        )
        .unwrap();
    assert!(matches!(found, OperationResult::Value(Some(record)) if record.primary_key.value_as_double() == 1.0));
}

#[test]
fn a_primary_key_on_an_object_store_cursor_fails_the_request() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"a"), (2.0, b"b")]);
    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    harness
        .operation(
            client,
            1,
            Operation::OpenCursor {
                cursor: 1,
                source: Source::ObjectStore(name("store")),
                range: KeyRange::unbounded(),
                direction: Direction::Next,
                key_only: false,
            },
        )
        .unwrap();
    for key in [Some(number(2.0)), None] {
        let result = harness.operation(
            client,
            1,
            Operation::IterateCursor {
                cursor: 1,
                key,
                primary_key: Some(number(2.0)),
                count: 1,
            },
        );
        assert!(result.is_err());
    }
}

#[test]
fn a_disconnected_clients_open_waiting_on_its_own_connection_leaves_the_queue() {
    let mut harness = Harness::new();
    let first = harness.client();
    let (_, upgrade) = harness.open(first, "db", Some(1));
    harness.commit(first, upgrade.unwrap());

    let request = harness.request();
    harness.backend.handle(
        first,
        Request::Open {
            request,
            name: name("db"),
            version: Some(2),
        },
    );
    harness.events();
    harness.backend.disconnect_client(first);

    let second = harness.client();
    let (_, upgrade) = harness.open(second, "db", Some(3));
    assert!(upgrade.is_some());
}

#[test]
fn a_long_chain_of_committing_transactions_finishes() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[]);

    const COUNT: u64 = 2_000;
    for id in 1..=COUNT {
        harness.transaction(client, connection, id, &["store"], Mode::ReadWrite);
        if id > 1 {
            harness.backend.handle(client, Request::Commit { transaction: id });
        }
    }
    harness.events();
    harness.backend.handle(client, Request::Commit { transaction: 1 });
    let completed = harness
        .events()
        .iter()
        .filter(|(_, event)| matches!(event, Event::TransactionCompleted { .. }))
        .count();
    assert_eq!(completed as u64, COUNT);
}

type RecordRow = (String, Vec<u8>, u64, Vec<u8>);

#[derive(Default)]
struct Rows {
    databases: std::collections::BTreeMap<(String, Vec<u8>), Vec<u8>>,
    records: std::collections::BTreeMap<RecordRow, (Vec<u8>, Vec<u8>)>,
}

struct FakePersistence(Rc<core::cell::RefCell<Rows>>);

struct FailingPersistence;

struct FlakyPersistence(Rc<core::cell::Cell<bool>>, FakePersistence);

impl persistence::Persistence for FlakyPersistence {
    fn load(
        &mut self,
        storage_key: &str,
        largest_value: usize,
        on_database: &mut persistence::DatabaseRowSink<'_>,
        on_record: &mut persistence::RecordRowSink<'_>,
    ) -> bool {
        self.0.get() && self.1.load(storage_key, largest_value, on_database, on_record)
    }

    fn read_value(&mut self, storage_key: &str, database: &[u8], store: u64, key: &[u8]) -> Option<Vec<u8>> {
        if !self.0.get() {
            return None;
        }
        self.1.read_value(storage_key, database, store, key)
    }

    fn write(&mut self, storage_key: &str, database: &[u8], writes: Vec<persistence::Write>, durable: bool) -> bool {
        self.1.write(storage_key, database, writes, durable)
    }

    fn delete_storage_key(&mut self, storage_key: &str) -> bool {
        self.0.get() && self.1.delete_storage_key(storage_key)
    }
}

impl persistence::Persistence for FailingPersistence {
    fn load(
        &mut self,
        _: &str,
        _: usize,
        _: &mut persistence::DatabaseRowSink<'_>,
        _: &mut persistence::RecordRowSink<'_>,
    ) -> bool {
        true
    }

    fn read_value(&mut self, _: &str, _: &[u8], _: u64, _: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn delete_storage_key(&mut self, _: &str) -> bool {
        false
    }

    fn write(&mut self, _: &str, _: &[u8], _: Vec<persistence::Write>, _: bool) -> bool {
        false
    }
}

impl persistence::Persistence for FakePersistence {
    fn load(
        &mut self,
        storage_key: &str,
        largest_value: usize,
        on_database: &mut persistence::DatabaseRowSink<'_>,
        on_record: &mut persistence::RecordRowSink<'_>,
    ) -> bool {
        let rows = self.0.borrow();
        for ((key, name), metadata) in &rows.databases {
            if key == storage_key {
                on_database(name, metadata);
            }
        }
        for ((key, database, store, record_key), (value, index_keys)) in &rows.records {
            if key == storage_key {
                let value = if value.len() <= largest_value {
                    persistence::RowValue::Bytes(value)
                } else {
                    persistence::RowValue::Length(value.len())
                };
                on_record(database, *store, record_key, value, index_keys);
            }
        }
        true
    }

    fn read_value(&mut self, storage_key: &str, database: &[u8], store: u64, key: &[u8]) -> Option<Vec<u8>> {
        let row = (storage_key.to_owned(), database.to_vec(), store, key.to_vec());
        self.0.borrow().records.get(&row).map(|(value, _)| value.clone())
    }

    fn delete_storage_key(&mut self, storage_key: &str) -> bool {
        let mut rows = self.0.borrow_mut();
        rows.databases.retain(|(key, _), _| key != storage_key);
        rows.records.retain(|(key, ..), _| key != storage_key);
        true
    }

    fn write(&mut self, storage_key: &str, database: &[u8], writes: Vec<persistence::Write>, _: bool) -> bool {
        let mut rows = self.0.borrow_mut();
        let of_database = |entry: &RecordRow| entry.0 == storage_key && entry.1 == database;
        for write in writes {
            match write {
                persistence::Write::Metadata(metadata) => {
                    rows.databases
                        .insert((storage_key.to_owned(), database.to_vec()), metadata);
                }
                persistence::Write::Record {
                    store,
                    key,
                    value,
                    index_keys,
                } => {
                    rows.records.insert(
                        (storage_key.to_owned(), database.to_vec(), store, key),
                        (value.as_ref().clone(), index_keys),
                    );
                }
                persistence::Write::DeleteRecord { store, key } => {
                    rows.records
                        .remove(&(storage_key.to_owned(), database.to_vec(), store, key));
                }
                persistence::Write::DeleteStore(store) => {
                    rows.records
                        .retain(|entry, _| !(of_database(entry) && entry.2 == store));
                }
                persistence::Write::DeleteDatabase => {
                    rows.databases.remove(&(storage_key.to_owned(), database.to_vec()));
                    rows.records.retain(|entry, _| !of_database(entry));
                }
            }
        }
        true
    }
}

fn persistent_harness(rows: &Rc<core::cell::RefCell<Rows>>) -> Harness {
    Harness::with_backend(Backend::with_persistence(Box::new(FakePersistence(Rc::clone(rows)))))
}

fn put_with_email(store: &str, key: f64, email: &str) -> Operation {
    Operation::Put {
        store: name(store),
        value: value(email.as_bytes()).into(),
        key: Some(number(key)),
        index_keys: vec![NamedIndexKeys {
            index: name("email"),
            keys: IndexKeys::Keys(vec![string(email)]),
        }],
        no_overwrite: false,
    }
}

fn get_by_email(
    harness: &mut Harness,
    client: ClientId,
    transaction: TransactionId,
    store: &str,
    email: &str,
) -> Option<f64> {
    match harness
        .operation(
            client,
            transaction,
            Operation::Get {
                source: Source::Index {
                    store: name(store),
                    index: name("email"),
                },
                range: KeyRange::only(string(email)),
            },
        )
        .unwrap()
    {
        OperationResult::Value(record) => record.map(|record| record.primary_key.value_as_double()),
        _ => panic!("a get returns a value"),
    }
}

#[test]
fn databases_outlive_the_backend_that_wrote_them() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));

    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        let (connection, upgrade) = harness.open(client, "db", Some(1));
        let upgrade = upgrade.unwrap();
        harness.create_store(client, upgrade, "people", false);
        harness
            .operation(
                client,
                upgrade,
                Operation::CreateIndex {
                    store: name("people"),
                    name: name("email"),
                    key_path: KeyPath::String(name("email")),
                    unique: true,
                    multi_entry: false,
                },
            )
            .unwrap();
        harness
            .operation(client, upgrade, put_with_email("people", 1.0, "a@x.co"))
            .unwrap();
        harness
            .operation(client, upgrade, put_with_email("people", 2.0, "b@x.co"))
            .unwrap();
        harness.create_store(client, upgrade, "notes", true);
        harness.put(client, upgrade, "notes", None, b"first").unwrap();
        harness.commit(client, upgrade);

        harness.transaction(client, connection, 1, &["people", "notes"], Mode::ReadWrite);
        harness
            .operation(
                client,
                1,
                Operation::Delete {
                    store: name("people"),
                    range: KeyRange::only(number(2.0)),
                },
            )
            .unwrap();
        assert_eq!(
            harness
                .put(client, 1, "notes", None, b"second")
                .unwrap()
                .value_as_double(),
            2.0
        );
        harness.commit(client, 1);

        harness.transaction(client, connection, 2, &["people"], Mode::ReadOnly);
        harness.commit(client, 2);
    }

    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        let (connection, upgrade) = harness.open(client, "db", None);
        assert!(upgrade.is_none());
        harness.transaction(client, connection, 1, &["people", "notes"], Mode::ReadWrite);
        assert_eq!(harness.get(client, 1, "people", number(1.0)), Some(value(b"a@x.co")));
        assert_eq!(harness.get(client, 1, "people", number(2.0)), None);
        assert_eq!(get_by_email(&mut harness, client, 1, "people", "a@x.co"), Some(1.0));
        assert_eq!(get_by_email(&mut harness, client, 1, "people", "b@x.co"), None);
        assert_eq!(
            harness
                .put(client, 1, "notes", None, b"third")
                .unwrap()
                .value_as_double(),
            3.0
        );
        harness.commit(client, 1);
        harness.backend.handle(client, Request::Close { connection });

        let (_, upgrade) = harness.open(client, "db", Some(2));
        let upgrade = upgrade.unwrap();
        harness
            .operation(
                client,
                upgrade,
                Operation::RenameObjectStore {
                    name: name("people"),
                    new_name: name("persons"),
                },
            )
            .unwrap();
        harness
            .operation(client, upgrade, Operation::DeleteObjectStore { name: name("notes") })
            .unwrap();
        harness.commit(client, upgrade);
    }

    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        let (connection, upgrade) = harness.open(client, "db", Some(2));
        assert!(upgrade.is_none());
        harness.transaction(client, connection, 1, &["persons"], Mode::ReadOnly);
        assert_eq!(harness.get(client, 1, "persons", number(1.0)), Some(value(b"a@x.co")));
        assert_eq!(get_by_email(&mut harness, client, 1, "persons", "a@x.co"), Some(1.0));
        harness.commit(client, 1);
        assert!(rows.borrow().records.keys().all(|(_, _, store, _)| *store == 1));
        harness.backend.handle(client, Request::Close { connection });

        let request = harness.request();
        harness.backend.handle(
            client,
            Request::DeleteDatabase {
                request,
                name: name("db"),
            },
        );
        assert!(
            harness
                .events()
                .iter()
                .any(|(_, event)| matches!(event, Event::DeleteSucceeded { .. }))
        );
    }

    assert!(rows.borrow().databases.is_empty());
    assert!(rows.borrow().records.is_empty());
}

#[test]
fn a_transaction_whose_changes_cant_be_written_aborts() {
    let mut harness = Harness::with_backend(Backend::with_persistence(Box::new(FailingPersistence)));
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    let open = harness.next_request;
    harness.create_store(client, upgrade, "store", false);
    harness.backend.handle(client, Request::Commit { transaction: upgrade });
    let events = harness.events();
    assert!(
        events
            .iter()
            .any(|(_, event)| matches!(event, Event::TransactionAborted { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|(_, event)| matches!(event, Event::TransactionCompleted { .. }))
    );
    assert!(
        events.iter().any(|(target, event)| *target == client
            && matches!(event, Event::OpenFailed { request, .. } if *request == open))
    );

    let request = harness.request();
    harness.backend.handle(client, Request::Databases { request });
    assert!(
        harness
            .events()
            .iter()
            .any(|(_, event)| matches!(event, Event::DatabasesListed { databases, .. } if databases.is_empty()))
    );
}

#[test]
fn equal_keys_with_different_bytes_leave_one_row() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", false);
    harness
        .put(client, upgrade, "store", Some(number(-0.0)), b"negative zero")
        .unwrap();
    harness.commit(client, upgrade);

    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    harness
        .operation(
            client,
            1,
            Operation::Delete {
                store: name("store"),
                range: KeyRange::only(number(-0.0)),
            },
        )
        .unwrap();
    harness.put(client, 1, "store", Some(number(0.0)), b"zero").unwrap();
    harness.commit(client, 1);
    let records: Vec<_> = rows.borrow().records.values().map(|(value, _)| value.clone()).collect();
    assert_eq!(records, vec![value(b"zero")]);
}

#[test]
fn a_key_generator_that_an_unfinished_transaction_moved_is_written_as_it_was() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        let (connection, upgrade) = harness.open(client, "db", Some(1));
        let upgrade = upgrade.unwrap();
        harness.create_store(client, upgrade, "a", true);
        harness.create_store(client, upgrade, "b", true);
        harness.commit(client, upgrade);

        harness.transaction(client, connection, 1, &["a"], Mode::ReadWrite);
        assert_eq!(
            harness
                .put(client, 1, "a", None, b"uncommitted")
                .unwrap()
                .value_as_double(),
            1.0
        );
        harness.transaction(client, connection, 2, &["b"], Mode::ReadWrite);
        harness.put(client, 2, "b", None, b"committed").unwrap();
        harness.commit(client, 2);
        harness.backend.handle(client, Request::Abort { transaction: 1 });
    }

    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let (connection, _) = harness.open(client, "db", None);
    harness.transaction(client, connection, 1, &["a", "b"], Mode::ReadWrite);
    assert_eq!(harness.get(client, 1, "b", number(1.0)), Some(b"committed".to_vec()));
    assert_eq!(
        harness.put(client, 1, "a", None, b"first").unwrap().value_as_double(),
        1.0
    );
    assert_eq!(
        harness.put(client, 1, "b", None, b"second").unwrap().value_as_double(),
        2.0
    );
}

#[test]
fn a_database_whose_rows_cant_be_read_can_only_be_deleted() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let mut encoder = libipc_rust::wire::Encoder::new();
    encoder.encode(&name("db")).unwrap();
    let database_name = encoder.finish().0;
    rows.borrow_mut()
        .databases
        .insert((STORAGE_KEY.to_owned(), database_name.clone()), vec![0xff; 8]);

    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let request = harness.request();
    harness.backend.handle(
        client,
        Request::Open {
            request,
            name: name("db"),
            version: Some(1),
        },
    );
    assert!(
        harness
            .events()
            .iter()
            .any(|(_, event)| matches!(event, Event::OpenFailed { .. }))
    );
    let request = harness.request();
    harness.backend.handle(
        client,
        Request::DeleteDatabase {
            request,
            name: name("db"),
        },
    );
    assert!(
        harness
            .events()
            .iter()
            .any(|(_, event)| matches!(event, Event::DeleteSucceeded { old_version: 0, .. }))
    );
    assert!(
        !rows
            .borrow()
            .databases
            .contains_key(&(STORAGE_KEY.to_owned(), database_name))
    );
    let (_, upgrade) = harness.open(client, "db", Some(1));
    assert!(upgrade.is_some());
}

#[test]
fn an_index_cursor_past_its_last_record_fails_the_next_request() {
    let mut harness = Harness::new();
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", false);
    harness
        .operation(
            client,
            upgrade,
            Operation::CreateIndex {
                store: name("store"),
                name: name("email"),
                key_path: KeyPath::String(name("email")),
                unique: false,
                multi_entry: false,
            },
        )
        .unwrap();
    harness
        .operation(client, upgrade, put_with_email("store", 1.0, "a@x.co"))
        .unwrap();
    harness.commit(client, upgrade);

    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    let source = Source::Index {
        store: name("store"),
        index: name("email"),
    };
    let opened = harness.operation(
        client,
        1,
        Operation::OpenCursor {
            cursor: 1,
            source,
            range: KeyRange::unbounded(),
            direction: Direction::Next,
            key_only: false,
        },
    );
    assert!(matches!(opened, Ok(OperationResult::Cursor(Some(_)))));
    let iterate = Operation::IterateCursor {
        cursor: 1,
        key: None,
        primary_key: None,
        count: 1,
    };
    assert!(matches!(
        harness.operation(client, 1, iterate.clone()),
        Ok(OperationResult::Cursor(None))
    ));
    assert!(harness.operation(client, 1, iterate).is_err());
}

#[test]
fn a_record_overwritten_and_deleted_under_an_equal_key_leaves_no_row() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", false);
    harness
        .put(client, upgrade, "store", Some(number(-0.0)), b"negative zero")
        .unwrap();
    harness.commit(client, upgrade);

    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    harness.put(client, 1, "store", Some(number(0.0)), b"zero").unwrap();
    harness
        .operation(
            client,
            1,
            Operation::Delete {
                store: name("store"),
                range: KeyRange::only(number(0.0)),
            },
        )
        .unwrap();
    harness.commit(client, 1);
    assert!(rows.borrow().records.is_empty());
}

#[test]
fn a_database_with_a_record_that_cant_be_read_is_left_alone() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        harness.database_with_records(client, &[(1.0, b"a")]);
    }
    for (_, index_keys) in rows.borrow_mut().records.values_mut() {
        *index_keys = vec![0xff; 3];
    }

    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let request = harness.request();
    harness.backend.handle(
        client,
        Request::Open {
            request,
            name: name("db"),
            version: None,
        },
    );
    assert!(
        harness
            .events()
            .iter()
            .any(|(_, event)| matches!(event, Event::OpenFailed { .. }))
    );
    assert_eq!(rows.borrow().records.len(), 1);
}

#[test]
fn a_storage_key_whose_rows_couldnt_be_read_is_read_again_by_the_next_client() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        harness.database_with_records(client, &[(1.0, b"kept")]);
    }

    let readable = Rc::new(core::cell::Cell::new(false));
    let mut harness = Harness::with_backend(Backend::with_persistence(Box::new(FlakyPersistence(
        Rc::clone(&readable),
        FakePersistence(Rc::clone(&rows)),
    ))));
    let client = harness.client();
    let request = harness.request();
    harness.backend.handle(client, Request::Databases { request });
    assert!(
        harness
            .events()
            .iter()
            .any(|(_, event)| matches!(event, Event::DatabasesFailed { .. }))
    );

    readable.set(true);
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    assert!(upgrade.is_none());
    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 1, "store", number(1.0)), Some(b"kept".to_vec()));
}

#[test]
fn a_transaction_number_in_use_is_refused() {
    let mut harness = Harness::new();
    let client = harness.client();
    let first = harness.database_with_records(client, &[(1.0, b"a")]);
    let (second, upgrade) = harness.open(client, "other", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "store", false);
    harness.commit(client, upgrade);

    harness.transaction(client, first, 7, &["store"], Mode::ReadOnly);
    harness.transaction(client, second, 7, &["store"], Mode::ReadOnly);
    harness.transaction(
        client,
        second,
        UPGRADE_TRANSACTION_ID_BASE + 1,
        &["store"],
        Mode::ReadOnly,
    );
    let request = harness.request();
    harness.backend.handle(
        client,
        Request::Operation {
            transaction: UPGRADE_TRANSACTION_ID_BASE + 1,
            request,
            operation: Operation::Count {
                source: Source::ObjectStore(name("store")),
                range: KeyRange::unbounded(),
            },
        },
    );
    assert!(
        harness.events().is_empty(),
        "no transaction exists under the upgrade transaction's number"
    );
    assert_eq!(harness.get(client, 7, "store", number(1.0)), Some(value(b"a")));
    harness.commit(client, 7);
    harness.transaction(client, first, 8, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 8, "store", number(1.0)), Some(value(b"a")));
}

#[test]
fn a_put_past_the_storage_key_quota_fails() {
    let mut backend = Backend::new();
    backend.set_limits(Limits {
        storage_key: 200,
        session: u64::MAX,
    });
    let mut harness = Harness::with_backend(backend);
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, &[0; 40]), (2.0, &[0; 40])]);
    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    let error = harness
        .put(client, 1, "store", Some(number(3.0)), &[0; 40])
        .err()
        .expect("the put fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);

    assert!(harness.put(client, 1, "store", Some(number(1.0)), &[1; 40]).is_ok());
    harness
        .operation(
            client,
            1,
            Operation::Delete {
                store: name("store"),
                range: KeyRange::only(number(2.0)),
            },
        )
        .unwrap();
    assert!(harness.put(client, 1, "store", Some(number(3.0)), &[0; 40]).is_ok());

    harness.backend.handle(client, Request::Abort { transaction: 1 });
    harness.transaction(client, connection, 2, &["store"], Mode::ReadWrite);
    let error = harness
        .put(client, 2, "store", Some(number(3.0)), &[0; 40])
        .err()
        .expect("the put fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);
}

#[test]
fn an_aborted_put_gives_back_its_quota() {
    let mut backend = Backend::new();
    backend.set_limits(Limits {
        storage_key: 180,
        session: u64::MAX,
    });
    let mut harness = Harness::with_backend(backend);
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, &[0; 40])]);
    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    harness.put(client, 1, "store", Some(number(2.0)), &[0; 40]).unwrap();
    harness.backend.handle(client, Request::Abort { transaction: 1 });

    harness.transaction(client, connection, 2, &["store"], Mode::ReadWrite);
    assert!(harness.put(client, 2, "store", Some(number(3.0)), &[0; 40]).is_ok());
}

#[test]
fn the_old_values_a_transaction_keeps_count_against_the_session_limit() {
    let mut backend = Backend::new();
    backend.set_limits(Limits {
        storage_key: u64::MAX,
        session: 240,
    });
    let mut harness = Harness::with_backend(backend);
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, &[0; 40])]);
    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);

    // The first replacement retains 80 bytes for undo; further replacements must not retain additional copies.
    harness.put(client, 1, "store", Some(number(1.0)), &[1; 40]).unwrap();
    harness.put(client, 1, "store", Some(number(1.0)), &[2; 40]).unwrap();
    assert!(harness.put(client, 1, "store", Some(number(2.0)), &[0; 4]).is_ok());
    let error = harness
        .put(client, 1, "store", Some(number(3.0)), &[0; 4])
        .err()
        .expect("the put fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);

    harness.backend.handle(client, Request::Abort { transaction: 1 });
    harness.transaction(client, connection, 2, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 2, "store", number(1.0)), Some(vec![0; 40]));
}

#[test]
fn the_session_limit_counts_every_storage_key() {
    let mut backend = Backend::new();
    backend.set_limits(Limits {
        storage_key: u64::MAX,
        session: 200,
    });
    let mut harness = Harness::with_backend(backend);
    let first = harness.client_of("https://a.example");
    harness.database_with_records(first, &[(1.0, &[0; 40])]);
    let second = harness.client_of("https://b.example");
    let connection = harness.database_with_records(second, &[(1.0, &[0; 40])]);
    harness.transaction(second, connection, 1, &["store"], Mode::ReadWrite);
    let error = harness
        .put(second, 1, "store", Some(number(2.0)), &[0; 40])
        .err()
        .expect("the put fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);
}

#[test]
fn a_new_index_past_the_quota_fails() {
    let mut backend = Backend::new();
    backend.set_limits(Limits {
        storage_key: 250,
        session: u64::MAX,
    });
    let mut harness = Harness::with_backend(backend);
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, &[0; 40]), (2.0, &[0; 40])]);
    harness.backend.handle(client, Request::Close { connection });
    let (_, upgrade) = harness.open(client, "db", Some(2));
    let upgrade = upgrade.unwrap();
    harness
        .operation(
            client,
            upgrade,
            Operation::CreateIndex {
                store: name("store"),
                name: name("idx"),
                key_path: KeyPath::String(name("k")),
                unique: false,
                multi_entry: false,
            },
        )
        .unwrap();
    harness
        .operation(
            client,
            upgrade,
            Operation::PopulateIndex {
                store: name("store"),
                index: name("idx"),
            },
        )
        .unwrap();
    let entries = [1.0, 2.0]
        .into_iter()
        .map(|key| IndexKeyEntry {
            primary_key: number(key),
            keys: vec![Key::create_binary(vec![0; 40]).as_ref().clone()],
        })
        .collect();
    let error = harness
        .operation(
            client,
            upgrade,
            Operation::AddIndexKeys {
                store: name("store"),
                index: name("idx"),
                entries,
            },
        )
        .err()
        .expect("the population fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);
}

fn limited_harness(storage_key: u64, session: u64) -> Harness {
    let mut backend = Backend::new();
    backend.set_limits(Limits { storage_key, session });
    Harness::with_backend(backend)
}

#[test]
fn an_array_of_empty_arrays_takes_room_in_the_quota() {
    let mut harness = limited_harness(100, u64::MAX);
    let client = harness.client();
    let connection = harness.database_with_records(client, &[]);
    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    let key = Key::create_array((0..20).map(|_| Key::create_array(Vec::new())).collect())
        .as_ref()
        .clone();
    let error = harness
        .put(client, 1, "store", Some(key), b"")
        .err()
        .expect("the put fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);
}

#[test]
fn what_another_transaction_could_restore_counts_against_the_quota() {
    let mut harness = limited_harness(90, u64::MAX);
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "a", false);
    harness.create_store(client, upgrade, "b", false);
    harness.put(client, upgrade, "a", Some(number(1.0)), &[0; 40]).unwrap();
    harness.commit(client, upgrade);

    harness.transaction(client, connection, 1, &["a"], Mode::ReadWrite);
    harness
        .operation(client, 1, Operation::Clear { store: name("a") })
        .unwrap();
    harness.transaction(client, connection, 2, &["b"], Mode::ReadWrite);
    let error = harness
        .put(client, 2, "b", Some(number(1.0)), &[0; 40])
        .err()
        .expect("the put fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);
}

#[test]
fn what_an_upgrade_snapshot_keeps_counts_against_the_session_limit() {
    let mut harness = limited_harness(u64::MAX, 120);
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, &[0; 40])]);
    harness.backend.handle(client, Request::Close { connection });

    let (_, upgrade) = harness.open(client, "db", Some(2));
    let upgrade = upgrade.unwrap();
    harness
        .operation(client, upgrade, Operation::DeleteObjectStore { name: name("store") })
        .unwrap();
    harness.create_store(client, upgrade, "other", false);
    let error = harness
        .put(client, upgrade, "other", Some(number(1.0)), &[0; 40])
        .err()
        .expect("the put fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);
}

#[test]
fn clearing_a_storage_key_closes_its_connections_and_deletes_its_databases() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"one")]);
    let other = harness.client_of("https://other.example");
    harness.database_with_records(other, &[(1.0, b"other")]);
    assert_eq!(
        {
            let mut keys = harness.backend.storage_keys_written_since(0);
            keys.sort();
            keys
        },
        vec!["https://other.example".to_owned(), STORAGE_KEY.to_owned()]
    );

    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    harness.put(client, 1, "store", Some(number(2.0)), b"two").unwrap();
    harness.events();
    harness.backend.clear_storage_key(STORAGE_KEY);
    let events = harness.events();
    assert!(
        events
            .iter()
            .any(|(_, event)| matches!(event, Event::ForcedClose { connection: closed } if *closed == connection))
    );
    assert!(
        events
            .iter()
            .any(|(_, event)| matches!(event, Event::TransactionAborted { transaction: 1, .. }))
    );

    assert!(rows.borrow().databases.keys().all(|(key, _)| key != STORAGE_KEY));
    assert!(rows.borrow().records.keys().all(|(key, ..)| key != STORAGE_KEY));
    let (_, upgrade) = harness.open(client, "db", Some(1));
    assert!(upgrade.is_some());

    assert!(
        rows.borrow()
            .records
            .keys()
            .any(|(key, ..)| key == "https://other.example")
    );
    assert_eq!(
        harness.backend.storage_keys_written_since(0),
        vec!["https://other.example".to_owned()]
    );
}

#[test]
fn a_failed_clear_preserves_every_database_of_the_key_for_a_retry() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        harness.database_with_records(client, &[(1.0, b"one")]);
        let (_, upgrade) = harness.open(client, "other", Some(1));
        harness.commit(client, upgrade.unwrap());
    }

    // Only the profile knows when these databases were written. Removing just the newer
    // one could hide the storage key from a retry with the same cutoff.
    let available = Rc::new(core::cell::Cell::new(true));
    let mut harness = Harness::with_backend(Backend::with_persistence(Box::new(FlakyPersistence(
        Rc::clone(&available),
        FakePersistence(Rc::clone(&rows)),
    ))));
    let client = harness.client();
    assert!(harness.open(client, "db", None).1.is_none());
    assert!(harness.backend.storage_keys_written_since(0).is_empty());

    available.set(false);
    assert!(!harness.backend.clear_storage_key(STORAGE_KEY));
    assert_eq!(harness.backend.databases[STORAGE_KEY].len(), 2);
    assert_eq!(rows.borrow().databases.len(), 2);
    assert_eq!(rows.borrow().records.len(), 1);

    available.set(true);
    // A write after the clock went back must not hide this key from the retry.
    let cutoff = now() + 3_600_000;
    harness.backend.written.insert(STORAGE_KEY.to_owned(), cutoff);
    let (_, upgrade) = harness.open(client, "other", Some(2));
    harness.commit(client, upgrade.unwrap());
    assert_eq!(harness.backend.storage_keys_written_since(cutoff), vec![STORAGE_KEY]);

    assert!(harness.backend.clear_storage_key(STORAGE_KEY));
    assert!(harness.backend.storage_keys_written_since(0).is_empty());
    assert_eq!(harness.backend.usage(STORAGE_KEY), 0);
    assert!(rows.borrow().databases.is_empty());
    assert!(rows.borrow().records.is_empty());
}

#[test]
fn clearing_a_key_that_failed_to_load_allows_the_same_client_to_write() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let available = Rc::new(core::cell::Cell::new(false));
    let mut harness = Harness::with_backend(Backend::with_persistence(Box::new(FlakyPersistence(
        Rc::clone(&available),
        FakePersistence(rows),
    ))));
    let client = harness.client();
    assert!(!harness.backend.clear_storage_key(STORAGE_KEY));
    let request = harness.request();
    harness.backend.handle(client, Request::Databases { request });
    assert!(matches!(&harness.events()[..], [(_, Event::DatabasesFailed { .. })]));

    available.set(true);
    assert!(harness.backend.clear_storage_key(STORAGE_KEY));
    harness.database_with_records(client, &[(1.0, b"one")]);

    // Asking for usage must not load a second copy of the database from the profile.
    let usage = bytes_of(&harness.backend.databases[STORAGE_KEY]);
    assert_eq!(harness.backend.usage(STORAGE_KEY), usage);
    let request = harness.request();
    harness.backend.handle(client, Request::Databases { request });
    assert!(matches!(&harness.events()[..], [(_, Event::DatabasesListed { databases, .. })] if databases.len() == 1));
}

#[test]
fn clearing_a_storage_key_fails_an_open_that_waits_for_another_connection() {
    let mut harness = Harness::new();
    let first = harness.client();
    harness.database_with_records(first, &[(1.0, b"one")]);

    let second = harness.client();
    let request = harness.request();
    harness.backend.handle(
        second,
        Request::Open {
            request,
            name: name("db"),
            version: Some(2),
        },
    );
    for (target, event) in harness.events() {
        if let Event::VersionChange { connection, .. } = event {
            harness
                .backend
                .handle(target, Request::VersionChangeHandled { connection });
        }
    }

    harness.backend.clear_storage_key(STORAGE_KEY);
    let events = harness.events();
    assert!(events.iter().any(|(target, event)| *target == second
        && matches!(event, Event::OpenFailed { request: failed, .. } if *failed == request)));

    let (_, upgrade) = harness.open(second, "db", Some(1));
    assert!(upgrade.is_some());
}

#[test]
fn a_transaction_that_only_reads_doesnt_mark_its_storage_key_as_written() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"one")]);
    assert!(harness.backend.written.contains_key(STORAGE_KEY));
    // NB: A time that no commit could stamp, so any stamp shows, even one in the setup's millisecond.
    harness.backend.written.insert(STORAGE_KEY.to_owned(), 1);
    harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    harness.get(client, 1, "store", number(1.0));
    harness.commit(client, 1);
    assert_eq!(harness.backend.written.get(STORAGE_KEY).copied(), Some(1));
}

#[test]
fn clearing_a_storage_key_starts_no_upgrade_against_a_database_it_deletes() {
    let mut harness = Harness::new();
    let first = harness.client();
    let connection = harness.database_with_records(first, &[(1.0, b"one")]);

    harness.transaction(first, connection, 1, &["store"], Mode::ReadWrite);
    harness.put(first, 1, "store", Some(number(2.0)), b"two").unwrap();
    harness.backend.handle(first, Request::Close { connection });
    let second = harness.client();
    let request = harness.request();
    harness.backend.handle(
        second,
        Request::Open {
            request,
            name: name("db"),
            version: Some(2),
        },
    );
    harness.events();

    harness.backend.clear_storage_key(STORAGE_KEY);
    let events = harness.events();
    assert!(
        !events
            .iter()
            .any(|(_, event)| matches!(event, Event::UpgradeNeeded { .. }))
    );
    assert!(events.iter().any(|(target, event)| *target == second
        && matches!(event, Event::OpenFailed { request: failed, .. } if *failed == request)));
}

#[test]
fn deleting_a_store_that_the_upgrade_created_keeps_nothing_for_the_session_limit() {
    let mut harness = limited_harness(u64::MAX, 130);
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "scratch", false);
    harness
        .put(client, upgrade, "scratch", Some(number(1.0)), &[0; 40])
        .unwrap();
    harness
        .operation(client, upgrade, Operation::DeleteObjectStore { name: name("scratch") })
        .unwrap();

    harness.create_store(client, upgrade, "kept", false);
    assert!(
        harness
            .put(client, upgrade, "kept", Some(number(1.0)), &[0; 40])
            .is_ok()
    );
}

#[test]
fn a_transaction_on_a_closed_connection_aborts() {
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"one")]);
    harness.backend.handle(client, Request::Close { connection });
    harness.events();

    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    let events = harness.events();
    assert!(events.iter().any(|(_, event)| matches!(
        event,
        Event::TransactionAborted { transaction: 1, error } if error.kind == ErrorKind::Abort
    )));

    let (_, upgrade) = harness.open(client, "db", Some(2));
    assert!(upgrade.is_some());
}

#[test]
fn readers_behind_a_writer_start_once_it_finishes() {
    const READERS: u64 = 1000;
    let mut harness = Harness::new();
    let client = harness.client();
    let connection = harness.database_with_records(client, &[(1.0, b"one")]);
    let count = || Operation::Count {
        source: Source::ObjectStore(name("store")),
        range: KeyRange::unbounded(),
    };
    let writer = READERS + 1;
    for id in 1..=2 * READERS + 1 {
        let mode = if id == writer { Mode::ReadWrite } else { Mode::ReadOnly };
        harness.transaction(client, connection, id, &["store"], mode);
    }
    harness.events();

    let request = harness.request();
    harness.backend.handle(
        client,
        Request::Operation {
            transaction: writer + 1,
            request,
            operation: count(),
        },
    );
    assert!(harness.events().is_empty());

    for id in 1..=READERS {
        harness.commit(client, id);
    }
    assert!(harness.events().is_empty());
    harness.operation(client, writer, count()).unwrap();
    let events = harness.commit(client, writer);
    assert!(events.iter().any(|(_, event)| matches!(
        event,
        Event::OperationSucceeded { transaction, request: answered, .. } if *transaction == writer + 1 && *answered == request
    )));
    for id in writer + 1..=2 * READERS + 1 {
        harness.commit(client, id);
    }
}

#[test]
fn names_count_against_the_quota() {
    let mut backend = Backend::new();
    backend.set_limits(Limits {
        storage_key: 1024,
        session: u64::MAX,
    });
    let mut harness = Harness::with_backend(backend);
    let client = harness.client();
    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    let long_name = Name::from("n".repeat(600).as_str());
    let error = harness
        .operation(
            client,
            upgrade,
            Operation::CreateObjectStore {
                name: long_name,
                key_path: None,
                auto_increment: false,
            },
        )
        .err()
        .expect("a store whose name is past the quota fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);
}

#[test]
fn key_paths_and_new_database_names_count_against_the_quota() {
    let mut backend = Backend::new();
    backend.set_limits(Limits {
        storage_key: 1024,
        session: u64::MAX,
    });
    let mut harness = Harness::with_backend(backend);
    let client = harness.client();
    let long = || Name::from("n".repeat(600).as_str());

    let (_, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    let error = harness
        .operation(
            client,
            upgrade,
            Operation::CreateObjectStore {
                name: name("store"),
                key_path: Some(KeyPath::String(long())),
                auto_increment: false,
            },
        )
        .err()
        .expect("a store whose key path is past the quota fails");
    assert_eq!(error.kind, ErrorKind::QuotaExceeded);

    let request = harness.request();
    harness.backend.handle(
        client,
        Request::Open {
            request,
            name: long(),
            version: Some(1),
        },
    );
    assert!(harness.events().iter().any(|(_, event)| matches!(
        event,
        Event::OpenFailed { request: failed, error } if *failed == request && error.kind == ErrorKind::QuotaExceeded
    )));
}

#[test]
fn an_index_added_to_existing_records_survives_a_restart() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        let connection = harness.database_with_records(client, &[(1.0, b"a@x.co"), (2.0, b"b@x.co")]);
        harness.backend.handle(client, Request::Close { connection });
        let (_, upgrade) = harness.open(client, "db", Some(2));
        let upgrade = upgrade.unwrap();
        harness
            .operation(
                client,
                upgrade,
                Operation::CreateIndex {
                    store: name("store"),
                    name: name("email"),
                    key_path: KeyPath::String(name("email")),
                    unique: true,
                    multi_entry: false,
                },
            )
            .unwrap();
        let snapshot = harness
            .operation(
                client,
                upgrade,
                Operation::PopulateIndex {
                    store: name("store"),
                    index: name("email"),
                },
            )
            .unwrap();
        assert!(matches!(snapshot, OperationResult::Records(records) if numbers(&records) == vec![1.0, 2.0]));
        harness
            .operation(
                client,
                upgrade,
                Operation::AddIndexKeys {
                    store: name("store"),
                    index: name("email"),
                    entries: vec![
                        IndexKeyEntry {
                            primary_key: number(1.0),
                            keys: vec![string("a@x.co")],
                        },
                        IndexKeyEntry {
                            primary_key: number(2.0),
                            keys: vec![string("b@x.co")],
                        },
                    ],
                },
            )
            .unwrap();
        assert!(
            harness.commit(client, upgrade).iter().any(
                |(_, event)| matches!(event, Event::TransactionCompleted { transaction } if *transaction == upgrade)
            )
        );
    }

    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(2));
    assert!(upgrade.is_none());
    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    assert_eq!(get_by_email(&mut harness, client, 1, "store", "a@x.co"), Some(1.0));
    assert_eq!(get_by_email(&mut harness, client, 1, "store", "b@x.co"), Some(2.0));
    assert_eq!(harness.get(client, 1, "store", number(1.0)), Some(value(b"a@x.co")));
    assert_eq!(harness.get(client, 1, "store", number(2.0)), Some(value(b"b@x.co")));
}

#[test]
fn an_index_rename_or_deletion_survives_a_restart() {
    for new_name in [Some("address"), None] {
        let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
        {
            let mut harness = persistent_harness(&rows);
            let client = harness.client();
            let (connection, upgrade) = harness.open(client, "db", Some(1));
            let upgrade = upgrade.unwrap();
            harness.create_store(client, upgrade, "store", false);
            harness
                .operation(
                    client,
                    upgrade,
                    Operation::CreateIndex {
                        store: name("store"),
                        name: name("email"),
                        key_path: KeyPath::String(name("email")),
                        unique: true,
                        multi_entry: false,
                    },
                )
                .unwrap();
            harness
                .operation(client, upgrade, put_with_email("store", 1.0, "a@x.co"))
                .unwrap();
            harness.commit(client, upgrade);
            harness.backend.handle(client, Request::Close { connection });
            let (_, upgrade) = harness.open(client, "db", Some(2));
            let upgrade = upgrade.unwrap();
            let operation = match new_name {
                Some(new_name) => Operation::RenameIndex {
                    store: name("store"),
                    name: name("email"),
                    new_name: name(new_name),
                },
                None => Operation::DeleteIndex {
                    store: name("store"),
                    name: name("email"),
                },
            };
            harness.operation(client, upgrade, operation).unwrap();
            assert!(harness.commit(client, upgrade).iter().any(
                |(_, event)| matches!(event, Event::TransactionCompleted { transaction } if *transaction == upgrade)
            ));
        }

        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        let (connection, upgrade) = harness.open(client, "db", Some(2));
        assert!(upgrade.is_none());
        harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
        assert_eq!(harness.get(client, 1, "store", number(1.0)), Some(value(b"a@x.co")));
        let error = harness
            .operation(
                client,
                1,
                Operation::Get {
                    source: Source::Index {
                        store: name("store"),
                        index: name("email"),
                    },
                    range: KeyRange::only(string("a@x.co")),
                },
            )
            .err()
            .expect("the old index name is absent");
        assert_eq!(error.kind, ErrorKind::NotFound);
        if let Some(new_name) = new_name {
            let result = harness
                .operation(
                    client,
                    1,
                    Operation::Get {
                        source: Source::Index {
                            store: name("store"),
                            index: name(new_name),
                        },
                        range: KeyRange::only(string("a@x.co")),
                    },
                )
                .unwrap();
            let OperationResult::Value(Some(record)) = result else {
                panic!("the renamed index finds its record");
            };
            assert_eq!(record.primary_key.value_as_double(), 1.0);
            assert_eq!(record.value, Some(value(b"a@x.co")));
        }
    }
}

#[test]
fn an_aborted_put_stays_absent_after_a_restart() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    {
        let mut harness = persistent_harness(&rows);
        let client = harness.client();
        let connection = harness.database_with_records(client, &[(1.0, &[0, 255, 1, 0])]);
        assert_eq!(rows.borrow().records.values().next().unwrap().0, [0, 255, 1, 0]);
        harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
        harness.put(client, 1, "store", Some(number(2.0)), b"aborted").unwrap();
        harness.backend.handle(client, Request::Abort { transaction: 1 });
        assert!(
            harness
                .events()
                .iter()
                .any(|(_, event)| matches!(event, Event::TransactionAborted { transaction: 1, .. }))
        );
    }

    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    assert!(upgrade.is_none());
    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 1, "store", number(1.0)), Some(vec![0, 255, 1, 0]));
    assert_eq!(harness.get(client, 1, "store", number(2.0)), None);
}

#[test]
fn a_put_refused_for_quota_stays_absent_after_a_restart() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    {
        let mut harness = persistent_harness(&rows);
        harness.backend.set_limits(Limits {
            storage_key: 160,
            session: u64::MAX,
        });
        let client = harness.client();
        let connection = harness.database_with_records(client, &[(1.0, &[0; 40])]);
        harness.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
        let error = harness
            .put(client, 1, "store", Some(number(2.0)), &[1; 53])
            .err()
            .expect("the put exceeds the quota");
        assert_eq!(error.kind, ErrorKind::QuotaExceeded);
        harness
            .put(client, 1, "store", Some(number(3.0)), b"committed")
            .unwrap();
        assert!(
            harness
                .commit(client, 1)
                .iter()
                .any(|(_, event)| matches!(event, Event::TransactionCompleted { transaction: 1 }))
        );
    }

    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    assert!(upgrade.is_none());
    harness.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 1, "store", number(1.0)), Some(vec![0; 40]));
    assert_eq!(harness.get(client, 1, "store", number(2.0)), None);
    assert_eq!(harness.get(client, 1, "store", number(3.0)), Some(value(b"committed")));
}

/// How many values of the first object store of the first database are in memory, and in the profile.
fn values_by_place(harness: &Harness) -> (usize, usize) {
    let store = &harness.backend.databases[STORAGE_KEY][0].object_stores[0];
    let in_memory = store
        .records
        .values()
        .filter(|value| matches!(value, store::StoredValue::InMemory(_)))
        .count();
    (in_memory, store.records.len() - in_memory)
}

#[test]
fn large_values_are_left_in_the_profile() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let readable = Rc::new(core::cell::Cell::new(true));
    let flaky = |rows: &Rc<core::cell::RefCell<Rows>>| {
        Harness::with_backend(Backend::with_persistence(Box::new(FlakyPersistence(
            Rc::clone(&readable),
            FakePersistence(Rc::clone(rows)),
        ))))
    };
    let large = |byte: u8| vec![byte; persistence::LARGEST_VALUE_IN_MEMORY + 1];

    let usage = {
        let mut harness = flaky(&rows);
        let client = harness.client();
        let (connection, upgrade) = harness.open(client, "db", Some(1));
        let upgrade = upgrade.unwrap();
        harness.create_store(client, upgrade, "s", false);
        harness.put(client, upgrade, "s", Some(number(1.0)), &large(1)).unwrap();
        harness.put(client, upgrade, "s", Some(number(2.0)), b"small").unwrap();
        assert_eq!(values_by_place(&harness), (2, 0));
        let usage = harness.backend.usage(STORAGE_KEY);
        harness.commit(client, upgrade);
        assert_eq!(values_by_place(&harness), (1, 1));
        assert_eq!(harness.backend.usage(STORAGE_KEY), usage);

        // An aborted transaction puts back a value that is only in the profile.
        harness.transaction(client, connection, 1, &["s"], Mode::ReadWrite);
        harness.put(client, 1, "s", Some(number(1.0)), &large(3)).unwrap();
        assert_eq!(harness.get(client, 1, "s", number(1.0)), Some(value(&large(3))));
        harness.backend.handle(client, Request::Abort { transaction: 1 });
        harness.events();
        assert_eq!(values_by_place(&harness), (1, 1));
        harness.transaction(client, connection, 2, &["s"], Mode::ReadOnly);
        assert_eq!(harness.get(client, 2, "s", number(1.0)), Some(value(&large(1))));
        harness.commit(client, 2);
        usage
    };

    let mut harness = flaky(&rows);
    let client = harness.client();
    let (connection, _) = harness.open(client, "db", None);
    assert_eq!(values_by_place(&harness), (1, 1));
    assert_eq!(harness.backend.usage(STORAGE_KEY), usage);
    harness.transaction(client, connection, 1, &["s"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 1, "s", number(1.0)), Some(value(&large(1))));

    // A value that cannot be read fails the request for it, but not one for its key.
    readable.set(false);
    let source = || Source::ObjectStore(name("s"));
    let range = || KeyRange::only(number(1.0));
    let get = Operation::Get {
        source: source(),
        range: range(),
    };
    let error = harness.operation(client, 1, get).err().unwrap();
    assert_eq!(error.kind, ErrorKind::NotReadable);
    let get_key = Operation::GetKey {
        source: source(),
        range: range(),
    };
    assert!(matches!(
        harness.operation(client, 1, get_key),
        Ok(OperationResult::OptionalKey(Some(_)))
    ));

    // A cursor stays where it is if it cannot read the value of the next record.
    let open_cursor = Operation::OpenCursor {
        cursor: 1,
        source: source(),
        range: KeyRange::unbounded(),
        direction: Direction::Prev,
        key_only: false,
    };
    assert!(matches!(
        harness.operation(client, 1, open_cursor),
        Ok(OperationResult::Cursor(Some(record))) if record.key.value_as_double() == 2.0
    ));
    let iterate = || Operation::IterateCursor {
        cursor: 1,
        key: None,
        primary_key: None,
        count: 1,
    };
    let error = harness.operation(client, 1, iterate()).err().unwrap();
    assert_eq!(error.kind, ErrorKind::NotReadable);
    readable.set(true);
    assert!(matches!(
        harness.operation(client, 1, iterate()),
        Ok(OperationResult::Cursor(Some(record))) if record.value == Some(value(&large(1)))
    ));
    harness.commit(client, 1);
    harness.backend.handle(client, Request::Close { connection });

    // An upgrade that adds an index writes every record again, those that are only in the profile too.
    let (connection, upgrade) = harness.open(client, "db", Some(2));
    let upgrade = upgrade.unwrap();
    let create_index = Operation::CreateIndex {
        store: name("s"),
        name: name("i"),
        key_path: KeyPath::String(name("i")),
        unique: false,
        multi_entry: false,
    };
    harness.operation(client, upgrade, create_index).unwrap();
    harness.commit(client, upgrade);
    harness.transaction(client, connection, 2, &["s"], Mode::ReadOnly);
    assert_eq!(harness.get(client, 2, "s", number(1.0)), Some(value(&large(1))));
}

#[test]
fn prevunique_reads_no_value_of_a_record_that_it_walks_past() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let mut harness = persistent_harness(&rows);
    let client = harness.client();
    let (connection, upgrade) = harness.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    harness.create_store(client, upgrade, "s", false);
    let create_index = Operation::CreateIndex {
        store: name("s"),
        name: name("email"),
        key_path: KeyPath::String(name("email")),
        unique: false,
        multi_entry: false,
    };
    harness.operation(client, upgrade, create_index).unwrap();
    let large = |byte: u8| vec![byte; persistence::LARGEST_VALUE_IN_MEMORY + 1];
    for key in 1..=3 {
        let put = Operation::Put {
            store: name("s"),
            value: large(key).into(),
            key: Some(number(f64::from(key))),
            index_keys: vec![NamedIndexKeys {
                index: name("email"),
                keys: IndexKeys::Keys(vec![string("a@x.co")]),
            }],
            no_overwrite: false,
        };
        harness.operation(client, upgrade, put).unwrap();
    }
    harness.commit(client, upgrade);

    // The values of the records that are not in the result cannot be read, which does not matter.
    rows.borrow_mut().records.retain(|_, (value, _)| value[0] == 1);
    harness.transaction(client, connection, 1, &["s"], Mode::ReadOnly);
    let get_all = Operation::GetAll {
        source: Source::Index {
            store: name("s"),
            index: name("email"),
        },
        range: KeyRange::unbounded(),
        count: None,
        direction: Direction::PrevUnique,
        retrieve: Retrieve::Values,
    };
    let Ok(OperationResult::Records(records)) = harness.operation(client, 1, get_all) else {
        panic!("the records are read");
    };
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].primary_key.value_as_double(), 1.0);
    assert_eq!(records[0].value, Some(value(&large(1))));
}

fn limit_memory(harness: &mut Harness, bytes: u64) {
    harness.backend.memory.limit = bytes;
}

#[test]
fn the_memory_limit_counts_indexes_across_commits() {
    let mut h = Harness::new();
    limit_memory(&mut h, 128 * 1024);
    let client = h.client();
    let (connection, upgrade) = h.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    h.create_store(client, upgrade, "s", false);
    let indexes = ["a", "b", "c", "d", "e", "f"];
    for index in indexes {
        h.operation(
            client,
            upgrade,
            Operation::CreateIndex {
                store: name("s"),
                name: name(index),
                key_path: KeyPath::String(name(index)),
                unique: false,
                multi_entry: false,
            },
        )
        .unwrap();
    }
    h.commit(client, upgrade);
    for id in 1..=32 {
        h.transaction(client, connection, id, &["s"], Mode::ReadWrite);
        for n in 0..8 {
            let key = (id * 8 + n) as f64;
            let put = Operation::Put {
                store: name("s"),
                key: Some(number(key)),
                value: vec![1].into(),
                no_overwrite: false,
                index_keys: indexes
                    .map(|index| NamedIndexKeys {
                        index: name(index),
                        keys: IndexKeys::Keys(vec![number(key)]),
                    })
                    .into(),
            };
            if let Err(error) = h.operation(client, id, put) {
                assert_eq!(error.kind, ErrorKind::QuotaExceeded);
                assert!(id > 2);
                assert_eq!(h.get(client, id, "s", number(key)), None);
                assert_eq!(h.get(client, id, "s", number(8.0)), Some(vec![1]));
                return;
            }
        }
        h.commit(client, id);
    }
    panic!("the indexed records exceeded the memory budget");
}

#[test]
fn the_memory_limit_is_shared_and_an_abort_releases_it() {
    let mut h = Harness::new();
    let mut private = Harness::new();
    for session in [&mut h, &mut private] {
        limit_memory(session, 256 * 1024);
    }
    let a = h.client();
    let b = h.client_of("other");
    let c = private.client();
    let first = h.database_with_records(a, &[]);
    let second = h.database_with_records(b, &[]);
    let third = private.database_with_records(c, &[]);
    h.transaction(a, first, 1, &["store"], Mode::ReadWrite);
    h.transaction(b, second, 2, &["store"], Mode::ReadWrite);
    private.transaction(c, third, 1, &["store"], Mode::ReadWrite);
    let large = vec![0; 80 * 1024];
    for n in 1..=3 {
        h.put(a, 1, "store", Some(number(f64::from(n))), &large).unwrap();
    }
    assert_eq!(
        h.put(a, 1, "store", Some(number(4.0)), &large)
            .err()
            .expect("growth must fail")
            .kind,
        ErrorKind::QuotaExceeded
    );
    for (session, client, id) in [(&mut private, c, 1), (&mut h, b, 2)] {
        assert_eq!(
            session
                .put(client, id, "store", Some(number(4.0)), &large)
                .err()
                .expect("growth must fail")
                .kind,
            ErrorKind::QuotaExceeded
        );
    }
    h.backend.handle(a, Request::Abort { transaction: 1 });
    h.put(b, 2, "store", Some(number(4.0)), &large).unwrap();
    private.put(c, 1, "store", Some(number(4.0)), &large).unwrap();
}

#[test]
fn an_over_budget_profile_can_be_read_replaced_and_cleared() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let bytes = vec![1; 48 * 1024];
    {
        let mut h = persistent_harness(&rows);
        let client = h.client();
        h.database_with_records(client, &[(1.0, &bytes), (2.0, &bytes)]);
    }
    let mut h = persistent_harness(&rows);
    limit_memory(&mut h, 32 * 1024);
    let client = h.client();
    let (connection, _) = h.open(client, "db", None);
    h.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    assert_eq!(
        h.put(client, 1, "store", Some(number(3.0)), b"x")
            .err()
            .expect("growth must fail")
            .kind,
        ErrorKind::QuotaExceeded
    );
    assert_eq!(h.get(client, 1, "store", number(1.0)), Some(bytes.clone()));
    let cursor = h
        .operation(
            client,
            1,
            Operation::OpenCursor {
                cursor: 1,
                source: Source::ObjectStore(name("store")),
                range: KeyRange::unbounded(),
                direction: Direction::Next,
                key_only: false,
            },
        )
        .unwrap();
    assert!(matches!(cursor, OperationResult::Cursor(Some(record)) if record.value == Some(bytes.clone())));
    h.put(client, 1, "store", Some(number(1.0)), &bytes).unwrap();
    h.operation(
        client,
        1,
        Operation::Delete {
            store: name("store"),
            range: KeyRange::only(number(2.0)),
        },
    )
    .unwrap();
    h.commit(client, 1);
    h.transaction(client, connection, 2, &["store"], Mode::ReadWrite);
    assert!(h.get(client, 2, "store", number(2.0)).is_none());
    h.operation(client, 2, Operation::Clear { store: name("store") })
        .unwrap();
    assert_eq!(
        h.put(client, 2, "store", Some(number(3.0)), b"x")
            .err()
            .expect("growth must fail")
            .kind,
        ErrorKind::QuotaExceeded
    );
    h.commit(client, 2);
    h.transaction(client, connection, 3, &["store"], Mode::ReadWrite);
    h.put(client, 3, "store", Some(number(3.0)), b"x").unwrap();
}

#[test]
fn index_population_past_the_memory_limit_leaves_the_old_version() {
    let mut h = Harness::new();
    limit_memory(&mut h, 32 * 1024);
    let client = h.client();
    let connection = h.database_with_records(client, &[(1.0, b"kept")]);
    h.backend.handle(client, Request::Close { connection });
    let (_, upgrade) = h.open(client, "db", Some(2));
    let upgrade = upgrade.unwrap();
    h.operation(
        client,
        upgrade,
        Operation::CreateIndex {
            store: name("store"),
            name: name("idx"),
            key_path: KeyPath::String(name("k")),
            unique: false,
            multi_entry: true,
        },
    )
    .unwrap();
    h.operation(
        client,
        upgrade,
        Operation::PopulateIndex {
            store: name("store"),
            index: name("idx"),
        },
    )
    .unwrap();
    let result = h.operation(
        client,
        upgrade,
        Operation::AddIndexKeys {
            store: name("store"),
            index: name("idx"),
            entries: vec![IndexKeyEntry {
                primary_key: number(1.0),
                keys: (0..256).map(|n| number(f64::from(n))).collect(),
            }],
        },
    );
    assert_eq!(result.err().unwrap().kind, ErrorKind::QuotaExceeded);
    h.backend.handle(client, Request::Abort { transaction: upgrade });
    for (_, event) in h.events() {
        if let Event::OpenFailed { request, .. } = event {
            h.backend.handle(client, Request::OpenHandled { request });
        }
    }
    let (connection, upgrade) = h.open(client, "db", Some(1));
    assert!(upgrade.is_none());
    h.transaction(client, connection, 1, &["store"], Mode::ReadOnly);
    assert_eq!(h.get(client, 1, "store", number(1.0)), Some(value(b"kept")));
}

#[test]
fn committing_a_large_value_releases_its_memory_but_not_its_storage_quota() {
    let rows = Rc::new(core::cell::RefCell::new(Rows::default()));
    let mut h = persistent_harness(&rows);
    limit_memory(&mut h, 100 * 1024);
    let client = h.client();
    let connection = h.database_with_records(client, &[]);
    let large = vec![1; 80 * 1024];
    h.transaction(client, connection, 1, &["store"], Mode::ReadWrite);
    h.put(client, 1, "store", Some(number(1.0)), &large).unwrap();
    assert_eq!(
        h.put(client, 1, "store", Some(number(2.0)), &large)
            .err()
            .expect("both values are resident")
            .kind,
        ErrorKind::QuotaExceeded
    );
    h.commit(client, 1);
    h.transaction(client, connection, 2, &["store"], Mode::ReadWrite);
    h.put(client, 2, "store", Some(number(2.0)), &large).unwrap();
    h.commit(client, 2);
    assert!(h.backend.usage(STORAGE_KEY) > 160 * 1024);
}

#[test]
fn a_put_waiting_for_another_writer_counts_against_the_memory_limit() {
    let mut h = Harness::new();
    limit_memory(&mut h, 100 * 1024);
    let client = h.client();
    let connection = h.database_with_records(client, &[]);
    for id in [1, 2] {
        h.transaction(client, connection, id, &["store"], Mode::ReadWrite);
    }
    h.backend.handle(
        client,
        Request::Operation {
            transaction: 2,
            request: 42,
            operation: Operation::Put {
                store: name("store"),
                key: Some(number(1.0)),
                value: vec![1; 80 * 1024].into(),
                index_keys: Vec::new(),
                no_overwrite: false,
            },
        },
    );
    assert_eq!(
        h.put(client, 1, "store", Some(number(2.0)), &vec![2; 80 * 1024])
            .err()
            .expect("the queued value is resident")
            .kind,
        ErrorKind::QuotaExceeded
    );
    h.commit(client, 1);
    assert_eq!(h.get(client, 2, "store", number(1.0)), Some(vec![1; 80 * 1024]));
}

thread_local! {
    pub(super) static FAIL_VALUE_COPY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[test]
fn an_unallocatable_value_fails_in_request_order_without_changing_the_store() {
    use libipc_rust::wire::{Decoder, Encoder};
    let mut h = Harness::new();
    let client = h.client();
    let (connection, upgrade) = h.open(client, "db", Some(1));
    let upgrade = upgrade.unwrap();
    h.create_store(client, upgrade, "s", true);
    h.operation(
        client,
        upgrade,
        Operation::CreateIndex {
            store: name("s"),
            name: name("email"),
            key_path: KeyPath::String(name("email")),
            unique: true,
            multi_entry: false,
        },
    )
    .unwrap();
    h.operation(client, upgrade, put_with_email("s", 1.0, "old")).unwrap();
    h.commit(client, upgrade);
    h.transaction(client, connection, 1, &["s"], Mode::ReadWrite);
    h.transaction(client, connection, 2, &["s"], Mode::ReadWrite);
    for (request, key) in [(11, Some(number(1.0))), (12, None)] {
        let mut encoder = Encoder::new();
        encoder
            .encode(&Request::Operation {
                transaction: 2,
                request,
                operation: Operation::Put {
                    store: name("s"),
                    value: vec![1; 128 * 1024].into(),
                    no_overwrite: key.is_none(),
                    key,
                    index_keys: vec![NamedIndexKeys {
                        index: name("email"),
                        keys: IndexKeys::Keys(vec![string("new")]),
                    }],
                },
            })
            .unwrap();
        let bytes = encoder.finish().0;
        FAIL_VALUE_COPY.set(true);
        assert!(
            Decoder::new(&bytes[..bytes.len() - 1], Vec::new())
                .decode::<Request>()
                .is_err()
        );
        let decoded = Decoder::new(&bytes, Vec::new()).decode().unwrap();
        FAIL_VALUE_COPY.set(false);
        h.backend.handle(client, decoded);
        assert!(h.events().is_empty());
    }
    let errors: Vec<_> = h
        .commit(client, 1)
        .into_iter()
        .filter_map(|(_, event)| match event {
            Event::OperationFailed {
                transaction: 2,
                request,
                error,
            } => Some((request, error.kind)),
            _ => None,
        })
        .collect();
    assert_eq!(errors, [(11, ErrorKind::Unknown), (12, ErrorKind::Unknown)]);
    FAIL_VALUE_COPY.set(true);
    let read = h.operation(
        client,
        2,
        Operation::Get {
            source: Source::ObjectStore(name("s")),
            range: KeyRange::only(number(1.0)),
        },
    );
    FAIL_VALUE_COPY.set(false);
    assert_eq!(read.err().unwrap().kind, ErrorKind::Unknown);
    assert_eq!(h.get(client, 2, "s", number(1.0)), Some(value(b"old")));
    assert_eq!(get_by_email(&mut h, client, 2, "s", "old"), Some(1.0));
    assert_eq!(get_by_email(&mut h, client, 2, "s", "new"), None);
    assert_eq!(h.put(client, 2, "s", None, b"ok").unwrap().value_as_double(), 2.0);
}
