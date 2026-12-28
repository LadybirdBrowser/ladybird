/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::rc::Rc;

use super::{CACHE_VERSION, DiskCache, Error};
use crate::cache::{
    CacheDigest, create_vary_key, is_cacheable_response, path_for_cache_entry, remove_connection_specific_fields,
    update_header_fields,
};
use crate::header_list::HeaderList;
use ak::time::{Duration, UnixDateTime};

/// The hash AK gives a string of these bytes, as AK::string_hash() works it out.
pub fn string_hash(bytes: &[u8]) -> u32 {
    let mut hash = 0u32;
    for &byte in bytes {
        // NB: AK hashes a string as signed characters, so a byte that is not ASCII is sign-extended.
        hash = hash.wrapping_add(byte as i8 as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

/// The hash AK gives a pair of integers, as AK's pair_int_hash() works it out: the MurmurHash3 64-bit finalizer of
/// the two.
fn pair_int_hash(key1: u32, key2: u32) -> u32 {
    let mut key = (u64::from(key1) << 32) | u64::from(key2);
    key ^= key >> 33;
    key = key.wrapping_mul(0xff51_afd7_ed55_8ccd);
    key ^= key >> 33;
    key = key.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    key ^= key >> 33;
    key as u32
}

/// The hash AK gives a digest, which is its first four bytes.
fn digest_hash(digest: &CacheDigest) -> u32 {
    let [first, second, third, fourth, ..] = digest.bytes;
    u32::from_ne_bytes([first, second, third, fourth])
}

fn read_u32(stream: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    stream.read_exact(&mut bytes)?;
    Ok(u32::from_ne_bytes(bytes))
}

fn read_digest(stream: &mut impl Read) -> io::Result<CacheDigest> {
    let mut digest = CacheDigest::default();
    stream.read_exact(&mut digest.bytes)?;
    Ok(digest)
}

// NB: The fields of the header and the footer are stored one after the other, each in the byte order of the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheHeader {
    pub magic: u32,
    pub version: u32,

    pub cache_key: CacheDigest,
    pub vary_key: CacheDigest,

    pub url_size: u32,
    pub url_hash: u32,

    pub status_code: u32,
    pub reason_phrase_size: u32,
    pub reason_phrase_hash: u32,
}

impl Default for CacheHeader {
    fn default() -> Self {
        Self {
            magic: Self::CACHE_MAGIC,
            version: CACHE_VERSION,
            cache_key: CacheDigest::default(),
            vary_key: CacheDigest::default(),
            url_size: 0,
            url_hash: 0,
            status_code: 0,
            reason_phrase_size: 0,
            reason_phrase_hash: 0,
        }
    }
}

impl CacheHeader {
    pub const CACHE_MAGIC: u32 = 0xcafe_f00d;

    /// The number of bytes that a stored header takes.
    pub const STORED_SIZE: u64 = 7 * 4 + 2 * 32;

    pub fn read_from_stream(stream: &mut impl Read) -> io::Result<Self> {
        Ok(Self {
            magic: read_u32(stream)?,
            version: read_u32(stream)?,
            cache_key: read_digest(stream)?,
            vary_key: read_digest(stream)?,
            url_size: read_u32(stream)?,
            url_hash: read_u32(stream)?,
            status_code: read_u32(stream)?,
            reason_phrase_size: read_u32(stream)?,
            reason_phrase_hash: read_u32(stream)?,
        })
    }

    pub fn write_to_stream(&self, stream: &mut impl Write) -> io::Result<()> {
        stream.write_all(&self.magic.to_ne_bytes())?;
        stream.write_all(&self.version.to_ne_bytes())?;
        stream.write_all(&self.cache_key.bytes)?;
        stream.write_all(&self.vary_key.bytes)?;
        stream.write_all(&self.url_size.to_ne_bytes())?;
        stream.write_all(&self.url_hash.to_ne_bytes())?;
        stream.write_all(&self.status_code.to_ne_bytes())?;
        stream.write_all(&self.reason_phrase_size.to_ne_bytes())?;
        stream.write_all(&self.reason_phrase_hash.to_ne_bytes())?;
        Ok(())
    }

    pub fn hash(&self) -> u32 {
        let mut hash = 0;
        hash = pair_int_hash(hash, self.magic);
        hash = pair_int_hash(hash, self.version);
        hash = pair_int_hash(hash, digest_hash(&self.cache_key));
        hash = pair_int_hash(hash, digest_hash(&self.vary_key));
        hash = pair_int_hash(hash, self.url_size);
        hash = pair_int_hash(hash, self.url_hash);
        hash = pair_int_hash(hash, self.status_code);
        hash = pair_int_hash(hash, self.reason_phrase_size);
        hash = pair_int_hash(hash, self.reason_phrase_hash);
        hash
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheFooter {
    pub data_size: u64,
    pub header_hash: u32,
}

impl CacheFooter {
    pub fn write_to_stream(&self, stream: &mut impl Write) -> io::Result<()> {
        stream.write_all(&self.data_size.to_ne_bytes())?;
        stream.write_all(&self.header_hash.to_ne_bytes())?;
        Ok(())
    }

    pub fn read_from_stream(stream: &mut impl Read) -> io::Result<Self> {
        let mut data_size = [0; 8];
        stream.read_exact(&mut data_size)?;
        Ok(Self {
            data_size: u64::from_ne_bytes(data_size),
            header_hash: read_u32(stream)?,
        })
    }
}

/// The file of a cache entry, and where the body of the response is in it.
#[derive(Debug)]
pub struct CacheEntryBodyFile {
    pub file: File,
    pub offset: u64,
    pub size: u64,
}

/// What the disk cache and the request that has a cache entry open share about the entry.
pub(super) struct OpenEntryState {
    pub(super) cache_key: CacheDigest,
    pub(super) is_writer: bool,
    pub(super) is_open: Cell<bool>,
    pub(super) marked_for_deletion: Cell<bool>,
    // A clear must be able to close the file even if the transfer never makes progress again.
    file_being_written: RefCell<Option<BufWriter<File>>>,
}

impl OpenEntryState {
    pub(super) fn cancel_write(&self) {
        self.marked_for_deletion.set(true);
        if let Some(file) = self.file_being_written.take() {
            // Discard any bytes still buffered instead of flushing them on drop.
            drop(file.into_parts());
        }
    }
}

// A cache entry is an amalgamation of all information needed to reconstruct HTTP responses. It is created once we have
// received the response headers for a request. The body is streamed into the entry as it is received. The cache format
// on disk is:
//
//     [CacheHeader][URL][ReasonPhrase][Data][CacheFooter]
struct CacheEntry {
    disk_cache: DiskCache,
    open_state: Rc<OpenEntryState>,

    cache_key: CacheDigest,
    vary_key: CacheDigest,

    url: String,
    path: Option<PathBuf>,

    cache_header: CacheHeader,
    cache_footer: CacheFooter,
}

impl CacheEntry {
    fn new(
        disk_cache: &DiskCache,
        is_writer: bool,
        cache_key: &CacheDigest,
        vary_key: &CacheDigest,
        url: String,
        path: Option<PathBuf>,
        cache_header: CacheHeader,
    ) -> Self {
        Self {
            disk_cache: disk_cache.clone(),
            // NB: The entry is open once the disk cache has it among its open entries.
            open_state: Rc::new(OpenEntryState {
                cache_key: *cache_key,
                is_writer,
                is_open: Cell::new(false),
                marked_for_deletion: Cell::new(false),
                file_being_written: RefCell::new(None),
            }),
            cache_key: *cache_key,
            vary_key: *vary_key,
            url,
            path,
            cache_header,
            cache_footer: CacheFooter::default(),
        }
    }

    fn is_open(&self) -> bool {
        self.open_state.is_open.get()
    }

    fn is_marked_for_deletion(&self) -> bool {
        self.open_state.marked_for_deletion.get()
    }

    fn remove(&self) {
        // The operation that marked the entry owns its removal. In particular, a failed
        // clear needs the index row to find the file again, even if a reader fails too.
        if self.is_marked_for_deletion() {
            return;
        }
        if self.path.is_none() {
            return;
        }
        self.disk_cache
            .with_state(|state| state.index.remove_entry(&self.cache_key, &self.vary_key));
    }

    fn close_and_destroy_cache_entry(&self) {
        self.disk_cache.cache_entry_closed(&self.open_state);
    }
}

const ENTRY_IS_CLOSED: Error = Error::Message("Cache entry is closed");
const ENTRY_HAS_BEEN_DELETED: Error = Error::Message("Cache entry has been deleted");

/// A cache entry that a request is storing a response in. The entry closes when the response is flushed to it or
/// anything fails, and nothing can be done with a closed entry. A writer that goes away while its entry is open
/// removes what it wrote.
pub struct CacheEntryWriter {
    entry: CacheEntry,

    temporary_path: Option<PathBuf>,
    response_headers: Option<HeaderList>,
    data_offset: u64,

    request_time: UnixDateTime,
    response_time: UnixDateTime,
    request_sent_stored_authorization: bool,

    current_time_offset_for_testing: Duration,
}

impl CacheEntryWriter {
    pub(super) fn create(
        disk_cache: &DiskCache,
        cache_key: &CacheDigest,
        url: String,
        request_time: UnixDateTime,
        current_time_offset_for_testing: Duration,
    ) -> Result<Self, Error> {
        let cache_header = CacheHeader {
            cache_key: *cache_key,
            url_size: u32::try_from(url.len()).map_err(|_| Error::Message("URL is too long"))?,
            url_hash: string_hash(url.as_bytes()),
            ..CacheHeader::default()
        };

        Ok(Self {
            entry: CacheEntry::new(
                disk_cache,
                true,
                cache_key,
                &CacheDigest::default(),
                url,
                None,
                cache_header,
            ),
            temporary_path: None,
            response_headers: None,
            data_offset: 0,
            request_time,
            response_time: request_time,
            request_sent_stored_authorization: false,
            current_time_offset_for_testing,
        })
    }

    /// The stored credentials that a request sent are not among its headers.
    pub fn set_request_sent_stored_authorization(&mut self) {
        self.request_sent_stored_authorization = true;
    }

    pub(super) fn open_state(&self) -> &Rc<OpenEntryState> {
        &self.entry.open_state
    }

    pub fn cache_key(&self) -> &CacheDigest {
        &self.entry.cache_key
    }

    pub fn body_size(&self) -> u64 {
        self.entry.cache_footer.data_size
    }

    pub fn remove(&self) {
        self.entry.remove();
    }

    pub fn write_status_and_reason(
        &mut self,
        status_code: u32,
        reason_phrase: Option<&str>,
        request_headers: &HeaderList,
        received_response_headers: &HeaderList,
    ) -> Result<(), Error> {
        if !self.entry.is_open() {
            return Err(ENTRY_IS_CLOSED);
        }

        let response_headers = remove_connection_specific_fields(received_response_headers);

        if self.entry.is_marked_for_deletion() {
            self.remove_incomplete_entry();
            return Err(ENTRY_HAS_BEEN_DELETED);
        }

        self.response_time = UnixDateTime::now() + self.current_time_offset_for_testing;
        self.entry.cache_header.status_code = status_code;

        let result = self.write_header(status_code, reason_phrase, request_headers, &response_headers);
        if result.is_err() {
            self.remove_incomplete_entry();
        }

        result
    }

    fn write_header(
        &mut self,
        status_code: u32,
        reason_phrase: Option<&str>,
        request_headers: &HeaderList,
        response_headers: &HeaderList,
    ) -> Result<(), Error> {
        if let Some(reason_phrase) = reason_phrase {
            self.entry.cache_header.reason_phrase_size =
                u32::try_from(reason_phrase.len()).map_err(|_| Error::Message("Reason phrase is too long"))?;
            self.entry.cache_header.reason_phrase_hash = string_hash(reason_phrase.as_bytes());
        }

        // This 304 answers the client's preconditions, not the cache's validators.
        if status_code == 304 {
            return Err(Error::Message("Response is not modified"));
        }

        let vary_key = create_vary_key(request_headers, response_headers)
            .filter(|_| is_cacheable_response(status_code, response_headers));
        let Some(vary_key) = vary_key else {
            // A response that cannot be stored still replaces the stored responses that the request selects.
            self.entry
                .disk_cache
                .remove_entries_selected_by(&self.entry.cache_key, request_headers);
            return Err(Error::Message("Response is not cacheable"));
        };

        self.entry.vary_key = vary_key;
        self.entry.cache_header.vary_key = vary_key;

        // Trailer fields were not considered when deciding cacheability.
        self.response_headers = Some(response_headers.clone());

        let cache_directory = self.entry.disk_cache.cache_directory();
        let path = path_for_cache_entry(cache_directory, &self.entry.cache_key, &self.entry.vary_key);
        let temporary_path = path.with_extension("tmp");

        self.entry.path = Some(path);
        self.temporary_path = Some(temporary_path.clone());

        // NB: We store a response that is already stale too, even one that has no validator to revalidate it with. A
        //     request whose cache mode is "force-cache" or "only-if-cached" uses a stored response "not paying
        //     attention to staleness". A history traversal is such a request, and it can only show the page as it was
        //     if the response is here.

        let _ = std::fs::remove_file(&temporary_path);

        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o644);
        let mut file = BufWriter::new(options.open(&temporary_path)?);

        self.entry.cache_header.write_to_stream(&mut file)?;
        file.write_all(self.entry.url.as_bytes())?;
        if let Some(reason_phrase) = reason_phrase {
            file.write_all(reason_phrase.as_bytes())?;
        }
        self.data_offset = CacheHeader::STORED_SIZE
            + u64::from(self.entry.cache_header.url_size)
            + u64::from(self.entry.cache_header.reason_phrase_size);
        self.entry.open_state.file_being_written.replace(Some(file));

        Ok(())
    }

    pub fn write_data(&mut self, data: &[u8]) -> Result<(), Error> {
        if !self.entry.is_open() {
            return Err(ENTRY_IS_CLOSED);
        }

        if self.entry.is_marked_for_deletion() {
            self.remove_incomplete_entry();
            return Err(ENTRY_HAS_BEEN_DELETED);
        }

        let maximum_disk_cache_entry_size = self
            .entry
            .disk_cache
            .with_state(|state| state.index.maximum_disk_cache_entry_size());

        let data_size = self.entry.cache_footer.data_size.saturating_add(data.len() as u64);
        if data_size > maximum_disk_cache_entry_size {
            self.remove_incomplete_entry();
            return Err(Error::Message("Cache entry size exceeds allowed maximum"));
        }

        let result = match &mut *self.entry.open_state.file_being_written.borrow_mut() {
            Some(file) => file.write_all(data).map_err(Error::from),
            None => Err(Error::Message("Cache entry has no status")),
        };
        if result.is_err() {
            self.remove_incomplete_entry();
            return result;
        }

        self.entry.cache_footer.data_size = data_size;
        Ok(())
    }

    /// Finishes the entry, which makes it one that requests find, and closes it.
    pub fn flush(&mut self, request_headers: &HeaderList) -> Result<(), Error> {
        self.flush_impl(request_headers, false).map(|_| ())
    }

    /// Finishes and closes the entry as `flush()` does, and gives the file that has the stored body.
    pub fn flush_and_take_body_file(&mut self, request_headers: &HeaderList) -> Result<CacheEntryBodyFile, Error> {
        self.flush_impl(request_headers, true)?
            .ok_or(Error::Message("Cache entry has no body file"))
    }

    fn flush_impl(
        &mut self,
        request_headers: &HeaderList,
        take_body_file: bool,
    ) -> Result<Option<CacheEntryBodyFile>, Error> {
        if !self.entry.is_open() {
            return Err(ENTRY_IS_CLOSED);
        }

        let result = self.finish_file_and_create_index_entry(request_headers, take_body_file);
        self.entry.close_and_destroy_cache_entry();
        result
    }

    fn finish_file_and_create_index_entry(
        &mut self,
        request_headers: &HeaderList,
        take_body_file: bool,
    ) -> Result<Option<CacheEntryBodyFile>, Error> {
        if self.entry.is_marked_for_deletion() {
            self.remove_incomplete_temporary_file();
            return Err(ENTRY_HAS_BEEN_DELETED);
        }
        let (Some(path), Some(temporary_path), Some(mut file), Some(response_headers)) = (
            self.entry.path.clone(),
            self.temporary_path.clone(),
            self.entry.open_state.file_being_written.take(),
            self.response_headers.take(),
        ) else {
            self.remove_incomplete_temporary_file();
            return Err(Error::Message("Cache entry has no status"));
        };

        self.entry.cache_footer.header_hash = self.entry.cache_header.hash();

        let moved = self
            .entry
            .cache_footer
            .write_to_stream(&mut file)
            .and_then(|()| file.flush())
            .and_then(|()| {
                drop(file);
                std::fs::rename(&temporary_path, &path)
            });
        if let Err(error) = moved {
            self.remove_incomplete_temporary_file();
            return Err(error.into());
        }

        let body_file = if take_body_file {
            Some(CacheEntryBodyFile {
                file: File::open(&path)?,
                offset: self.data_offset,
                size: self.entry.cache_footer.data_size,
            })
        } else {
            None
        };

        let created = self.entry.disk_cache.with_state(|state| {
            state.index.create_entry(
                &self.entry.cache_key,
                &self.entry.vary_key,
                &self.entry.url,
                request_headers,
                &response_headers,
                self.entry.cache_footer.data_size,
                self.request_time,
                self.response_time,
                self.request_sent_stored_authorization,
            )
        });
        if let Err(error) = created {
            self.entry.remove();
            return Err(error);
        }

        self.entry
            .disk_cache
            .remove_variants_exceeding_limit(&self.entry.cache_key, &self.entry.vary_key);
        self.entry.disk_cache.remove_entries_exceeding_cache_limit();

        Ok(body_file)
    }

    /// Gives up on the entry: removes what was written to it, and closes it.
    pub fn remove_incomplete_entry(&mut self) {
        self.remove_incomplete_temporary_file();
        self.entry.close_and_destroy_cache_entry();
    }

    fn remove_incomplete_temporary_file(&self) {
        let Some(temporary_path) = &self.temporary_path else {
            return;
        };
        let _ = std::fs::remove_file(temporary_path);
    }
}

impl Drop for CacheEntryWriter {
    fn drop(&mut self) {
        if self.entry.is_open() {
            self.remove_incomplete_entry();
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RevalidationType {
    #[default]
    None,
    MustRevalidate,
    StaleWhileRevalidate,
}

/// How far sending the body of a cache entry through a socket got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendProgress {
    /// The whole body is sent, and the entry is closed.
    Complete { bytes_sent: u64 },

    /// The socket takes no more for now. There is more to send once it can be written to.
    WouldBlock,

    /// Sending failed, and the entry is removed and closed.
    Failed { bytes_sent: u64 },
}

/// A cache entry that a request is reading a stored response from. Nothing can be done with a closed entry but ask
/// what the response is. A reader that goes away closes its entry.
pub struct CacheEntryReader {
    entry: CacheEntry,

    file: File,
    bytes_sent: u64,

    reason_phrase: Option<String>,
    response_headers: HeaderList,

    revalidation_type: RevalidationType,
    request_sent_authorization: bool,

    data_offset: u64,
    data_size: u64,
}

fn read_string(stream: &mut impl Read, size: u32) -> Result<String, Error> {
    let mut bytes = Vec::new();
    stream.take(u64::from(size)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != u64::from(size) {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    String::from_utf8(bytes).map_err(|_| Error::Message("Input was not valid UTF-8"))
}

impl CacheEntryReader {
    pub(super) fn create(
        disk_cache: &DiskCache,
        cache_key: &CacheDigest,
        vary_key: &CacheDigest,
        expected_url: &str,
        response_headers: HeaderList,
        data_size: u64,
        request_sent_authorization: bool,
    ) -> Result<Self, Error> {
        let path = path_for_cache_entry(disk_cache.cache_directory(), cache_key, vary_key);

        let mut file = File::open(&path)?;

        let result = (|| {
            let cache_header = CacheHeader::read_from_stream(&mut file)?;

            if cache_header.magic != CacheHeader::CACHE_MAGIC {
                return Err(Error::Message("Magic value mismatch"));
            }
            if cache_header.version != CACHE_VERSION {
                return Err(Error::Message("Version mismatch"));
            }

            if cache_header.cache_key != *cache_key || cache_header.vary_key != *vary_key {
                return Err(Error::Message("Key mismatch"));
            }

            if cache_header.url_size as usize != expected_url.len() {
                return Err(Error::Message("URL mismatch"));
            }
            let url = read_string(&mut file, cache_header.url_size)?;
            if url != expected_url {
                return Err(Error::Message("URL mismatch"));
            }
            if string_hash(url.as_bytes()) != cache_header.url_hash {
                return Err(Error::Message("URL hash mismatch"));
            }

            let mut reason_phrase = None;
            if cache_header.reason_phrase_size != 0 {
                let stored_reason_phrase = read_string(&mut file, cache_header.reason_phrase_size)?;
                if string_hash(stored_reason_phrase.as_bytes()) != cache_header.reason_phrase_hash {
                    return Err(Error::Message("Reason phrase hash mismatch"));
                }
                reason_phrase = Some(stored_reason_phrase);
            }

            Ok((cache_header, url, reason_phrase))
        })();

        let (cache_header, url, reason_phrase) = match result {
            Ok(result) => result,
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                return Err(error);
            }
        };

        let data_offset =
            CacheHeader::STORED_SIZE + u64::from(cache_header.url_size) + u64::from(cache_header.reason_phrase_size);

        Ok(Self {
            entry: CacheEntry::new(disk_cache, false, cache_key, vary_key, url, Some(path), cache_header),
            file,
            bytes_sent: 0,
            reason_phrase,
            response_headers,
            revalidation_type: RevalidationType::None,
            request_sent_authorization,
            data_offset,
            data_size,
        })
    }

    pub(super) fn open_state(&self) -> &Rc<OpenEntryState> {
        &self.entry.open_state
    }

    pub fn cache_key(&self) -> &CacheDigest {
        &self.entry.cache_key
    }

    pub fn remove(&self) {
        self.entry.remove();
    }

    pub fn revalidation_type(&self) -> RevalidationType {
        self.revalidation_type
    }

    pub fn request_sent_authorization(&self) -> bool {
        self.request_sent_authorization
    }

    /// Whether the entry still has a response to read, which it no longer has once it is closed or deleted.
    pub fn has_response(&self) -> bool {
        self.entry.is_open() && !self.entry.is_marked_for_deletion()
    }

    pub fn set_revalidation_type(&mut self, revalidation_type: RevalidationType) {
        self.revalidation_type = revalidation_type;
    }

    pub fn body_size(&self) -> u64 {
        self.data_size
    }

    pub fn status_code(&self) -> u32 {
        self.entry.cache_header.status_code
    }

    pub fn reason_phrase(&self) -> Option<&str> {
        self.reason_phrase.as_deref()
    }

    pub fn response_headers(&self) -> &HeaderList {
        &self.response_headers
    }

    pub fn revalidation_succeeded(
        &mut self,
        response_headers: &HeaderList,
        request_time: UnixDateTime,
        response_time: UnixDateTime,
        request_sent_authorization: bool,
    ) {
        if !self.has_response() {
            return;
        }

        update_header_fields(&mut self.response_headers, response_headers);
        self.request_sent_authorization |= request_sent_authorization;

        // The stored response is now as fresh as the response to the validation request, so its age counts from that
        // request rather than from the one that stored it.
        // https://httpwg.org/specs/rfc9111.html#freshening.responses
        let updated = self.entry.disk_cache.with_state(|state| {
            state.index.update_response_headers(
                &self.entry.cache_key,
                &self.entry.vary_key,
                &self.response_headers,
                request_time,
                response_time,
                request_sent_authorization,
            )
        });
        if updated.is_err() {
            self.entry.remove();
        } else {
            self.entry.disk_cache.remove_entries_exceeding_cache_limit();
        }

        if self.revalidation_type != RevalidationType::MustRevalidate {
            self.entry.close_and_destroy_cache_entry();
        }
    }

    pub fn revalidation_failed(&mut self) {
        if !self.entry.is_open() {
            return;
        }

        self.entry.remove();
        self.entry.close_and_destroy_cache_entry();
    }

    /// Sends as much of the body as `transfer` takes without blocking, from where the last call left off. `transfer`
    /// is given the file, an offset into it and a length, and gives how many bytes of that range it moved. The caller
    /// calls this again, once more can be moved, for as long as it gives `SendProgress::WouldBlock`.
    pub fn send_without_blocking(
        &mut self,
        mut transfer: impl FnMut(&File, u64, u64) -> io::Result<u64>,
    ) -> SendProgress {
        if !self.entry.is_open() {
            return SendProgress::Failed {
                bytes_sent: self.bytes_sent,
            };
        }

        loop {
            if self.entry.is_marked_for_deletion() {
                return self.send_error();
            }

            if self.bytes_sent == self.data_size {
                return self.send_complete();
            }

            match transfer(
                &self.file,
                self.data_offset + self.bytes_sent,
                self.data_size - self.bytes_sent,
            ) {
                // NB: Nothing is sent of a file that is shorter than its entry says, however often that is tried.
                Ok(0) => return self.send_error(),
                Ok(bytes_sent) => self.bytes_sent += bytes_sent,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return SendProgress::WouldBlock,
                Err(_) => return self.send_error(),
            }
        }
    }

    fn send_complete(&mut self) -> SendProgress {
        let progress = if self.read_and_validate_footer().is_err() {
            self.entry.remove();

            SendProgress::Failed {
                bytes_sent: self.bytes_sent,
            }
        } else {
            self.entry.disk_cache.with_state(|state| {
                state
                    .index
                    .update_last_access_time(&self.entry.cache_key, &self.entry.vary_key);
            });

            SendProgress::Complete {
                bytes_sent: self.bytes_sent,
            }
        };

        self.entry.close_and_destroy_cache_entry();
        progress
    }

    fn send_error(&mut self) -> SendProgress {
        // FIXME: We may not want to actually remove the cache file for all errors. For now, let's assume the file is
        //        not useable at this point and remove it.
        self.entry.remove();

        self.entry.close_and_destroy_cache_entry();

        SendProgress::Failed {
            bytes_sent: self.bytes_sent,
        }
    }

    /// Closes the entry, and gives the file that has the stored body.
    pub fn take_body_file(&mut self) -> Result<CacheEntryBodyFile, Error> {
        if !self.entry.is_open() {
            return Err(ENTRY_IS_CLOSED);
        }

        let result = self.validate_and_duplicate_file();
        self.entry.close_and_destroy_cache_entry();
        result
    }

    fn validate_and_duplicate_file(&mut self) -> Result<CacheEntryBodyFile, Error> {
        if self.entry.is_marked_for_deletion() {
            return Err(ENTRY_HAS_BEEN_DELETED);
        }

        if let Err(error) = self.read_and_validate_footer() {
            self.entry.remove();
            return Err(error);
        }

        let file = self.file.try_clone()?;
        self.entry.disk_cache.with_state(|state| {
            state
                .index
                .update_last_access_time(&self.entry.cache_key, &self.entry.vary_key);
        });

        Ok(CacheEntryBodyFile {
            file,
            offset: self.data_offset,
            size: self.data_size,
        })
    }

    /// Reads the start of the body, up to max_size bytes, without changing what is sent or taken. Failing closes the
    /// entry.
    pub fn read_body_prefix(&mut self, max_size: usize) -> Result<Vec<u8>, Error> {
        if !self.entry.is_open() {
            return Err(ENTRY_IS_CLOSED);
        }

        if self.entry.is_marked_for_deletion() {
            self.entry.close_and_destroy_cache_entry();
            return Err(ENTRY_HAS_BEEN_DELETED);
        }

        let prefix_size = (max_size as u64).min(self.data_size);
        let mut prefix = Vec::new();

        let result = (|| {
            self.file.seek(SeekFrom::Start(self.data_offset))?;
            (&self.file).take(prefix_size).read_to_end(&mut prefix)?;
            if prefix.len() as u64 != prefix_size {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            Ok(())
        })();

        if let Err(error) = result {
            self.entry.remove();
            self.entry.close_and_destroy_cache_entry();
            return Err(error.into());
        }

        Ok(prefix)
    }

    fn read_and_validate_footer(&mut self) -> Result<(), Error> {
        self.file.seek(SeekFrom::Start(self.data_offset + self.data_size))?;
        self.entry.cache_footer = CacheFooter::read_from_stream(&mut self.file)?;

        if self.entry.cache_footer.data_size != self.data_size {
            return Err(Error::Message("Invalid data size in footer"));
        }
        if self.entry.cache_footer.header_hash != self.entry.cache_header.hash() {
            return Err(Error::Message("Invalid header hash in footer"));
        }

        Ok(())
    }
}

impl Drop for CacheEntryReader {
    fn drop(&mut self) {
        if self.entry.is_open() {
            self.entry.close_and_destroy_cache_entry();
        }
    }
}

/// Sends up to `source_length` bytes of a file, from `source_offset` on, through a socket, and gives how many it sent.
#[cfg(unix)]
pub fn transfer_file_through_socket(
    source: &File,
    target_socket: std::os::fd::BorrowedFd<'_>,
    source_offset: u64,
    source_length: u64,
) -> io::Result<u64> {
    use std::os::fd::AsRawFd;

    let invalid_range = |_| io::Error::from(io::ErrorKind::InvalidInput);

    #[cfg(target_os = "linux")]
    {
        let mut offset = libc::off_t::try_from(source_offset).map_err(invalid_range)?;
        let length = usize::try_from(source_length).unwrap_or(usize::MAX);

        // SAFETY: Both file descriptors are open for the call, and sendfile() reads and updates the offset through the
        //         pointer, which is to a local.
        let sent = unsafe { libc::sendfile(target_socket.as_raw_fd(), source.as_raw_fd(), &raw mut offset, length) };
        u64::try_from(sent).map_err(|_| io::Error::last_os_error())
    }
    #[cfg(target_os = "macos")]
    {
        let offset = libc::off_t::try_from(source_offset).map_err(invalid_range)?;
        let mut sent_length = libc::off_t::try_from(source_length).unwrap_or(libc::off_t::MAX);

        // SAFETY: Both file descriptors are open for the call, and sendfile() reads and updates the length through the
        //         pointer, which is to a local.
        let result = unsafe {
            libc::sendfile(
                source.as_raw_fd(),
                target_socket.as_raw_fd(),
                offset,
                &raw mut sent_length,
                std::ptr::null_mut(),
                0,
            )
        };
        if result != 0 {
            let error = io::Error::last_os_error();
            if !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) || sent_length == 0 {
                return Err(error);
            }
        }
        u64::try_from(sent_length).map_err(invalid_range)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        use std::os::unix::fs::FileExt;

        let _ = invalid_range;

        let mut buffer = [0; 4096];
        let length = usize::try_from(source_length).map_or(buffer.len(), |length| length.min(buffer.len()));
        let read = source.read_at(&mut buffer[..length], source_offset)?;

        // SAFETY: The socket is open for the call, and the buffer has the bytes that were read into it.
        let sent = unsafe { libc::write(target_socket.as_raw_fd(), buffer.as_ptr().cast(), read) };
        u64::try_from(sent).map_err(|_| io::Error::last_os_error())
    }
}
