/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The authentication entries of a browsing session, which last as long as it does.

use std::num::NonZeroU64;

use ak::Utf16String;
use ak::time::UnixDateTime;
use liburl_rust::url::UrlRef;

const MAXIMUM_ENTRY_COUNT: usize = 256;
const MAXIMUM_ENTRY_COUNT_OF_A_TOP_LEVEL_SITE: usize = 32;
const MAXIMUM_DIRECTORY_COUNT_OF_AN_ENTRY: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntryId(pub NonZeroU64);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credentials {
    pub username: Vec<u8>,
    pub password: Vec<u8>,
}

/// <https://fetch.spec.whatwg.org/#authentication-entry>
/// An entry is for a realm of an origin under a top-level site, and its protection space is the directories that
/// requests have used it in.
struct Entry {
    id: EntryId,
    top_level_site: Utf16String,
    origin: String,
    realm: Vec<u8>,
    credentials: Credentials,
    created_at: UnixDateTime,
    protection_space: ProtectionSpace,
}

impl Entry {
    fn is_for(&self, top_level_site: &Utf16String, origin: &str) -> bool {
        self.origin == origin && self.top_level_site == *top_level_site
    }
}

/// The paths of directories, which end in a slash. The one that was added first is first.
#[derive(Default)]
struct ProtectionSpace(Vec<String>);

impl ProtectionSpace {
    /// The length of the closest directory that has the directory in it, or zero if none has.
    fn covered_length(&self, directory: &str) -> usize {
        let covering = self
            .0
            .iter()
            .filter(|candidate| directory.starts_with(candidate.as_str()));
        covering.map(String::len).max().unwrap_or(0)
    }

    fn push(&mut self, directory: &str) {
        if self.0.len() >= MAXIMUM_DIRECTORY_COUNT_OF_AN_ENTRY {
            self.0.remove(0);
        }
        self.0.push(directory.to_owned());
    }

    fn add(&mut self, directory: &str) {
        if self.covered_length(directory) == 0 {
            self.0.retain(|existing| !existing.starts_with(directory));
            self.push(directory);
        }
    }
}

fn directory_of<'a>(url: &'a UrlRef<'_>) -> &'a str {
    let path = url.serialize_path();
    path.rfind('/').map_or("/", |last_slash| &path[..=last_slash])
}

#[derive(Default)]
pub struct AuthenticationStore {
    /// The oldest entry is first.
    entries: Vec<Entry>,
    last_entry_id: u64,
}

impl AuthenticationStore {
    /// The credentials of the entry whose protection space has the closest directory to the URL.
    pub fn credentials_for_url(
        &self,
        top_level_site: &Utf16String,
        url: &UrlRef<'_>,
    ) -> Option<(EntryId, &Credentials)> {
        // OPTIMIZATION: Every request asks for its credentials, and few sessions have any.
        if self.entries.is_empty() {
            return None;
        }

        let origin = url.origin().serialize();
        let directory = directory_of(url);
        let entries = self
            .entries
            .iter()
            .filter(|entry| entry.is_for(top_level_site, &origin));
        // NB: The first of the closest entries is taken, which max_by_key() finds last in the reverse order.
        let (length, entry) = entries
            .rev()
            .map(|entry| (entry.protection_space.covered_length(directory), entry))
            .max_by_key(|(length, _)| *length)?;
        (length > 0).then_some((entry.id, &entry.credentials))
    }

    /// The credentials of the entry, whose protection space the URL joins.
    pub fn credentials_of_entry(
        &mut self,
        top_level_site: &Utf16String,
        url: &UrlRef<'_>,
        id: EntryId,
    ) -> Option<(EntryId, &Credentials)> {
        let origin = url.origin().serialize();
        let index = self
            .entries
            .iter()
            .position(|entry| entry.id == id && entry.is_for(top_level_site, &origin))?;
        self.add_to_protection_space(index, url);
        Some((id, &self.entries[index].credentials))
    }

    fn index_for_realm(&self, top_level_site: &Utf16String, origin: &str, realm: &[u8]) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.realm == realm && entry.is_for(top_level_site, origin))
    }

    pub fn entry_for_realm(&self, top_level_site: &Utf16String, url: &UrlRef<'_>, realm: &[u8]) -> Option<EntryId> {
        let index = self.index_for_realm(top_level_site, &url.origin().serialize(), realm)?;
        Some(self.entries[index].id)
    }

    /// Removes the entry if the challenge is for its realm. A challenge for another realm asks for other credentials.
    pub fn remove_rejected_entry(
        &mut self,
        top_level_site: &Utf16String,
        url: &UrlRef<'_>,
        challenged_realm: &[u8],
        rejected_entry: EntryId,
    ) {
        if self.entry_for_realm(top_level_site, url, challenged_realm) == Some(rejected_entry) {
            self.entries.retain(|entry| entry.id != rejected_entry);
        }
    }

    pub fn remove_entries_created_since(&mut self, since: UnixDateTime) {
        self.entries.retain(|entry| entry.created_at < since);
    }

    pub fn set_credentials(
        &mut self,
        top_level_site: &Utf16String,
        url: &UrlRef<'_>,
        realm: &[u8],
        credentials: Credentials,
    ) -> EntryId {
        let origin = url.origin().serialize();
        let index = if let Some(index) = self.index_for_realm(top_level_site, &origin, realm) {
            // An entry whose credentials change gets a new ID, so that a rejection of the old ones leaves it alone.
            if self.entries[index].credentials != credentials {
                let id = self.next_entry_id();
                let entry = &mut self.entries[index];
                entry.credentials = credentials;
                entry.created_at = UnixDateTime::now();
                entry.id = id;
            }
            index
        } else {
            self.make_room_for_an_entry(top_level_site);
            let id = self.next_entry_id();
            self.entries.push(Entry {
                id,
                top_level_site: top_level_site.clone(),
                origin,
                realm: realm.to_owned(),
                credentials,
                created_at: UnixDateTime::now(),
                protection_space: ProtectionSpace::default(),
            });
            self.entries.len() - 1
        };
        self.add_to_protection_space(index, url);
        self.entries[index].id
    }

    fn next_entry_id(&mut self) -> EntryId {
        self.last_entry_id += 1;
        EntryId(NonZeroU64::new(self.last_entry_id).unwrap())
    }

    /// A site with many entries loses its own oldest entry before those of other sites.
    fn make_room_for_an_entry(&mut self, top_level_site: &Utf16String) {
        let mut entries_of_the_site =
            (0..self.entries.len()).filter(|&index| self.entries[index].top_level_site == *top_level_site);
        let oldest_of_the_site = entries_of_the_site.next();
        let count_of_the_site = usize::from(oldest_of_the_site.is_some()) + entries_of_the_site.count();
        if let Some(oldest) =
            oldest_of_the_site.filter(|_| count_of_the_site >= MAXIMUM_ENTRY_COUNT_OF_A_TOP_LEVEL_SITE)
        {
            self.entries.remove(oldest);
        } else if self.entries.len() >= MAXIMUM_ENTRY_COUNT {
            self.entries.remove(0);
        }
    }

    /// A directory is in the protection space of the realm that was last used in it.
    fn add_to_protection_space(&mut self, index: usize, url: &UrlRef<'_>) {
        let directory = directory_of(url);
        let (before, rest) = self.entries.split_at_mut(index);
        let (entry, after) = rest.split_first_mut().unwrap();
        entry.protection_space.add(directory);

        let mut covered_length = entry.protection_space.covered_length(directory);
        for other_entry in before.iter_mut().chain(after) {
            if !other_entry.is_for(&entry.top_level_site, &entry.origin)
                || other_entry.protection_space.covered_length(directory) < covered_length
            {
                continue;
            }

            // The other entry keeps the directories around this one.
            other_entry
                .protection_space
                .0
                .retain(|other_directory| *other_directory != directory);
            if covered_length < directory.len() {
                entry.protection_space.push(directory);
                covered_length = directory.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use liburl_rust::url::{BasicParseOptions, Url, basic_parse};

    use super::*;

    struct Request {
        top_level_site: Utf16String,
        url: Url,
    }

    fn under(top_level_site: &str, url: &str) -> Request {
        Request {
            top_level_site: Utf16String::from_utf8(top_level_site),
            url: basic_parse(url, BasicParseOptions::new()).unwrap(),
        }
    }

    fn request(url: &str) -> Request {
        under("https://example.com", url)
    }

    fn credentials(username: &str) -> Credentials {
        Credentials {
            username: username.into(),
            password: b"password".into(),
        }
    }

    impl AuthenticationStore {
        fn set(&mut self, request: &Request, realm: &str, username: &str) -> EntryId {
            let url = request.url.as_url_ref();
            self.set_credentials(&request.top_level_site, &url, realm.as_bytes(), credentials(username))
        }

        /// The username for a URL under https://example.com, or an empty one if there are no credentials.
        fn username(&self, url: &str) -> String {
            self.username_for(&request(url))
        }

        fn username_for(&self, request: &Request) -> String {
            let found = self.credentials_for_url(&request.top_level_site, &request.url.as_url_ref());
            found.map_or(String::new(), |(_, credentials)| {
                String::from_utf8(credentials.username.clone()).unwrap()
            })
        }

        fn use_entry(&mut self, request: &Request, id: EntryId) -> bool {
            self.credentials_of_entry(&request.top_level_site, &request.url.as_url_ref(), id)
                .is_some_and(|(found, _)| found == id)
        }

        fn realm(&self, request: &Request, realm: &str) -> Option<EntryId> {
            self.entry_for_realm(&request.top_level_site, &request.url.as_url_ref(), realm.as_bytes())
        }

        fn reject(&mut self, request: &Request, realm: &str, id: EntryId) {
            self.remove_rejected_entry(&request.top_level_site, &request.url.as_url_ref(), realm.as_bytes(), id);
        }
    }

    #[test]
    fn protection_space_is_the_directory_and_below() {
        let mut store = AuthenticationStore::default();
        store.set(&request("https://example.com/app/index.html"), "realm", "user");

        assert_eq!(store.username("https://example.com/app/other.html?query"), "user");
        assert_eq!(store.username("https://example.com/app/deeper/page.html"), "user");
        for url in [
            "https://example.com/",
            "https://example.com/application",
            "https://example.com:8443/app/index.html",
            "http://example.com/app/index.html",
        ] {
            assert_eq!(store.username(url), "");
        }
        let elsewhere = under("https://other.example", "https://example.com/app/index.html");
        assert_eq!(store.username_for(&elsewhere), "");
    }

    #[test]
    fn a_realm_grows_by_the_directories_it_is_used_in() {
        let mut store = AuthenticationStore::default();
        let id = store.set(&request("https://example.com/app/index.html"), "realm", "user");

        assert_eq!(store.username("https://example.com/static/style.css"), "");
        assert!(!store.use_entry(
            &under("https://other.example", "https://example.com/static/style.css"),
            id
        ));
        assert!(!store.use_entry(&request("https://other.example/static/style.css"), id));
        assert!(store.use_entry(&request("https://example.com/static/style.css"), id));
        assert_eq!(store.username("https://example.com/static/script.js"), "user");
    }

    #[test]
    fn a_realm_keeps_the_directories_it_was_last_used_in() {
        let mut store = AuthenticationStore::default();
        let id = store.set(&request("https://example.com/first/index.html"), "realm", "user");
        for index in 0..MAXIMUM_DIRECTORY_COUNT_OF_AN_ENTRY {
            assert!(store.use_entry(&request(&format!("https://example.com/{index}/index.html")), id));
        }
        assert_eq!(store.username("https://example.com/first/other.html"), "");
        assert_eq!(store.username("https://example.com/0/other.html"), "user");
        assert_eq!(store.username("https://example.com/15/other.html"), "user");
    }

    #[test]
    fn the_closest_directory_wins() {
        let mut store = AuthenticationStore::default();
        store.set(&request("https://example.com/"), "outer", "user");
        store.set(&request("https://example.com/inner/page"), "inner", "other");
        assert_eq!(store.username("https://example.com/page"), "user");
        assert_eq!(store.username("https://example.com/inner/deeper/page"), "other");
    }

    #[test]
    fn a_directory_is_of_the_realm_that_was_last_used_in_it() {
        let mut store = AuthenticationStore::default();
        let page = request("https://example.com/app/page");
        store.set(&page, "first", "user");
        assert_eq!(store.username_for(&page), "user");
        store.set(&page, "second", "other");
        assert_eq!(store.username_for(&page), "other");

        let outer = store.set(&request("https://example.com/"), "outer", "user");
        assert_eq!(store.username_for(&page), "other");
        assert!(store.use_entry(&page, outer));
        assert_eq!(store.username_for(&page), "user");

        let other_page = request("https://other.example/app/page");
        store.set(&other_page, "third", "other");
        assert_eq!(store.username_for(&page), "user");
        assert_eq!(store.username_for(&other_page), "other");
    }

    #[test]
    fn a_realm_keeps_the_directories_around_one_that_another_realm_takes() {
        let mut store = AuthenticationStore::default();
        let outer = store.set(&request("https://example.com/"), "outer", "user");
        store.set(&request("https://example.com/team/page"), "team", "other");

        assert!(store.use_entry(&request("https://example.com/team/special/page"), outer));
        assert_eq!(store.username("https://example.com/team/special/other"), "user");
        assert_eq!(store.username("https://example.com/team/other/page"), "other");
        assert_eq!(store.username("https://example.com/team/page"), "other");
    }

    #[test]
    fn a_site_with_many_entries_loses_its_own_oldest_entry() {
        let mut store = AuthenticationStore::default();
        let other_page = under("https://other.example", "https://other.example/page");
        store.set(&other_page, "realm", "user");

        let page = request("https://example.com/page");
        for index in 0..40 {
            store.set(&page, &index.to_string(), "user");
        }
        for (realm, is_kept) in [("0", false), ("7", false), ("8", true), ("39", true)] {
            assert_eq!(store.realm(&page, realm).is_some(), is_kept, "{realm}");
        }
        assert!(store.realm(&other_page, "realm").is_some());
    }

    #[test]
    fn a_rejected_entry_is_removed() {
        let mut store = AuthenticationStore::default();
        let page = request("https://example.com/page");
        let id = store.set(&page, "realm", "user");
        assert_eq!(store.realm(&page, "realm"), Some(id));
        assert_eq!(store.realm(&page, "other"), None);

        store.reject(&page, "other", id);
        store.reject(&under("https://other.example", "https://example.com/page"), "realm", id);
        assert_eq!(store.realm(&page, "realm"), Some(id));

        store.reject(&page, "realm", id);
        assert_eq!(store.realm(&page, "realm"), None);
        assert_eq!(store.username_for(&page), "");
    }

    #[test]
    fn replaced_credentials_outlive_a_rejection_of_the_old_ones() {
        let mut store = AuthenticationStore::default();
        let page = request("https://example.com/page");
        let old = store.set(&page, "realm", "user");
        assert_eq!(store.set(&page, "realm", "user"), old);

        let new = store.set(&page, "realm", "other");
        assert_ne!(new, old);
        assert!(!store.use_entry(&page, old));
        assert!(store.use_entry(&page, new));
        store.reject(&page, "realm", old);
        assert_eq!(store.realm(&page, "realm"), Some(new));
        assert_eq!(store.username_for(&page), "other");
    }

    #[test]
    fn entries_are_removed_by_when_they_were_created() {
        let mut store = AuthenticationStore::default();
        let page = request("https://example.com/page");
        store.set(&page, "realm", "user");
        store.remove_entries_created_since(UnixDateTime::latest());
        assert_eq!(store.username_for(&page), "user");
        store.remove_entries_created_since(UnixDateTime::earliest());
        assert_eq!(store.username_for(&page), "");
    }
}
