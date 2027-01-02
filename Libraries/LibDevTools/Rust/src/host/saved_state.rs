/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a client has the browser keep for the site of the page, as its breakpoints. It may be code, which must not run
//! on another site, so a client only ever gets and changes that of the page that the tab shows at the time.

use serde_json::json;

use super::{HostCall, InspectedTab};
use crate::storage_helpers::site_of_storage_host;

impl InspectedTab {
    /// The site of the page that the tab shows now, and what was saved for it. Nothing is kept for a page whose URL
    /// does not tell where it came from.
    pub fn saved_site_state(&self) -> Option<(String, String)> {
        let site = site_of_storage_host(self.storage_host()?)?;
        let state = self.call(HostCall::SavedSiteState, &json!({ "site": site })).ok()?;
        Some((site, state))
    }

    /// Fails if the tab shows a page of another site by now.
    pub fn save_site_state(&self, site: &str, state: &str) -> Result<(), String> {
        if self.storage_host().and_then(site_of_storage_host).as_deref() != Some(site) {
            return Err("The tab shows another site".to_owned());
        }
        self.call(HostCall::SaveSiteState, &json!({ "site": site, "state": state }))
    }
}
