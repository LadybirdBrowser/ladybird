/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::Span;
use liburl_rust::{RustUrl, Url};

use crate::rust_panic::abort_on_panic;

/// https://wicg.github.io/scroll-to-text-fragment/#fragment-directive-delimiter
pub const FRAGMENT_DIRECTIVE_DELIMITER: &str = ":~:";

/// https://wicg.github.io/scroll-to-text-fragment/#extracting-the-fragment-directive
pub fn remove_the_fragment_directive(url: &mut Url) -> Option<String> {
    // 1. Let raw fragment be equal to url's fragment.
    let raw_fragment = url.fragment().map(str::to_owned);

    // 2. Let fragment directive be null.
    let mut fragment_directive = None;

    // 3. If raw fragment is non-null and contains the fragment directive delimiter as a substring:
    //    1. Let position be the string position variable pointing to the first code point of the first instance, if one
    //       exists, of the fragment directive delimiter in raw fragment, or past the end of raw fragment otherwise.
    if let Some(raw_fragment) = raw_fragment
        && let Some(mut position) = raw_fragment.find(FRAGMENT_DIRECTIVE_DELIMITER)
    {
        // 2. Let new fragment be the code point substring by positions of raw fragment from the start of raw fragment
        //    to position.
        let new_fragment = &raw_fragment[..position];

        // 3. Advance position by the code point length of the fragment directive delimiter.
        position += FRAGMENT_DIRECTIVE_DELIMITER.len();

        // 4. If position does not point past the end of raw fragment:
        if position < raw_fragment.len() {
            // 1. Set fragment directive to the code point substring to the end of the string raw fragment starting from
            //    position.
            fragment_directive = Some(raw_fragment[position..].to_owned());
        }

        // 5. Set url's fragment to new fragment.
        url.set_fragment(Some(new_fragment));
    }

    // 4. Return fragment directive.
    fragment_directive
}

/// Calls `on_result` with `context`, the URL without its fragment directive, and the fragment directive or null.
///
/// # Safety
///
/// `url` must be live, and `on_result` must take `context`, and copy what it is lent before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn html_remove_the_fragment_directive(
    url: &RustUrl,
    context: *mut c_void,
    on_result: unsafe extern "C" fn(context: *mut c_void, url: &RustUrl, fragment_directive: Option<&Span<'_, u8>>),
) {
    abort_on_panic(|| {
        // SAFETY: Guaranteed by the caller.
        let mut url = unsafe { url.to_url() };
        let fragment_directive = remove_the_fragment_directive(&mut url);
        let fragment_directive = fragment_directive
            .as_ref()
            .map(|fragment_directive| Span::new(fragment_directive.as_bytes()));
        // SAFETY: Guaranteed by the caller.
        unsafe { on_result(context, &RustUrl::from_url(&url), fragment_directive.as_ref()) };
    });
}

#[cfg(test)]
mod tests {
    use liburl_rust::BasicParseOptions;

    use super::*;

    fn extract(url: &str) -> (String, Option<String>) {
        let mut url = liburl_rust::basic_parse(url, BasicParseOptions::default()).expect("the URL is valid");
        let fragment_directive = remove_the_fragment_directive(&mut url);
        (url.as_str().to_owned(), fragment_directive)
    }

    #[test]
    fn extracts_the_fragment_directive() {
        let extracted =
            |url: &str, fragment_directive: Option<&str>| (url.to_owned(), fragment_directive.map(str::to_owned));

        assert_eq!(extract("https://a.test/"), extracted("https://a.test/", None));
        assert_eq!(extract("https://a.test/#b"), extracted("https://a.test/#b", None));
        assert_eq!(
            extract("https://a.test/#b:~:text=c"),
            extracted("https://a.test/#b", Some("text=c"))
        );
        assert_eq!(
            extract("https://a.test/#:~:c:~:d"),
            extracted("https://a.test/#", Some("c:~:d"))
        );
        assert_eq!(extract("https://a.test/#b:~:"), extracted("https://a.test/#b", None));
    }
}
