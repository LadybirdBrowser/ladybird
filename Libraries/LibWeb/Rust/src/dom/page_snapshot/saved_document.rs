/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of a document besides its nodes.

use ak::{Utf16FlyString, Utf16String};
use libsnapshot_rust::{Refusal, Snapshot, SnapshotFlags};
use liburl_rust::url::{BasicParseOptions, basic_parse};
use libweb_html_tokenizer::parser::QuirksMode;

use crate::animations::timeline_host::restore_time_of_default_document_timeline;
use crate::css::style::document_style::{
    script_has_matched_dark_color_scheme, set_script_has_matched_dark_color_scheme,
};
use crate::css::style::scope_sheets::{preferred_css_style_sheet_set_name, set_preferred_css_style_sheet_set_name};
use crate::css::style::sheet_input::{host_if_made, host_of};
use crate::dom::bindings::{may_run_script_and_node, node};
use crate::dom::cssom_view::{forced_read, viewport_rect, viewport_scroll_offset};
use crate::dom::document::{UpdateLayoutReason, update_layout};
use crate::dom::loaded_page::set_frozen_base_url;
use crate::dom::node::NodeCell;
use crate::dom::node_core::*;
use crate::dom::node_directory::node_from_unique_id;
use crate::dom::strings::StringField;
use crate::dom::visual_viewport::{DocumentVisualViewport, ViewportSizes};
use crate::html::document_lifecycle::set_visibility_state_silently;
use crate::html::parser::set_document_mode;
use crate::stage::{MainThread, OnMainThread};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Snapshot)]
pub enum DocumentMode {
    #[snapshot("no-quirks")]
    NoQuirks,
    #[snapshot("limited-quirks")]
    LimitedQuirks,
    #[snapshot("quirks")]
    Quirks,
}

/// What the document is without its nodes.
#[derive(Snapshot)]
pub struct DocumentHead {
    #[snapshot("URL")]
    pub url: String,
    #[snapshot("content type")]
    pub content_type: Utf16FlyString,
    #[snapshot("encoding")]
    pub encoding: Option<Utf16String>,
    #[snapshot("mode")]
    pub mode: DocumentMode,
    #[snapshot("HTTP status")]
    pub http_status: u16,
    #[snapshot("referrer")]
    pub referrer: Utf16String,
    /// In milliseconds since the epoch.
    #[snapshot("last modified")]
    pub last_modified: Option<i64>,
    #[snapshot("language of the Content-Language header")]
    pub http_content_language: Option<Utf16String>,
    /// https://html.spec.whatwg.org/multipage/semantics.html#pragma-set-default-language
    #[snapshot("pragma-set default language")]
    pub pragma_set_default_language: Option<Utf16String>,
    /// https://html.spec.whatwg.org/multipage/semantics.html#frozen-base-url
    #[snapshot("frozen base URL")]
    pub frozen_base_url: Option<String>,
    #[snapshot("is hidden")]
    pub is_hidden: bool,
    /// If the window has another size once the page is back, the page hears of it.
    #[snapshot("viewport sizes that the page knows")]
    pub viewport_sizes_that_page_knows: Option<ViewportSizes>,
    /// The size that the styles are for, as raw CSS pixels. A hidden page may not have been told of it yet.
    #[snapshot("viewport size")]
    pub viewport_size: (i32, i32),
    #[snapshot("script has matched a dark color scheme")]
    pub script_has_matched_dark_color_scheme: bool,
    /// https://drafts.csswg.org/cssom/#preferred-css-style-sheet-set-name
    #[snapshot("preferred CSS style sheet set name")]
    pub preferred_css_style_sheet_set_name: Option<Utf16String>,
}

impl DocumentHead {
    pub fn of(cx: impl OnMainThread, document: &NodeCell) -> Self {
        let document = node(cx, document);
        let core = document.document_core();
        let viewport = viewport_rect(document);
        Self {
            url: core.url.get().as_str().to_owned(),
            content_type: core.content_type().to_fly_string(),
            encoding: core.encoding().map(|encoding| encoding.to_utf16_string()),
            mode: match core.mode() {
                QuirksMode::No => DocumentMode::NoQuirks,
                QuirksMode::Limited => DocumentMode::LimitedQuirks,
                QuirksMode::Yes => DocumentMode::Quirks,
            },
            http_status: core.http_status.get(),
            referrer: core.referrer().to_utf16_string(),
            last_modified: core.last_modified(),
            http_content_language: core.http_content_language.get().map(StringField::to_utf16_string),
            pragma_set_default_language: core.pragma_set_default_language.get().map(StringField::to_utf16_string),
            frozen_base_url: core.frozen_base_url.get().map(|url| url.as_str().to_owned()),
            is_hidden: core.is_hidden(),
            viewport_sizes_that_page_knows: DocumentVisualViewport::of(cx, document.cell()).last_sizes(),
            viewport_size: (viewport.width.raw_value(), viewport.height.raw_value()),
            script_has_matched_dark_color_scheme: script_has_matched_dark_color_scheme(document),
            preferred_css_style_sheet_set_name: preferred_css_style_sheet_set_name(document),
        }
    }

    /// Gives a document without nodes what the file has. The navigation has made it with the URL.
    pub fn restore(&self, cx: impl OnMainThread, document: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, document) = may_run_script_and_node(cx, document);
        let main_thread = &mut main_thread;
        let core = document.document_core();
        if core.url.get().as_str() != self.url {
            return Err(Refusal::damaged("the document has another URL"));
        }
        if core.content_type().to_fly_string() != self.content_type {
            return Err(Refusal::damaged("the document has another content type"));
        }
        if let Some(encoding) = &self.encoding {
            core.set_encoding(encoding.clone());
        }
        core.http_status.set(self.http_status);
        core.set_referrer(self.referrer.clone());
        let mode = match self.mode {
            DocumentMode::NoQuirks => QuirksMode::No,
            DocumentMode::LimitedQuirks => QuirksMode::Limited,
            DocumentMode::Quirks => QuirksMode::Yes,
        };
        set_document_mode(main_thread, document, mode);
        if let Some(last_modified) = self.last_modified {
            core.set_last_modified(last_modified);
        }
        if let Some(language) = &self.http_content_language {
            core.set_http_content_language(language.clone());
        }
        if let Some(language) = &self.pragma_set_default_language {
            core.set_pragma_set_default_language(language.clone());
        }
        if let Some(url) = &self.frozen_base_url {
            let url = basic_parse(url, BasicParseOptions::default());
            if !url.is_some_and(|url| set_frozen_base_url(cx, document.cell(), url)) {
                return Err(Refusal::damaged("no document has this base URL"));
            }
        }
        let visibility_state = match self.is_hidden {
            true => DOCUMENT_VISIBILITY_STATE_HIDDEN,
            false => DOCUMENT_VISIBILITY_STATE_VISIBLE,
        };
        set_visibility_state_silently(main_thread, document, visibility_state);
        if let Some(sizes) = &self.viewport_sizes_that_page_knows {
            DocumentVisualViewport::of(cx, document.cell()).set_last_sizes(sizes);
        }
        set_script_has_matched_dark_color_scheme(document, self.script_has_matched_dark_color_scheme);
        Ok(())
    }

    /// For once the document has all of its style sheets, each of which may have set the name.
    pub fn restore_preferred_css_style_sheet_set_name(self, cx: impl OnMainThread, document: &NodeCell) {
        set_preferred_css_style_sheet_set_name(node(cx, document), self.preferred_css_style_sheet_set_name);
    }
}

/// When things happened to the document. All of it but the start of the navigation counts from there, which is on the
/// monotonic clock of the process.
#[derive(Snapshot)]
pub struct DocumentTimes {
    #[snapshot("load timing")]
    pub load_timing: DocumentLoadTimingInfo,
    #[snapshot("unload timing of the previous document")]
    pub unload_timing_of_previous_document: DocumentUnloadTimingInfo,
    #[snapshot("when it was saved")]
    pub saved_at: MonotonicClock,
}

/// What the monotonic clock says at some moment, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Snapshot)]
pub struct MonotonicClock {
    #[snapshot("now")]
    pub now: f64,
    /// https://w3c.github.io/hr-time/#dfn-estimated-monotonic-time-of-the-unix-epoch
    #[snapshot("the Unix epoch")]
    pub unix_epoch: f64,
}

impl DocumentTimes {
    pub fn of(cx: impl OnMainThread, document: &NodeCell, clock: MonotonicClock) -> Self {
        let document = node(cx, document);
        let core = document.document_core();
        Self {
            load_timing: core.load_timing_info(),
            unload_timing_of_previous_document: core.previous_document_unload_timing(),
            saved_at: clock,
        }
    }

    /// Gives a document without nodes the times, so that time goes on for the page as the clock on the wall did.
    pub fn restore(&self, cx: impl OnMainThread, document: &NodeCell, clock: MonotonicClock) -> Result<(), Refusal> {
        let document = node(cx, document);
        let navigation_start_time = self.load_timing.navigation_start_time;
        if !(navigation_start_time <= self.saved_at.now && self.saved_at.now.is_finite()) {
            return Err(Refusal::damaged("the page was saved before its navigation"));
        }
        let navigation_start_time = start_time_on_clock(navigation_start_time, self.saved_at, clock);
        if !navigation_start_time.is_finite() {
            return Err(Refusal::damaged("the navigation started at no time"));
        }
        let core = document.document_core();
        core.set_load_timing_info(DocumentLoadTimingInfo {
            navigation_start_time,
            ..self.load_timing
        });
        core.set_previous_document_unload_timing(self.unload_timing_of_previous_document);
        restore_time_of_default_document_timeline(document);
        Ok(())
    }
}

/// `start_time` of the clock that said `saved_at`, on the clock that says `now`. The time since then never gets less,
/// even if the clock on the wall was set back.
fn start_time_on_clock(start_time: f64, saved_at: MonotonicClock, now: MonotonicClock) -> f64 {
    let by_the_wall = start_time - saved_at.unix_epoch + now.unix_epoch;
    let as_if_no_time_had_passed = now.now - (saved_at.now - start_time);
    by_the_wall.min(as_if_no_time_had_passed)
}

/// Gives the elements of a loaded page the styles and the boxes that they had, before anything happens to the page.
pub fn lay_out_loaded_page(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    let style_computer = &host_of(document).engine_memo().style_computer;
    style_computer.while_styles_come_back(|| {
        update_layout(&mut main_thread, document, UpdateLayoutReason::PageSnapshot);
    });
}

/// Whether the page is not where it starts out. No file has how far it is scrolled.
pub fn is_scrolled(cx: impl OnMainThread, document: &NodeCell) -> bool {
    !viewport_scroll_offset(node(cx, document)).is_zero()
}

/// Whether an element remembers the size that it had, which it has while it skips its contents. One that left the
/// document has it again once it comes back, unless it is garbage.
pub fn has_last_remembered_size(cx: impl OnMainThread, document: &NodeCell) -> bool {
    host_if_made(node(cx, document)).is_some_and(|host| {
        let (is_in_document, departed) = host.ask(forced_read(), |state| {
            state.arena_mut().elements_with_last_remembered_size()
        });
        let main_thread = &mut MainThread::of(cx);
        is_in_document
            || departed
                .into_iter()
                .any(|id| node_from_unique_id(main_thread, id).is_some())
    })
}

/// Whether a box is at a fallback position, where it stays even if its base styles would fit again.
pub fn has_box_at_fallback_position(cx: impl OnMainThread, document: &NodeCell) -> bool {
    host_if_made(node(cx, document)).is_some_and(|host| {
        host.ask(forced_read(), |state| {
            state.arena_mut().has_box_at_fallback_position_option()
        })
    })
}

/// Whether style has values of random(), which it would draw anew.
pub fn has_random_style(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let document = node(cx, document);
    let render_host = document.document_core().render_host();
    render_host.is_some_and(|host| host.random_base_values_may_have_been_drawn())
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum DocumentFlags {
    #[snapshot(made_again = "as the listeners are added")]
    MayHaveBlockingWheelEventListener = DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER,
    #[snapshot(made_again = "as script observes a node, and a node that is observed refuses the page")]
    ObservesChildList = DOCUMENT_OBSERVES_CHILD_LIST,
    #[snapshot(made_again = "as script observes a node, and a node that is observed refuses the page")]
    ObservesAttributes = DOCUMENT_OBSERVES_ATTRIBUTES,
    #[snapshot(made_again = "as script observes a node, and a node that is observed refuses the page")]
    ObservesCharacterData = DOCUMENT_OBSERVES_CHARACTER_DATA,
    #[snapshot(made_again = "by the developer tools")]
    HasMutationListener = DOCUMENT_HAS_MUTATION_LISTENER,
    #[snapshot(in_part = DocumentHead::content_type)]
    IsHtmlDocument = DOCUMENT_IS_HTML_DOCUMENT,
    #[snapshot(refused = "edits that the user can undo")]
    HasEditingHistory = DOCUMENT_HAS_EDITING_HISTORY,
    #[snapshot(waits_for = "a script that replaces text")]
    PreservesSelectionOffsetsDuringIdenticalReplacement =
        DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum DocumentEditingFlags {
    #[snapshot(refused = "a state of execCommand()")]
    HasCommandOverrides = DOCUMENT_EDITING_HAS_COMMAND_OVERRIDES,
    #[snapshot(refused = "a state of execCommand()")]
    CssStylingFlag = DOCUMENT_EDITING_CSS_STYLING_FLAG,
    #[snapshot(refused = "a state of execCommand()")]
    DefaultSingleLineContainerIsP = DOCUMENT_EDITING_DEFAULT_SINGLE_LINE_CONTAINER_IS_P,
    #[snapshot(waits_for = "an editing command that runs")]
    InsideExecCommand = DOCUMENT_EDITING_INSIDE_EXEC_COMMAND,
    #[snapshot(waits_for = "an editing command that runs")]
    InsideClipboardExecCommand = DOCUMENT_EDITING_INSIDE_CLIPBOARD_EXEC_COMMAND,
    #[snapshot(waits_for = "an editing command that runs")]
    InsideScriptEditOnItsOwn = DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN,
    #[snapshot(waits_for = "an editing command that runs")]
    RunningCommandAction = DOCUMENT_EDITING_RUNNING_COMMAND_ACTION,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum DocumentExtraFlags {
    #[snapshot(made_again = "with the document")]
    CustomElementRegistryIsGlobal = DOCUMENT_EXTRA_CUSTOM_ELEMENT_REGISTRY_IS_GLOBAL,
    #[snapshot(refused = "a document that the user has edited")]
    HadUserEdits = DOCUMENT_EXTRA_HAD_USER_EDITS,
    #[snapshot(made_again = "as style runs again")]
    HasScrollStateQueryContainers = DOCUMENT_EXTRA_HAS_SCROLL_STATE_QUERY_CONTAINERS,
    #[snapshot(made_again = "as style runs again")]
    NeedsRegisteredPropertiesCacheUpdate = DOCUMENT_EXTRA_NEEDS_REGISTERED_PROPERTIES_CACHE_UPDATE,
    #[snapshot(made_again = "as style runs again")]
    CounterStyleScopesNeedUpdate = DOCUMENT_EXTRA_COUNTER_STYLE_SCOPES_NEED_UPDATE,
    #[snapshot(made_again = "as the nodes are inserted")]
    HasFormOrFieldsetElement = DOCUMENT_EXTRA_HAS_FORM_OR_FIELDSET_ELEMENT,
    #[snapshot(made_again = "as the page is laid out")]
    ImageMapAreasNeedPublication = DOCUMENT_EXTRA_IMAGE_MAP_AREAS_NEED_PUBLICATION,
    #[snapshot(refused = "a template element")]
    CreatedForAppropriateTemplateContents = DOCUMENT_EXTRA_CREATED_FOR_APPROPRIATE_TEMPLATE_CONTENTS,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum DocumentStyleFlags {
    #[snapshot(made_again = "as style runs again")]
    MayHaveDeferredStyleChangeEvent = DOCUMENT_STYLE_MAY_HAVE_DEFERRED_STYLE_CHANGE_EVENT,
    #[snapshot(in_part = DocumentHead::mode)]
    InQuirksMode = DOCUMENT_STYLE_IN_QUIRKS_MODE,
    #[snapshot(refused = "an element in the top layer")]
    HasTopLayerElements = DOCUMENT_STYLE_HAS_TOP_LAYER_ELEMENTS,
    #[snapshot(made_again = "as the nodes are inserted")]
    HasElementWithAutoDirectionality = DOCUMENT_STYLE_HAS_ELEMENT_WITH_AUTO_DIRECTIONALITY,
    #[snapshot(made_again = "as style runs again")]
    NotesArrivalsWithoutWaitingChildren = DOCUMENT_STYLE_NOTES_ARRIVALS_WITHOUT_WAITING_CHILDREN,
    #[snapshot(made_again = "as the mouse moves, and an element that it is over refuses its document")]
    HasHadPointerBoundaryTarget = DOCUMENT_STYLE_HAS_HAD_POINTER_BOUNDARY_TARGET,
    #[snapshot(made_again = "as the spelling is checked again")]
    HasSpellingMarkers = DOCUMENT_STYLE_HAS_SPELLING_MARKERS,
    #[snapshot(made_again = "as the user edits, and an element that has the focus refuses its document")]
    EditingFollowsCaret = DOCUMENT_STYLE_EDITING_FOLLOWS_CARET,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum DocumentOpenFlags {
    #[snapshot(waits_for = "document.write()")]
    WriteLimitReached = DOCUMENT_OPEN_WRITE_LIMIT_REACHED,
    #[snapshot(waits_for = "a frame that loads")]
    IframeLoadInProgress = DOCUMENT_OPEN_IFRAME_LOAD_IN_PROGRESS,
    #[snapshot(waits_for = "a frame that loads")]
    MuteIframeLoad = DOCUMENT_OPEN_MUTE_IFRAME_LOAD,
    #[snapshot(refused = "a document whose parser was stopped")]
    NavigationParserWasAborted = DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED,
    #[snapshot(made_again = "as the nodes are inserted")]
    HasExpectLink = DOCUMENT_OPEN_HAS_EXPECT_LINK,
    #[snapshot(made_again = "as the user scrolls")]
    HasHadKeyboardScrollState = DOCUMENT_OPEN_HAS_HAD_KEYBOARD_SCROLL_STATE,
    #[snapshot(made_again = "as style runs again")]
    HasHadSvgPaintResource = DOCUMENT_OPEN_HAS_HAD_SVG_PAINT_RESOURCE,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page was saved 200 ms after its navigation, which started 400 ms after the epoch of the clock on the wall.
    const START_TIME: f64 = 1_300.0;
    const SAVED_AT: MonotonicClock = MonotonicClock {
        now: 1_500.0,
        unix_epoch: 900.0,
    };

    fn time_since_navigation(now: MonotonicClock) -> f64 {
        now.now - start_time_on_clock(START_TIME, SAVED_AT, now)
    }

    #[test]
    fn time_while_a_page_was_away_counts() {
        // NB: The clock of the other process started 3 s later.
        let now = MonotonicClock {
            now: 2_500.0,
            unix_epoch: -2_100.0,
        };
        assert_eq!(time_since_navigation(now), 4_200.0);
    }

    #[test]
    fn time_never_goes_back_for_a_page() {
        let now_with_clock_on_wall_set_back = MonotonicClock {
            now: 50.0,
            unix_epoch: -500.0,
        };
        assert_eq!(time_since_navigation(now_with_clock_on_wall_set_back), 200.0);
    }
}
