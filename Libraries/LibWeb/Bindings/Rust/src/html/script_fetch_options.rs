/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;
use libsnapshot_rust::SnapshotInParts;

use crate::fetch::infrastructure::http::requests::ParserMetadata;
use crate::fetch::request::{ReferrerPolicy, RequestCredentials, RequestPriority};
use crate::snapshot::scripts::SavedScriptFetchOptions;

/// https://html.spec.whatwg.org/multipage/webappapis.html#script-fetch-options
///
/// NB: Laid out as RawScriptFetchOptions in HTML/Scripting/ScriptFetchOptions.h.
#[derive(Clone, SnapshotInParts)]
#[repr(C)]
pub struct ScriptFetchOptions {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-nonce
    #[snapshot(in_part = SavedScriptFetchOptions::cryptographic_nonce)]
    pub(crate) cryptographic_nonce: Utf16String,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-integrity
    #[snapshot(in_part = SavedScriptFetchOptions::integrity_metadata)]
    pub(crate) integrity_metadata: Utf16String,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-parser
    #[snapshot(in_part = SavedScriptFetchOptions::is_parser_inserted)]
    pub(crate) parser_metadata: ParserMetadata,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-credentials
    #[snapshot(in_part = SavedScriptFetchOptions::credentials_mode)]
    pub(crate) credentials_mode: RequestCredentials,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-referrer-policy
    #[snapshot(in_part = SavedScriptFetchOptions::referrer_policy)]
    pub(crate) referrer_policy: ReferrerPolicy,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-render-blocking
    #[snapshot(in_part = SavedScriptFetchOptions::render_blocking)]
    pub(crate) render_blocking: bool,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-fetch-priority
    #[snapshot(in_part = SavedScriptFetchOptions::fetch_priority)]
    pub(crate) fetch_priority: RequestPriority,
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#default-script-fetch-options
impl Default for ScriptFetchOptions {
    fn default() -> Self {
        // The default script fetch options are a script fetch options whose cryptographic nonce is the empty string,
        // integrity metadata is the empty string, parser metadata is "not-parser-inserted", credentials mode is
        // "same-origin", referrer policy is the empty string, and fetch priority is "auto".
        Self {
            cryptographic_nonce: Utf16String::default(),
            integrity_metadata: Utf16String::default(),
            parser_metadata: ParserMetadata::NotParserInserted,
            credentials_mode: RequestCredentials::SameOrigin,
            referrer_policy: ReferrerPolicy::Empty,
            render_blocking: false,
            fetch_priority: RequestPriority::Auto,
        }
    }
}
