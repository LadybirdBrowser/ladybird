/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ops::BitOrAssign;

use ak::{Span, Utf16String, Utf16StringUnits};

use crate::infra::strings::split_on_ascii_whitespace;
use crate::rust_panic::abort_on_panic;

/// https://html.spec.whatwg.org/multipage/browsers.html#sandboxing-flag-set
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct SandboxingFlagSet(u32);

impl SandboxingFlagSet {
    pub const SANDBOXED_NAVIGATION: Self = Self(1 << 0);
    pub const SANDBOXED_AUXILIARY_NAVIGATION: Self = Self(1 << 1);
    pub const SANDBOXED_TOP_LEVEL_NAVIGATION_WITHOUT_USER_ACTIVATION: Self = Self(1 << 2);
    pub const SANDBOXED_TOP_LEVEL_NAVIGATION_WITH_USER_ACTIVATION: Self = Self(1 << 3);
    pub const SANDBOXED_ORIGIN: Self = Self(1 << 5);
    pub const SANDBOXED_FORMS: Self = Self(1 << 6);
    pub const SANDBOXED_POINTER_LOCK: Self = Self(1 << 7);
    pub const SANDBOXED_SCRIPTS: Self = Self(1 << 8);
    pub const SANDBOXED_AUTOMATIC_FEATURES: Self = Self(1 << 9);
    pub const SANDBOXED_DOCUMENT_DOMAIN: Self = Self(1 << 10);
    pub const SANDBOX_PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS: Self = Self(1 << 11);
    pub const SANDBOXED_MODALS: Self = Self(1 << 12);
    pub const SANDBOXED_ORIENTATION_LOCK: Self = Self(1 << 13);
    pub const SANDBOXED_PRESENTATION: Self = Self(1 << 14);
    pub const SANDBOXED_DOWNLOADS: Self = Self(1 << 15);
    pub const SANDBOXED_CUSTOM_PROTOCOLS: Self = Self(1 << 16);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }
}

impl BitOrAssign for SandboxingFlagSet {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// https://html.spec.whatwg.org/multipage/browsers.html#parse-a-sandboxing-directive
pub fn parse_a_sandboxing_directive(input: Utf16StringUnits<'_>) -> SandboxingFlagSet {
    // 1. Split input on ASCII whitespace, to obtain tokens.
    let tokens: Vec<_> = split_on_ascii_whitespace(input).collect();

    parse_sandboxing_directive_tokens(&tokens)
}

fn parse_sandboxing_directive_tokens(tokens: &[Utf16StringUnits<'_>]) -> SandboxingFlagSet {
    let contains = |keyword| tokens.iter().any(|token| token.eq_ignore_ascii_case(keyword));

    // 2. Let output be empty.
    let mut output = SandboxingFlagSet::default();

    // 3. Add the following flags to output:
    // - The sandboxed navigation browsing context flag.
    output |= SandboxingFlagSet::SANDBOXED_NAVIGATION;

    // - The sandboxed auxiliary navigation browsing context flag, unless tokens contains the allow-popups keyword.
    if !contains("allow-popups") {
        output |= SandboxingFlagSet::SANDBOXED_AUXILIARY_NAVIGATION;
    }

    // - The sandboxed top-level navigation without user activation browsing context flag, unless tokens contains the
    //   allow-top-navigation keyword.
    if !contains("allow-top-navigation") {
        output |= SandboxingFlagSet::SANDBOXED_TOP_LEVEL_NAVIGATION_WITHOUT_USER_ACTIVATION;
    }

    // - The sandboxed top-level navigation with user activation browsing context flag, unless tokens contains either
    //   the allow-top-navigation-by-user-activation keyword or the allow-top-navigation keyword.
    // Spec Note: This means that if the allow-top-navigation is present, the allow-top-navigation-by-user-activation
    //            keyword will have no effect. For this reason, specifying both is a document conformance error.
    if !contains("allow-top-navigation") && !contains("allow-top-navigation-by-user-activation") {
        output |= SandboxingFlagSet::SANDBOXED_TOP_LEVEL_NAVIGATION_WITH_USER_ACTIVATION;
    }

    // - The sandboxed origin browsing context flag, unless the tokens contains the allow-same-origin keyword.
    // Spec Note: The allow-same-origin keyword is intended for two cases.
    //
    //            First, it can be used to allow content from the same site to be sandboxed to disable scripting,
    //            while still allowing access to the DOM of the sandboxed content.
    //
    //            Second, it can be used to embed content from a third-party site, sandboxed to prevent that site from
    //            opening popups, etc, without preventing the embedded page from communicating back to its originating
    //            site, using the database APIs to store data, etc.
    if !contains("allow-same-origin") {
        output |= SandboxingFlagSet::SANDBOXED_ORIGIN;
    }

    // - The sandboxed forms browsing context flag, unless tokens contains the allow-forms keyword.
    if !contains("allow-forms") {
        output |= SandboxingFlagSet::SANDBOXED_FORMS;
    }

    // - The sandboxed pointer lock browsing context flag, unless tokens contains the allow-pointer-lock keyword.
    if !contains("allow-pointer-lock") {
        output |= SandboxingFlagSet::SANDBOXED_POINTER_LOCK;
    }

    // - The sandboxed scripts browsing context flag, unless tokens contains the allow-scripts keyword.
    // - The sandboxed automatic features browsing context flag, unless tokens contains the allow-scripts keyword
    //   (defined above).
    // Spec Note: This flag is relaxed by the same keyword as scripts, because when scripts are enabled these features
    //            are trivially possible anyway, and it would be unfortunate to force authors to use script to do them
    //            when sandboxed rather than allowing them to use the declarative features.
    if !contains("allow-scripts") {
        output |= SandboxingFlagSet::SANDBOXED_SCRIPTS;
        output |= SandboxingFlagSet::SANDBOXED_AUTOMATIC_FEATURES;
    }

    // - The sandboxed document.domain browsing context flag.
    output |= SandboxingFlagSet::SANDBOXED_DOCUMENT_DOMAIN;

    // - The sandbox propagates to auxiliary browsing contexts flag, unless tokens contains the
    //   allow-popups-to-escape-sandbox keyword.
    if !contains("allow-popups-to-escape-sandbox") {
        output |= SandboxingFlagSet::SANDBOX_PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS;
    }

    // - The sandboxed modals flag, unless tokens contains the allow-modals keyword.
    if !contains("allow-modals") {
        output |= SandboxingFlagSet::SANDBOXED_MODALS;
    }

    // - The sandboxed orientation lock browsing context flag, unless tokens contains the allow-orientation-lock
    //   keyword.
    if !contains("allow-orientation-lock") {
        output |= SandboxingFlagSet::SANDBOXED_ORIENTATION_LOCK;
    }

    // - The sandboxed presentation browsing context flag, unless tokens contains the allow-presentation keyword.
    if !contains("allow-presentation") {
        output |= SandboxingFlagSet::SANDBOXED_PRESENTATION;
    }

    // - The sandboxed downloads browsing context flag, unless tokens contains the allow-downloads keyword.
    if !contains("allow-downloads") {
        output |= SandboxingFlagSet::SANDBOXED_DOWNLOADS;
    }

    // - The sandboxed custom protocols navigation browsing context flag, unless tokens contains either the
    //   allow-top-navigation-to-custom-protocols keyword, the allow-popups keyword, or the allow-top-navigation
    //   keyword.
    if !contains("allow-top-navigation-to-custom-protocols")
        && !contains("allow-popups")
        && !contains("allow-top-navigation")
    {
        output |= SandboxingFlagSet::SANDBOXED_CUSTOM_PROTOCOLS;
    }

    output
}

/// # Safety
///
/// `input` must be the raw word of a string, whose reference this takes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn html_parse_a_sandboxing_directive(input: usize) -> u32 {
    abort_on_panic(|| {
        // SAFETY: Guaranteed by the caller.
        let input = unsafe { Utf16String::from_raw_owned(input) };
        parse_a_sandboxing_directive(input.as_units()).bits()
    })
}

/// # Safety
///
/// `tokens` must be the raw words of strings, whose references this takes.
// FIXME: File spec issue that "parse a sandboxing directive" does not accept a set of tokens.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn html_parse_a_sandboxing_directive_from_tokens(tokens: Span<'_, usize>) -> u32 {
    abort_on_panic(|| {
        let tokens: Vec<_> = tokens
            .as_slice()
            .iter()
            // SAFETY: Guaranteed by the caller.
            .map(|&token| unsafe { Utf16String::from_raw_owned(token) })
            .collect();
        let tokens: Vec<_> = tokens.iter().map(Utf16String::as_units).collect();
        parse_sandboxing_directive_tokens(&tokens).bits()
    })
}
