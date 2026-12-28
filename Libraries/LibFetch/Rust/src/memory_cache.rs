/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HTTP memory cache of an agent, https://httpwg.org/specs/rfc9111.html

use core::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ak::time::{Duration, UnixDateTime};
use libhttp_rust::cache::{
    CacheDigest, CacheLifetimeStatus, CacheMode, cache_lifetime_status, calculate_age, calculate_freshness_lifetime,
    create_vary_key, has_preconditions, is_cacheable_request, is_cacheable_response, remove_connection_specific_fields,
    request_permits_stale_responses, store_header_and_trailer_fields,
};
use libhttp_rust::header::Header;
use libhttp_rust::header_list::{HeaderList, HeaderListView};

/// A response body that the cache holds.
pub trait CachedBody {
    fn size(&self) -> usize;

    /// Whether the body is a mapped file, whose pages the kernel can drop and read again.
    fn is_mapped(&self) -> bool;
}

/// What the complete entries of a group of caches hold together.
#[derive(Default)]
pub struct MemoryCacheUsage {
    /// The memory the entries take up, including the response bodies that are not mapped files.
    pub bytes_in_memory: usize,
    /// The response bodies that are mapped files, whose pages the kernel can drop and read again.
    pub mapped_bodies: usize,
    /// NB: A group of caches is only used on one thread, and its uses are ordered by this counter.
    last_use: u64,
}

impl MemoryCacheUsage {
    fn next_use(&mut self) -> u64 {
        self.last_use += 1;
        self.last_use
    }
}

/// A memory cache already belongs to a single partition. The URL is serialized without its fragment.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub url: Vec<u8>,
    pub method: Vec<u8>,
}

impl CacheKey {
    fn new(url: &[u8], method: &[u8]) -> Self {
        Self {
            url: url.to_vec(),
            method: method.to_vec(),
        }
    }

    fn bytes_in_memory(&self) -> usize {
        self.url.len() + self.method.len()
    }
}

pub struct Entry<B> {
    vary_key: CacheDigest,

    pub status_code: u32,
    pub reason_phrase: Vec<u8>,
    pub response_headers: HeaderList,
    /// Set when the entry is complete.
    pub response_body: Option<B>,

    request_time: UnixDateTime,
    response_time: UnixDateTime,

    // Set when the entry is complete.
    bytes_in_memory: usize,
    body_is_mapped: bool,
    last_use: u64,
}

fn bytes_in_memory_of<B: CachedBody>(entry: &Entry<B>) -> usize {
    let mut size = size_of::<Entry<B>>() + entry.reason_phrase.len();
    if !entry.body_is_mapped {
        size += entry.response_body.as_ref().map_or(0, CachedBody::size);
    }
    for header in entry.response_headers.headers() {
        size += size_of::<Header>() + header.name.len() + header.value.len();
    }
    size
}

/// What abandoning a pending response does with the stored response it would have replaced. A response that is not
/// stored can still be meant to replace the stored one.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredResponse {
    #[allow(dead_code, reason = "C++ passes it")]
    Keep,
    Retire,
}

pub struct EntryUse {
    pub cache_key: Rc<CacheKey>,
    pub vary_key: CacheDigest,
    pub body_is_mapped: bool,
    pub last_use: u64,
}

pub struct MemoryCache<B: CachedBody> {
    pending_entries: HashMap<CacheKey, Vec<Entry<B>>>,
    // NB: The key is shared with the entry uses that eviction collects, so that collecting them copies no URL.
    complete_entries: HashMap<Rc<CacheKey>, Vec<Entry<B>>>,
    usage: Rc<RefCell<MemoryCacheUsage>>,
}

impl<B: CachedBody> Drop for MemoryCache<B> {
    fn drop(&mut self) {
        let mut usage = self.usage.borrow_mut();
        for (cache_key, entries) in &self.complete_entries {
            usage.bytes_in_memory -= cache_key.bytes_in_memory();
            for entry in entries {
                remove_from_usage(&mut usage, entry);
            }
        }
    }
}

fn add_to_usage<B>(usage: &mut MemoryCacheUsage, entry: &Entry<B>) {
    usage.bytes_in_memory += entry.bytes_in_memory;
    if entry.body_is_mapped {
        usage.mapped_bodies += 1;
    }
}

fn remove_from_usage<B>(usage: &mut MemoryCacheUsage, entry: &Entry<B>) {
    assert!(usage.bytes_in_memory >= entry.bytes_in_memory);
    usage.bytes_in_memory -= entry.bytes_in_memory;
    if entry.body_is_mapped {
        assert!(usage.mapped_bodies > 0);
        usage.mapped_bodies -= 1;
    }
}

// A stored response satisfies a request only if the request header fields nominated by the response's Vary header
// match those of the request that produced the entry, per RFC 9111 4.1.
fn entry_matches_request<B>(request_headers: &(impl HeaderListView + ?Sized), entry: &Entry<B>) -> bool {
    create_vary_key(request_headers, &entry.response_headers) == Some(entry.vary_key)
}

impl<B: CachedBody> MemoryCache<B> {
    pub fn new(usage: Rc<RefCell<MemoryCacheUsage>>) -> Self {
        Self {
            pending_entries: HashMap::new(),
            complete_entries: HashMap::new(),
            usage,
        }
    }

    // https://httpwg.org/specs/rfc9111.html#constructing.responses.from.caches
    pub fn open_entry(
        &mut self,
        url: &[u8],
        method: &[u8],
        request_headers: &(impl HeaderListView + ?Sized),
        cache_mode: CacheMode,
    ) -> Option<&Entry<B>> {
        if cache_mode == CacheMode::Reload || cache_mode == CacheMode::NoCache {
            return None;
        }

        // When presented with a request, a cache MUST NOT reuse a stored response unless:
        // - the presented target URI (Section 7.1 of [HTTP]) and that of the stored response match, and
        // - the request method associated with the stored response allows it to be used for the presented request, and
        if !is_cacheable_request(method, request_headers) {
            return None;
        }

        // AD-HOC: Client preconditions could make a 304 refer to a different representation. Let the origin evaluate them.
        if has_preconditions(request_headers) {
            return None;
        }

        let cache_key = CacheKey::new(url, method);
        let cache_entries = self.complete_entries.get(&cache_key)?;

        // - request header fields nominated by the stored response (if any) match those presented (see Section 4.1), and
        let mut cache_entry: Option<usize> = None;
        for (index, entry) in cache_entries.iter().enumerate() {
            if !entry_matches_request(request_headers, entry) {
                continue;
            }

            // https://httpwg.org/specs/rfc9111.html#caching.negotiated.responses
            // If multiple stored responses match, the cache will need to choose one to use. [...] If such a mechanism is
            // not available, or leads to equally preferred responses, the most recent response (as determined by the Date
            // header field) is chosen, as per Section 4.
            //
            // NB: Receipt time is available for every stored response.
            if cache_entry.is_none_or(|chosen| entry.response_time > cache_entries[chosen].response_time) {
                cache_entry = Some(index);
            }
        }
        let index = cache_entry?;
        let cache_entry = &cache_entries[index];

        // - the stored response does not contain the no-cache directive (Section 5.2.2.4), unless it is successfully
        //   validated (Section 4.3), and
        // - the stored response is one of the following:
        //       * fresh (see Section 4.2), or
        //       * allowed to be served stale (see Section 4.2.4), or
        //       * successfully validated (see Section 4.3).
        let freshness_lifetime =
            calculate_freshness_lifetime(cache_entry.status_code, &cache_entry.response_headers, Duration::zero());
        let current_age = calculate_age(
            &cache_entry.response_headers,
            cache_entry.request_time,
            cache_entry.response_time,
            Duration::zero(),
        );

        let usable = match cache_lifetime_status(
            request_headers,
            &cache_entry.response_headers,
            freshness_lifetime,
            current_age,
        ) {
            CacheLifetimeStatus::Fresh => true,
            // NB: The "force-cache" and "only-if-cached" cache modes use a stored response "not paying attention to
            //     staleness", which includes responses that must be revalidated. Other engines behave the same way.
            CacheLifetimeStatus::Expired
            | CacheLifetimeStatus::MustRevalidate
            | CacheLifetimeStatus::StaleWhileRevalidate => request_permits_stale_responses(cache_mode, request_headers),
        };

        if !usable {
            self.remove_complete_entries(&cache_key, |_| true);
            return None;
        }

        let last_use = self.usage.borrow_mut().next_use();
        let cache_entries = self.complete_entries.get_mut(&cache_key)?;
        cache_entries[index].last_use = last_use;
        Some(&cache_entries[index])
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_entry(
        &mut self,
        url: &[u8],
        method: &[u8],
        request_headers: &(impl HeaderListView + ?Sized),
        request_time: UnixDateTime,
        status_code: u32,
        reason_phrase: &[u8],
        received_response_headers: &(impl HeaderListView + ?Sized),
    ) -> bool {
        let response_headers = remove_connection_specific_fields(received_response_headers);

        if !is_cacheable_request(method, request_headers) {
            return false;
        }

        // This 304 answers the client's preconditions, not the cache's validators.
        if status_code == 304 {
            return false;
        }

        let cache_key = CacheKey::new(url, method);

        let vary_key = create_vary_key(request_headers, &response_headers);
        let Some(vary_key) = vary_key.filter(|_| is_cacheable_response(status_code, &response_headers)) else {
            // A non-storable replacement must still retire the old response.
            self.remove_complete_entries(&cache_key, |entry| entry_matches_request(request_headers, entry));
            return false;
        };

        let mut response_headers_copy = HeaderList::new();
        store_header_and_trailer_fields(&mut response_headers_copy, &response_headers);

        let cache_entry = Entry {
            vary_key,
            status_code,
            reason_phrase: reason_phrase.to_vec(),
            response_headers: response_headers_copy,
            response_body: None,
            request_time,
            response_time: UnixDateTime::now(),
            bytes_in_memory: 0,
            body_is_mapped: false,
            last_use: 0,
        };

        self.pending_entries.entry(cache_key).or_default().push(cache_entry);
        true
    }

    // FIXME: It would be nicer if create_entry just returned the cache and vary keys. But the call sites of create_entry and
    //        finalize_entry are pretty far apart, so passing that information along is rather awkward in Fetch.
    pub fn finalize_entry(
        &mut self,
        url: &[u8],
        method: &[u8],
        request_headers: &(impl HeaderListView + ?Sized),
        status_code: u32,
        received_response_headers: &(impl HeaderListView + ?Sized),
        response_body: B,
    ) {
        let response_headers = remove_connection_specific_fields(received_response_headers);

        if !is_cacheable_request(method, request_headers) {
            return;
        }
        if !is_cacheable_response(status_code, &response_headers) {
            return;
        }

        let cache_key = CacheKey::new(url, method);
        let vary_key = create_vary_key(request_headers, &response_headers);

        let Some(mut cache_entry) = self.take_pending_entry(&cache_key, vary_key) else {
            return;
        };

        cache_entry.body_is_mapped = response_body.is_mapped();
        cache_entry.response_body = Some(response_body);
        // NB: The responses made from this entry copy its response headers, so these are counted once.
        cache_entry.bytes_in_memory = bytes_in_memory_of(&cache_entry);
        cache_entry.last_use = self.usage.borrow_mut().next_use();

        let vary_key = cache_entry.vary_key;
        self.remove_complete_entries(&cache_key, |entry| entry.vary_key == vary_key);
        let mut usage = self.usage.borrow_mut();
        add_to_usage(&mut usage, &cache_entry);
        let entries = self
            .complete_entries
            .entry(Rc::new(cache_key))
            .or_insert_with_key(|cache_key| {
                usage.bytes_in_memory += cache_key.bytes_in_memory();
                Vec::new()
            });
        entries.push(cache_entry);
    }

    pub fn abandon_entry(
        &mut self,
        url: &[u8],
        method: &[u8],
        request_headers: &(impl HeaderListView + ?Sized),
        received_response_headers: &(impl HeaderListView + ?Sized),
        stored_response: StoredResponse,
    ) {
        let response_headers = remove_connection_specific_fields(received_response_headers);

        if !is_cacheable_request(method, request_headers) {
            return;
        }

        let cache_key = CacheKey::new(url, method);
        let vary_key = create_vary_key(request_headers, &response_headers);

        self.take_pending_entry(&cache_key, vary_key);

        if stored_response == StoredResponse::Retire {
            self.remove_complete_entries(&cache_key, |entry| entry_matches_request(request_headers, entry));
        }
    }

    fn take_pending_entry(&mut self, cache_key: &CacheKey, vary_key: Option<CacheDigest>) -> Option<Entry<B>> {
        let cache_entries = self.pending_entries.get_mut(cache_key)?;
        let index = cache_entries
            .iter()
            .position(|entry| vary_key == Some(entry.vary_key))?;

        let cache_entry = cache_entries.remove(index);
        if cache_entries.is_empty() {
            self.pending_entries.remove(cache_key);
        }
        Some(cache_entry)
    }

    // https://httpwg.org/specs/rfc9111.html#invalidation
    pub fn invalidate(&mut self, url: &[u8]) {
        // "Invalidate" means that the cache will either remove all stored responses whose target URI matches the given URI
        // or mark them as "invalid" and in need of a mandatory validation before they can be sent in response to a
        // subsequent request.
        for method in [b"GET".as_slice(), b"HEAD".as_slice()] {
            let cache_key = CacheKey::new(url, method);

            self.remove_complete_entries(&cache_key, |_| true);
            self.pending_entries.remove(&cache_key);
        }
    }

    fn remove_complete_entries(&mut self, cache_key: &CacheKey, mut predicate: impl FnMut(&Entry<B>) -> bool) {
        let Some(cache_entries) = self.complete_entries.get_mut(cache_key) else {
            return;
        };

        let mut usage = self.usage.borrow_mut();
        cache_entries.retain(|entry| {
            if !predicate(entry) {
                return true;
            }
            remove_from_usage(&mut usage, entry);
            false
        });
        if cache_entries.is_empty() {
            usage.bytes_in_memory -= cache_key.bytes_in_memory();
            self.complete_entries.remove(cache_key);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.complete_entries.is_empty() && self.pending_entries.is_empty()
    }

    pub fn complete_entry_uses(&self) -> Vec<EntryUse> {
        let mut uses = Vec::new();
        for (cache_key, cache_entries) in &self.complete_entries {
            for entry in cache_entries {
                uses.push(EntryUse {
                    cache_key: cache_key.clone(),
                    vary_key: entry.vary_key,
                    body_is_mapped: entry.body_is_mapped,
                    last_use: entry.last_use,
                });
            }
        }
        uses
    }

    pub fn evict_complete_entry(&mut self, cache_key: &CacheKey, vary_key: &CacheDigest) {
        self.remove_complete_entries(cache_key, |entry| entry.vary_key == *vary_key);
    }
}

/// The memory caches of the HTTP cache partitions of an agent, keyed by partition.
pub struct HttpCache<B: CachedBody> {
    usage: Option<Rc<RefCell<MemoryCacheUsage>>>,
    caches: HashMap<Vec<u16>, Rc<RefCell<MemoryCache<B>>>>,
}

impl<B: CachedBody> Default for HttpCache<B> {
    fn default() -> Self {
        Self {
            usage: None,
            caches: HashMap::new(),
        }
    }
}

impl<B: CachedBody> HttpCache<B> {
    const BYTES_IN_MEMORY_LIMIT: usize = 16 * 1024 * 1024;
    const LARGEST_BODY_IN_MEMORY: usize = Self::BYTES_IN_MEMORY_LIMIT / 4;
    const MAPPED_BODY_LIMIT: usize = 1024;

    pub fn find(&self, http_cache: &[u16]) -> Option<&Rc<RefCell<MemoryCache<B>>>> {
        self.caches.get(http_cache)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_entry(
        &mut self,
        http_cache: &[u16],
        url: &[u8],
        method: &[u8],
        request_headers: &(impl HeaderListView + ?Sized),
        request_time: UnixDateTime,
        status_code: u32,
        reason_phrase: &[u8],
        response_headers: &(impl HeaderListView + ?Sized),
    ) -> Option<Rc<RefCell<MemoryCache<B>>>> {
        let memory_cache = match self.find(http_cache) {
            Some(memory_cache) => memory_cache.clone(),
            None => {
                let usage = self.usage.get_or_insert_with(Default::default).clone();
                Rc::new(RefCell::new(MemoryCache::new(usage)))
            }
        };

        if !memory_cache.borrow_mut().create_entry(
            url,
            method,
            request_headers,
            request_time,
            status_code,
            reason_phrase,
            response_headers,
        ) {
            return None;
        }

        self.caches.insert(http_cache.to_vec(), memory_cache.clone());
        Some(memory_cache)
    }

    pub fn partition_count(&self) -> usize {
        self.caches.len()
    }

    pub fn clear_cache(&mut self) {
        self.caches.clear();
        // NB: A fetch that is still running may hold a partition that is now gone, which must not count towards the
        //     limits of the partitions that replace it.
        self.usage = None;
    }

    pub fn can_hold_body_in_memory(size: usize) -> bool {
        size <= Self::LARGEST_BODY_IN_MEMORY
    }

    pub fn clear_website_caches(&mut self) {
        self.caches.retain(|partition, cache| {
            // HTTP::NetworkIsolationKey::disk_cache_partition() puts the top-level site first.
            let website = ["http://", "https://", "file://"]
                .iter()
                .any(|prefix| partition.iter().copied().take(prefix.len()).eq(prefix.encode_utf16()));
            if !website {
                return true;
            }

            // A fetch may still hold this partition. Release its entries now so that it
            // neither counts against the remaining partitions nor accepts a late response.
            if Rc::strong_count(cache) > 1 {
                cache.replace(MemoryCache::new(Rc::default()));
            }
            false
        });
    }

    /// Evicts the least recently used responses of all partitions, once they hold more than a limit, down to three
    /// quarters of it. A response for a URL that is not fetched again would otherwise stay for as long as the agent does.
    /// NB: A response body that is a mapped file costs a mapping, while the kernel can drop its pages and read them again,
    ///     so those are limited by count. The memory of all else, which every entry has some of, is limited by size.
    pub fn evict_until_within_limits(&mut self) {
        let Some(usage) = &self.usage else {
            return;
        };
        let over_limits = |usage: &MemoryCacheUsage, bytes_in_memory_limit: usize, mapped_body_limit: usize| {
            (
                usage.bytes_in_memory > bytes_in_memory_limit,
                usage.mapped_bodies > mapped_body_limit,
            )
        };
        let (mut too_many_bytes, mut too_many_mapped_bodies) =
            over_limits(&usage.borrow(), Self::BYTES_IN_MEMORY_LIMIT, Self::MAPPED_BODY_LIMIT);
        if !too_many_bytes && !too_many_mapped_bodies {
            return;
        }

        let mut candidates: Vec<(&Rc<RefCell<MemoryCache<B>>>, EntryUse)> = Vec::new();
        for cache in self.caches.values() {
            for entry_use in cache.borrow().complete_entry_uses() {
                candidates.push((cache, entry_use));
            }
        }
        candidates.sort_unstable_by_key(|(_, entry_use)| entry_use.last_use);

        for (cache, entry_use) in candidates {
            let (bytes_over, mapped_bodies_over) = over_limits(
                &usage.borrow(),
                Self::BYTES_IN_MEMORY_LIMIT / 4 * 3,
                Self::MAPPED_BODY_LIMIT / 4 * 3,
            );
            too_many_bytes = too_many_bytes && bytes_over;
            too_many_mapped_bodies = too_many_mapped_bodies && mapped_bodies_over;
            if !too_many_bytes && !too_many_mapped_bodies {
                break;
            }
            if too_many_bytes || (entry_use.body_is_mapped && too_many_mapped_bodies) {
                cache
                    .borrow_mut()
                    .evict_complete_entry(&entry_use.cache_key, &entry_use.vary_key);
            }
        }

        // NB: A fetch that is still running may hold a partition, which must then stay the one for its key.
        self.caches
            .retain(|_, cache| !(cache.borrow().is_empty() && Rc::strong_count(cache) == 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Body {
        bytes: Vec<u8>,
        is_mapped: bool,
    }

    impl CachedBody for Body {
        fn size(&self) -> usize {
            self.bytes.len()
        }

        fn is_mapped(&self) -> bool {
            self.is_mapped
        }
    }

    fn body(bytes: &str) -> Body {
        Body {
            bytes: bytes.as_bytes().to_vec(),
            is_mapped: false,
        }
    }

    fn headers(headers: &[(&str, &str)]) -> HeaderList {
        let mut list = HeaderList::new();
        for (name, value) in headers {
            list.append(Header::new(name.as_bytes(), value.as_bytes()));
        }
        list
    }

    fn cacheable_request_headers() -> HeaderList {
        headers(&[("Accept", "*/*")])
    }

    fn cacheable_response_headers() -> HeaderList {
        headers(&[("Cache-Control", "max-age=60")])
    }

    fn vary_user_agent_response_headers() -> HeaderList {
        headers(&[("Cache-Control", "max-age=60"), ("Vary", "User-Agent")])
    }

    fn new_cache() -> MemoryCache<Body> {
        MemoryCache::new(Default::default())
    }

    fn store(
        cache: &mut MemoryCache<Body>,
        url: &str,
        request_headers: &HeaderList,
        status_code: u32,
        response_headers: &HeaderList,
        bytes: &str,
    ) {
        let url = url.as_bytes();
        cache.create_entry(
            url,
            b"GET",
            request_headers,
            UnixDateTime::now(),
            status_code,
            b"OK",
            response_headers,
        );
        cache.finalize_entry(url, b"GET", request_headers, status_code, response_headers, body(bytes));
    }

    fn open<'a>(cache: &'a mut MemoryCache<Body>, url: &str, request_headers: &HeaderList) -> Option<&'a Entry<Body>> {
        cache.open_entry(url.as_bytes(), b"GET", request_headers, CacheMode::Default)
    }

    fn body_of(entry: Option<&Entry<Body>>) -> Option<&[u8]> {
        Some(&entry?.response_body.as_ref()?.bytes)
    }

    #[test]
    fn permanent_redirects_without_explicit_freshness_are_reused() {
        for status_code in [301, 308] {
            let mut cache = new_cache();
            let url = format!("https://example.com/redirect/{status_code}");
            let request_headers = cacheable_request_headers();
            let response_headers = headers(&[("Location", "https://example.com/target")]);

            store(&mut cache, &url, &request_headers, status_code, &response_headers, "");

            let entry = open(&mut cache, &url, &request_headers).expect("the redirect is reused");
            assert_eq!(entry.status_code, status_code);
        }
    }

    #[test]
    fn newer_response_replaces_entry_with_same_vary_key() {
        let mut cache = new_cache();
        let url = "https://example.com/script.js";
        let request_headers = cacheable_request_headers();
        let old_response_headers = headers(&[("Cache-Control", "max-age=60"), ("Vary", "Accept, User-Agent")]);
        let new_response_headers = headers(&[("Cache-Control", "max-age=60"), ("Vary", "User-Agent, Accept")]);

        store(&mut cache, url, &request_headers, 200, &old_response_headers, "old");
        store(&mut cache, url, &request_headers, 200, &new_response_headers, "new");

        assert_eq!(
            body_of(open(&mut cache, url, &request_headers)),
            Some(b"new".as_slice())
        );
    }

    #[test]
    fn not_modified_responses_are_not_stored() {
        let mut cache = new_cache();
        let url = "https://example.com/resource";
        let request_headers = headers(&[("If-None-Match", "\"v1\"")]);
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")]);

        store(&mut cache, url, &request_headers, 304, &response_headers, "");

        assert!(open(&mut cache, url, &request_headers).is_none());
    }

    #[test]
    fn a_request_with_preconditions_is_not_answered_from_a_stored_response() {
        let mut cache = new_cache();
        let url = "https://example.com/resource";
        let request_headers = cacheable_request_headers();
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")]);

        store(&mut cache, url, &request_headers, 200, &response_headers, "v1");
        assert!(open(&mut cache, url, &request_headers).is_some());

        for name in [
            "If-None-Match",
            "If-Modified-Since",
            "If-Match",
            "If-Unmodified-Since",
            "If-Range",
        ] {
            let conditional_request_headers = headers(&[("Accept", "*/*"), (name, "\"v1\"")]);
            assert!(open(&mut cache, url, &conditional_request_headers).is_none());
        }
    }

    #[test]
    fn invalidation_removes_stored_and_pending_responses() {
        let mut cache = new_cache();
        let url = "https://example.com/resource";
        let request_headers = cacheable_request_headers();
        let response_headers = cacheable_response_headers();

        store(&mut cache, url, &request_headers, 200, &response_headers, "old");
        cache.create_entry(
            url.as_bytes(),
            b"HEAD",
            &request_headers,
            UnixDateTime::now(),
            200,
            b"OK",
            &response_headers,
        );

        cache.invalidate(url.as_bytes());
        cache.finalize_entry(
            url.as_bytes(),
            b"HEAD",
            &request_headers,
            200,
            &response_headers,
            body(""),
        );

        assert!(open(&mut cache, url, &request_headers).is_none());
        assert!(
            cache
                .open_entry(url.as_bytes(), b"HEAD", &request_headers, CacheMode::Default)
                .is_none()
        );
    }

    #[test]
    fn abandoned_response_is_not_stored() {
        let mut cache = new_cache();
        let url = "https://example.com/resource";
        let request_headers = cacheable_request_headers();
        let response_headers = cacheable_response_headers();

        cache.create_entry(
            url.as_bytes(),
            b"GET",
            &request_headers,
            UnixDateTime::now(),
            200,
            b"OK",
            &response_headers,
        );
        cache.abandon_entry(
            url.as_bytes(),
            b"GET",
            &request_headers,
            &response_headers,
            StoredResponse::Keep,
        );
        cache.finalize_entry(
            url.as_bytes(),
            b"GET",
            &request_headers,
            200,
            &response_headers,
            body("partial"),
        );

        assert!(open(&mut cache, url, &request_headers).is_none());
    }

    #[test]
    fn abandoning_a_response_leaves_other_pending_responses() {
        let mut cache = new_cache();
        let url = "https://example.com/resource";
        let request_headers = cacheable_request_headers();
        let response_headers = cacheable_response_headers();

        for _ in 0..2 {
            cache.create_entry(
                url.as_bytes(),
                b"GET",
                &request_headers,
                UnixDateTime::now(),
                200,
                b"OK",
                &response_headers,
            );
        }
        cache.abandon_entry(
            url.as_bytes(),
            b"GET",
            &request_headers,
            &response_headers,
            StoredResponse::Keep,
        );
        cache.finalize_entry(
            url.as_bytes(),
            b"GET",
            &request_headers,
            200,
            &response_headers,
            body("complete"),
        );

        assert_eq!(
            body_of(open(&mut cache, url, &request_headers)),
            Some(b"complete".as_slice())
        );
    }

    #[test]
    fn abandoning_a_response_matches_its_vary_headers() {
        let mut cache = new_cache();
        let url = "https://example.com/resource";
        let abandoned_request_headers = headers(&[("Accept", "*/*"), ("User-Agent", "Abandoned")]);
        let completed_request_headers = headers(&[("Accept", "*/*"), ("User-Agent", "Completed")]);
        let response_headers = vary_user_agent_response_headers();

        for request_headers in [&abandoned_request_headers, &completed_request_headers] {
            cache.create_entry(
                url.as_bytes(),
                b"GET",
                request_headers,
                UnixDateTime::now(),
                200,
                b"OK",
                &response_headers,
            );
        }
        cache.abandon_entry(
            url.as_bytes(),
            b"GET",
            &abandoned_request_headers,
            &response_headers,
            StoredResponse::Keep,
        );
        for (request_headers, bytes) in [
            (&abandoned_request_headers, "partial"),
            (&completed_request_headers, "complete"),
        ] {
            cache.finalize_entry(
                url.as_bytes(),
                b"GET",
                request_headers,
                200,
                &response_headers,
                body(bytes),
            );
        }

        assert!(open(&mut cache, url, &abandoned_request_headers).is_none());
        assert!(open(&mut cache, url, &completed_request_headers).is_some());
    }

    #[test]
    fn non_storable_response_retires_stored_response() {
        let mut cache = new_cache();
        let url = "https://example.com/data";
        let request_headers = cacheable_request_headers();
        let response_headers = cacheable_response_headers();
        let no_store_response_headers = headers(&[("Cache-Control", "no-store")]);

        store(&mut cache, url, &request_headers, 200, &response_headers, "old");
        assert!(open(&mut cache, url, &request_headers).is_some());

        store(
            &mut cache,
            url,
            &request_headers,
            200,
            &no_store_response_headers,
            "current",
        );

        assert!(open(&mut cache, url, &request_headers).is_none());
    }

    #[test]
    fn responses_varying_on_cookie_are_not_reused() {
        let mut cache = new_cache();
        let url = "https://example.com/account";
        let request_headers = cacheable_request_headers();
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("Vary", "Cookie")]);

        store(&mut cache, url, &request_headers, 200, &response_headers, "private");

        assert!(open(&mut cache, url, &request_headers).is_none());
    }

    #[test]
    fn no_store_permanent_redirects_are_not_reused() {
        let mut cache = new_cache();
        let url = "https://example.com/redirect";
        let request_headers = cacheable_request_headers();
        let response_headers = headers(&[
            ("Cache-Control", "no-store"),
            ("Location", "https://example.com/target"),
        ]);

        store(&mut cache, url, &request_headers, 301, &response_headers, "");

        assert!(open(&mut cache, url, &request_headers).is_none());
    }

    #[test]
    fn force_cache_reuses_stale_must_revalidate_entries() {
        let mut cache = new_cache();
        let url = "https://example.com/must-revalidate";
        let request_headers = cacheable_request_headers();
        let response_headers = headers(&[
            ("Age", "120"),
            ("Cache-Control", "max-age=60, must-revalidate"),
            ("ETag", "\"v1\""),
        ]);

        store(&mut cache, url, &request_headers, 200, &response_headers, "data");

        for (cache_mode, is_reused) in [
            (CacheMode::ForceCache, true),
            (CacheMode::OnlyIfCached, true),
            (CacheMode::Default, false),
        ] {
            let entry = cache.open_entry(url.as_bytes(), b"GET", &request_headers, cache_mode);
            assert_eq!(entry.is_some(), is_reused);
        }
    }

    // Legacy memory SHA-1 prefix: 5955c546f462acaa, for URL + GET.
    #[test]
    fn legacy_memory_hash_collision_does_not_alias_responses() {
        let mut cache = new_cache();
        let a = "https://b.example/a3e7f95e82b770fa";
        let b = "https://a.example/59179468b3084f39";
        let request_headers = cacheable_request_headers();
        let mut response_a = cacheable_response_headers();
        response_a.append(Header::new("X-Identity", "A"));
        let mut response_b = cacheable_response_headers();
        response_b.append(Header::new("X-Identity", "B"));

        store(&mut cache, a, &request_headers, 200, &response_a, "response A");
        assert!(open(&mut cache, b, &request_headers).is_none());
        store(&mut cache, b, &request_headers, 200, &response_b, "response B");
        for (url, bytes, identity) in [(a, "response A", "A"), (b, "response B", "B")] {
            let entry = open(&mut cache, url, &request_headers);
            assert_eq!(body_of(entry), Some(bytes.as_bytes()));
            let entry = entry.expect("the response is stored");
            assert_eq!(
                entry.response_headers.get(b"X-Identity"),
                Some(identity.as_bytes().to_vec())
            );
        }
        cache.invalidate(a.as_bytes());
        assert!(open(&mut cache, a, &request_headers).is_none());
        assert!(open(&mut cache, b, &request_headers).is_some());
    }

    #[test]
    fn colliding_resources_keep_pending_responses_and_eviction_independent() {
        let usage = Rc::new(RefCell::new(MemoryCacheUsage::default()));
        let mut cache = MemoryCache::new(usage.clone());
        let a = "https://b.example/a3e7f95e82b770fa";
        let b = "https://a.example/59179468b3084f39";
        let request_headers = cacheable_request_headers();
        let response_headers = cacheable_response_headers();
        for url in [a, b] {
            cache.create_entry(
                url.as_bytes(),
                b"GET",
                &request_headers,
                UnixDateTime::now(),
                200,
                b"OK",
                &response_headers,
            );
        }
        cache.finalize_entry(
            b.as_bytes(),
            b"GET",
            &request_headers,
            200,
            &response_headers,
            body("B"),
        );
        cache.abandon_entry(
            a.as_bytes(),
            b"GET",
            &request_headers,
            &response_headers,
            StoredResponse::Retire,
        );
        cache.finalize_entry(
            a.as_bytes(),
            b"GET",
            &request_headers,
            200,
            &response_headers,
            body("abandoned"),
        );
        assert!(open(&mut cache, a, &request_headers).is_none());
        assert_eq!(body_of(open(&mut cache, b, &request_headers)), Some(b"B".as_slice()));
        store(&mut cache, a, &request_headers, 200, &response_headers, "A");
        for entry_use in cache.complete_entry_uses() {
            if entry_use.cache_key.url == b.as_bytes() {
                cache.evict_complete_entry(&entry_use.cache_key, &entry_use.vary_key);
            }
        }
        assert!(open(&mut cache, a, &request_headers).is_some());
        assert!(open(&mut cache, b, &request_headers).is_none());
        cache.invalidate(a.as_bytes());
        assert_eq!(usage.borrow().bytes_in_memory, 0);
        assert_eq!(usage.borrow().mapped_bodies, 0);
    }

    fn store_in_partition(
        http_cache: &mut HttpCache<Body>,
        partition: &str,
        url: &str,
        bytes: Vec<u8>,
        is_mapped: bool,
    ) -> Rc<RefCell<MemoryCache<Body>>> {
        let partition: Vec<u16> = partition.encode_utf16().collect();
        let request_headers = cacheable_request_headers();
        let response_headers = cacheable_response_headers();
        let memory_cache = http_cache
            .create_entry(
                &partition,
                url.as_bytes(),
                b"GET",
                &request_headers,
                UnixDateTime::now(),
                200,
                b"OK",
                &response_headers,
            )
            .expect("the response is stored");
        memory_cache.borrow_mut().finalize_entry(
            url.as_bytes(),
            b"GET",
            &request_headers,
            200,
            &response_headers,
            Body { bytes, is_mapped },
        );
        memory_cache
    }

    fn stored_urls(http_cache: &HttpCache<Body>, partition: &str) -> Vec<Vec<u8>> {
        let partition: Vec<u16> = partition.encode_utf16().collect();
        let Some(memory_cache) = http_cache.find(&partition) else {
            return Vec::new();
        };
        let mut urls: Vec<_> = memory_cache
            .borrow()
            .complete_entry_uses()
            .into_iter()
            .map(|entry_use| entry_use.cache_key.url.clone())
            .collect();
        urls.sort();
        urls
    }

    #[test]
    fn eviction_drops_the_least_recently_used_responses_of_all_partitions_down_to_three_quarters_of_the_limit() {
        let mut http_cache = HttpCache::default();
        let three_mebibytes = 3 * 1024 * 1024;
        for (partition, url) in [
            ("a", "https://a.example/1"),
            ("b", "https://b.example/2"),
            ("a", "https://a.example/3"),
            ("b", "https://b.example/4"),
            ("a", "https://a.example/5"),
            ("b", "https://b.example/6"),
        ] {
            store_in_partition(&mut http_cache, partition, url, vec![0; three_mebibytes], false);
        }
        // NB: Opening a response makes it the most recently used one.
        let partition_a: Vec<u16> = "a".encode_utf16().collect();
        let request_headers = cacheable_request_headers();
        let memory_cache = http_cache.find(&partition_a).expect("the partition exists").clone();
        assert!(
            memory_cache
                .borrow_mut()
                .open_entry(b"https://a.example/1", b"GET", &request_headers, CacheMode::Default)
                .is_some()
        );
        drop(memory_cache);

        http_cache.evict_until_within_limits();

        assert_eq!(
            stored_urls(&http_cache, "a"),
            [b"https://a.example/1".to_vec(), b"https://a.example/5".to_vec()]
        );
        assert_eq!(stored_urls(&http_cache, "b"), [b"https://b.example/6".to_vec()]);
        assert_eq!(http_cache.partition_count(), 2);
    }

    #[test]
    fn eviction_limits_mapped_bodies_by_count() {
        let mut http_cache = HttpCache::default();
        for index in 0..1025 {
            let url = format!("https://a.example/{index:04}");
            store_in_partition(&mut http_cache, "a", &url, vec![0; 1], true);
        }

        http_cache.evict_until_within_limits();

        let urls = stored_urls(&http_cache, "a");
        assert_eq!(urls.len(), 768);
        assert_eq!(urls[0], b"https://a.example/0257");
    }

    #[test]
    fn eviction_keeps_an_emptied_partition_that_a_fetch_still_holds() {
        let mut http_cache = HttpCache::default();
        let held = store_in_partition(&mut http_cache, "held", "https://a.example/1", vec![0; 1], true);
        store_in_partition(&mut http_cache, "dropped", "https://b.example/2", vec![0; 1], true);
        for index in 0..1024 {
            let url = format!("https://c.example/{index:04}");
            store_in_partition(&mut http_cache, "other", &url, vec![0; 1], true);
        }

        http_cache.evict_until_within_limits();

        assert!(held.borrow().is_empty());
        let held_partition: Vec<u16> = "held".encode_utf16().collect();
        let dropped_partition: Vec<u16> = "dropped".encode_utf16().collect();
        assert!(Rc::ptr_eq(
            http_cache.find(&held_partition).expect("the partition is kept"),
            &held
        ));
        assert!(http_cache.find(&dropped_partition).is_none());
    }

    #[test]
    fn clearing_websites_selects_the_top_level_site_of_each_partition() {
        let mut http_cache = HttpCache::default();
        let website = "https://a.example moz-extension://example x";
        let extension = "moz-extension://example https://a.example x";
        let resource = "resource:// https://a.example x";
        let url = "https://a.example/1";
        let held = store_in_partition(&mut http_cache, website, url, vec![1], true);
        let kept = store_in_partition(&mut http_cache, extension, url, vec![2], true);
        store_in_partition(&mut http_cache, resource, url, vec![3], true);
        store_in_partition(&mut http_cache, "file:// file:// ", url, vec![4], true);
        store_in_partition(
            &mut http_cache,
            "http://a.example http://a.example ",
            url,
            vec![5],
            true,
        );
        assert_eq!(kept.borrow().usage.borrow().mapped_bodies, 5);

        http_cache.clear_website_caches();
        assert_eq!(http_cache.partition_count(), 2);
        assert_eq!(stored_urls(&http_cache, extension), [url.as_bytes()]);
        assert_eq!(stored_urls(&http_cache, resource), [url.as_bytes()]);
        assert_eq!(kept.borrow().usage.borrow().mapped_bodies, 2);
        let replacement = store_in_partition(&mut http_cache, website, url, vec![6], true);
        assert!(!Rc::ptr_eq(&held, &replacement));
        assert_eq!(kept.borrow().usage.borrow().mapped_bodies, 3);

        http_cache.clear_cache();
        assert_eq!(http_cache.partition_count(), 0);
    }

    #[test]
    fn clearing_the_cache_leaves_held_partitions_out_of_the_new_usage() {
        let mut http_cache = HttpCache::default();
        let held = store_in_partition(&mut http_cache, "a", "https://a.example/1", vec![0; 1], true);

        http_cache.clear_cache();
        assert_eq!(http_cache.partition_count(), 0);
        let replacement = store_in_partition(&mut http_cache, "a", "https://a.example/1", vec![0; 1], true);

        assert!(!Rc::ptr_eq(&held, &replacement));
        assert_eq!(held.borrow().usage.borrow().mapped_bodies, 1);
        assert_eq!(replacement.borrow().usage.borrow().mapped_bodies, 1);
        assert!(HttpCache::<Body>::can_hold_body_in_memory(4 * 1024 * 1024));
        assert!(!HttpCache::<Body>::can_hold_body_in_memory(4 * 1024 * 1024 + 1));
    }
}
