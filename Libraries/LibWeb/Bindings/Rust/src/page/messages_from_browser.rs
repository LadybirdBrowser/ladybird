/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Browser tells a page or asks of it, in the messages of WebContentServer that name Rust as their receiver.

use ak::{Utf16FlyString, Utf16String};
use libipc_rust::Reply;
use libipc_rust::cpp_connection::RawMessage;
use libipc_rust::wire::{self, ByteString, Misbehavior, Utf8String};
use libjs_rust::api::Vm;
use libweb_rust::editing::document_editing::{EDITING_SERVICE_SPELL_CHECKING, EDITING_SERVICE_WRITING_SUGGESTIONS};
use libweb_rust::editing::history::HistoryAction;
use libweb_rust::html::key_input::ClipboardAction;
use libweb_rust::html::media_controls;

use super::editing_commands::{self, web_page_update_input_method_state};
use super::find_in_page::{self, Query, SearchDirection};
use super::pickers::{self, ColorPickerUpdateState};
use super::state::{PageState, PageStateRef};
use super::{fullscreen, geolocation, media_context_menu, text_services, translation};
use crate::bindings::world::on_main_thread;
use crate::clipboard::clipboard_actions::ContentToPaste;
use crate::cookie_store::cookie_store::CookieStore;
use crate::dom::inspector_edits;
use crate::geolocation::geolocation_position_error_code::GeolocationPositionErrorCode;
use crate::html::window::Window;
use crate::ipc_types::web_content_server::messages::{self, *};
use crate::ipc_types::{WebView_Attribute as Attribute, web_content_server};
use crate::media_session::active_media_session;
use crate::media_session::media_session::MediaSessionActionDetails;
use crate::notifications_api::notification::Notification;
use crate::picture_in_picture::picture_in_picture_controller;

type Handled = Result<(), Misbehavior>;

fn utf8(string: Utf8String) -> Result<String, Misbehavior> {
    string
        .into_string()
        .map_err(|_| Misbehavior("The Browser sent a string with a lone surrogate"))
}

fn fly_string(string: wire::Utf16String) -> Utf16FlyString {
    Utf16FlyString::from_utf16_string(&string.into())
}

fn attributes(attributes: Vec<Attribute>) -> Vec<(Utf16FlyString, Utf16String)> {
    attributes
        .into_iter()
        .map(|attribute| (fly_string(attribute.name), attribute.value.into()))
        .collect()
}

impl web_content_server::Stub for PageStateRef {
    fn cookies_changed(&mut self, message: CookiesChanged) -> Handled {
        let vm = Vm::of_this_thread();
        // NB: The page can have moved to another process, or another document can have become active, since the Browser
        //     chose the cookies for the document.
        if let Some(document) = self.top_level_document(vm)
            && document.cross_process_id() == message.document_id
            && let Some(window) = document.window()
        {
            CookieStore::process_cookie_changes(CookieStore::of_window(vm, &window), vm, message.cookies);
        }
        Ok(())
    }

    fn deny_fullscreen_window(&mut self, _: DenyFullscreenWindow) -> Handled {
        fullscreen::did_deny_fullscreen_window(*self);
        Ok(())
    }

    fn container_fullscreen_complete(&mut self, message: ContainerFullscreenComplete) -> Handled {
        PageState::did_complete_containers(*self, message.navigable_id, true);
        Ok(())
    }

    fn container_unfullscreen_complete(&mut self, message: ContainerUnfullscreenComplete) -> Handled {
        PageState::did_complete_containers(*self, message.navigable_id, false);
        Ok(())
    }

    fn get_dom_node_inner_html(
        &mut self,
        message: GetDomNodeInnerHtml,
        reply: Reply<GetDomNodeInnerHtmlResponse>,
    ) -> Handled {
        if let Some(markup) = inspector_edits::markup(message.node_id, false) {
            reply.send(GetDomNodeInnerHtmlResponse { html: (&markup).into() });
        }
        Ok(())
    }

    fn get_dom_node_outer_html(
        &mut self,
        message: GetDomNodeOuterHtml,
        reply: Reply<GetDomNodeOuterHtmlResponse>,
    ) -> Handled {
        if let Some(markup) = inspector_edits::markup(message.node_id, true) {
            reply.send(GetDomNodeOuterHtmlResponse { html: (&markup).into() });
        }
        Ok(())
    }

    fn set_dom_node_outer_html(
        &mut self,
        message: SetDomNodeOuterHtml,
        reply: Reply<SetDomNodeOuterHtmlResponse>,
    ) -> Handled {
        let node_id = inspector_edits::set_outer_html(message.node_id, &message.html.into());
        reply.send(SetDomNodeOuterHtmlResponse { node_id });
        Ok(())
    }

    fn set_dom_node_text(&mut self, message: SetDomNodeText, reply: Reply<SetDomNodeTextResponse>) -> Handled {
        let node_id = inspector_edits::set_text(message.node_id, &message.text.into());
        reply.send(SetDomNodeTextResponse { node_id });
        Ok(())
    }

    fn set_dom_node_tag(&mut self, message: SetDomNodeTag, reply: Reply<SetDomNodeTagResponse>) -> Handled {
        let node_id = inspector_edits::set_tag(message.node_id, &fly_string(message.name));
        reply.send(SetDomNodeTagResponse { node_id });
        Ok(())
    }

    fn add_dom_node_attributes(
        &mut self,
        message: AddDomNodeAttributes,
        reply: Reply<AddDomNodeAttributesResponse>,
    ) -> Handled {
        let node_id = inspector_edits::set_attributes(message.node_id, attributes(message.attributes), None);
        reply.send(AddDomNodeAttributesResponse { node_id });
        Ok(())
    }

    fn replace_dom_node_attribute(
        &mut self,
        message: ReplaceDomNodeAttribute,
        reply: Reply<ReplaceDomNodeAttributeResponse>,
    ) -> Handled {
        let replacement = attributes(message.replacement_attributes);
        let node_id = inspector_edits::set_attributes(message.node_id, replacement, Some(fly_string(message.name)));
        reply.send(ReplaceDomNodeAttributeResponse { node_id });
        Ok(())
    }

    fn create_child_element(
        &mut self,
        message: CreateChildElement,
        reply: Reply<CreateChildElementResponse>,
    ) -> Handled {
        let node_id = inspector_edits::create_child(message.node_id);
        reply.send(CreateChildElementResponse { node_id });
        Ok(())
    }

    fn insert_dom_node_before(
        &mut self,
        message: InsertDomNodeBefore,
        reply: Reply<InsertDomNodeBeforeResponse>,
    ) -> Handled {
        let node_id = inspector_edits::move_node(message.node_id, message.parent_node_id, message.sibling_node_id);
        reply.send(InsertDomNodeBeforeResponse { node_id });
        Ok(())
    }

    fn clone_dom_node(&mut self, message: CloneDomNode, reply: Reply<CloneDomNodeResponse>) -> Handled {
        let node_id = inspector_edits::duplicate(message.node_id);
        reply.send(CloneDomNodeResponse { node_id });
        Ok(())
    }

    fn remove_dom_node(&mut self, message: RemoveDomNode, reply: Reply<RemoveDomNodeResponse>) -> Handled {
        let node_id = inspector_edits::remove(message.node_id);
        reply.send(RemoveDomNodeResponse { node_id });
        Ok(())
    }

    fn copy_selection(&mut self, message: CopySelection) -> Handled {
        editing_commands::copy_or_cut(*self, message.only_document, ClipboardAction::Copy);
        Ok(())
    }

    fn cut_selection(&mut self, message: CutSelection) -> Handled {
        editing_commands::copy_or_cut(*self, message.only_document, ClipboardAction::Cut);
        Ok(())
    }

    fn get_selected_text(&mut self, _: GetSelectedText, reply: Reply<GetSelectedTextResponse>) -> Handled {
        let selection = ByteString(Utf8String::from(&editing_commands::selected_text(*self)).into_bytes());
        reply.send(GetSelectedTextResponse { selection });
        Ok(())
    }

    fn select_all(&mut self, message: SelectAll) -> Handled {
        editing_commands::select_all(*self, message.only_document);
        Ok(())
    }

    fn undo(&mut self, message: Undo) -> Handled {
        editing_commands::undo_or_redo(*self, message.only_document, HistoryAction::Undo);
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn redo(&mut self, message: Redo) -> Handled {
        editing_commands::undo_or_redo(*self, message.only_document, HistoryAction::Redo);
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn paste(&mut self, message: Paste) -> Handled {
        editing_commands::paste(*self, None, ContentToPaste::Text(message.text.into()));
        Ok(())
    }

    fn paste_from_clipboard(&mut self, message: PasteFromClipboard) -> Handled {
        // The UI process hands over the system clipboard's contents with its Paste command, keeping every supported
        // clipboard representation — where a bare-text handover would keep only the text.
        let content = ContentToPaste::SystemClipboard(message.system_clipboard_data);
        editing_commands::paste(*self, message.only_document, content);
        Ok(())
    }

    fn set_marked_text_from_input_method(&mut self, message: SetMarkedTextFromInputMethod) -> Handled {
        editing_commands::set_marked_text(*self, &message.text.into());
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn commit_text_from_input_method(&mut self, message: CommitTextFromInputMethod) -> Handled {
        let text = message.text.into();
        editing_commands::commit_text(*self, &text, message.replacement_start, message.replacement_length);
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn unmark_text_from_input_method(&mut self, _: UnmarkTextFromInputMethod) -> Handled {
        editing_commands::unmark_text(*self);
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn find_in_page(&mut self, message: messages::FindInPage) -> Handled {
        let query = Query {
            string: message.query.into(),
            is_case_sensitive: message.is_case_sensitive,
            highlights_all_matches: false,
            dims_page: true,
        };
        self.client.did_find_in_page(find_in_page::find(*self, query));
        Ok(())
    }

    fn find_in_page_next_match(&mut self, _: FindInPageNextMatch) -> Handled {
        let result = find_in_page::find_again(*self, SearchDirection::Forward);
        self.client.did_find_in_page(result);
        Ok(())
    }

    fn find_in_page_previous_match(&mut self, _: FindInPagePreviousMatch) -> Handled {
        let result = find_in_page::find_again(*self, SearchDirection::Backward);
        self.client.did_find_in_page(result);
        Ok(())
    }

    fn find_in_page_end(&mut self, _: FindInPageEnd) -> Handled {
        find_in_page::end(*self);
        Ok(())
    }

    fn set_spell_checking_available(&mut self, message: SetSpellCheckingAvailable) -> Handled {
        text_services::set_editing_service_available(*self, EDITING_SERVICE_SPELL_CHECKING, message.available);
        Ok(())
    }

    fn set_writing_suggestions_available(&mut self, message: SetWritingSuggestionsAvailable) -> Handled {
        text_services::set_editing_service_available(*self, EDITING_SERVICE_WRITING_SUGGESTIONS, message.available);
        Ok(())
    }

    fn set_geolocation_emulated_position(&mut self, message: SetGeolocationEmulatedPosition) -> Handled {
        let result = geolocation::position_result(message.position, message.error_code);
        geolocation::set_emulated_position_data(*self, result);
        Ok(())
    }

    fn geolocation_position_response(&mut self, message: GeolocationPositionResponse) -> Handled {
        let result = geolocation::position_result(message.position, message.error_code)
            .unwrap_or(Err(GeolocationPositionErrorCode::PositionUnavailable));
        geolocation::receive_geolocation_position(*self, message.request_id, &result);
        Ok(())
    }

    fn consume_user_activation(&mut self, message: ConsumeUserActivation) -> Handled {
        Window::consume_user_activation_of_windows_hosted_by(Vm::of_this_thread(), *self, message.consumption);
        Ok(())
    }

    fn notify_about_user_activation(&mut self, message: NotifyAboutUserActivation) -> Handled {
        Window::notify_document_about_user_activation(Vm::of_this_thread(), *self, message.document_id);
        Ok(())
    }

    fn notification_clicked(&mut self, message: NotificationClicked) -> Handled {
        if let Some(notification) = self.notification_with_id(message.notification_id) {
            Notification::did_click(notification, Vm::of_this_thread());
        }
        Ok(())
    }

    fn notification_closed(&mut self, message: NotificationClosed) -> Handled {
        if let Some(notification) = self.notification_with_id(message.notification_id) {
            Notification::did_close(notification, Vm::of_this_thread());
        }
        Ok(())
    }

    fn color_picker_update(&mut self, message: ColorPickerUpdate) -> Handled {
        let color = message.picked_color.map(|color| {
            Utf16String::from_utf8(&format!(
                "#{:02x}{:02x}{:02x}",
                color.red(),
                color.green(),
                color.blue()
            ))
        });
        let closed = message.state == ColorPickerUpdateState::Closed;
        pickers::color_picker_update(*self, message.request_id, color, closed);
        Ok(())
    }

    fn request_translation_language_sample(
        &mut self,
        _: RequestTranslationLanguageSample,
        reply: Reply<RequestTranslationLanguageSampleResponse>,
    ) -> Handled {
        let sample = translation::language_sample(*self);
        reply.send(RequestTranslationLanguageSampleResponse { sample });
        Ok(())
    }

    fn start_translation(&mut self, message: StartTranslation) -> Handled {
        translation::start_translation(*self, utf8(message.source_language)?, utf8(message.target_language)?);
        Ok(())
    }

    fn stop_translation(&mut self, _: StopTranslation) -> Handled {
        translation::stop_translation(*self);
        Ok(())
    }

    fn replace_context_menu_misspelling(&mut self, message: ReplaceContextMenuMisspelling) -> Handled {
        text_services::replace_context_menu_misspelling(*self, &message.replacement.into());
        Ok(())
    }

    fn accept_spelling_word(&mut self, message: AcceptSpellingWord) -> Handled {
        text_services::accept_spelling_word(*self, message.word.into());
        Ok(())
    }

    fn forget_accepted_spelling_words(&mut self, _: ForgetAcceptedSpellingWords) -> Handled {
        text_services::forget_accepted_spelling_words(*self);
        Ok(())
    }

    fn did_complete_spelling_menu_action_for_testing(
        &mut self,
        message: DidCompleteSpellingMenuActionForTesting,
    ) -> Handled {
        let menu = Utf16String::from_utf8(&utf8(message.menu)?);
        text_services::did_complete_spelling_menu_action_for_testing(*self, menu);
        Ok(())
    }

    fn run_media_context_menu_action(&mut self, message: RunMediaContextMenuAction) -> Handled {
        media_context_menu::run_media_context_menu_action(*self, Vm::of_this_thread(), message.action);
        Ok(())
    }

    fn set_media_context_menu_playback_rate(&mut self, message: SetMediaContextMenuPlaybackRate) -> Handled {
        media_context_menu::set_media_context_menu_playback_rate(*self, Vm::of_this_thread(), message.playback_rate);
        Ok(())
    }

    fn media_session_action(&mut self, message: messages::MediaSessionAction) -> Handled {
        let details = MediaSessionActionDetails {
            action: message.action,
            seek_offset: message.seek_offset,
            seek_time: message.seek_time,
            fast_seek: message.fast_seek,
        };
        active_media_session::queue_action(*self, details);
        Ok(())
    }

    fn set_has_picture_in_picture_support(&mut self, message: SetHasPictureInPictureSupport) -> Handled {
        self.picture_in_picture.is_supported.set(message.has_support);
        Ok(())
    }

    fn did_open_picture_in_picture_window(&mut self, message: DidOpenPictureInPictureWindow) -> Handled {
        picture_in_picture_controller::did_open_window(Vm::of_this_thread(), *self, message.window_size);
        Ok(())
    }

    fn picture_in_picture_window_did_resize(&mut self, message: PictureInPictureWindowDidResize) -> Handled {
        picture_in_picture_controller::window_did_resize(Vm::of_this_thread(), *self, message.window_size);
        Ok(())
    }

    fn picture_in_picture_window_did_close(&mut self, message: PictureInPictureWindowDidClose) -> Handled {
        picture_in_picture_controller::window_did_close(Vm::of_this_thread(), *self, message.pause_video);
        Ok(())
    }

    /// The browser's controls over a Picture-in-Picture window keep the controls of the player that its page shows up
    /// while they are hovered or pressed, as the player's own controls do.
    fn set_picture_in_picture_window_controls_in_use(
        &mut self,
        message: SetPictureInPictureWindowControlsInUse,
    ) -> Handled {
        let vm = Vm::of_this_thread();
        if let Some(document) = self.top_level_document(vm) {
            media_controls::set_picture_in_picture_window_controls_in_use(
                on_main_thread(vm),
                document.cell(),
                message.in_use,
            );
        }
        Ok(())
    }
}

/// Has the page handle a message about it that names Rust as its receiver.
///
/// # Safety
///
/// The message must be one of WebContentServer that `IPC::RawMessage::hand_to_rust()` made for this call. Runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_handle_message_from_browser(mut page: PageStateRef, message: RawMessage<'_>) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        message.hand_to(|bytes, attachments, reply_to| {
            web_content_server::dispatch(&mut page, bytes, attachments, reply_to)
        });
    }
}
