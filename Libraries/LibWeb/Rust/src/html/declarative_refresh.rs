/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Declarative refreshes, https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-refresh

use core::ffi::c_void;

use ak::Utf16String;
use ak::Utf16StringUnits;
use liburl_rust::RustUrl;
use liburl_rust::Url;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

use super::document_lifecycle::DocumentLifecycleOperation as Operation;
use super::document_lifecycle::DocumentLifecycleQuery as Query;
use super::document_lifecycle::query;
use super::document_lifecycle::run;
use super::event_loop::task::TaskSource;
use super::event_loop::task::queue_a_global_task;
use super::microsyntaxes::is_ascii_digit;
use super::microsyntaxes::parse_non_negative_integer_units;
use super::navigable::NavigateParams;
use super::navigable::NavigationHistoryBehavior;
use super::navigable::RawLocalNavigableRef;
use super::navigable::navigate;
use super::navigable_container::node_navigable;
use super::speculative_html_parser::document_url;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_core::DocumentLifecycleFlag;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::stage::MainThread;

unsafe extern "C" {
    fn web_dom_document_active_sandboxing_flag_set(document: RawNodeRef) -> u32;
    /// Creates the active refresh timer of `document`, which passes `url_record`, a URL::FFI::RustUrl, and
    /// `meta_is_given` to rust_html_declarative_refresh_came_due().
    fn web_dom_document_create_active_refresh_timer(
        document: RawNodeRef,
        time: u32,
        url_record: *const c_void,
        meta_is_given: bool,
    );
    fn web_html_local_navigable_reload(navigable: RawLocalNavigableRef);
}

/// https://html.spec.whatwg.org/multipage/semantics.html#shared-declarative-refresh-steps
pub(super) fn shared_declarative_refresh_steps(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    input: Utf16StringUnits<'_>,
    meta: Option<NodeRef>,
) {
    let core = document.document_core();

    // 1. If document's will declaratively refresh is true, then return.
    if core.has_lifecycle_flag(DocumentLifecycleFlag::WillDeclarativelyRefresh) {
        return;
    }

    // AD-HOC: A destroyed document never refreshes. A script that holds on to it can still insert a meta element into
    //         it, and nothing would stop a timer started now until the document is collected.
    if core.has_lifecycle_flag(DocumentLifecycleFlag::HasBeenDestroyed) {
        return;
    }

    let is = |position: usize, ascii: u8| position < input.len() && input.code_unit_at(position) == u16::from(ascii);
    let is_ascii_whitespace_at =
        |position: usize| position < input.len() && is_ascii_whitespace(input.code_unit_at(position));
    let skip_while = |position: &mut usize, predicate: &dyn Fn(u16) -> bool| {
        while *position < input.len() && predicate(input.code_unit_at(*position)) {
            *position += 1;
        }
    };

    // 2. Let position point at the first code point of input.
    let mut position = 0;

    // 3. Skip ASCII whitespace within input given position.
    skip_while(&mut position, &is_ascii_whitespace);

    // 4. Let time be 0.
    let mut time = 0;

    // 5. Collect a sequence of code points that are ASCII digits from input given position, and let timeString be the
    //    result.
    let time_string_start = position;
    skip_while(&mut position, &is_ascii_digit);
    let time_string = input.substring(time_string_start..position);

    // 6. If timeString is the empty string:
    if time_string.is_empty() {
        // 1. If the code point in input pointed to by position is not U+002E (.), then return.
        if !is(position, b'.') {
            return;
        }
    }
    // 7. Otherwise, set time to the result of parsing timeString using the rules for parsing non-negative integers.
    // FIXME: Since we only collected ASCII digits, this can only fail because of overflow. What do we do when that
    //        happens? For now, default to 0.
    else if let Some(parsed_time) = parse_non_negative_integer_units(time_string)
        && parsed_time < i32::MAX as u32
        && (parsed_time as i32).checked_mul(1000).is_some()
    {
        time = parsed_time;
    }

    // 8. Collect a sequence of code points that are ASCII digits and U+002E FULL STOP characters (.) from input given
    //    position. Ignore any collected characters.
    skip_while(&mut position, &|unit| is_ascii_digit(unit) || unit == u16::from(b'.'));

    // 9. Let urlRecord be document's URL.
    let mut url_record = document_url(document.cell());

    // 10. If position is not past the end of input:
    if position < input.len() {
        // 1. If the code point in input pointed to by position is not U+003B (;), U+002C (,), or ASCII whitespace,
        //    then return.
        if !is(position, b';') && !is(position, b',') && !is_ascii_whitespace_at(position) {
            return;
        }

        // 2. Skip ASCII whitespace within input given position.
        skip_while(&mut position, &is_ascii_whitespace);

        // 3. If the code point in input pointed to by position is U+003B (;) or U+002C (,), then advance position to
        //    the next code point.
        if is(position, b';') || is(position, b',') {
            position += 1;
        }

        // 4. Skip ASCII whitespace within input given position.
        skip_while(&mut position, &is_ascii_whitespace);
    }

    // 11. If position is not past the end of input:
    if position < input.len() {
        // 1. Let urlString be the substring of input from the code point at position to the end of the string.
        let mut url_string = input.substring(position..input.len());

        'parse: {
            'skip_quotes: {
                // 2. If the code point in input pointed to by position is U+0055 (U) or U+0075 (u), then advance
                //    position to the next code point. Otherwise, jump to the step labeled skip quotes.
                if !is(position, b'U') && !is(position, b'u') {
                    break 'skip_quotes;
                }
                position += 1;

                // 3. If the code point in input pointed to by position is U+0052 (R) or U+0072 (r), then advance
                //    position to the next code point. Otherwise, jump to the step labeled parse.
                if !is(position, b'R') && !is(position, b'r') {
                    break 'parse;
                }
                position += 1;

                // 4. If the code point in input pointed to by position is U+004C (L) or U+006C (l), then advance
                //    position to the next code point. Otherwise, jump to the step labeled parse.
                if !is(position, b'L') && !is(position, b'l') {
                    break 'parse;
                }
                position += 1;

                // 5. Skip ASCII whitespace within input given position.
                skip_while(&mut position, &is_ascii_whitespace);

                // 6. If the code point in input pointed to by position is U+003D (=), then advance position to the next
                //    code point. Otherwise, jump to the step labeled parse.
                if !is(position, b'=') {
                    break 'parse;
                }
                position += 1;

                // 7. Skip ASCII whitespace within input given position.
                skip_while(&mut position, &is_ascii_whitespace);
            }

            // 8. Skip quotes: If the code point in input pointed to by position is U+0027 (') or U+0022 ("), then let
            //    quote be that code point, and advance position to the next code point. Otherwise, let quote be the
            //    empty string.
            let mut quote = None;
            if is(position, b'\'') || is(position, b'"') {
                quote = Some(input.code_unit_at(position));
                position += 1;
            }

            // 9. Set urlString to the substring of input from the code point at position to the end of the string.
            // 10. If quote is not the empty string, and there is a code point in urlString equal to quote, then
            //     truncate urlString at that code point, so that it and all subsequent code points are removed.
            let url_string_start = position;
            skip_while(&mut position, &|unit| quote != Some(unit));
            url_string = input.substring(url_string_start..position);
        }

        // 11. Parse: Set urlRecord to the result of encoding-parsing a URL given urlString, relative to document.
        // 12. If urlRecord is failure, then return.
        let Some(parsed_url) = document.document_object().encoding_parse_url(url_string) else {
            return;
        };
        url_record = parsed_url;

        // 13. If urlRecord's scheme is "javascript", then return.
        if url_record.scheme() == "javascript" {
            return;
        }
    }

    // 12. Set document's will declaratively refresh to true.
    core.set_lifecycle_flag(DocumentLifecycleFlag::WillDeclarativelyRefresh, true);

    // 13. Perform one or more of the following steps:
    // - After the refresh has come due (as defined below), if the user has not canceled the redirect and, if meta is
    //   given, document's active sandboxing flag set does not have the sandboxed automatic features browsing context
    //   flag set, then navigate document's node navigable to urlRecord using document, with historyHandling set to
    //   "replace".
    let url_record = RustUrl::from_url(&url_record);
    // SAFETY: The document is live, and C++ copies the URL.
    unsafe {
        web_dom_document_create_active_refresh_timer(document, time, (&raw const url_record).cast(), meta.is_some());
    }

    // For the purposes of the previous paragraph, a refresh is said to have come due as soon as the later of the
    // following two conditions occurs:

    // - At least time seconds have elapsed since document's completely loaded time, adjusted to take into
    //   account user or user agent preferences.
    // The active refresh timer is started in completely_finish_loading after setting the completely loaded time.

    // - If meta is given, at least time seconds have elapsed since meta was inserted into the document document,
    //   adjusted to take into account user or user agent preferences.
    // NOTE: This is only done if completely loaded time has a value because shared_declarative_refresh_steps is called
    //       by the insertion steps of a meta element and if the document hasn't finished loading when the meta element
    //       was inserted, then the document completely finishing loading will _always_ come after inserting the meta
    //       element.
    if meta.is_some() && core.has_lifecycle_flag(DocumentLifecycleFlag::IsCompletelyLoaded) {
        run(main_thread, document, Operation::StartActiveRefreshTimer);
    }
}

/// Runs the shared declarative refresh steps for a `Refresh` header, whose value `input` is the raw word of.
///
/// # Safety
///
/// `input` must be the raw word of a string that lives for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_shared_declarative_refresh_steps(document: EntryNode<'_>, input: usize) {
    let (mut main_thread, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    let input = unsafe { Utf16String::from_raw_borrowed(input) };
    shared_declarative_refresh_steps(&mut main_thread, document, input.as_units(), None);
}

fn refresh_came_due(main_thread: &mut MainThread<'_>, document: NodeRef, url_record: Url, meta_is_given: bool) {
    // AD-HOC: Navigate from a task, so that the refresh comes after the tasks that "completely finish loading"
    //         queued, such as the one that fires the load event at the container, as the refresh is due only
    //         after the document has completely loaded.
    queue_a_global_task(
        main_thread,
        document,
        TaskSource::DOMManipulation,
        move |main_thread, document| {
            // SAFETY: The document is live.
            let sandboxing_flags =
                SandboxingFlagSet::from_bits(unsafe { web_dom_document_active_sandboxing_flag_set(document) });
            if meta_is_given && sandboxing_flags.contains(SandboxingFlagSet::SANDBOXED_AUTOMATIC_FEATURES) {
                return;
            }

            let Some(navigable) = node_navigable(document).filter(|navigable| !navigable.has_been_destroyed()) else {
                return;
            };

            // INTEROP: Other engines reload the document where the refresh is to its own URL. A reload of a document
            //          that a POST request fetched would send that request again, so such a document navigates instead.
            if url_record == document_url(document.cell()) && !query(main_thread, document, Query::WasFetchedByPost) {
                // SAFETY: The navigable is live.
                unsafe { web_html_local_navigable_reload(navigable) };
                return;
            }

            let params = NavigateParams {
                history_handling: NavigationHistoryBehavior::Replace,
                ..NavigateParams::default()
            };
            navigate(main_thread, *navigable, &url_record, Some(document), &params)
                .expect("navigate only throws with exceptionsEnabled");
        },
    );
}

/// # Safety
///
/// `url_record` must be the URL::FFI::RustUrl that the active refresh timer was created with.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_declarative_refresh_came_due(
    document: EntryNode<'_>,
    url_record: *const c_void,
    meta_is_given: bool,
) {
    let (mut main_thread, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    let url_record = unsafe { (*url_record.cast::<RustUrl>()).to_url() };
    refresh_came_due(&mut main_thread, document, url_record, meta_is_given);
}
