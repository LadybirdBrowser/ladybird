/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The CORS-preflight cache, https://fetch.spec.whatwg.org/#concept-cache

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;

use ak::time::{Duration, MonotonicTime};

/// How much memory the entries of a cache may take up. Those of the responses that were used longest ago go first.
const MAXIMUM_SIZE: usize = 8 * 1024 * 1024;

pub trait PartitionKey: Eq + Hash {
    /// How much memory the key has allocated, besides its own size.
    fn allocated_size(&self) -> usize;
}

/// What the cache reads of a request.
pub struct PreflightRequest<'a, K> {
    /// The result of determining the network partition key given request.
    pub key: Option<K>,
    /// The result of byte-serializing a request origin with request.
    pub byte_serialized_origin: &'a [u8],
    /// Request's current URL, serialized.
    pub url: &'a [u8],
    /// Whether request's credentials mode is "include".
    pub credentials_mode_is_include: bool,
}

// https://fetch.spec.whatwg.org/#cache-entry
#[derive(PartialEq, Eq, Hash)]
struct ResourceKey<K> {
    // key (a network partition key)
    key: K,

    // byte-serialized origin (a byte sequence)
    byte_serialized_origin: Vec<u8>,

    // URL (a URL)
    url: Vec<u8>,
}

#[derive(Default)]
struct ResourceEntries {
    // method (null, `*`, or a method)
    methods: EntriesByName,

    // header name (null, `*`, or a header name)
    header_names: EntriesByName,

    last_use: u64,
}

#[derive(Default)]
struct EntriesByName {
    // credentials (a boolean)
    with_credentials: HashMap<Vec<u8>, ExpiryTime>,
    without_credentials: HashMap<Vec<u8>, ExpiryTime>,
}

// max-age (a number of seconds)
type ExpiryTime = Cell<MonotonicTime>;

/// A table has a byte for each of its slots, besides the entry.
const fn size_of_slot<K, V>() -> usize {
    size_of::<(K, V)>() + 1
}

impl EntriesByName {
    // https://fetch.spec.whatwg.org/#concept-cache-match
    fn cache_entry_match(&self, name: &[u8], credentials: bool, now: MonotonicTime) -> Option<&ExpiryTime> {
        let is_live = |expires_at: &&ExpiryTime| expires_at.get() > now;

        // There is a cache entry match for a cache entry entry with request if entry’s key equals the result of
        // determining the network partition key given request, entry’s byte-serialized origin is the result of
        // byte-serializing a request origin with request, entry’s URL equals request’s current URL, and one of
        //  * entry’s credentials is true
        //  * entry’s credentials is false and request’s credentials mode is not "include".
        // is true.
        // NB: The key, byte-serialized origin and URL were compared by looking up the resource.
        let entry_without_credentials = if credentials {
            None
        } else {
            self.without_credentials.get(name).filter(is_live)
        };
        entry_without_credentials.or_else(|| self.with_credentials.get(name).filter(is_live))
    }

    // https://fetch.spec.whatwg.org/#concept-cache-create-entry
    fn create_a_new_cache_entry(&mut self, name: Vec<u8>, credentials: bool, now: MonotonicTime, max_age: Duration) {
        if max_age <= Duration::zero() {
            return;
        }

        // 1. Let entry be a cache entry, initialized as follows:
        // NB: resource_key() initializes the key, byte-serialized origin and URL.
        // max-age
        //     max-age
        let entry = Cell::new(now + max_age);

        // credentials
        //     True if request’s credentials mode is "include", and false otherwise
        let entries = if credentials {
            &mut self.with_credentials
        } else {
            &mut self.without_credentials
        };

        // method
        //     method
        // header name
        //     headerName
        // 2. Append entry to the user agent’s CORS-preflight cache.
        entries.insert(name, entry);
    }

    fn remove_expired_entries(&mut self, now: MonotonicTime) {
        for entries in [&mut self.with_credentials, &mut self.without_credentials] {
            if entries.values().any(|expires_at| expires_at.get() <= now) {
                // A table that entries are removed from doesn't tell how many slots it still has, so this builds another.
                *entries = std::mem::take(entries)
                    .into_iter()
                    .filter(|(_, expires_at)| expires_at.get() > now)
                    .collect();
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.with_credentials.is_empty() && self.without_credentials.is_empty()
    }

    fn size(&self) -> usize {
        [&self.with_credentials, &self.without_credentials]
            .into_iter()
            .map(|entries| {
                // A table can fill 7/8 of its slots, and an allocation is a multiple of 16 bytes.
                let slot_count = (entries.capacity() * 8).div_ceil(7);
                let size_of_names: usize = entries.keys().map(|name| name.capacity().next_multiple_of(16)).sum();
                slot_count * size_of_slot::<Vec<u8>, ExpiryTime>() + size_of_names
            })
            .sum()
    }
}

impl ResourceEntries {
    // https://fetch.spec.whatwg.org/#concept-cache-match-method
    fn method_cache_entry_match(&self, method: &[u8], credentials: bool, now: MonotonicTime) -> Option<&ExpiryTime> {
        // AD-HOC: Like a live preflight, a cached `*` covers any method only for requests which do not include credentials.
        let wildcard_matches = !credentials;

        // There is a method cache entry match for method using request when there is a cache entry in the user agent’s
        // CORS-preflight cache for which there is a cache entry match with request and its method is method or `*`.
        let entry_match = |name: &[u8]| self.methods.cache_entry_match(name, credentials, now);
        entry_match(method).or_else(|| if wildcard_matches { entry_match(b"*") } else { None })
    }

    // https://fetch.spec.whatwg.org/#concept-cache-match-header
    fn header_name_cache_entry_match(
        &self,
        lowercase_header_name: &[u8],
        is_cors_non_wildcard: bool,
        credentials: bool,
        now: MonotonicTime,
    ) -> Option<&ExpiryTime> {
        // AD-HOC: CORS.cpp allows a wildcard to cover `Authorization` for web compatibility. This remains limited to
        //         requests which do not include credentials, matching the wildcard handling during a live preflight.
        let wildcard_matches = !credentials && !is_cors_non_wildcard;

        // There is a header-name cache entry match for headerName using request when there is a cache entry in the user
        // agent’s CORS-preflight cache for which there is a cache entry match with request and one of
        //  * its header name is a byte-case-insensitive match for headerName
        //  * its header name is `*` and headerName is not a CORS non-wildcard request-header name
        // is true.
        let entry_match = |name: &[u8]| self.header_names.cache_entry_match(name, credentials, now);
        entry_match(lowercase_header_name).or_else(|| if wildcard_matches { entry_match(b"*") } else { None })
    }

    fn is_empty(&self) -> bool {
        self.methods.is_empty() && self.header_names.is_empty()
    }
}

struct Resources<K> {
    entries: HashMap<ResourceKey<K>, ResourceEntries>,
    last_use: u64,
}

fn size_of_resource<K: PartitionKey>(key: &ResourceKey<K>, entries: &ResourceEntries) -> usize {
    // The number of slots in the table of the resources is a power of two, 7/8 of which it can fill. As there's room for
    // about twice as many resources as it has, that's fewer than 5 slots for each of them.
    5 * size_of_slot::<ResourceKey<K>, ResourceEntries>()
        + key.key.allocated_size()
        + key.byte_serialized_origin.len()
        + key.url.len()
        + entries.methods.size()
        + entries.header_names.size()
}

impl<K: PartitionKey> Resources<K> {
    fn next_use(&mut self) -> u64 {
        self.last_use += 1;
        self.last_use
    }

    /// Frees most of the table's unused slots, but leaves enough room that it doesn't grow and shrink over and over.
    fn shrink_table(&mut self) {
        self.entries.shrink_to(self.entries.len() * 2);
    }

    // "Cache entries must be removed after the seconds specified in their max-age field have passed since storing the
    //  entry. Cache entries may be removed before that moment arrives."
    fn remove_expired_entries(&mut self, now: MonotonicTime) {
        self.entries.retain(|_, entries| {
            entries.methods.remove_expired_entries(now);
            entries.header_names.remove_expired_entries(now);
            !entries.is_empty()
        });
        self.shrink_table();
    }

    fn remove_least_recently_used_entries(&mut self) {
        let mut sizes: Vec<_> = self
            .entries
            .iter()
            .map(|(key, entries)| (entries.last_use, size_of_resource(key, entries)))
            .collect();
        sizes.sort_unstable_by(|a, b| b.cmp(a));

        let mut size = 0;
        for (last_use, size_of_entries) in sizes {
            size += size_of_entries;
            if size > MAXIMUM_SIZE {
                self.entries.retain(|_, entries| entries.last_use > last_use);
                self.shrink_table();
                return;
            }
        }
    }

    fn update(
        &mut self,
        request: PreflightRequest<'_, K>,
        now: MonotonicTime,
        callback: impl Fn(&mut ResourceEntries),
    ) {
        self.remove_expired_entries(now);

        // NB: A request without a network partition key comes from a context of no site, whose state is never shared.
        let Some(key) = resource_key(request) else {
            return;
        };

        let mut entries = self.entries.remove(&key).unwrap_or_default();
        callback(&mut entries);

        // NB: If the names of several responses don't fit for one resource, only those of this response stay.
        let mut size = size_of_resource(&key, &entries);
        if size > MAXIMUM_SIZE {
            entries = ResourceEntries::default();
            callback(&mut entries);
            size = size_of_resource(&key, &entries);
        }

        entries.last_use = self.next_use();
        if !entries.is_empty() && size <= MAXIMUM_SIZE {
            self.entries.insert(key, entries);
            self.remove_least_recently_used_entries();
        }
    }

    fn entries_for(&mut self, request: PreflightRequest<'_, K>) -> Option<&mut ResourceEntries> {
        let last_use = self.next_use();
        let entries = self.entries.get_mut(&resource_key(request)?)?;
        entries.last_use = last_use;
        Some(entries)
    }
}

fn resource_key<K>(request: PreflightRequest<'_, K>) -> Option<ResourceKey<K>> {
    Some(ResourceKey {
        // The result of determining the network partition key given request
        key: request.key?,

        // The result of byte-serializing a request origin with request
        byte_serialized_origin: request.byte_serialized_origin.to_vec(),

        // request’s current URL
        url: request.url.to_vec(),
    })
}

/// A CORS-preflight cache is a list of cache entries.
pub struct PreflightCache<K> {
    // Window and worker agents in the same browsing session share this cache.
    resources: Mutex<Resources<K>>,
}

impl<K> Default for PreflightCache<K> {
    fn default() -> Self {
        Self {
            resources: Mutex::new(Resources {
                entries: HashMap::new(),
                last_use: 0,
            }),
        }
    }
}

/// A header name, and whether it's a CORS non-wildcard request-header name.
pub type HeaderName<'a> = (&'a [u8], bool);

impl<K: PartitionKey> PreflightCache<K> {
    fn resources(&self) -> std::sync::MutexGuard<'_, Resources<K>> {
        self.resources.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn cache_methods_and_header_names<'a>(
        &self,
        request: PreflightRequest<'_, K>,
        methods: impl Iterator<Item = &'a [u8]> + Clone,
        header_names: impl Iterator<Item = HeaderName<'a>> + Clone,
        max_age: Duration,
    ) {
        let now = MonotonicTime::now();
        let credentials = request.credentials_mode_is_include;
        self.resources().update(request, now, |entries| {
            for method in methods.clone() {
                match entries.method_cache_entry_match(method, credentials, now) {
                    Some(expires_at) => expires_at.set(now + max_age),
                    None => entries
                        .methods
                        .create_a_new_cache_entry(method.to_vec(), credentials, now, max_age),
                }
            }
            for (header_name, is_cors_non_wildcard) in header_names.clone() {
                let name = header_name.to_ascii_lowercase();
                match entries.header_name_cache_entry_match(&name, is_cors_non_wildcard, credentials, now) {
                    Some(expires_at) => expires_at.set(now + max_age),
                    None => entries
                        .header_names
                        .create_a_new_cache_entry(name, credentials, now, max_age),
                }
            }
        });
    }

    // https://fetch.spec.whatwg.org/#concept-cache-match-method
    pub fn is_a_method_cache_entry_match(&self, request: PreflightRequest<'_, K>, method: &[u8]) -> bool {
        let credentials = request.credentials_mode_is_include;
        self.resources().entries_for(request).is_some_and(|entries| {
            entries
                .method_cache_entry_match(method, credentials, MonotonicTime::now())
                .is_some()
        })
    }

    // https://fetch.spec.whatwg.org/#concept-cache-match-header
    pub fn is_a_header_name_cache_entry_match_for_each<'a>(
        &self,
        request: PreflightRequest<'_, K>,
        mut header_names: impl Iterator<Item = HeaderName<'a>>,
    ) -> bool {
        let credentials = request.credentials_mode_is_include;
        let mut resources = self.resources();
        let mut entries = resources.entries_for(request);
        let now = MonotonicTime::now();
        header_names.all(|(header_name, is_cors_non_wildcard)| {
            entries.as_mut().is_some_and(|entries| {
                entries
                    .header_name_cache_entry_match(
                        &header_name.to_ascii_lowercase(),
                        is_cors_non_wildcard,
                        credentials,
                        now,
                    )
                    .is_some()
            })
        })
    }

    // https://fetch.spec.whatwg.org/#concept-cache-clear
    pub fn clear_cache_entries(&self, request: PreflightRequest<'_, K>) {
        // To clear cache entries, given request, remove any cache entries in the user agent’s CORS-preflight cache whose
        // key equals the result of determining the network partition key given request, byte-serialized origin is the
        // result of byte-serializing a request origin with request, and URL equals request’s current URL.
        if let Some(key) = resource_key(request) {
            let mut resources = self.resources();
            resources.entries.remove(&key);
            resources.shrink_table();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AN_HOUR: Duration = Duration::from_seconds(3600);

    impl PartitionKey for u32 {
        fn allocated_size(&self) -> usize {
            0
        }
    }

    fn request<'a>(key: u32, origin: &'a str, url: &'a str, credentials: bool) -> PreflightRequest<'a, u32> {
        PreflightRequest {
            key: Some(key),
            byte_serialized_origin: origin.as_bytes(),
            url: url.as_bytes(),
            credentials_mode_is_include: credentials,
        }
    }

    impl PreflightCache<u32> {
        fn cache_methods<'a>(
            &self,
            request: PreflightRequest<'_, u32>,
            methods: impl Iterator<Item = &'a [u8]> + Clone,
            max_age: Duration,
        ) {
            self.cache_methods_and_header_names(request, methods, std::iter::empty(), max_age);
        }

        fn cache_header_names<'a>(
            &self,
            request: PreflightRequest<'_, u32>,
            header_names: impl Iterator<Item = HeaderName<'a>> + Clone,
            max_age: Duration,
        ) {
            self.cache_methods_and_header_names(request, std::iter::empty(), header_names, max_age);
        }
    }

    fn plain_request() -> PreflightRequest<'static, u32> {
        request(1, "https://a.example", "https://b.example/api", false)
    }

    #[test]
    fn a_cached_method_matches_its_key_origin_and_url_only() {
        let cache = PreflightCache::default();
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);

        assert!(cache.is_a_method_cache_entry_match(plain_request(), b"PUT"));
        assert!(!cache.is_a_method_cache_entry_match(plain_request(), b"put"));
        assert!(!cache.is_a_method_cache_entry_match(plain_request(), b"DELETE"));
        for other in [
            request(2, "https://a.example", "https://b.example/api", false),
            request(1, "https://c.example", "https://b.example/api", false),
            request(1, "https://a.example", "https://b.example/other", false),
            request(1, "https://a.example", "https://b.example/api", true),
        ] {
            assert!(!cache.is_a_method_cache_entry_match(other, b"PUT"));
        }
    }

    #[test]
    fn a_wildcard_covers_requests_without_credentials_only() {
        let cache = PreflightCache::default();
        cache.cache_methods(request(1, "o", "u", true), [b"*".as_slice()].into_iter(), AN_HOUR);
        cache.cache_header_names(
            request(1, "o", "u", true),
            [(b"*".as_slice(), false)].into_iter(),
            AN_HOUR,
        );

        assert!(cache.is_a_method_cache_entry_match(request(1, "o", "u", false), b"PATCH"));
        assert!(!cache.is_a_method_cache_entry_match(request(1, "o", "u", true), b"PATCH"));
        assert!(cache.is_a_header_name_cache_entry_match_for_each(
            request(1, "o", "u", false),
            [(b"X-Custom".as_slice(), false)].into_iter()
        ));
        assert!(!cache.is_a_header_name_cache_entry_match_for_each(
            request(1, "o", "u", false),
            [(b"Authorization".as_slice(), true)].into_iter()
        ));
        assert!(!cache.is_a_header_name_cache_entry_match_for_each(
            request(1, "o", "u", true),
            [(b"X-Custom".as_slice(), false)].into_iter()
        ));
    }

    #[test]
    fn header_names_match_case_insensitively() {
        let cache = PreflightCache::default();
        cache.cache_header_names(plain_request(), [(b"X-Custom".as_slice(), false)].into_iter(), AN_HOUR);

        assert!(cache.is_a_header_name_cache_entry_match_for_each(
            plain_request(),
            [(b"x-custom".as_slice(), false)].into_iter()
        ));
        assert!(!cache.is_a_header_name_cache_entry_match_for_each(
            plain_request(),
            [(b"X-Other".as_slice(), false)].into_iter()
        ));
        assert!(!cache.is_a_method_cache_entry_match(plain_request(), b"X-Custom"));
    }

    #[test]
    fn entries_that_are_already_expired_or_have_no_key_are_not_stored() {
        let cache = PreflightCache::default();
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), Duration::zero());
        cache.cache_methods(
            plain_request(),
            [b"PATCH".as_slice()].into_iter(),
            Duration::from_seconds(-1),
        );
        assert!(cache.resources().entries.is_empty());
        let mut without_key = plain_request();
        without_key.key = None;
        cache.cache_methods(without_key, [b"DELETE".as_slice()].into_iter(), AN_HOUR);

        for method in [b"PUT".as_slice(), b"PATCH", b"DELETE"] {
            assert!(!cache.is_a_method_cache_entry_match(plain_request(), method));
        }
    }

    #[test]
    fn caching_a_matched_method_again_updates_its_max_age() {
        let cache = PreflightCache::default();
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), Duration::zero());

        assert!(!cache.is_a_method_cache_entry_match(plain_request(), b"PUT"));
    }

    #[test]
    fn clearing_removes_the_entries_of_the_key_origin_and_url() {
        let cache = PreflightCache::default();
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);
        cache.cache_methods(
            request(1, "https://a.example", "https://b.example/other", false),
            [b"PUT".as_slice()].into_iter(),
            AN_HOUR,
        );

        cache.clear_cache_entries(request(1, "https://a.example", "https://b.example/api", true));

        assert!(!cache.is_a_method_cache_entry_match(plain_request(), b"PUT"));
        assert!(cache.is_a_method_cache_entry_match(
            request(1, "https://a.example", "https://b.example/other", false),
            b"PUT"
        ));
    }

    #[test]
    fn caching_a_name_that_a_wildcard_covers_updates_the_wildcard() {
        let cache = PreflightCache::default();
        cache.cache_methods(plain_request(), [b"*".as_slice()].into_iter(), AN_HOUR);
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), Duration::zero());

        assert!(!cache.is_a_method_cache_entry_match(plain_request(), b"PATCH"));
    }

    #[test]
    fn every_name_of_a_response_has_to_match() {
        let cache = PreflightCache::default();
        let names = [(b"X-One".as_slice(), false), (b"X-Two".as_slice(), false)];
        cache.cache_header_names(plain_request(), names.into_iter(), AN_HOUR);

        assert!(cache.is_a_header_name_cache_entry_match_for_each(plain_request(), names.into_iter()));
        let names = [names[0], (b"X-Three".as_slice(), false)];
        assert!(!cache.is_a_header_name_cache_entry_match_for_each(plain_request(), names.into_iter()));
        assert!(cache.is_a_header_name_cache_entry_match_for_each(request(2, "o", "u", false), [].into_iter()));
    }

    #[test]
    fn the_least_recently_used_entries_go_once_the_cache_is_full() {
        let cache = PreflightCache::default();
        let urls: Vec<String> = (0..4)
            .map(|index| format!("{index}{}", "u".repeat(MAXIMUM_SIZE / 4)))
            .collect();
        let is_cached = |url: &String| cache.is_a_method_cache_entry_match(request(1, "o", url, false), b"PUT");
        for url in &urls[..3] {
            cache.cache_methods(request(1, "o", url, false), [b"PUT".as_slice()].into_iter(), AN_HOUR);
        }
        assert!(is_cached(&urls[0]));
        cache.cache_methods(
            request(1, "o", &urls[3], false),
            [b"PUT".as_slice()].into_iter(),
            AN_HOUR,
        );

        assert!(is_cached(&urls[0]));
        assert!(!is_cached(&urls[1]));
        assert!(is_cached(&urls[2]));
        assert!(is_cached(&urls[3]));
    }

    #[test]
    fn the_names_of_the_largest_response_fit() {
        // curl accepts 300 KiB of response headers.
        const COUNT: usize = 300 * 1024 / "xyz,".len();
        let characters = b"abcdefghijklmnopqrstuvwxyz0123456789!#$%&'+-.^_`|~";
        let character = |index: usize| characters[index % characters.len()];
        let names: Vec<[u8; 3]> = (0..COUNT)
            .map(|index| [character(index), character(index / 50), character(index / 2500)])
            .collect();
        let (methods, header_names) = names.split_at(COUNT / 4);
        let header_names = || header_names.iter().map(|name| (name.as_slice(), false));

        let cache = PreflightCache::default();
        cache.cache_methods(plain_request(), methods.iter().map(<[u8; 3]>::as_slice), AN_HOUR);
        cache.cache_header_names(plain_request(), header_names(), AN_HOUR);
        assert!(cache.is_a_method_cache_entry_match(plain_request(), &methods[0]));
        assert!(cache.is_a_header_name_cache_entry_match_for_each(plain_request(), header_names()));
    }

    #[test]
    fn expired_entries_take_up_no_memory() {
        let cache = PreflightCache::default();
        let names: Vec<String> = (0..50_000).map(|index| format!("x{index}")).collect();
        let names = names.iter().map(|name| (name.as_bytes(), false));
        cache.cache_header_names(plain_request(), names, Duration::from_nanoseconds(1));
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);

        let resources = cache.resources();
        let sizes: Vec<_> = resources
            .entries
            .iter()
            .map(|(key, entries)| size_of_resource(key, entries))
            .collect();
        assert_eq!(sizes.len(), 1);
        assert!(sizes[0] < 2048, "{} bytes", sizes[0]);
    }

    #[test]
    fn names_that_pile_up_for_one_resource_do_not_take_away_the_entries_of_others() {
        let cache = PreflightCache::default();
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);
        let large_request = || request(1, "https://a.example", "https://b.example/large", false);
        let cache_names_of_response = |response: usize| {
            let names: Vec<String> = (0..50_000).map(|index| format!("x{response}-{index}")).collect();
            let names = names.iter().map(|name| (name.as_bytes(), false));
            cache.cache_header_names(large_request(), names, AN_HOUR);
        };
        let is_cached = |name: &[u8]| {
            cache.is_a_header_name_cache_entry_match_for_each(large_request(), [(name, false)].into_iter())
        };

        cache_names_of_response(1);
        assert!(is_cached(b"x1-49999"));
        cache_names_of_response(2);
        cache_names_of_response(3);
        assert!(!is_cached(b"x1-49999"));
        assert!(is_cached(b"x3-49999"));
        assert!(cache.is_a_method_cache_entry_match(plain_request(), b"PUT"));
    }

    fn cache_with_many_resources(expires_at: MonotonicTime) -> PreflightCache<u32> {
        let cache = PreflightCache::default();
        let mut resources = cache.resources();
        for index in 0..20_000_u32 {
            let key = resource_key(request(index, "o", "u", false)).expect("the request has a key");
            let mut entries = ResourceEntries {
                last_use: resources.next_use(),
                ..Default::default()
            };
            entries
                .methods
                .without_credentials
                .insert(b"PUT".to_vec(), Cell::new(expires_at));
            resources.entries.insert(key, entries);
        }
        drop(resources);
        cache
    }

    #[test]
    fn the_table_of_the_resources_counts_toward_the_limit() {
        let cache = cache_with_many_resources(MonotonicTime::now() + AN_HOUR);
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);
        assert!(cache.is_a_method_cache_entry_match(plain_request(), b"PUT"));

        let resources = cache.resources();
        let slot_count = (resources.entries.capacity() * 8).div_ceil(7);
        let size_of_table = slot_count * size_of_slot::<ResourceKey<u32>, ResourceEntries>();
        let size_of_names: usize = resources.entries.values().map(|entries| entries.methods.size()).sum();
        let size = size_of_table + size_of_names;
        assert!(size <= MAXIMUM_SIZE, "{size} bytes");
        assert!(size > MAXIMUM_SIZE / 2, "{size} bytes");
    }

    #[test]
    fn the_table_of_the_resources_shrinks_once_they_have_expired() {
        let cache = cache_with_many_resources(MonotonicTime::now());
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);
        let capacity = cache.resources().entries.capacity();
        assert!(capacity < 8, "room for {capacity} resources");
    }

    #[test]
    fn the_table_of_the_resources_is_not_resized_over_and_over() {
        let cache = PreflightCache::default();
        cache.cache_methods(plain_request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);
        // The capacity is a bit lower while the table has slots of removed resources to clean up.
        let size_of_table = || cache.resources().entries.capacity().next_power_of_two();
        for index in 0..200 {
            let request = || request(index, "o", "u", false);
            let mut sizes = vec![];
            for _ in 0..10 {
                cache.cache_methods(request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);
                sizes.push(size_of_table());
                cache.clear_cache_entries(request());
                sizes.push(size_of_table());
            }
            sizes.dedup();
            assert!(sizes.len() <= 2, "{sizes:?}");
            cache.cache_methods(request(), [b"PUT".as_slice()].into_iter(), AN_HOUR);
        }
    }

    #[test]
    fn a_table_of_names_counts_in_full_after_some_have_expired() {
        // One more would make the table larger.
        const CAPACITY: u32 = 56 * 1024;
        let now = MonotonicTime::now();
        let entries_with_names = |names: std::ops::Range<u32>, max_age: Duration, entries: &mut EntriesByName| {
            for index in names {
                entries.create_a_new_cache_entry(index.to_be_bytes().to_vec(), false, now, max_age);
            }
        };
        let mut entries = EntriesByName::default();
        entries_with_names(0..CAPACITY - 1, AN_HOUR, &mut entries);
        entries_with_names(CAPACITY..CAPACITY * 2 + 1, Duration::from_seconds(7200), &mut entries);
        entries.remove_expired_entries(now + AN_HOUR);

        let mut entries_that_remain = EntriesByName::default();
        entries_with_names(CAPACITY..CAPACITY * 2 + 1, AN_HOUR, &mut entries_that_remain);
        assert_eq!(entries.size(), entries_that_remain.size());
    }
}
