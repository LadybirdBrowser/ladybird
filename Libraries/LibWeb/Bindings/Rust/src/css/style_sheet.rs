/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! StyleSheet, https://drafts.csswg.org/cssom/#the-stylesheet-interface

use core::ffi::c_void;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::fonts::ScopeSheet;
use libweb_rust::{NativeRuleList, NativeStyleSheet, NativeStyleSheetFlag};

use super::css_import_rule::CSSImportRule;
use super::css_rule::wrap_cpp_cell;
use super::css_style_sheet::CSSStyleSheet;
use super::media_list::MediaList;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, UsvString};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, Wrappable};
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_css_sheet_state_location(companion: *const c_void, location: *mut usize) -> bool;
}

#[derive(Trace)]
pub(crate) struct StyleSheet {
    /// The sheet's native rules, media and flags, whose Web::CSS::StyleSheetState attaches the sheet to its documents
    /// and loads it.
    sheet: ScopeSheet,
    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-parent-css-style-sheet
    parent_style_sheet: GcRefCell<Option<Ref<CSSStyleSheet>>>,
    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-owner-css-rule
    owner_rule: GcRefCell<Option<Ref<CSSImportRule>>>,
    media: GcRefCell<Option<Ref<MediaList>>>,
}

impl Wrappable for StyleSheet {}

impl StyleSheet {
    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_on_stack,
            reason = "the sheet moves right into the new object, which traces it"
        )
    )]
    pub(crate) fn new(sheet: ScopeSheet) -> Self {
        Self {
            sheet,
            parent_style_sheet: GcRefCell::new(None),
            owner_rule: GcRefCell::new(None),
            media: GcRefCell::new(None),
        }
    }

    pub(crate) fn set_owners(
        &self,
        vm: &Vm,
        parent_style_sheet: Option<Ref<CSSStyleSheet>>,
        owner_rule: Option<Ref<CSSImportRule>>,
    ) {
        *self.parent_style_sheet.borrow_mut(vm) = parent_style_sheet;
        *self.owner_rule.borrow_mut(vm) = owner_rule;
    }

    pub(crate) fn owner_css_rule(&self) -> Option<Ref<CSSImportRule>> {
        *self.owner_rule.borrow()
    }

    pub(crate) fn flag(&self, flag: NativeStyleSheetFlag) -> bool {
        self.sheet.flag(flag)
    }

    pub(crate) fn native(&self) -> &NativeStyleSheet {
        &self.sheet
    }

    pub(crate) fn native_rules(&self) -> Rc<NativeRuleList> {
        self.sheet.native_rules()
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheet-type
    pub(crate) fn r#type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The type attribute must return the type.
        Ok(Utf16String::from_ascii(b"text/css"))
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheet-href
    pub(crate) fn href(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<UsvString>> {
        // The href attribute must return the location.
        let mut location = 0;
        // SAFETY: The state is live, and the out pointer is valid.
        if !unsafe { web_css_sheet_state_location(self.sheet.companion(), &raw mut location) } {
            return Ok(None);
        }
        // SAFETY: LibWeb hands over the string.
        let location = unsafe { Utf16String::from_raw_owned(location) };
        Ok(Some(UsvString::from_utf16_replacing_lone_surrogates(
            &location.to_utf16(),
        )))
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheet-ownernode
    pub(crate) fn owner_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        // The ownerNode attribute must return the owner node.
        // SAFETY: The node is wrapped before anything calls into C++.
        let Some(node) = (unsafe { self.sheet.owner_node_cell(cx) }) else {
            return Ok(None);
        };
        // SAFETY: The sheet traces its owner node, which is live.
        let node = unsafe { CppCell::from_raw(std::ptr::from_ref(node).cast_mut().cast()) };
        Ok(Some(wrap_cpp_cell(cx, &node)))
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheet-parentstylesheet
    pub(crate) fn parent_style_sheet(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<CSSStyleSheet>>> {
        // The parentStyleSheet attribute must return the parent CSS style sheet.
        Ok(*self.parent_style_sheet.borrow())
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheet-title
    pub(crate) fn title(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        // The title attribute must return the title or null if title is the empty string.
        let title = self.sheet.title();
        Ok((!title.is_empty()).then_some(title))
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheet-media
    pub(crate) fn media(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaList>> {
        // The media attribute must return the media.
        let vm = cx.vm();
        if let Some(owner_rule) = self.owner_css_rule() {
            return Ok(owner_rule.media_list(vm));
        }
        if let Some(media) = *self.media.borrow() {
            return Ok(media);
        }
        let media = MediaList::create_for_sheet(vm, self.native());
        *self.media.borrow_mut(vm) = Some(media);
        Ok(media)
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheet-disabled
    pub(crate) fn disabled(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The disabled attribute, on getting, must return true if the disabled flag is set, or false otherwise.
        Ok(self.flag(NativeStyleSheetFlag::Disabled))
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheet-disabled
    pub(crate) fn set_disabled(&self, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        // On setting, the disabled attribute must set the disabled flag if the new value is true, or unset the disabled
        // flag otherwise.
        libweb_rust::sheet_input::set_disabled(cx, self.native(), value);
        Ok(())
    }
}
