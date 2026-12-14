/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaList, https://drafts.csswg.org/cssom/#the-medialist-interface

use ak::Utf16String;
use libjs_rust::api::{DeferGc, GcRefCell, Trace, Vm};
use libweb_rust::{MediaListDeleteResult, NativeMediaList};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{InterfaceCell, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// A media list belongs to a sheet, to an `@media` or `@import` rule inside one, or to both, when the sheet of an
/// `@import` rule arrives after its list was asked for. Both are gates on whether rules apply, so both have to say when
/// the gate moves.
#[derive(Trace)]
pub(crate) struct MediaList {
    /// The collection of media queries, which the sheet or the rule reads as well.
    #[gc(untraced)]
    media: NativeMediaList,
    /// The cell of the CSSStyleSheet.
    associated_style_sheet: GcRefCell<Option<CppCell>>,
    /// The cell of the CSSRule.
    associated_rule: GcRefCell<Option<CppCell>>,
}

impl Wrappable for MediaList {}

impl MediaList {
    pub(crate) fn new(_: &DeferGc<'_>, media: NativeMediaList) -> Self {
        Self {
            media,
            associated_style_sheet: GcRefCell::new(None),
            associated_rule: GcRefCell::new(None),
        }
    }

    pub(crate) fn share_media(&self) -> NativeMediaList {
        self.media.share()
    }

    pub(crate) fn set_associated_style_sheet(&self, vm: &Vm, sheet: CppCell) {
        *self.associated_style_sheet.borrow_mut(vm) = Some(sheet);
    }

    pub(crate) fn set_associated_rule(&self, vm: &Vm, rule: CppCell) {
        *self.associated_rule.borrow_mut(vm) = Some(rule);
    }

    fn media_changed(&self) {
        let rule = self.associated_rule.borrow().clone();
        let rule_sheet = || {
            // SAFETY: The cell is that of a CSSRule, which the list keeps alive.
            let rule = super::exports::rule_from_abi(unsafe { InterfaceCell::from_raw(rule.as_ref()?.as_ptr()) });
            rule.parent_sheet()
        };
        let Some(sheet) = self.associated_style_sheet.borrow().clone().or_else(rule_sheet) else {
            return;
        };
        libweb_rust::sheet_input::media_changed(
            super::css_rule::on_main_thread(),
            super::css_rule::css_style_sheet(&sheet).native(),
            rule.is_some(),
        );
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
