/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSImportRule, https://drafts.csswg.org/cssom/#the-cssimportrule-interface

use core::ffi::c_void;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::NativeRule;

use super::css_rule::{AnyCSSRule, CSSRule, RuleText, impl_rule_wrappable};
use super::css_style_sheet::CSSStyleSheet;
use super::media_list::MediaList;
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Inherits, Ref, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_css_import_style_sheet(import: *mut c_void) -> *mut c_void;
}

#[derive(Trace)]
pub(crate) struct CSSImportRule {
    rule: CSSRule,
    /// The cell that holds the Web::CSS::StyleSheetImport, which loads the sheet.
    import: CppCell,
    media: GcRefCell<Option<Ref<MediaList>>>,
}

impl_rule_wrappable!(CSSImportRule);

impl Inherits<CSSRule> for CSSImportRule {
    fn parent(&self) -> &CSSRule {
        &self.rule
    }
}

impl CSSImportRule {
    /// The object of the rule that `import` loads the sheet of, in the sheet `sheet`.
    pub(crate) fn create(
        vm: &Vm,
        native_rule: Rc<NativeRule>,
        import: CppCell,
        sheet: Option<Ref<CSSStyleSheet>>,
    ) -> Ref<Self> {
        let object = allocate(vm, |_| Self {
            rule: CSSRule::new(native_rule),
            import,
            media: GcRefCell::new(None),
        });
        object.rule.set_object(vm, AnyCSSRule::CSSImportRule(object));
        object.rule.store_parent_style_sheet(vm, sheet);
        object
    }

    pub(crate) fn rule(&self) -> &CSSRule {
        &self.rule
    }

    pub(crate) fn import_cell(&self) -> *mut c_void {
        self.import.as_ptr()
    }

    /// The sheet that the rule imports, once it has loaded.
    pub(crate) fn loaded_style_sheet(&self) -> Option<Ref<CSSStyleSheet>> {
        // SAFETY: The cell is live.
        let sheet = unsafe { web_css_import_style_sheet(self.import.as_ptr()) };
        // SAFETY: LibWeb returns the live cell of a CSSStyleSheet, or null.
        (!sheet.is_null()).then(|| unsafe { cell_from_abi(sheet) })
    }

    /// The MediaList of the rule and of the sheet it imports, which the first call creates.
    pub(crate) fn media_list(&self, vm: &Vm) -> Ref<MediaList> {
        if let Some(media) = *self.media.borrow() {
            return media;
        }
        let media = MediaList::create_for_rule(vm, &self.rule);
        *self.media.borrow_mut(vm) = Some(media);
        media
    }

    // https://drafts.csswg.org/cssom/#dom-cssimportrule-href
    pub(crate) fn href(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.rule.native_rule().import_href())
    }

    // https://drafts.csswg.org/cssom/#dom-cssimportrule-media
    pub(crate) fn media(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaList>> {
        // The media attribute must return the value of the media attribute of the associated CSS style sheet.
        // AD-HOC: Return our own MediaList.
        //         https://github.com/w3c/csswg-drafts/issues/12063
        Ok(self.media_list(cx.vm()))
    }

    // https://drafts.csswg.org/cssom/#dom-cssimportrule-stylesheet
    pub(crate) fn style_sheet(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<CSSStyleSheet>>> {
        Ok(self.loaded_style_sheet())
    }

    // https://drafts.csswg.org/cssom/#dom-cssimportrule-layername
    pub(crate) fn layer_name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        // The layerName attribute must return the layer name declared in the at-rule itself, or an empty string if the
        // layer is anonymous, or null if the at-rule does not declare a layer.
        Ok(self.rule.native_rule().import_layer())
    }

    // https://drafts.csswg.org/cssom/#dom-cssimportrule-supportstext
    pub(crate) fn supports_text(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        // The supportsText attribute must return the <supports-condition> declared in the at-rule itself, or null if
        // the at-rule does not declare a supports condition.
        Ok(self.rule.native_rule().import_supports_text())
    }

    // https://drafts.csswg.org/cssom/#serialize-a-css-rule
    pub(crate) fn serialized(&self, _: &Vm) -> Utf16String {
        let native_rule = self.rule.native_rule();

        // The result of concatenating the following:

        // 1. The string "@import" followed by a single SPACE (U+0020).
        let mut text = RuleText::new("@import ");

        // 2. The result of performing serialize a URL on the rule’s location.
        text.push(&native_rule.import_url_text());

        // AD-HOC: Serialize the rule's layer if it exists.
        if let Some(layer) = native_rule.import_layer() {
            if layer.is_empty() {
                text.push_str(" layer");
            } else {
                text.push_str(" layer(");
                text.push(&layer);
                text.push_str(")");
            }
        }

        // AD-HOC: Serialize the rule's import scope if it exists.
        if let Some((start, end)) = native_rule.scope_selector_texts() {
            text.push_str(" scope");
            if start.is_some() || end.is_some() {
                text.push_str("(");
                if let Some(start) = &start {
                    if end.is_none() {
                        text.push(start);
                    } else {
                        text.push_str("(");
                        text.push(start);
                        text.push_str(")");
                    }
                }
                if let Some(end) = &end {
                    if start.is_some() {
                        text.push_str(" ");
                    }
                    text.push_str("to (");
                    text.push(end);
                    text.push_str(")");
                }
                text.push_str(")");
            }
        }

        // AD-HOC: Serialize the rule's supports condition if it exists.
        //         This isn't currently specified, but major browsers include this in their serialization of import
        //         rules
        if let Some(supports) = native_rule.import_supports_text() {
            text.push_str(" supports(");
            text.push(&supports);
            text.push_str(")");
        }

        // 3. If the rule’s associated media list is not empty, a single SPACE (U+0020) followed by the result of
        //    performing serialize a media query list on the media list.
        let media = native_rule.media_list();
        if media.length() != 0 {
            text.push_str(" ");
            text.push(&media.media_text());
        }

        // 4. The string ";", i.e., SEMICOLON (U+003B).
        text.push_str(";");
        text.finish()
    }
}
