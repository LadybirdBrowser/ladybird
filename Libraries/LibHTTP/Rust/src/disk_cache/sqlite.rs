/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The little of SQLite that the cache index needs, set up the way LibDatabase sets a database up, so that both read
//! and write the same files.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;

use super::Error;

#[repr(C)]
struct Sqlite3 {
    _opaque: [u8; 0],
}

#[repr(C)]
struct Sqlite3Statement {
    _opaque: [u8; 0],
}

const SQLITE_OK: c_int = 0;
const SQLITE_NOTADB: c_int = 26;
const SQLITE_ROW: c_int = 100;
const SQLITE_UTF8: u8 = 1;

// NB: This is SQLITE_TRANSIENT, which is not the address of a function, but a value that tells SQLite to make its own
//     copy of what is bound.
const SQLITE_TRANSIENT: isize = -1;

// NB: The libraries that link this crate link SQLite, but the crate's unit tests link no such library.
#[cfg_attr(test, link(name = "sqlite3"))]
unsafe extern "C" {
    fn sqlite3_open(filename: *const c_char, database: *mut *mut Sqlite3) -> c_int;
    fn sqlite3_close(database: *mut Sqlite3) -> c_int;
    fn sqlite3_busy_timeout(database: *mut Sqlite3, milliseconds: c_int) -> c_int;
    fn sqlite3_errstr(error_code: c_int) -> *const c_char;
    fn sqlite3_exec(
        database: *mut Sqlite3,
        sql: *const c_char,
        callback: *const c_void,
        callback_argument: *mut c_void,
        error_message: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_prepare_v2(
        database: *mut Sqlite3,
        sql: *const c_char,
        sql_size: c_int,
        statement: *mut *mut Sqlite3Statement,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(statement: *mut Sqlite3Statement) -> c_int;
    fn sqlite3_step(statement: *mut Sqlite3Statement) -> c_int;
    fn sqlite3_reset(statement: *mut Sqlite3Statement) -> c_int;
    fn sqlite3_bind_parameter_count(statement: *mut Sqlite3Statement) -> c_int;
    fn sqlite3_bind_blob64(
        statement: *mut Sqlite3Statement,
        index: c_int,
        blob: *const c_void,
        size: u64,
        destructor: isize,
    ) -> c_int;
    fn sqlite3_bind_text64(
        statement: *mut Sqlite3Statement,
        index: c_int,
        text: *const c_char,
        size: u64,
        destructor: isize,
        encoding: u8,
    ) -> c_int;
    fn sqlite3_bind_int64(statement: *mut Sqlite3Statement, index: c_int, value: i64) -> c_int;
    fn sqlite3_column_blob(statement: *mut Sqlite3Statement, column: c_int) -> *const c_void;
    fn sqlite3_column_text(statement: *mut Sqlite3Statement, column: c_int) -> *const u8;
    fn sqlite3_column_bytes(statement: *mut Sqlite3Statement, column: c_int) -> c_int;
    fn sqlite3_column_int64(statement: *mut Sqlite3Statement, column: c_int) -> i64;
}

fn sql_error(error_code: c_int) -> Error {
    if error_code == SQLITE_NOTADB {
        return Error::NotADatabase;
    }
    // SAFETY: SQLite has a string, which lives as long as the library does, for every error code.
    let message = unsafe { CStr::from_ptr(sqlite3_errstr(error_code)) };
    Error::Database(message.to_string_lossy().into_owned())
}

fn sql_try(result: c_int) -> Result<(), Error> {
    if result == SQLITE_OK {
        Ok(())
    } else {
        Err(sql_error(result))
    }
}

/// An open database connection, which closes when the database and every statement prepared for it are gone.
struct Connection {
    database: *mut Sqlite3,
}

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: The connection is open, and every statement prepared for it holds it, so they are finalized by now.
        unsafe { sqlite3_close(self.database) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationOutcome {
    Success,
    DatabaseTooNew,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationMode {
    Apply,
    CheckOnly,
}

pub struct Migration<'a> {
    pub version: u32,

    /// May contain multiple statements.
    pub sql: &'a str,
}

/// A value for a placeholder of a statement.
#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Blob(&'a [u8]),
    Text(&'a str),
    Integer(i64),
}

const BUSY_TIMEOUT_MS: c_int = 250;

#[derive(Clone)]
pub struct Database {
    connection: Rc<Connection>,
    database_path: Option<PathBuf>,
}

impl Database {
    pub fn create_memory_backed() -> Result<Self, Error> {
        Self::open(c":memory:", None)
    }

    /// Opens the database `name` of a directory, creating either if it is not there.
    pub fn create(directory: &Path, name: &str) -> Result<Self, Error> {
        std::fs::create_dir_all(directory)?;
        let database_path = directory.join(format!("{name}.db"));

        #[cfg(unix)]
        let path_bytes = std::os::unix::ffi::OsStrExt::as_bytes(database_path.as_os_str()).to_vec();
        #[cfg(not(unix))]
        let path_bytes = database_path.to_string_lossy().into_owned().into_bytes();
        let path = CString::new(path_bytes).map_err(|_| Error::Message("Database path contains an embedded NUL"))?;

        Self::open(&path, Some(database_path))
    }

    /// Removes the database `name` of a directory, which must not be open.
    pub fn remove(directory: &Path, name: &str) -> Result<(), Error> {
        for suffix in ["-wal", "-shm", ""] {
            match std::fs::remove_file(directory.join(format!("{name}.db{suffix}"))) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
        }
        Ok(())
    }

    fn open(filename: &CStr, database_path: Option<PathBuf>) -> Result<Self, Error> {
        let mut sql_database = ptr::null_mut();
        // SAFETY: The file name is a C string, and SQLite stores the connection through the pointer.
        let result = unsafe { sqlite3_open(filename.as_ptr(), &raw mut sql_database) };
        if sql_database.is_null() {
            return Err(sql_error(result));
        }

        // NB: SQLite gives a connection that has to be closed even if it could not open the database.
        let database = Self {
            connection: Rc::new(Connection { database: sql_database }),
            database_path,
        };
        sql_try(result)?;

        // The last connection of another process locks the database while it closes.
        // SAFETY: The connection is open.
        sql_try(unsafe { sqlite3_busy_timeout(sql_database, BUSY_TIMEOUT_MS) })?;

        // https://www.sqlite.org/pragma.html#pragma_journal_mode
        // The journal mode of a new database is set without waiting for the disk, which takes longer than opening the
        // database does otherwise. Whoever opens one has to cope with a file that a power failure left unwritten.
        database.execute_raw("PRAGMA synchronous=OFF;")?;
        database.set_journal_mode_pragma()?;
        // https://www.sqlite.org/pragma.html#pragma_synchronous
        database.execute_raw("PRAGMA synchronous=NORMAL;")?;
        // https://www.sqlite.org/pragma.html#pragma_foreign_keys
        database.execute_raw("PRAGMA foreign_keys=OFF;")?;

        Ok(database)
    }

    fn set_journal_mode_pragma(&self) -> Result<(), Error> {
        let statement = self.prepare_statement("PRAGMA journal_mode=WAL;")?;

        // NB: A database may not be able to use the journal mode it is asked to, as one in memory cannot, and answers
        //     with the one it uses.
        let mut applied_journal_mode = None;
        statement.execute(&[], |row| applied_journal_mode = Some(row.text(0)))?;

        let Some(applied_journal_mode) = applied_journal_mode else {
            return Err(Error::Message("PRAGMA journal_mode returned no mode"));
        };
        let is_known_mode = ["delete", "truncate", "persist", "memory", "wal", "off"]
            .iter()
            .any(|mode| applied_journal_mode.eq_ignore_ascii_case(mode));
        if !is_known_mode {
            return Err(Error::Message("PRAGMA journal_mode returned an unknown mode"));
        }
        Ok(())
    }

    /// Where the database is, or nothing if it is in memory.
    pub fn database_path(&self) -> Option<&Path> {
        self.database_path.as_deref()
    }

    pub fn prepare_statement(&self, sql: &str) -> Result<Statement, Error> {
        let sql_size = c_int::try_from(sql.len()).map_err(|_| Error::Message("Statement is too long"))?;

        let mut statement = ptr::null_mut();
        // SAFETY: The connection is open, the statement text is as long as it is said to be, and SQLite stores the
        //         prepared statement through the pointer.
        sql_try(unsafe {
            sqlite3_prepare_v2(
                self.connection.database,
                sql.as_ptr().cast(),
                sql_size,
                &raw mut statement,
                ptr::null_mut(),
            )
        })?;
        if statement.is_null() {
            return Err(Error::Message("Statement is empty"));
        }

        Ok(Statement {
            statement,
            _connection: Rc::clone(&self.connection),
        })
    }

    /// Runs SQL that takes no values and gives no rows. It may contain multiple statements.
    pub fn execute_raw(&self, sql: &str) -> Result<(), Error> {
        let sql = CString::new(sql).map_err(|_| Error::Message("Statement contains an embedded NUL"))?;
        // SAFETY: The connection is open, and the statement text is a C string. SQLite takes no callback here.
        sql_try(unsafe {
            sqlite3_exec(
                self.connection.database,
                sql.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        })
    }

    /// Brings the schema of a store up to the version of the last migration, by applying the migrations that are newer
    /// than the version the database has recorded for the store. The versions must ascend, from 1 or more.
    pub fn migrate(
        &self,
        store_name: &str,
        migrations: &[Migration<'_>],
        mode: MigrationMode,
    ) -> Result<MigrationOutcome, Error> {
        assert!(migrations.first().is_some_and(|migration| migration.version >= 1));
        assert!(migrations.is_sorted_by(|earlier, later| earlier.version < later.version));
        let latest_version = migrations[migrations.len() - 1].version;

        // Fast path: only reads, so a database from a newer version of Ladybird is left untouched.
        if let Some(recorded) = self.schema_version(store_name)? {
            if recorded > latest_version {
                return Ok(MigrationOutcome::DatabaseTooNew);
            }
            if recorded == latest_version {
                return Ok(MigrationOutcome::Success);
            }
        }

        let transaction = Transaction::begin(self)?;

        self.execute_raw(
            "CREATE TABLE IF NOT EXISTS SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);",
        )?;

        // Re-read under the write lock; a concurrent process may have migrated since the fast path.
        let recorded = self.schema_version(store_name)?;
        if let Some(recorded) = recorded {
            if recorded > latest_version {
                return Ok(MigrationOutcome::DatabaseTooNew);
            }

            if recorded == latest_version {
                if mode == MigrationMode::CheckOnly {
                    return Ok(MigrationOutcome::Success);
                }

                transaction.commit()?;
                return Ok(MigrationOutcome::Success);
            }
        }

        let current_version = recorded.unwrap_or(0);

        if mode == MigrationMode::CheckOnly {
            return Ok(MigrationOutcome::Success);
        }

        for migration in migrations {
            if migration.version <= current_version {
                continue;
            }

            if !migration.sql.is_empty() {
                self.execute_raw(migration.sql)?;
            }
        }

        let update_version = self.prepare_statement(
            "INSERT INTO SchemaVersions (store, version) VALUES (?, ?) ON CONFLICT(store) DO UPDATE SET version = excluded.version;",
        )?;
        update_version.execute(
            &[Value::Text(store_name), Value::Integer(i64::from(latest_version))],
            |_| {},
        )?;

        transaction.commit()?;
        Ok(MigrationOutcome::Success)
    }

    fn table_exists(&self, table: &str) -> Result<bool, Error> {
        let statement = self.prepare_statement("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?;")?;

        let mut exists = false;
        statement.execute(&[Value::Text(table)], |_| exists = true)?;
        Ok(exists)
    }

    fn schema_version(&self, store: &str) -> Result<Option<u32>, Error> {
        if !self.table_exists("SchemaVersions")? {
            return Ok(None);
        }

        let statement = self.prepare_statement("SELECT version FROM SchemaVersions WHERE store = ?;")?;

        let mut version = None;
        // NB: The version is read as its low 32 bits, as LibDatabase reads it.
        statement.execute(&[Value::Text(store)], |row| version = Some(row.integer(0) as u32))?;
        Ok(version)
    }
}

/// A transaction that rolls back unless it is committed.
pub(super) struct Transaction<'a> {
    database: &'a Database,
    active: bool,
}

impl<'a> Transaction<'a> {
    pub(super) fn begin(database: &'a Database) -> Result<Self, Error> {
        database.execute_raw("BEGIN IMMEDIATE;")?;
        Ok(Self { database, active: true })
    }

    pub(super) fn commit(mut self) -> Result<(), Error> {
        self.database.execute_raw("COMMIT;")?;
        self.active = false;
        Ok(())
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Err(error) = self.database.execute_raw("ROLLBACK;") {
            eprintln!("\x1b[31;1mDatabase error\x1b[0m: Unable to roll back transaction: {error}");
        }
    }
}

/// A prepared statement, which is run with a value for each of its placeholders.
pub struct Statement {
    statement: *mut Sqlite3Statement,
    _connection: Rc<Connection>,
}

impl Drop for Statement {
    fn drop(&mut self) {
        // SAFETY: The statement was prepared, and is not finalized before this.
        unsafe { sqlite3_finalize(self.statement) };
    }
}

impl Statement {
    /// Runs the statement with a value for each of its placeholders, in order, and calls `on_result` with each row
    /// that it gives. A statement that fails part of the way has given the rows before that.
    pub fn execute(&self, placeholder_values: &[Value<'_>], mut on_result: impl FnMut(&Row<'_>)) -> Result<(), Error> {
        // SAFETY: The statement is prepared.
        let parameter_count = unsafe { sqlite3_bind_parameter_count(self.statement) };
        assert_eq!(usize::try_from(parameter_count), Ok(placeholder_values.len()));

        for (index, value) in (1..).zip(placeholder_values) {
            self.apply_placeholder(index, *value)?;
        }

        // SAFETY: The statement is prepared, and every placeholder of it is bound.
        while unsafe { sqlite3_step(self.statement) } == SQLITE_ROW {
            on_result(&Row { statement: self });
        }

        // Reset the statement and re-report any sqlite3_step() failure.
        // SAFETY: The statement is prepared.
        sql_try(unsafe { sqlite3_reset(self.statement) })
    }

    fn apply_placeholder(&self, index: c_int, value: Value<'_>) -> Result<(), Error> {
        // SAFETY: The statement is prepared. What a pointer is to is as long as it is said to be, and SQLite copies it
        //         before the call returns, as SQLITE_TRANSIENT asks it to.
        sql_try(unsafe {
            match value {
                Value::Blob(bytes) => {
                    // SQLite binds a null pointer as NULL, so empty blobs need a non-null sentinel.
                    static EMPTY_BLOB: u8 = 0;
                    let blob = if bytes.is_empty() {
                        &raw const EMPTY_BLOB
                    } else {
                        bytes.as_ptr()
                    };
                    sqlite3_bind_blob64(self.statement, index, blob.cast(), bytes.len() as u64, SQLITE_TRANSIENT)
                }
                Value::Text(text) => sqlite3_bind_text64(
                    self.statement,
                    index,
                    text.as_ptr().cast(),
                    text.len() as u64,
                    SQLITE_TRANSIENT,
                    SQLITE_UTF8,
                ),
                Value::Integer(integer) => sqlite3_bind_int64(self.statement, index, integer),
            }
        })
    }
}

/// A row that a statement gave, which is only there while the statement is on it.
pub struct Row<'a> {
    statement: &'a Statement,
}

impl Row<'_> {
    fn column_bytes(&self, column: c_int, data: *const u8) -> Vec<u8> {
        // sqlite3_column_bytes() must follow the accessor; taken first it can report a converted length.
        // SAFETY: The statement is on a row.
        let size = unsafe { sqlite3_column_bytes(self.statement.statement, column) };
        let size = if data.is_null() {
            0
        } else {
            usize::try_from(size).unwrap_or(0)
        };
        // SAFETY: SQLite gave the address of this many bytes, which stay as they are until the statement is stepped
        //         or reset, or an accessor converts the column. None of that happens before they are copied.
        unsafe { ak::slice_from_raw_parts(data, size) }.to_vec()
    }

    pub fn blob(&self, column: c_int) -> Vec<u8> {
        // SAFETY: The statement is on a row.
        let blob = unsafe { sqlite3_column_blob(self.statement.statement, column) };
        self.column_bytes(column, blob.cast())
    }

    pub fn text(&self, column: c_int) -> String {
        // SAFETY: The statement is on a row.
        let text = unsafe { sqlite3_column_text(self.statement.statement, column) };
        String::from_utf8_lossy(&self.column_bytes(column, text)).into_owned()
    }

    pub fn integer(&self, column: c_int) -> i64 {
        // SAFETY: The statement is on a row.
        unsafe { sqlite3_column_int64(self.statement.statement, column) }
    }
}
