/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the developer tools keep for each site, such as its breakpoints. It has code that the user typed, so it is kept
//! apart by site, and goes when the browsing history does.

use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;

use ak::time::UnixDateTime;
use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::json_file;
use crate::rust_panic::abort_on_panic;

const PERSISTENCE_VERSION: i64 = 1;
const MAXIMUM_SIZE_OF_STATE: usize = 1024 * 1024;
const MAXIMUM_SIZE_OF_ALL_STATES: usize = 4 * MAXIMUM_SIZE_OF_STATE;
const MAXIMUM_SITE_COUNT: usize = 500;

struct Site {
    name: String,
    state: String,
    saved_at: UnixDateTime,
}

/// The store of one browsing session.
#[derive(Default)]
pub struct DevToolsSiteStore {
    /// The one that was saved last comes last.
    sites: Vec<Site>,
    /// Nothing for a private session, which leaves no trace.
    path: Option<PathBuf>,
    /// Whether the file differs from the sites, as it could not be written.
    is_file_outdated: bool,
}

impl DevToolsSiteStore {
    pub fn load(path: PathBuf) -> Self {
        let sites = std::fs::read(&path).ok().and_then(|content| read_sites(&content));
        let mut store = Self {
            sites: sites.unwrap_or_default(),
            path: Some(path),
            is_file_outdated: false,
        };
        store.make_room();
        store
    }

    /// The state that was saved for the site, or an empty string.
    pub fn state(&self, site: &str) -> &str {
        let site = self.sites.iter().find(|candidate| candidate.name == site);
        site.map_or("", |site| &site.state)
    }

    /// Returns whether the state was not too large to save.
    pub fn save(&mut self, site: &str, state: &str, now: UnixDateTime) -> bool {
        if site.len() + state.len() > MAXIMUM_SIZE_OF_STATE {
            return false;
        }
        self.sites.retain(|candidate| candidate.name != site);
        self.sites.push(Site {
            name: site.to_owned(),
            state: state.to_owned(),
            saved_at: now,
        });
        self.make_room();
        self.persist()
    }

    /// Returns whether nothing of them is left.
    pub fn remove_saved_since(&mut self, since: UnixDateTime) -> bool {
        let old_count = self.sites.len();
        self.sites.retain(|site| site.saved_at < since);
        (self.sites.len() == old_count && !self.is_file_outdated) || self.persist()
    }

    fn make_room(&mut self) {
        let mut size = 0;
        let kept = self.sites.iter().rev().take(MAXIMUM_SITE_COUNT).take_while(|site| {
            size += site.name.len() + site.state.len();
            size <= MAXIMUM_SIZE_OF_ALL_STATES
        });
        let excess = self.sites.len() - kept.count();
        self.sites.drain(..excess);
    }

    fn persist(&mut self) -> bool {
        let Some(path) = &self.path else {
            return true;
        };
        let sites = self.sites.iter().map(|site| {
            json!({
                "site": site.name,
                "state": site.state,
                "savedAt": site.saved_at.milliseconds_since_epoch(),
            })
        });
        let content = json!({ "version": PERSISTENCE_VERSION, "sites": sites.collect::<Vec<_>>() });
        let result = json_file::write(path, content.to_string().as_bytes());
        self.is_file_outdated = result.is_err();
        match result {
            Ok(()) => true,
            Err(error) => {
                // NB: eprintln!() panics if it cannot write.
                writeln!(
                    std::io::stderr(),
                    "Unable to save the state of the developer tools: {error}"
                )
                .ok();
                false
            }
        }
    }
}

/// Entries that make no sense are left out.
fn read_sites(content: &[u8]) -> Option<Vec<Site>> {
    let content: Value = serde_json::from_slice(content).ok()?;
    if content["version"].as_i64() != Some(PERSISTENCE_VERSION) {
        return None;
    }
    let sites = content["sites"].as_array()?.iter().filter_map(|site| {
        let site = site.as_object()?;
        Some(Site {
            name: site.string("site")?.to_owned(),
            state: site.string("state")?.to_owned(),
            saved_at: UnixDateTime::from_milliseconds_since_epoch(site.integer("savedAt")?),
        })
    });
    Some(sites.collect())
}

/// An empty path is for a store that leaves no trace.
///
/// # Safety
/// `path` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_devtools_site_store_create(path: FfiBytes) -> *mut DevToolsSiteStore {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let path = unsafe { path.to_path() };
        let store = if path.as_os_str().is_empty() {
            DevToolsSiteStore::default()
        } else {
            DevToolsSiteStore::load(path)
        };
        Box::into_raw(Box::new(store))
    })
}

/// # Safety
/// `store` must come from `webview_devtools_site_store_create()`, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_devtools_site_store_destroy(store: *mut DevToolsSiteStore) {
    // SAFETY: The caller gives back what Box::into_raw() returned.
    abort_on_panic(|| drop(unsafe { Box::from_raw(store) }));
}

/// # Safety
/// `site` must lend its bytes for the call, and `on_state` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_devtools_site_store_state(
    store: &DevToolsSiteStore,
    site: FfiBytes,
    context: *mut c_void,
    on_state: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and gives a callback that takes the context.
        unsafe {
            let site = site.to_string_lossy();
            on_state(context, FfiBytes::from_slice(store.state(&site).as_bytes()));
        }
    });
}

/// Returns whether the state was saved.
///
/// # Safety
/// `site` and `state` must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_devtools_site_store_save(
    store: &mut DevToolsSiteStore,
    site: FfiBytes,
    state: FfiBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (site, state) = unsafe { (site.to_string_lossy(), state.to_string_lossy()) };
        store.save(&site, &state, UnixDateTime::now())
    })
}

/// The time is in nanoseconds since the Unix epoch. Returns whether nothing of what was saved since then is left.
#[unsafe(no_mangle)]
pub extern "C" fn webview_devtools_site_store_remove_saved_since(
    store: &mut DevToolsSiteStore,
    nanoseconds: i64,
) -> bool {
    abort_on_panic(|| store.remove_saved_since(UnixDateTime::from_nanoseconds_since_epoch(nanoseconds)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_extensions::resource_path::tests::TemporaryDirectory;

    fn time(seconds: i64) -> UnixDateTime {
        UnixDateTime::from_seconds_since_epoch(seconds)
    }

    #[test]
    fn each_site_has_its_own_state() {
        let directory = TemporaryDirectory::new("devtools-sites");
        let path = directory.path.join("DeveloperTools.json");
        let mut store = DevToolsSiteStore::load(path.clone());
        assert!(store.save("https://a.example", "first", time(1)));
        assert!(store.save("https://b.example", "second", time(2)));
        assert!(store.save("https://a.example", "third", time(3)));

        let mut store = DevToolsSiteStore::load(path.clone());
        assert_eq!(store.state("https://a.example"), "third");
        assert_eq!(store.state("https://b.example"), "second");
        assert_eq!(store.state("https://c.example"), "");

        assert!(store.remove_saved_since(time(3)));
        let store = DevToolsSiteStore::load(path.clone());
        assert_eq!(store.state("https://a.example"), "");
        assert_eq!(store.state("https://b.example"), "second");

        for content in ["", "[]", r#"{"version":1,"sites":[1,{"site":"a"}]}"#] {
            std::fs::write(&path, content).unwrap();
            assert!(DevToolsSiteStore::load(path.clone()).sites.is_empty());
        }
    }

    #[test]
    fn a_removal_that_failed_is_tried_again() {
        let directory = TemporaryDirectory::new("devtools-sites-removal");
        let path = directory.path.join("DeveloperTools.json");
        let mut store = DevToolsSiteStore::load(path.clone());
        assert!(store.save("https://a.example", "first", time(1)));

        store.path = Some(directory.path.clone());
        assert!(!store.remove_saved_since(time(0)));
        assert!(!store.remove_saved_since(time(0)));
        store.path = Some(path.clone());
        assert!(store.remove_saved_since(time(0)));
        assert!(DevToolsSiteStore::load(path).sites.is_empty());
    }

    #[test]
    fn the_sites_that_were_saved_first_make_room() {
        let mut store = DevToolsSiteStore::default();
        let large = "a".repeat(MAXIMUM_SIZE_OF_STATE - 1);
        for (site, seconds) in ["a", "b", "c", "d", "a", "e"].into_iter().zip(0..) {
            assert!(store.save(site, &large, time(seconds)));
        }
        let names: Vec<_> = store.sites.iter().map(|site| site.name.as_str()).collect();
        assert_eq!(names, ["c", "d", "a", "e"]);
        assert!(!store.save("too large", &large, time(9)));
        assert_eq!(store.sites.len(), 4);

        for index in 0..=MAXIMUM_SITE_COUNT {
            assert!(store.save(&index.to_string(), "", time(10)));
        }
        assert_eq!(store.sites.len(), MAXIMUM_SITE_COUNT);
        assert_eq!(store.sites[0].name, "1");
    }
}
