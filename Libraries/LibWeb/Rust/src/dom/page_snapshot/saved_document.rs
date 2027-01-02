/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of a document besides its nodes.

use ak::{Utf16FlyString, Utf16String};
use libsnapshot_rust::{Refusal, Snapshot, SnapshotFlags};
use libweb_html_tokenizer::parser::QuirksMode;

use crate::css::style::scope_sheets::{preferred_css_style_sheet_set_name, set_preferred_css_style_sheet_set_name};
use crate::dom::bindings::{main_thread_and_node, node};
use crate::dom::node::NodeCell;
use crate::dom::node_core::*;
use crate::stage::OnMainThread;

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
    /// https://drafts.csswg.org/cssom/#preferred-css-style-sheet-set-name
    #[snapshot("preferred CSS style sheet set name")]
    pub preferred_css_style_sheet_set_name: Option<Utf16String>,
}

impl DocumentHead {
    pub fn of(cx: impl OnMainThread, document: &NodeCell) -> Self {
        let document = node(cx, document);
        let core = document.document_core();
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
            preferred_css_style_sheet_set_name: preferred_css_style_sheet_set_name(document),
        }
    }

    /// Gives a document without nodes what the file has. The navigation has made it with the URL.
    pub fn restore(&self, cx: impl OnMainThread, document: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, document) = main_thread_and_node(cx, document);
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
        crate::html::parser::set_document_mode(&mut main_thread, document, mode);
        Ok(())
    }

    /// For once the document has all of its style sheets, each of which may have set the name.
    pub fn restore_preferred_css_style_sheet_set_name(self, cx: impl OnMainThread, document: &NodeCell) {
        set_preferred_css_style_sheet_set_name(node(cx, document), self.preferred_css_style_sheet_set_name);
    }
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum DocumentFlags {
    #[snapshot(made_again = "as the listeners are added")]
    MayHaveBlockingWheelEventListener = DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER,
    #[snapshot(refused = "a MutationObserver")]
    ObservesChildList = DOCUMENT_OBSERVES_CHILD_LIST,
    #[snapshot(refused = "a MutationObserver")]
    ObservesAttributes = DOCUMENT_OBSERVES_ATTRIBUTES,
    #[snapshot(refused = "a MutationObserver")]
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
