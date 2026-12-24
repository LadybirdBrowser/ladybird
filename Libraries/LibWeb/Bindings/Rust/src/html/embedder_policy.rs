/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Embedder policies, https://html.spec.whatwg.org/multipage/browsers.html#coep

/// https://html.spec.whatwg.org/multipage/browsers.html#embedder-policy-value
/// NB: The values are those of HTML::EmbedderPolicyValue.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "LibWeb makes the values")]
pub(crate) enum EmbedderPolicyValue {
    UnsafeNone,
    RequireCorp,
    Credentialless,
}

impl EmbedderPolicyValue {
    /// https://html.spec.whatwg.org/multipage/browsers.html#compatible-with-cross-origin-isolation
    pub(crate) fn is_compatible_with_cross_origin_isolation(self) -> bool {
        // An embedder policy value is compatible with cross-origin isolation if it is "credentialless" or "require-corp".
        matches!(self, Self::Credentialless | Self::RequireCorp)
    }
}
