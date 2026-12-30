/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The sources of a src descriptor that a font can load from, and what tells the loads of a font computer apart.

use super::font_face_descriptors::string_from_style_value;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::image_resource_key::ImageResourceKey;
use crate::css::parser::fonts_parser::font_format_is_supported;
use crate::css::style_value::{FontSourcePayload, RetainedRequestUrlModifier, RetainedStyleValueData, StyleValueData};
use ak::Utf16FlyString;
use liburl_rust::url::UrlInput;
use liburl_rust::{BasicParseOptions, basic_parse};
use libwebcommon_rust::referrer_policy::ReferrerPolicy;
use std::rc::Rc;

/// A source of a src descriptor that a font can load from.
pub struct LoadableFontSource(RetainedStyleValueData);

impl LoadableFontSource {
    fn payload(&self) -> &FontSourcePayload {
        let StyleValueData::FontSource(source) = self.0.data() else {
            unreachable!("a font source is one");
        };
        source
    }

    /// The name of the face, of a local() source.
    pub fn local_name(&self) -> Option<Utf16FlyString> {
        let source = self.payload();
        source
            .is_local
            .then(|| string_from_style_value(source.local_name.data()))
    }

    /// The URL of a source that is not local(), with its request modifiers.
    pub fn url(&self) -> (UrlInput<'_>, &[RetainedRequestUrlModifier]) {
        let source = self.payload();
        (source.url.url_input(), source.url_modifiers.as_slice())
    }
}

/// The sources of a src value a font can load from.
pub fn loadable_font_sources(src: &RetainedStyleValueData) -> Rc<[LoadableFontSource]> {
    let sources = match src.data() {
        StyleValueData::ValueList { values, .. } => values.as_slice(),
        _ => std::slice::from_ref(src),
    };
    sources
        .iter()
        .filter(|source| {
            let StyleValueData::FontSource(source) = source.data() else {
                return false;
            };
            // In order to avoid conflicts with the old WinIE style of @font-face, if there is no format specified,
            // we check to see if the URL ends with .eot. We will not try to load those.
            // This matches the behavior of other engines (Blink, WebKit).
            source.is_local
                || if source.has_format {
                    font_format_is_supported(source.format.units())
                } else {
                    !match source.url.units() {
                        TokenizerInput::Latin1(url) => url.ends_with(b".eot"),
                        TokenizerInput::Utf16(url) => url.ends_with(&[0x2e, 0x65, 0x6f, 0x74]),
                    }
                }
        })
        .map(|source| LoadableFontSource(source.clone_retained()))
        .collect()
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum FontSourceKey {
    Local(Box<[u16]>),
    Url(ImageResourceKey),
    /// The text of a URL that does not resolve.
    UnresolvedUrl(Vec<u16>),
}

/// What tells the font loads of a font computer apart.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct FontLoadKey {
    /// The base URL and the referrer policy of the style sheet that a URL among the sources is fetched for.
    sheet: Option<(Box<str>, ReferrerPolicy)>,
    sources: Box<[FontSourceKey]>,
}

impl FontLoadKey {
    /// The key of a load of `sources`, whose URLs resolve against `base_url`, for a style sheet with a referrer policy
    /// or for none.
    pub fn new(sources: &[LoadableFontSource], base_url: &str, sheet_referrer_policy: Option<ReferrerPolicy>) -> Self {
        let parsed_base_url = basic_parse(base_url, BasicParseOptions::new());
        let source_key = |source: &LoadableFontSource| {
            let payload = source.payload();
            if payload.is_local {
                return FontSourceKey::Local(string_from_style_value(payload.local_name.data()).to_utf16().into());
            }
            // NB: Identical source text can resolve to different URLs in style sheets with different base URLs.
            let mut options = BasicParseOptions::new();
            if let Some(base_url) = &parsed_base_url {
                options = options.base_url(base_url);
            }
            match basic_parse(payload.url.url_input(), options) {
                Some(url) => FontSourceKey::Url(ImageResourceKey::new(url.into(), payload.url_modifiers.as_slice())),
                None => {
                    let mut text = Vec::new();
                    payload.url.units().append_to(&mut text);
                    FontSourceKey::UnresolvedUrl(text)
                }
            }
        };
        // NB: Font fetching uses the sheet's base URL as its referrer, and may inherit its response's referrer policy.
        //     Equal resolved URLs must not reuse a loader that fetches with another sheet's request context.
        let has_url = sources.iter().any(|source| !source.payload().is_local);
        Self {
            sheet: sheet_referrer_policy
                .filter(|_| has_url)
                .map(|referrer_policy| (base_url.into(), referrer_policy)),
            sources: sources.iter().map(source_key).collect(),
        }
    }
}
