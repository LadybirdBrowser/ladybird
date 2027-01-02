/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the context menu that a pointer or the keyboard opens is about. Page/EventHandler.cpp describes the menu to the UI.

use core::ffi::c_void;
use core::ptr::{NonNull, null_mut};

use ak::Utf16String;
use libcompositing_rust::css_pixels::FfiCssPixelPoint;
use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::editing::clipboard;
use libweb_rust::html::context_menu::{self, ContextMenuPosition};
use libweb_rust::html::mouse_selection::{MouseSelectionInput, MouseSelectionStep};

use super::contact::PointerInputOutcome;
use super::{Pointers, dom_node, is_connected, is_fully_active, node_document, pointers_of_document};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::page::state::PageState;

/// A context menu that the user agent is to show. Laid out as ContextMenu in Page/Pointers.h.
#[repr(C)]
pub(crate) struct ContextMenu {
    /// The document that the menu opens in, or null for no menu.
    pub(super) document: *mut c_void,
    /// The node that the contextmenu event went to.
    pub(super) target: *mut c_void,
    /// Where the mouse is in the visual viewport, if it opened the menu.
    pub(super) position: FfiCssPixelPoint,
    /// Where the menu opens in the layout viewport.
    pub(super) viewport_position: FfiCssPixelPoint,
    pub(super) is_opened_by_mouse: bool,
    /// The raw word of the extension's menus.overrideContext() options, given to C++, or 0 for none.
    pub(super) extension_options: usize,
}

/// Laid out as ContextMenuTarget in Page/Pointers.h.
#[repr(C)]
pub(crate) struct ContextMenuTarget {
    node: *mut c_void,
    image: *mut c_void,
    link: *mut c_void,
    target_element_id: u64,
}

/// The text that a context menu is about. Laid out as ContextMenuText in Page/Pointers.h.
#[repr(C)]
pub(crate) struct ContextMenuText {
    /// The raw word of the misspelled word at the mouse, whose reference passes to C++, or 0 for none.
    misspelled_word: usize,
    /// A range of the selection where the menu opens, which a text fragment can be generated for, or null.
    range_for_text_fragment: *mut c_void,
    /// The raw word of the selected text if the menu of a link opens in the selection, whose reference passes to C++, or 0.
    selected_text: usize,
}

impl ContextMenu {
    fn none() -> Self {
        Self {
            document: null_mut(),
            target: null_mut(),
            position: FfiCssPixelPoint::default(),
            viewport_position: FfiCssPixelPoint::default(),
            is_opened_by_mouse: false,
            extension_options: 0,
        }
    }

    fn position_of_mouse(&self) -> Option<ContextMenuPosition> {
        self.is_opened_by_mouse.then(|| ContextMenuPosition {
            in_visual_viewport: self.position.into(),
            in_layout_viewport: self.viewport_position.into(),
        })
    }

    /// See [`context_menu::context_menu_target`].
    pub(super) fn find_target(&self, vm: &Vm) -> Option<ContextMenuTarget> {
        let (document, target) = (NonNull::new(self.document.cast())?, NonNull::new(self.target.cast())?);
        // SAFETY: The document and the target of a menu are live.
        let (document, target) = unsafe { (dom_node(document), dom_node(target)) };
        let menu = context_menu::context_menu_target(
            on_main_thread(vm),
            document.cell(),
            target.cell(),
            self.position_of_mouse(),
        )?;
        let as_ptr = |node: Option<NonNull<NodeCell>>| node.map_or(null_mut(), |node| node.as_ptr().cast());
        Some(ContextMenuTarget {
            node: menu.node.as_ptr().cast(),
            image: as_ptr(menu.image),
            link: as_ptr(menu.link),
            target_element_id: remember_target(vm, document, menu.target_element),
        })
    }
}

// Only the latest menu in the document can be looked up. Use a fresh, JS-representable
// number even for another click on the same element, or in a different process.
fn remember_target(vm: &Vm, document: DomNode, element: Option<NonNull<NodeCell>>) -> u64 {
    let Some(pointers) = pointers_of_document(document).filter(|p| p.is_active_document(document)) else {
        return 0;
    };
    // SAFETY: The menu's target is live.
    pointers
        .context_menu_target
        .set(vm, element.map(|node| unsafe { dom_node(node) }));
    let mut bytes = [0; 8];
    libcrypto_rust::fill_with_random(&mut bytes).expect("the system provides random bytes");
    let id = (u64::from_ne_bytes(bytes) >> 12) + 1;
    pointers.context_menu_target_id.set(id);
    id
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/getTargetElement
pub(crate) fn context_menu_target_element(vm: &Vm, document: &CppDocument, id: u64) -> Option<DomNode> {
    let document = DomNode::from(document.cell());
    let pointers = pointers_of_document(document)?;
    if !pointers.is_active_document(document) || pointers.context_menu_target_id.get() != id {
        return None;
    }
    let element = pointers.context_menu_target.get()?;
    (is_connected(vm, element) && node_document(vm, element) == document).then_some(element)
}

#[derive(Default)]
pub(super) struct ContextMenuEvent {
    options: Option<Utf16String>,
}

/// The last call by the extension document that is handling the event determines its menu.
pub(crate) fn override_context_menu(document: &CppDocument, options: Utf16String) {
    let document = DomNode::from(document.cell());
    if let Some(pointers) = pointers_of_document(document)
        && pointers.is_active_document(document)
        && let Some(mut event) = pointers.context_menu_event.take()
    {
        event.options = Some(options);
        pointers.context_menu_event.set(Some(event));
    }
}

impl Pointers {
    // Associate an override with just this dispatch, including when script handles another event
    // recursively. Only a menu that actually opens gives the options to C++.
    pub(super) fn dispatch_context_menu<T>(&self, dispatch: impl FnOnce() -> T) -> (T, Option<Utf16String>) {
        let outer = self.context_menu_event.replace(Some(ContextMenuEvent::default()));
        let result = dispatch();
        let event = self
            .context_menu_event
            .replace(outer)
            .expect("a contextmenu event is in progress");
        (result, event.options)
    }

    /// Selects what `menu` is about where the mouse opened it: the text of `link`, if there is one, or else the misspelled
    /// word or the text there. Runs script.
    pub(super) fn select_text_for_context_menu(
        &self,
        vm: &Vm,
        menu: &ContextMenu,
        link: Option<&NodeCell>,
    ) -> ContextMenuText {
        let mut text = ContextMenuText {
            misspelled_word: 0,
            range_for_text_fragment: null_mut(),
            selected_text: 0,
        };
        let Some(document) = self.active_document.get() else {
            return text;
        };
        let position = menu.position_of_mouse();
        let mut misspelling = None;
        let mut selection_contains_mouse = true;
        if let Some(position) = position {
            let input = MouseSelectionInput {
                point: position.in_visual_viewport,
                viewport_point: position.in_layout_viewport,
                link,
                ..MouseSelectionInput::default()
            };
            let mut selects_misspelling = false;
            if link.is_none() {
                let step = MouseSelectionStep::SelectContextMenuMisspelling;
                let outcome = self.take_selection_step(vm, document, step, &input);
                selects_misspelling = outcome.answer;
                misspelling = outcome.misspelling.filter(|_| selects_misspelling);
            }
            if !selects_misspelling {
                let step = MouseSelectionStep::SelectContextMenuText;
                selection_contains_mouse = self.take_selection_step(vm, document, step, &input).answer;
            }
        }
        if link.is_none() {
            // SAFETY: The active document is live.
            let page = PageState::of_document(&unsafe { CppDocument::from_raw(document.as_ptr()) });
            let word = page.set_context_menu_misspelling(vm, misspelling);
            text.misspelled_word = word.map_or(0, Utf16String::into_raw);
        } else if !selection_contains_mouse {
            // NB: The rects of the selected range contain the mouse even where the link covers the selected text.
            return text;
        } else if context_menu::has_selection(on_main_thread(vm), document.cell(), position) {
            text.selected_text = clipboard::selected_text_of_document(on_main_thread(vm), document.cell()).into_raw();
        }
        let viewport_position = position.map(|position| position.in_layout_viewport);
        if let Some(range) =
            context_menu::range_for_text_fragment(on_main_thread(vm), document.cell(), viewport_position)
        {
            text.range_for_text_fragment = range.as_ptr().cast();
        }
        text
    }

    /// Opens the context menu that the keyboard asks for. Runs script.
    pub(super) fn open_keyboard_context_menu(&self, vm: &Vm, modifiers: u32, outcome: &mut PointerInputOutcome) {
        let cx = on_main_thread(vm);
        let Some(document) = self.active_document.get() else {
            return;
        };
        let (element, options) = self
            .dispatch_context_menu(|| context_menu::maybe_open_keyboard_context_menu(cx, document.cell(), modifiers));
        let Some(element) = element else {
            return;
        };
        // SAFETY: The element is connected, so the document keeps it alive.
        let element = unsafe { dom_node(element) };

        if !self.is_active_document(document) || !is_fully_active(document) {
            return;
        }

        outcome.context_menu = ContextMenu {
            document: document.as_ptr(),
            target: element.as_ptr(),
            viewport_position: context_menu::keyboard_context_menu_position(cx, document.cell(), element.cell()).into(),
            extension_options: options.map_or(0, |json| json.into_raw()),
            ..ContextMenu::none()
        };
    }
}
