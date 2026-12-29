/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSStyleSheet, https://drafts.csswg.org/cssom/#the-cssstylesheet-interface

use core::ffi::c_void;
use core::ptr::null;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::dom::bindings::OnMainThread;
use libweb_rust::fonts::ScopeSheet;
use libweb_rust::{
    NativeMediaList, NativeRule, NativeRuleList, NativeRuleType, NativeStyleSheet, NativeStyleSheetFlag,
};

use super::css_grouping_rule::{insertion_error, validate_rule_removal};
use super::css_rule::{AnyCSSRule, RuleText, on_main_thread};
use super::css_rule_list::CSSRuleList;
use super::font_computer::disconnect_font_faces_in_sheet;
use super::media_list::MediaList;
use super::style_sheet::StyleSheet;
use crate::bindings::conversions::UsvString;
use crate::bindings::global_object::realm_window_associated_document;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, cell_from_abi, inherits, realm_of_node_document,
    with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::deferred_invoke;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::{Exception, WebIdlResult};

unsafe extern "C" {
    /// The CSSStyleSheet of a new CSS::StyleSheetState without rules, whose location is the base URL of the document,
    /// which is its constructor document, and whose base URL is the one given, if it is not null. Null if that is not
    /// a valid URL.
    fn web_css_create_constructed_style_sheet(
        document: *mut c_void,
        media: *const c_void,
        base_url: *const usize,
    ) -> *mut c_void;
    fn web_css_sheet_state_cssom_sheet(companion: *const c_void) -> *mut c_void;
    fn web_css_sheet_state_external_memory_size(companion: *const c_void) -> usize;
    fn web_css_sheet_state_in_quirks_mode(companion: *const c_void) -> bool;
    fn web_css_sheet_state_parse_rule(companion: *const c_void, rule: usize) -> *const c_void;
    fn web_css_sheet_state_parse_rules(companion: *const c_void, text: usize) -> *const c_void;
}

/// The union (MediaList or DOMString) of CSSStyleSheetInit.
pub(crate) enum MediaListOrDOMString {
    MediaList(Ref<MediaList>),
    DOMString(Utf16String),
}

// https://drafts.csswg.org/cssom/#dictdef-cssstylesheetinit
pub(crate) struct CSSStyleSheetInit {
    pub(crate) base_url: Option<Utf16String>,
    pub(crate) media: MediaListOrDOMString,
    pub(crate) disabled: bool,
}

#[derive(Trace)]
#[repr(C)]
pub(crate) struct CSSStyleSheet {
    style_sheet: StyleSheet,
    /// The object itself, which its rules refer to.
    object: GcRefCell<Option<Ref<CSSStyleSheet>>>,
    rules: GcRefCell<Option<Ref<CSSRuleList>>>,
}

impl Wrappable for CSSStyleSheet {
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
    const OWNS_EXTERNAL_MEMORY: bool = true;

    fn external_memory_size(&self) -> usize {
        let companion = self.companion();
        // NB: The contents that the sheets of a document share have no state.
        let size = if companion.is_null() {
            0
        } else {
            // SAFETY: The state is live.
            unsafe { web_css_sheet_state_external_memory_size(companion) }
        };
        // NB: The list of the rules reports them, once there is one.
        if self.rules.borrow().is_some() {
            return size;
        }
        size.saturating_add(self.native_rules().cssom_external_memory_size())
    }
}

inherits!(CSSStyleSheet, StyleSheet, style_sheet);

impl CSSStyleSheet {
    pub(crate) fn create(vm: &Vm, sheet: &NativeStyleSheet) -> Ref<Self> {
        let object = allocate(vm, |_| Self {
            style_sheet: StyleSheet::new(ScopeSheet::new(sheet)),
            object: GcRefCell::new(None),
            rules: GcRefCell::new(None),
        });
        *object.object.borrow_mut(vm) = Some(object);
        object
    }

    /// The object of `sheet`, or a new one where the sheet is no sheet of a document, but the contents that some share.
    pub(crate) fn of_native(vm: &Vm, sheet: &NativeStyleSheet) -> Ref<Self> {
        if sheet.companion().is_null() {
            return Self::create(vm, sheet);
        }
        // SAFETY: The state is live, and LibWeb returns the live cell of its CSSStyleSheet.
        unsafe { cell_from_abi(web_css_sheet_state_cssom_sheet(sheet.companion())) }
    }

    pub(crate) fn style_sheet(&self) -> &StyleSheet {
        &self.style_sheet
    }

    fn companion(&self) -> *const c_void {
        self.native().companion()
    }

    pub(crate) fn in_quirks_mode(&self) -> bool {
        let companion = self.companion();
        // NB: Shared stylesheet contents have no associated parsing document.
        if companion.is_null() {
            return false;
        }
        // SAFETY: The sheet keeps its state alive.
        unsafe { web_css_sheet_state_in_quirks_mode(companion) }
    }

    /// The list of the rules, which the first call creates.
    pub(crate) fn rule_list(&self, vm: &Vm) -> Ref<CSSRuleList> {
        if let Some(rules) = *self.rules.borrow() {
            return rules;
        }
        let object = self.object.borrow().expect("a sheet knows its object");
        let rules = CSSRuleList::create_for_sheet(vm, object);
        *self.rules.borrow_mut(vm) = Some(rules);
        rules
    }

    pub(crate) fn native_rules(&self) -> Rc<NativeRuleList> {
        self.style_sheet.native_rules()
    }

    pub(crate) fn native(&self) -> &NativeStyleSheet {
        self.style_sheet.native()
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-cssstylesheet
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, options: CSSStyleSheetInit) -> WebIdlResult<Ref<Self>> {
        Self::create_constructed(cx, realm_window_associated_document(cx.realm()), options)
    }

    /// The steps of https://drafts.csswg.org/cssom/#dom-cssstylesheet-cssstylesheet, given `document`, the associated
    /// Document for the current principal global object.
    pub(crate) fn create_constructed(
        cx: impl OnMainThread,
        document: *mut c_void,
        options: CSSStyleSheetInit,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. Construct a new CSSStyleSheet object sheet.
        // 2. Set sheet’s location to the base URL of the associated Document for the current principal global object.
        // 3. Set sheet’s stylesheet base URL to the baseURL attribute value from options.
        // 11. Set sheet’s Constructor document to the associated Document for the current global object.
        // 12. If the media attribute of options is a string, create a MediaList object from the string and assign it as
        //     sheet’s media. Otherwise, serialize a media query list from the attribute and then create a MediaList
        //     object from the resulting string and set it as sheet’s media.
        let media = match options.media {
            MediaListOrDOMString::MediaList(list) => list.share_media(),
            MediaListOrDOMString::DOMString(text) => NativeMediaList::from_text(text.as_units()),
        };
        let base_url = options.base_url.as_ref().map(Utf16String::raw_identity);
        let base_url = base_url.as_ref().map_or(null(), std::ptr::from_ref);
        // SAFETY: The document, the list and the string are live.
        let sheet = unsafe { web_css_create_constructed_style_sheet(document, (&raw const media).cast(), base_url) };
        if sheet.is_null() {
            return Err(Exception::dom(
                "NotAllowedError",
                "Constructed style sheets must have a valid base URL",
            ));
        }
        // SAFETY: LibWeb returns the live cell of a CSSStyleSheet.
        let sheet: Ref<Self> = unsafe { cell_from_abi(sheet) };

        // 4. Set sheet’s parent CSS style sheet to null.
        // 5. Set sheet’s owner node to null.
        // 6. Set sheet’s owner CSS rule to null.
        // 7. Set sheet’s title to the empty string.
        // 8. Unset sheet’s alternate flag.
        // 9. Set sheet’s origin-clean flag.
        // NB: A new sheet is all of these.

        // 10. Set sheet’s constructed flag.
        sheet.native().set_flag(NativeStyleSheetFlag::Constructed, true);

        // 13. If the disabled attribute of options is true, set sheet’s disabled flag.
        if options.disabled {
            libweb_rust::sheet_input::set_disabled(cx, sheet.native(), true);
        }

        // 14. Return sheet
        Ok(sheet)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-ownerrule
    pub(crate) fn owner_rule(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<AnyCSSRule>> {
        // The ownerRule attribute must return the owner CSS rule.
        Ok(self.style_sheet.owner_css_rule().map(AnyCSSRule::CSSImportRule))
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-cssrules
    pub(crate) fn css_rules(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CSSRuleList>> {
        // 1. If the origin-clean flag is unset, throw a SecurityError exception.
        if !self.style_sheet.flag(NativeStyleSheetFlag::OriginClean) {
            return Err(Exception::dom(
                "SecurityError",
                "Can't access the rules of cross-origin stylesheets.",
            ));
        }

        // 2. Return a read-only, live CSSRuleList object representing the CSS rules.
        Ok(self.rule_list(cx.vm()))
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-rules
    pub(crate) fn rules(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CSSRuleList>> {
        // The rules attribute must follow the same steps as cssRules, and return the same object cssRules would return.
        self.css_rules(cx)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-insertrule
    pub(crate) fn insert_rule(&self, cx: &BrandedCallContext<'_>, rule: Utf16String, index: u32) -> WebIdlResult<u32> {
        // 1. If the origin-clean flag is unset, throw a SecurityError exception.
        if !self.style_sheet.flag(NativeStyleSheetFlag::OriginClean) {
            return Err(Exception::dom(
                "SecurityError",
                "Can't call insert_rule() on cross-origin stylesheets.",
            ));
        }

        // 2. If the disallow modification flag is set, throw a NotAllowedError DOMException.
        if self.style_sheet.flag(NativeStyleSheetFlag::DisallowModification) {
            return Err(Exception::dom(
                "NotAllowedError",
                "Can't call insert_rule() on non-modifiable stylesheets.",
            ));
        }

        // 3. Let parsed rule be the return value of invoking parse a rule with rule.
        // SAFETY: The state is live, and the text is handed over.
        let parsed_rule = unsafe { web_css_sheet_state_parse_rule(self.companion(), rule.into_raw()) };

        // 4. If parsed rule is a syntax error, throw a SyntaxError DOMException.
        if parsed_rule.is_null() {
            return Err(Exception::dom("SyntaxError", "Unable to parse CSS rule."));
        }
        // SAFETY: LibWeb hands over a reference to the rule.
        let parsed_rule = unsafe { Rc::from_raw(parsed_rule.cast::<NativeRule>()) };

        // 5. If parsed rule is an @import rule, and the constructed flag is set, throw a SyntaxError DOMException.
        if self.style_sheet.flag(NativeStyleSheetFlag::Constructed)
            && parsed_rule.cssom_type() == NativeRuleType::Import
        {
            return Err(Exception::dom(
                "SyntaxError",
                "Can't insert @import rules into a constructed stylesheet.",
            ));
        }

        // 6. Return the result of invoking insert a CSS rule rule in the CSS rules at index.
        insertion_error(
            self.native_rules()
                .cssom_insert_rule(index as usize, Rc::clone(&parsed_rule), false),
        )?;

        libweb_rust::sheet_input::rule_inserted(cx, self.native(), &parsed_rule);
        Ok(index)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-deleterule
    pub(crate) fn delete_rule(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<()> {
        // 1. If the origin-clean flag is unset, throw a SecurityError exception.
        if !self.style_sheet.flag(NativeStyleSheetFlag::OriginClean) {
            return Err(Exception::dom(
                "SecurityError",
                "Can't call delete_rule() on cross-origin stylesheets.",
            ));
        }

        // 2. If the disallow modification flag is set, throw a NotAllowedError DOMException.
        if self.style_sheet.flag(NativeStyleSheetFlag::DisallowModification) {
            return Err(Exception::dom(
                "NotAllowedError",
                "Can't call delete_rule() on non-modifiable stylesheets.",
            ));
        }

        // 3. Remove a CSS rule in the CSS rules at index.
        let index = index as usize;
        let rules = self.native_rules();
        validate_rule_removal(rules.cssom_validate_removal(index))?;
        let removed_rule = rules.cssom_rule_at(index);
        // NB: Kept alive, as the sheet lets go of the import with the rule.
        #[cfg_attr(
            ladybird_gc_lints,
            expect(
                gc_container_on_stack,
                reason = "the owners of an imported sheet are those of this sheet, which is live"
            )
        )]
        let detached_import = self.native().loaded_import(&removed_rule);
        self.rule_list(cx.vm())
            .remove_a_css_rule_without_validation(cx.vm(), index);
        libweb_rust::sheet_input::rule_removed(cx, self.native(), &removed_rule, detached_import.as_deref());
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-replace
    pub(crate) fn replace(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        text: UsvString,
    ) -> WebIdlResult<()> {
        // 1. Let promise be a promise.
        // NB: The bindings create it in the realm of the call, which is that of the world of the caller.
        // 2. If the constructed flag is not set, or the disallow modification flag is set, reject promise with a
        //    NotAllowedError DOMException and return promise.
        // NB: The bindings reject a new promise with what this returns, as a sheet that is not constructed may have no
        //     owner node to find a realm through.
        if !self.style_sheet.flag(NativeStyleSheetFlag::Constructed) {
            return Err(Exception::dom(
                "NotAllowedError",
                "Can't call replace() on non-constructed stylesheets",
            ));
        }
        if self.style_sheet.flag(NativeStyleSheetFlag::DisallowModification) {
            return Err(Exception::dom(
                "NotAllowedError",
                "Can't call replace() on non-modifiable stylesheets",
            ));
        }

        // 3. Set the disallow modification flag.
        self.native().set_flag(NativeStyleSheetFlag::DisallowModification, true);

        // 4. In parallel, do these steps:
        let document = self
            .native()
            .constructor_document_cell(cx)
            .expect("a constructed sheet remembers the document whose realm created it");
        let realm = realm_of_node_document(std::ptr::from_ref(document).cast_mut().cast());
        let object = self.object.borrow().expect("a sheet knows its object");
        deferred_invoke(
            cx.vm(),
            (object, realm, promise, text.into_utf16_string()),
            |vm, (sheet, realm, promise, text)| {
                with_temporary_execution_context_and_callbacks(realm, || {
                    // 1. Let rules be the result of running parse a stylesheet’s contents from text.
                    // 2. If rules contains one or more @import rules, remove those rules from rules.
                    // 3. Set sheet’s CSS rules to rules.
                    sheet.set_rules_from_text(vm, on_main_thread(), text);

                    // 4. Unset sheet’s disallow modification flag.
                    sheet
                        .native()
                        .set_flag(NativeStyleSheetFlag::DisallowModification, false);

                    // 5. Resolve promise with sheet.
                    promise.resolve(vm, sheet);
                });
            },
        );

        // 5. Return promise.
        Ok(())
    }

    fn set_rules_from_text(&self, vm: &Vm, cx: impl OnMainThread, text: Utf16String) {
        // SAFETY: The state is live, the text is handed over, and LibWeb hands over the list.
        let rules = unsafe {
            Rc::from_raw(web_css_sheet_state_parse_rules(self.companion(), text.into_raw()).cast::<NativeRuleList>())
        };
        rules.cssom_remove_imports();

        // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
        // If a @font-face rule is removed from the document, its corresponding FontFace object is no longer
        // CSS-connected. The connection is not restorable by any means (but adding the @font-face back to the
        // stylesheet will create a brand new FontFace object which is CSS-connected).
        disconnect_font_faces_in_sheet(vm, self.native());
        self.rule_list(vm).set_rules(vm, &rules);

        libweb_rust::sheet_input::rules_replaced(cx, self.native());
    }

    /// https://drafts.csswg.org/cssom/#synchronously-replace-the-rules-of-a-cssstylesheet
    pub(crate) fn synchronously_replace_the_rules(
        &self,
        vm: &Vm,
        cx: impl OnMainThread,
        text: Utf16String,
    ) -> WebIdlResult<()> {
        // 1. If the constructed flag is not set, or the disallow modification flag is set, throw a NotAllowedError
        //    DOMException.
        if !self.style_sheet.flag(NativeStyleSheetFlag::Constructed) {
            return Err(Exception::dom(
                "NotAllowedError",
                "Can't call replaceSync() on non-constructed stylesheets",
            ));
        }
        if self.style_sheet.flag(NativeStyleSheetFlag::DisallowModification) {
            return Err(Exception::dom(
                "NotAllowedError",
                "Can't call replaceSync() on non-modifiable stylesheets",
            ));
        }

        // 2. Let rules be the result of running parse a stylesheet’s contents from text.
        // 3. If rules contains one or more @import rules, remove those rules from rules.
        // 4. Set sheet’s CSS rules to rules.
        self.set_rules_from_text(vm, cx, text);
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-replacesync
    pub(crate) fn replace_sync(&self, cx: &BrandedCallContext<'_>, text: UsvString) -> WebIdlResult<()> {
        // The replaceSync(text) method must run the steps to synchronously replace the rules of a CSSStyleSheet on this
        // CSSStyleSheet given text.
        self.synchronously_replace_the_rules(cx.vm(), cx, text.into_utf16_string())
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-addrule
    pub(crate) fn add_rule(
        &self,
        cx: &BrandedCallContext<'_>,
        selector: Utf16String,
        style: Utf16String,
        index: Option<u32>,
    ) -> WebIdlResult<i32> {
        // 1. Let rule be an empty string.
        // 2. Append selector to rule.
        let mut rule = RuleText::default();
        rule.push(&selector);

        // 3. Append " { " to rule.
        rule.push_str(" { ");

        // 4. If block is not empty, append block, followed by a space, to rule.
        if !style.is_empty() {
            rule.push(&style);
            rule.push_str(" ");
        }

        // 5. Append "}" to rule
        rule.push_str("}");

        // 6. Let index be optionalIndex if provided, or the number of CSS rules in the stylesheet otherwise.
        let index = index.unwrap_or_else(|| {
            u32::try_from(self.native_rules().cssom_length()).expect("a sheet has fewer than 2^32 rules")
        });

        // 7. Call insertRule(), with rule and index as arguments.
        self.insert_rule(cx, rule.finish(), index)?;

        // 8. Return -1.
        Ok(-1)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstylesheet-removerule
    pub(crate) fn remove_rule(&self, cx: &BrandedCallContext<'_>, index: Option<u32>) -> WebIdlResult<()> {
        // The removeRule(index) method must run the same steps as deleteRule().
        self.delete_rule(cx, index.unwrap_or(0))
    }
}
