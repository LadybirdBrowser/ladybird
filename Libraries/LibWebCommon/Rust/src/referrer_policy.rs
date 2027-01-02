/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16StringUnits;

/// https://w3c.github.io/webappsec-referrer-policy/#enumdef-referrerpolicy
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReferrerPolicy {
    EmptyString,
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// The referrer policies that are not the empty string, in the order of their keywords.
    const KEYWORDS: [(&'static str, Self); 8] = [
        ("no-referrer", Self::NoReferrer),
        ("no-referrer-when-downgrade", Self::NoReferrerWhenDowngrade),
        ("same-origin", Self::SameOrigin),
        ("origin", Self::Origin),
        ("strict-origin", Self::StrictOrigin),
        ("origin-when-cross-origin", Self::OriginWhenCrossOrigin),
        ("strict-origin-when-cross-origin", Self::StrictOriginWhenCrossOrigin),
        ("unsafe-url", Self::UnsafeUrl),
    ];

    /// The keyword of the referrer policy, which is empty for the empty string.
    #[must_use]
    pub fn keyword(self) -> &'static str {
        Self::KEYWORDS
            .into_iter()
            .find(|(_, policy)| *policy == self)
            .map_or("", |(keyword, _)| keyword)
    }

    /// The referrer policy that `value` names in any ASCII case, if it names one that is not the empty string.
    #[must_use]
    pub fn from_keyword(value: Utf16StringUnits<'_>) -> Option<Self> {
        Self::KEYWORDS
            .into_iter()
            .find(|(keyword, _)| value.eq_ignore_ascii_case(keyword))
            .map(|(_, policy)| policy)
    }
}

/// https://w3c.github.io/webappsec-referrer-policy/#default-referrer-policy
pub const DEFAULT_REFERRER_POLICY: ReferrerPolicy = ReferrerPolicy::StrictOriginWhenCrossOrigin;
