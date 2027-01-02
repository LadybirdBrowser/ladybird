/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of a link element and of the style sheet that it loaded. The loaded page parses the rules from their
//! text again, and fetches nothing.

use ak::Utf16String;
use libsnapshot_rust::{Refusal, SavedFlags, Snapshot, SnapshotFlags};
use liburl_rust::{BasicParseOptions, Url, basic_parse};
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

use crate::css::media_list::MediaList;
use crate::css::style::scope_sheets::ScopeSheet;
use crate::css::style::sheet_parsing::parse_the_rules_of_a_style_sheet;
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag, StyleSheetSource};
use crate::dom::bindings::main_thread_and_node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::saved_style_element::SavedStyleSheet;
use crate::html::link::*;
use crate::stage::OnMainThread;

#[derive(Snapshot)]
pub struct SavedLinkElement {
    #[snapshot("flags")]
    pub(crate) flags: SavedFlags<LinkFlags>,
    #[snapshot("style sheet")]
    pub(crate) style_sheet: Option<SavedLoadedStyleSheet>,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(crate) enum LinkFlags {
    #[snapshot("preload was not obtained due to its media")]
    PreloadNotObtainedDueToMedia = LINK_PRELOAD_NOT_OBTAINED_DUE_TO_MEDIA,
    #[snapshot("explicitly enabled")]
    ExplicitlyEnabled = LINK_EXPLICITLY_ENABLED,
    #[snapshot(made_again = "from the rel attribute")]
    Expect = LINK_EXPECT,
    #[snapshot(waits_for = "a style sheet that loads")]
    StyleSheetProcessingPending = LINK_STYLE_SHEET_PROCESSING_PENDING,
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    WasEnabledWhenCreatedByParser = LINK_WAS_ENABLED_WHEN_CREATED_BY_PARSER,
}

#[derive(Snapshot)]
pub(crate) struct SavedLoadedStyleSheet {
    #[snapshot("sheet")]
    sheet: SavedStyleSheet,
    /// Empty for a sheet that failed to load.
    #[snapshot("text")]
    text: Utf16String,
    #[snapshot("location")]
    pub(crate) location: Option<String>,
    #[snapshot("base URL")]
    pub(crate) base_url: Option<String>,
    #[snapshot("referrer policy of its response")]
    pub(crate) fetched_referrer_policy: Option<String>,
    #[snapshot("origin-clean flag")]
    pub(crate) is_origin_clean: bool,
    #[snapshot("alternate flag")]
    pub(crate) is_alternate: bool,
    /// Whether the link started to fetch another sheet since, which it then never got.
    #[snapshot("is of an earlier fetch")]
    pub(crate) is_of_earlier_fetch: bool,
}

impl SavedLinkElement {
    pub(super) fn of(element: NodeRef) -> Option<Self> {
        if element.class_id() != NodeClassId::HTMLLinkElement {
            return None;
        }
        // SAFETY: This is the payload of the class.
        let core = unsafe { element.payload::<LinkCore>() };
        let is_of_earlier_fetch = core.loaded_style_sheet_fetch_generation != core.current_fetch_generation;
        let style_sheet = core.loaded_style_sheet.get();
        Some(Self {
            flags: SavedFlags::new(core.flags.get()),
            style_sheet: style_sheet.map(|sheet| SavedLoadedStyleSheet::of(&sheet, is_of_earlier_fetch)),
        })
    }

    /// Gives `element`, which has joined its tree, the state. Runs no script.
    pub fn restore(self, cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, element) = main_thread_and_node(cx, element);
        let main_thread = &mut main_thread;
        let has_no_place_for_sheet = self.style_sheet.is_some() && !element.is_connected();
        if element.class_id() != NodeClassId::HTMLLinkElement || has_no_place_for_sheet {
            return Err(Refusal::damaged(
                "a state of a link element in an element that can't have it",
            ));
        }
        // SAFETY: This is the payload of the class.
        let core = unsafe { element.payload::<LinkCore>() };
        self.flags.put_into(&core.flags);
        let Some(saved) = self.style_sheet else {
            return Ok(());
        };
        let sheet = saved.make(element.document())?;
        let sheet_ref = sheet.retained();
        associate_style_sheet(main_thread, element, sheet, saved.is_origin_clean);
        sheet_ref.set_flag(NativeStyleSheetFlag::Alternate, saved.is_alternate);
        saved.sheet.put_into(main_thread, &sheet_ref);
        if saved.is_of_earlier_fetch {
            core.current_fetch_generation
                .set(core.current_fetch_generation.get() + 1);
        }
        Ok(())
    }
}

impl SavedLoadedStyleSheet {
    fn of(sheet: &NativeStyleSheet, is_of_earlier_fetch: bool) -> Self {
        let source = sheet.source();
        let text_of_url = |url: &Url| url.as_str().to_owned();
        Self {
            sheet: SavedStyleSheet::of_sheet(sheet),
            text: sheet.native_rules().source_text().unwrap_or_default(),
            location: source.location.as_ref().map(text_of_url),
            base_url: source.base_url.as_ref().map(text_of_url),
            fetched_referrer_policy: source.fetched_referrer_policy.map(|policy| policy.keyword().to_owned()),
            is_origin_clean: sheet.flag(NativeStyleSheetFlag::OriginClean),
            is_alternate: sheet.flag(NativeStyleSheetFlag::Alternate),
            is_of_earlier_fetch,
        }
    }

    fn make(&self, document: NodeRef) -> Result<ScopeSheet, Refusal> {
        let parse = |url: &Option<String>| match url {
            Some(url) => basic_parse(url, BasicParseOptions::default())
                .map(Some)
                .ok_or_else(|| Refusal::damaged("no style sheet has this URL")),
            None => Ok(None),
        };
        let parse_policy = |keyword: &String| match keyword.as_str() {
            "" => Ok(ReferrerPolicy::EmptyString),
            _ => ReferrerPolicy::from_keyword(Utf16String::from_utf8(keyword).as_units())
                .ok_or_else(|| Refusal::damaged("no response has this referrer policy")),
        };
        let source = StyleSheetSource {
            location: parse(&self.location)?,
            base_url: parse(&self.base_url)?,
            requested_url: None,
            fetched_referrer_policy: self.fetched_referrer_policy.as_ref().map(parse_policy).transpose()?,
        };
        let rules = parse_the_rules_of_a_style_sheet(Some(document), self.text.as_units().into(), false);
        Ok(ScopeSheet::create(Some(document), rules, MediaList::default(), source))
    }
}
