/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The key of the CSS image resource of a document that a url() image names, see the bindings crate's
//! css::image_resources.

use core::ffi::c_void;
use core::ptr::NonNull;

use liburl_rust::{BasicParseOptions, Url, basic_parse};

use crate::css::style_value::{ImagePayload, RetainedRequestUrlModifier, RetainedString, StyleValueData};

// The kinds of a request URL modifier, as CSS::RequestURLModifier::Type numbers them.
const CROSS_ORIGIN_MODIFIER: u8 = 0;
const INTEGRITY_MODIFIER: u8 = 1;
const REFERRER_POLICY_MODIFIER: u8 = 2;

/// The inputs of a URL resolved against a fixed stylesheet base, without request modifiers.
pub struct ImageResourceSource {
    url: RetainedString,
    base_url: RetainedString,
}

impl ImageResourceSource {
    /// # Safety
    ///
    /// `image` must point at a live style value.
    pub unsafe fn matches(&self, image: NonNull<c_void>) -> bool {
        // SAFETY: Guaranteed by the caller.
        let StyleValueData::Image(image) = (unsafe { image.cast::<StyleValueData>().as_ref() }) else {
            return false;
        };
        // NB: Style value equality deliberately ignores the resource context.
        image.url_modifiers.as_slice().is_empty()
            && image.resource_context.has_base_url
            && image.resource_context.base_url == self.base_url
            && image.url == self.url
    }
}

/// The source lets the document recognize the same resolution again. Distinct sources,
/// for instance different spellings of a relative URL, can name the same resource.
pub struct ResolvedImage {
    pub source: Option<ImageResourceSource>,
    pub key: ImageResourceKey,
}

/// What tells the CSS image resources of a document apart: the URL a url() image resolves to, and the values of its
/// request modifiers.
#[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ImageResourceKey {
    /// The serialization of the URL.
    pub url: String,
    /// The CSS::CrossOriginModifierValue plus one, or 0 for none.
    cross_origin: u8,
    integrity: Option<Vec<u16>>,
    /// The CSS::ReferrerPolicyModifierValue plus one, or 0 for none.
    referrer_policy: u8,
}

impl ImageResourceKey {
    pub(crate) fn new(url: String, url_modifiers: &[RetainedRequestUrlModifier]) -> Self {
        // NB: The modifier steps run in sequence, so a later modifier of a kind overrides an earlier one.
        let mut key = ImageResourceKey {
            url,
            cross_origin: 0,
            integrity: None,
            referrer_policy: 0,
        };
        for modifier in url_modifiers {
            match modifier.modifier_type() {
                CROSS_ORIGIN_MODIFIER => key.cross_origin = modifier.enum_value() + 1,
                INTEGRITY_MODIFIER => key.integrity = Some(modifier.string_value().units().to_vec()),
                REFERRER_POLICY_MODIFIER => key.referrer_policy = modifier.enum_value() + 1,
                _ => {}
            }
        }
        key
    }
}

/// The key of the resource that the url() image `image` names: its URL resolved against the base URL of its style
/// sheet, or `document_base_url` for a value without one, or against `document_url` where it is a local URL. None for
/// any other value, and for a URL that does not parse.
///
/// # Safety
///
/// `image` must point at a live style value.
pub unsafe fn image_resource_key(
    image: NonNull<c_void>,
    document_url: impl FnOnce() -> Url,
    document_base_url: impl FnOnce() -> Url,
) -> Option<ResolvedImage> {
    // SAFETY: Guaranteed by the caller.
    let StyleValueData::Image(image) = (unsafe { image.cast::<StyleValueData>().as_ref() }) else {
        return None;
    };
    let ImagePayload {
        url,
        url_modifiers,
        resource_context,
        ..
    } = &**image;
    if url.is_empty() {
        return None;
    }
    // https://drafts.csswg.org/css-values-4/#local-urls
    // NB: A fragment-only image reference follows the document URL rather than a stylesheet or base element.
    let mut source = None;
    let base_url = if url.is_fragment() {
        document_url()
    } else if resource_context.has_base_url
        && let Some(base) = basic_parse(resource_context.base_url.url_input(), BasicParseOptions::new())
    {
        if url_modifiers.as_slice().is_empty() {
            source = Some(ImageResourceSource {
                url: url.clone(),
                base_url: resource_context.base_url.clone(),
            });
        }
        base
    } else {
        document_base_url()
    };
    let url = basic_parse(url.url_input(), BasicParseOptions::new().base_url(&base_url))?;
    let key = ImageResourceKey::new(url.into(), url_modifiers.as_slice());
    Some(ResolvedImage { source, key })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::style_value::{CssString, ImageResourceContext, RetainedRequestUrlModifierList, StyleValueBox};

    fn image(url: &str, base: &str, modifiers: Vec<RetainedRequestUrlModifier>) -> StyleValueData {
        StyleValueData::Image(StyleValueBox::new(ImagePayload {
            url: RetainedString::from_ascii(url.to_owned()),
            url_type: 0,
            url_modifiers: RetainedRequestUrlModifierList::from_vec(modifiers),
            resource_context: ImageResourceContext {
                base_url: RetainedString::from_ascii(base.to_owned()),
                has_base_url: !base.is_empty(),
                has_parent_style_sheet_origin_clean: false,
                parent_style_sheet_origin_clean: false,
                should_absolutize_url_for_computed_value: true,
            },
        }))
    }

    fn resolve(value: &StyleValueData) -> ResolvedImage {
        let document = || basic_parse("https://example.com/", BasicParseOptions::new()).unwrap();
        // SAFETY: The value lives through the call.
        unsafe { image_resource_key(NonNull::from(value).cast(), document, document) }.unwrap()
    }

    #[test]
    fn image_keys_include_the_resolved_url_and_request_modifiers() {
        let base = "https://example.com/a/";
        let key = resolve(&image("icon.svg", base, vec![])).key;
        assert!(key == resolve(&image("a/icon.svg", "https://example.com/", vec![])).key);
        assert!(key != resolve(&image("icon.svg", "https://example.com/b/", vec![])).key);
        for modifier in [
            RetainedRequestUrlModifier::from_enum(CROSS_ORIGIN_MODIFIER, 0),
            RetainedRequestUrlModifier::from_enum(REFERRER_POLICY_MODIFIER, 0),
            RetainedRequestUrlModifier::from_string(INTEGRITY_MODIFIER, CssString::from_utf16(&[b'x' as u16])),
        ] {
            assert!(key != resolve(&image("icon.svg", base, vec![modifier])).key);
        }
    }

    #[test]
    fn only_reuse_image_resolution_for_matching_fixed_inputs() {
        let base = "https://example.com/a/";
        let source = resolve(&image("icon.svg", base, vec![])).source.unwrap();
        // SAFETY: The value lives through the call.
        let matches = |value: &StyleValueData| unsafe { source.matches(NonNull::from(value).cast()) };
        assert!(matches(&image("icon.svg", base, vec![])));
        assert!(!matches(&image("other.svg", base, vec![])));
        assert!(!matches(&image("icon.svg", "https://example.com/b/", vec![])));
        let modified = image(
            "icon.svg",
            base,
            vec![RetainedRequestUrlModifier::from_enum(CROSS_ORIGIN_MODIFIER, 0)],
        );
        assert!(!matches(&modified));
        assert!(resolve(&modified).source.is_none());
        assert!(resolve(&image("#fragment", base, vec![])).source.is_none());
        assert!(resolve(&image("icon.svg", "", vec![])).source.is_none());
        assert!(resolve(&image("icon.svg", "invalid", vec![])).source.is_none());
    }
}
