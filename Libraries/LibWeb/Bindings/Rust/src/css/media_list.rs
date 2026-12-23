/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaList, https://drafts.csswg.org/cssom/#the-medialist-interface

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::fonts::ScopeSheet;
use libweb_rust::{MediaListDeleteResult, NativeMediaList, NativeStyleSheet};

use super::css_rule::{AnyCSSRule, CSSRule};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// What a media list belongs to. Both are gates on whether rules apply, so both have to say when the gate moves.
#[derive(Trace)]
enum MediaListOwner {
    StyleSheet(ScopeSheet),
    /// A `@media` or `@import` rule.
    Rule(AnyCSSRule),
}

#[derive(Trace)]
pub(crate) struct MediaList {
    /// The collection of media queries, which the sheet or the rule reads as well.
    #[gc(untraced)]
    media: NativeMediaList,
    owner: MediaListOwner,
}

impl Wrappable for MediaList {
    // NB: A sheet is not traced from another thread, as its state is not synchronized.
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
}

impl MediaList {
    pub(crate) fn create_for_sheet(vm: &Vm, sheet: &NativeStyleSheet) -> Ref<Self> {
        allocate(vm, |_| Self {
            media: sheet.media_list(),
            owner: MediaListOwner::StyleSheet(ScopeSheet::new(sheet)),
        })
    }

    pub(crate) fn create_for_rule(vm: &Vm, rule: &CSSRule) -> Ref<Self> {
        allocate(vm, |_| Self {
            media: rule.native_rule().media_list(),
            owner: MediaListOwner::Rule(rule.object()),
        })
    }

    pub(crate) fn share_media(&self) -> NativeMediaList {
        self.media.share()
    }

    fn media_changed(&self) {
        let cx = super::css_rule::on_main_thread();
        let rule = match &self.owner {
            MediaListOwner::StyleSheet(sheet) => {
                libweb_rust::sheet_input::media_changed(cx, sheet, false);
                return;
            }
            MediaListOwner::Rule(rule) => rule,
        };
        // NB: The list of an @import rule is that of the sheet it loaded, once it has.
        if let AnyCSSRule::CSSImportRule(import) = rule
            && let Some(sheet) = import.loaded_style_sheet()
        {
            libweb_rust::sheet_input::media_changed(cx, sheet.native(), false);
        } else if let Some(sheet) = rule.parent_sheet() {
            libweb_rust::sheet_input::media_changed(cx, sheet.native(), true);
        }
    }

    // https://drafts.csswg.org/cssom/#dom-medialist-mediatext
    pub(crate) fn media_text(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.media.media_text())
    }

    // https://drafts.csswg.org/cssom/#dom-medialist-mediatext
    pub(crate) fn set_media_text(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.media.set_media_text(value.as_units());
        self.media_changed();
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-medialist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(u32::try_from(self.media.length()).expect("a list has fewer than 2^32 media queries"))
    }

    // https://drafts.csswg.org/cssom/#dom-medialist-item
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.media.item(index as usize))
    }

    // https://drafts.csswg.org/cssom/#dom-medialist-appendmedium
    pub(crate) fn append_medium(&self, _: &BrandedCallContext<'_>, medium: Utf16String) -> WebIdlResult<()> {
        if self.media.append_medium(medium.as_units()) {
            self.media_changed();
        }
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-medialist-deletemedium
    pub(crate) fn delete_medium(&self, _: &BrandedCallContext<'_>, medium: Utf16String) -> WebIdlResult<()> {
        match self.media.delete_medium(medium.as_units()) {
            MediaListDeleteResult::Invalid => Ok(()),
            MediaListDeleteResult::NotFound => Err(Exception::Dom(
                "NotFoundError",
                Utf16String::from_utf8("Media query not found in list"),
            )),
            MediaListDeleteResult::Removed => {
                self.media_changed();
                Ok(())
            }
        }
    }
}
