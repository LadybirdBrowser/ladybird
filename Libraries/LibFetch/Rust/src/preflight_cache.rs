/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The CORS-preflight cache, https://fetch.spec.whatwg.org/#concept-cache

use std::sync::Mutex;

use ak::time::{Duration, MonotonicTime};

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
struct Entry<K> {
    // "Cache entries must be removed after the seconds specified in their max-age field have passed since
    //  storing the entry. Cache entries may be removed before that moment arrives."
    stored_at: MonotonicTime,

    // A cache entry consists of:

    // key (a network partition key)
    key: K,

    // byte-serialized origin (a byte sequence)
    byte_serialized_origin: Vec<u8>,

    // URL (a URL)
    url: Vec<u8>,

    // max-age (a number of seconds)
    max_age: Duration,

    // credentials (a boolean)
    credentials: bool,

    // method (null, `*`, or a method)
    method: Option<Vec<u8>>,

    // header name (null, `*`, or a header name)
    header_name: Option<Vec<u8>>,
}

impl<K: PartialEq> Entry<K> {
    fn has_expired(&self) -> bool {
        MonotonicTime::now() - self.stored_at >= self.max_age
    }

    fn update_max_age(&mut self, max_age: Duration) {
        self.max_age = max_age;
        self.stored_at = MonotonicTime::now();
    }

    // https://fetch.spec.whatwg.org/#concept-cache-match
    fn is_cache_entry_match(&self, request: &PreflightRequest<'_, K>) -> bool {
        if self.has_expired() {
            return false;
        }

        // There is a cache entry match for a cache entry entry with request if
        // entry’s key is the result of determining the network partition key given request,
        if request.key.as_ref() != Some(&self.key) {
            return false;
        }

        // entry’s byte-serialized origin is the result of byte-serializing a request origin with request,
        if self.byte_serialized_origin != request.byte_serialized_origin {
            return false;
        }

        // entry’s URL is request’s current URL,
        if self.url != request.url {
            return false;
        }

        // and one of
        //  * entry’s credentials is true
        //  * entry’s credentials is false and request’s credentials mode is not "include".
        self.credentials || !request.credentials_mode_is_include
    }
}

/// A CORS-preflight cache is a list of cache entries.
pub struct PreflightCache<K> {
    // Window and worker agents in the same browsing session share this cache.
    entries: Mutex<Vec<Entry<K>>>,
}

impl<K> Default for PreflightCache<K> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }
}

fn remove_expired_entries<K: PartialEq>(entries: &mut Vec<Entry<K>>) {
    entries.retain(|entry| !entry.has_expired());
}

// https://fetch.spec.whatwg.org/#concept-cache-create-entry
fn create_a_new_cache_entry<K: PartialEq>(
    entries: &mut Vec<Entry<K>>,
    request: PreflightRequest<'_, K>,
    max_age: Duration,
    method: Option<&[u8]>,
    header_name: Option<&[u8]>,
) {
    // Already expired, no need to store.
    if max_age <= Duration::zero() {
        return;
    }

    // NB: A request without a network partition key comes from a context of no site, whose state is never shared.
    let Some(key) = request.key else {
        return;
    };

    // 1. Let entry be a cache entry, initialized as follows:
    let entry = Entry {
        stored_at: MonotonicTime::now(),

        // key
        //    The result of determining the network partition key given request
        key,

        // byte-serialized origin
        //     The result of byte-serializing a request origin with request
        byte_serialized_origin: request.byte_serialized_origin.to_vec(),

        // URL
        //    request’s current URL
        url: request.url.to_vec(),

        // max-age
        //     max-age
        max_age,

        // credentials
        //     True if request’s credentials mode is "include", and false otherwise
        credentials: request.credentials_mode_is_include,

        // method
        //     method
        method: method.map(<[u8]>::to_vec),

        // header name
        //     headerName
        header_name: header_name.map(<[u8]>::to_vec),
    };

    // 2. Append entry to the user agent’s CORS-preflight cache.
    entries.push(entry);
}

fn method_cache_entry_match<'a, K: PartialEq>(
    entries: &'a mut [Entry<K>],
    request: &PreflightRequest<'_, K>,
    method: &[u8],
) -> Option<&'a mut Entry<K>> {
    entries.iter_mut().find(|entry| {
        let Some(entry_method) = &entry.method else {
            return false;
        };

        // AD-HOC: Like a live preflight, a cached `*` covers any method only for requests which do not include credentials.
        let wildcard_matches = !request.credentials_mode_is_include && entry_method == b"*";
        (wildcard_matches || entry_method == method) && entry.is_cache_entry_match(request)
    })
}

fn header_name_cache_entry_match<'a, K: PartialEq>(
    entries: &'a mut [Entry<K>],
    request: &PreflightRequest<'_, K>,
    header_name: &[u8],
    header_name_is_cors_non_wildcard_request_header_name: bool,
) -> Option<&'a mut Entry<K>> {
    entries.iter_mut().find(|entry| {
        let Some(entry_header_name) = &entry.header_name else {
            return false;
        };

        // AD-HOC: CORS.cpp allows a wildcard to cover `Authorization` for web compatibility. This remains limited to
        //         requests which do not include credentials, matching the wildcard handling during a live preflight.
        let wildcard_matches = !request.credentials_mode_is_include
            && entry_header_name == b"*"
            && !header_name_is_cors_non_wildcard_request_header_name;
        (wildcard_matches || entry_header_name.eq_ignore_ascii_case(header_name)) && entry.is_cache_entry_match(request)
    })
}

impl<K: PartialEq> PreflightCache<K> {
    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<Entry<K>>> {
        self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn cache_method(&self, request: PreflightRequest<'_, K>, method: &[u8], max_age: Duration) {
        let mut entries = self.entries();
        remove_expired_entries(&mut entries);

        if let Some(entry) = method_cache_entry_match(&mut entries, &request, method) {
            entry.update_max_age(max_age);
            return;
        }

        create_a_new_cache_entry(&mut entries, request, max_age, Some(method), None);
    }

    pub fn cache_header_name(
        &self,
        request: PreflightRequest<'_, K>,
        header_name: &[u8],
        header_name_is_cors_non_wildcard_request_header_name: bool,
        max_age: Duration,
    ) {
        let mut entries = self.entries();
        remove_expired_entries(&mut entries);

        if let Some(entry) = header_name_cache_entry_match(
            &mut entries,
            &request,
            header_name,
            header_name_is_cors_non_wildcard_request_header_name,
        ) {
            entry.update_max_age(max_age);
            return;
        }

        create_a_new_cache_entry(&mut entries, request, max_age, None, Some(header_name));
    }

    // https://fetch.spec.whatwg.org/#concept-cache-match-method
    pub fn is_a_method_cache_entry_match(&self, request: &PreflightRequest<'_, K>, method: &[u8]) -> bool {
        let mut entries = self.entries();
        remove_expired_entries(&mut entries);

        // There is a method cache entry match for method using request when there is a cache entry in the user agent’s
        // CORS-preflight cache for which there is a cache entry match with request and its method is method or `*`.
        method_cache_entry_match(&mut entries, request, method).is_some()
    }

    // https://fetch.spec.whatwg.org/#concept-cache-match-header
    pub fn is_a_header_name_cache_entry_match(
        &self,
        request: &PreflightRequest<'_, K>,
        header_name: &[u8],
        header_name_is_cors_non_wildcard_request_header_name: bool,
    ) -> bool {
        let mut entries = self.entries();
        remove_expired_entries(&mut entries);

        // There is a header-name cache entry match for headerName using request when there is a cache entry in the user
        // agent’s CORS-preflight cache for which there is a cache entry match with request and one of:
        //  * its header name is a byte-case-insensitive match for headerName
        //  * its header name is `*` and headerName is not a CORS non-wildcard request-header name
        // is true
        header_name_cache_entry_match(
            &mut entries,
            request,
            header_name,
            header_name_is_cors_non_wildcard_request_header_name,
        )
        .is_some()
    }

    // https://fetch.spec.whatwg.org/#concept-cache-clear
    pub fn clear_cache_entries(&self, request: &PreflightRequest<'_, K>) {
        let mut entries = self.entries();

        // To clear cache entries, given a request, remove any cache entries in the user agent’s CORS-preflight cache whose
        entries.retain(|entry| {
            if entry.has_expired() {
                return false;
            }

            // key is the result of determining the network partition key given request,
            if request.key.as_ref() != Some(&entry.key) {
                return true;
            }

            // byte-serialized origin is the result of byte-serializing a request origin with request,
            if entry.byte_serialized_origin != request.byte_serialized_origin {
                return true;
            }

            // and URL is request’s current URL.
            entry.url != request.url
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AN_HOUR: Duration = Duration::from_seconds(3600);

    fn request<'a>(key: u32, origin: &'a str, url: &'a str, credentials: bool) -> PreflightRequest<'a, u32> {
        PreflightRequest {
            key: Some(key),
            byte_serialized_origin: origin.as_bytes(),
            url: url.as_bytes(),
            credentials_mode_is_include: credentials,
        }
    }

    fn plain_request() -> PreflightRequest<'static, u32> {
        request(1, "https://a.example", "https://b.example/api", false)
    }

    #[test]
    fn a_cached_method_matches_its_key_origin_and_url_only() {
        let cache = PreflightCache::default();
        cache.cache_method(plain_request(), b"PUT", AN_HOUR);

        assert!(cache.is_a_method_cache_entry_match(&plain_request(), b"PUT"));
        assert!(!cache.is_a_method_cache_entry_match(&plain_request(), b"put"));
        assert!(!cache.is_a_method_cache_entry_match(&plain_request(), b"DELETE"));
        for other in [
            request(2, "https://a.example", "https://b.example/api", false),
            request(1, "https://c.example", "https://b.example/api", false),
            request(1, "https://a.example", "https://b.example/other", false),
            request(1, "https://a.example", "https://b.example/api", true),
        ] {
            assert!(!cache.is_a_method_cache_entry_match(&other, b"PUT"));
        }
    }

    #[test]
    fn a_wildcard_covers_requests_without_credentials_only() {
        let cache = PreflightCache::default();
        cache.cache_method(request(1, "o", "u", true), b"*", AN_HOUR);
        cache.cache_header_name(request(1, "o", "u", true), b"*", false, AN_HOUR);

        assert!(cache.is_a_method_cache_entry_match(&request(1, "o", "u", false), b"PATCH"));
        assert!(!cache.is_a_method_cache_entry_match(&request(1, "o", "u", true), b"PATCH"));
        assert!(cache.is_a_header_name_cache_entry_match(&request(1, "o", "u", false), b"X-Custom", false));
        assert!(!cache.is_a_header_name_cache_entry_match(&request(1, "o", "u", false), b"Authorization", true));
        assert!(!cache.is_a_header_name_cache_entry_match(&request(1, "o", "u", true), b"X-Custom", false));
    }

    #[test]
    fn header_names_match_case_insensitively() {
        let cache = PreflightCache::default();
        cache.cache_header_name(plain_request(), b"X-Custom", false, AN_HOUR);

        assert!(cache.is_a_header_name_cache_entry_match(&plain_request(), b"x-custom", false));
        assert!(!cache.is_a_header_name_cache_entry_match(&plain_request(), b"X-Other", false));
        assert!(!cache.is_a_method_cache_entry_match(&plain_request(), b"X-Custom"));
    }

    #[test]
    fn entries_that_are_already_expired_or_have_no_key_are_not_stored() {
        let cache = PreflightCache::default();
        cache.cache_method(plain_request(), b"PUT", Duration::zero());
        cache.cache_method(plain_request(), b"PATCH", Duration::from_seconds(-1));
        let mut without_key = plain_request();
        without_key.key = None;
        cache.cache_method(without_key, b"DELETE", AN_HOUR);

        for method in [b"PUT".as_slice(), b"PATCH", b"DELETE"] {
            assert!(!cache.is_a_method_cache_entry_match(&plain_request(), method));
        }
    }

    #[test]
    fn caching_a_matched_method_again_updates_its_max_age() {
        let cache = PreflightCache::default();
        cache.cache_method(plain_request(), b"PUT", AN_HOUR);
        cache.cache_method(plain_request(), b"PUT", Duration::zero());

        assert!(!cache.is_a_method_cache_entry_match(&plain_request(), b"PUT"));
    }

    #[test]
    fn clearing_removes_the_entries_of_the_key_origin_and_url() {
        let cache = PreflightCache::default();
        cache.cache_method(plain_request(), b"PUT", AN_HOUR);
        cache.cache_method(
            request(1, "https://a.example", "https://b.example/other", false),
            b"PUT",
            AN_HOUR,
        );

        cache.clear_cache_entries(&request(1, "https://a.example", "https://b.example/api", true));

        assert!(!cache.is_a_method_cache_entry_match(&plain_request(), b"PUT"));
        assert!(cache.is_a_method_cache_entry_match(
            &request(1, "https://a.example", "https://b.example/other", false),
            b"PUT"
        ));
    }
}
