/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;

use crate::fetch::infrastructure::http::requests::ParserMetadata;
use crate::fetch::request::{ReferrerPolicy, RequestCredentials, RequestPriority};

/// https://html.spec.whatwg.org/multipage/webappapis.html#script-fetch-options
///
/// NB: Laid out as RawScriptFetchOptions in HTML/Scripting/ScriptFetchOptions.h.
#[derive(Clone)]
#[repr(C)]
pub struct ScriptFetchOptions {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-nonce
    pub(crate) cryptographic_nonce: Utf16String,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-integrity
    pub(crate) integrity_metadata: Utf16String,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-parser
    pub(crate) parser_metadata: ParserMetadata,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-credentials
    pub(crate) credentials_mode: RequestCredentials,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-referrer-policy
    pub(crate) referrer_policy: ReferrerPolicy,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-render-blocking
    pub(crate) render_blocking: bool,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-fetch-options-fetch-priority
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
