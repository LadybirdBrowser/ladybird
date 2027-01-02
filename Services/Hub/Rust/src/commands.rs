/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection::{PreparedClose, Service};
use crate::ipc_types::hub_client::messages as events;
use crate::ipc_types::hub_server::{Handler, messages};
use crate::view::{CppView, View};
use crate::windows;
use libipc_rust::{Misbehavior, Reply};
use std::rc::Rc;

unsafe extern "C" {
    pub fn hub_quit();
    pub fn hub_prepare_close(view: *mut CppView) -> PreparedClose;
    pub fn hub_close_immediately(view: *mut CppView);
    pub fn hub_keep_extension_session_values(source: u64, is_window: bool, tab: *const CppView);
}

macro_rules! application_commands {
    ($($method:ident => $message:ident),* $(,)?) => {
        $(
            fn $method(&mut self, message: messages::$message) -> Result<(), Misbehavior> {
                message.apply();
                Ok(())
            }
        )*
    };
}

macro_rules! view_commands {
    ($lookup:ident $(, $after:ident)? { $($method:ident => $message:ident),* $(,)? }) => {
        view_commands!(@each [$lookup $(, $after)?] $($method => $message),*);
    };
    (@each $policy:tt $($method:ident => $message:ident),*) => {
        $(
            fn $method(&mut self, message: messages::$message) -> Result<(), Misbehavior> {
                view_commands!(@apply $policy self, message);
                Ok(())
            }
        )*
    };
    (@apply [enqueue_input] $handler:ident, $message:ident) => {
        let view_id = $message.view_id;
        if let Some(view) = $handler.browser.accepting_input(view_id) {
            $message.apply(view);
            $handler.browser.push_state(view_id);
        } else {
            // Only events that reach the view get an InputFromUI to release the UI's native event data.
            $handler.post(events::ViewReleaseInput {
                view_id,
                input_id: $message.input_id,
            });
        }
    };
    (@apply [$lookup:ident $(, $after:ident)?] $handler:ident, $message:ident) => {
        let id = $message.view_id;
        if let Some(view) = $handler.browser.$lookup(id) {
            $message.apply(view);
            $($handler.browser.$after(id);)?
        }
    };
}

impl Handler for Rc<Service> {
    fn peer_disconnected(&mut self) {
        // SAFETY: The dispatcher runs on the browser's main event loop.
        unsafe { hub_quit() }
    }

    fn ui_did_start(&mut self, _: messages::UiDidStart) -> Result<(), Misbehavior> {
        Service::ui_did_start(self);
        Ok(())
    }

    fn pip_did_resize(&mut self, message: messages::PipDidResize) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id)
            && let Some(window) = view.picture_in_picture_window()
        {
            // SAFETY: The window unregisters before its destruction on this thread.
            unsafe { windows::hub_pip_did_resize(window.as_ptr(), message.size.width, message.size.height) };
        }
        Ok(())
    }

    fn pip_did_close(&mut self, message: messages::PipDidClose) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id)
            && let Some(window) = view.picture_in_picture_window()
        {
            // SAFETY: The callback may destroy the window. We do not access it again.
            unsafe { windows::hub_pip_did_close(window.as_ptr(), message.video_keeps_playing) };
        }
        Ok(())
    }

    fn page_host_show_view(&mut self, message: messages::PageHostShowView) -> Result<(), Misbehavior> {
        let view = message.view_id.and_then(|id| self.browser.find(id));
        let target = view.as_ref().map_or(std::ptr::null_mut(), View::as_ptr);
        // SAFETY: A null view clears the page host. Otherwise we retain the view for this call.
        unsafe { windows::hub_page_host_show_view(message.page_host_id, target) };
        Ok(())
    }

    fn view_set_page_host(&mut self, message: messages::ViewSetPageHost) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            let id = message
                .page_host_id
                .as_ref()
                .map_or(std::ptr::null(), std::ptr::from_ref);
            // SAFETY: The optional host ID and the view are lent only for this call.
            unsafe { windows::hub_view_set_page_host(view.as_ptr(), id) };
        }
        Ok(())
    }

    fn page_host_await_synchronized_resize_frame(
        &mut self,
        message: messages::PageHostAwaitSynchronizedResizeFrame,
        reply: Reply<messages::PageHostAwaitSynchronizedResizeFrameResponse>,
    ) -> Result<(), Misbehavior> {
        message.apply(reply);
        Ok(())
    }

    fn page_host_commit_synchronized_resize(
        &mut self,
        message: messages::PageHostCommitSynchronizedResize,
        reply: Reply<messages::PageHostCommitSynchronizedResizeResponse>,
    ) -> Result<(), Misbehavior> {
        message.apply(reply);
        Ok(())
    }

    fn geolocation_position(&mut self, message: messages::GeolocationPosition) -> Result<(), Misbehavior> {
        if let Some(client) = self.geolocation.for_delivery(message.id) {
            message.apply(&client);
        }
        Ok(())
    }

    fn geolocation_error(&mut self, message: messages::GeolocationError) -> Result<(), Misbehavior> {
        if let Some(client) = self.geolocation.for_delivery(message.id) {
            message.apply(&client);
        }
        Ok(())
    }

    fn capture_authorization_changed(
        &mut self,
        message: messages::CaptureAuthorizationChanged,
    ) -> Result<(), Misbehavior> {
        self.update_capture_authorization(message.device, message.authorization);
        Ok(())
    }

    fn fetch_search_suggestions(
        &mut self,
        message: messages::FetchSearchSuggestions,
        reply: Reply<messages::FetchSearchSuggestionsResponse>,
    ) -> Result<(), Misbehavior> {
        self.start_request(
            crate::requests::RequestOptions::suggestions(),
            |options| message.apply(options),
            reply,
            |response| messages::FetchSearchSuggestionsResponse { response },
        );
        Ok(())
    }

    fn post_report(
        &mut self,
        message: messages::PostReport,
        reply: Reply<messages::PostReportResponse>,
    ) -> Result<(), Misbehavior> {
        self.start_request(
            crate::requests::RequestOptions::report(),
            |options| message.apply(options),
            reply,
            |response| messages::PostReportResponse { response },
        );
        Ok(())
    }

    fn active_view_changed(&mut self, message: messages::ActiveViewChanged) -> Result<(), Misbehavior> {
        self.browser.active_view.set(message.view_id);
        Ok(())
    }

    fn view_set_wants_frame_notifications(
        &mut self,
        message: messages::ViewSetWantsFrameNotifications,
    ) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            view.set_wants_frame_notifications(message.wants_frame_notifications);
        }
        Ok(())
    }

    fn view_prepare_for_immediate_close(
        &mut self,
        message: messages::ViewPrepareForImmediateClose,
    ) -> Result<(), Misbehavior> {
        let id = message.view_id;
        // The page can start to need a beforeunload check after the UI checked. The user already closed the
        // tab, so in that case we still have to close it without prompting.
        if let Some(view) = self.browser.with_traversable(id) {
            // SAFETY: The view is live, and the operation takes place before any other command.
            if view.needs_beforeunload_check() {
                unsafe { hub_prepare_close(view.as_ptr()) }.finish();
            } else {
                unsafe { hub_close_immediately(view.as_ptr()) };
            }
        }
        Ok(())
    }

    fn view_prepare_for_close_without_prompting(
        &mut self,
        message: messages::ViewPrepareForCloseWithoutPrompting,
    ) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            // SAFETY: The view is live and hands over its deferred close operation.
            let close = unsafe { hub_prepare_close(view.as_ptr()) };
            self.prepared_closes.borrow_mut().insert(message.close_id, close);
        }
        Ok(())
    }

    fn finish_prepared_close(&mut self, message: messages::FinishPreparedClose) -> Result<(), Misbehavior> {
        let close = self.prepared_closes.borrow_mut().remove(&message.close_id);
        if let Some(close) = close {
            close.finish();
        }
        Ok(())
    }

    fn view_restore_state_of_discarded_tab(
        &mut self,
        message: messages::ViewRestoreStateOfDiscardedTab,
    ) -> Result<(), Misbehavior> {
        let id = message.view_id;
        if let Some(view) = self.browser.find(id) {
            message.apply(view);
            self.browser.push_state(id);
        } else {
            messages::ForgetStateOfDiscardedTab {
                discarded_tab_state_id: message.discarded_tab_state_id,
            }
            .apply();
        }
        Ok(())
    }

    fn view_load_held_navigation(&mut self, message: messages::ViewLoadHeldNavigation) -> Result<(), Misbehavior> {
        // LibWebView releases the held navigation if the view has gone away.
        let view = self.browser.find(message.view_id);
        message.apply(view);
        Ok(())
    }

    fn view_request_selected_text(
        &mut self,
        message: messages::ViewRequestSelectedText,
        reply: Reply<messages::ViewRequestSelectedTextResponse>,
    ) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            message.apply(view, reply);
        }
        Ok(())
    }

    fn view_request_page_dumps(
        &mut self,
        message: messages::ViewRequestPageDumps,
        reply: Reply<messages::ViewRequestPageDumpsResponse>,
    ) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            message.apply(view, reply);
        }
        Ok(())
    }

    fn view_add_page_to_snapshot_list(
        &mut self,
        message: messages::ViewAddPageToSnapshotList,
        reply: Reply<messages::ViewAddPageToSnapshotListResponse>,
    ) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            message.apply(view, reply);
        }
        Ok(())
    }

    fn list_page_snapshots(
        &mut self,
        message: messages::ListPageSnapshots,
        reply: Reply<messages::ListPageSnapshotsResponse>,
    ) -> Result<(), Misbehavior> {
        message.apply(reply);
        Ok(())
    }

    fn view_request_close_preflight(
        &mut self,
        message: messages::ViewRequestClosePreflight,
        reply: Reply<messages::ViewRequestClosePreflightResponse>,
    ) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            message.apply(view, reply);
        }
        Ok(())
    }

    fn view_take_frame_snapshot(
        &mut self,
        message: messages::ViewTakeFrameSnapshot,
        reply: Reply<messages::ViewTakeFrameSnapshotResponse>,
    ) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            message.apply(view, reply);
        }
        Ok(())
    }

    fn view_check_single_word_search(
        &mut self,
        message: messages::ViewCheckSingleWordSearch,
        reply: Reply<messages::ViewCheckSingleWordSearchResponse>,
    ) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.find(message.view_id) {
            message.apply(view, reply);
        }
        Ok(())
    }

    fn request_platform_features_description(
        &mut self,
        message: messages::RequestPlatformFeaturesDescription,
        reply: Reply<messages::RequestPlatformFeaturesDescriptionResponse>,
    ) -> Result<(), Misbehavior> {
        message.apply(reply);
        Ok(())
    }

    fn initialize(&mut self, message: messages::Initialize) -> Result<messages::InitializeResponse, Misbehavior> {
        Ok(message.apply())
    }

    fn create_view(&mut self, message: messages::CreateView) -> Result<messages::CreateViewResponse, Misbehavior> {
        Ok(message.apply())
    }

    fn view_description(
        &mut self,
        message: messages::ViewDescription,
    ) -> Result<messages::ViewDescriptionResponse, Misbehavior> {
        let view = self.browser.find(message.view_id);
        Ok(message.apply(view))
    }

    fn web_ui_consume_user_activation(
        &mut self,
        message: messages::WebUiConsumeUserActivation,
    ) -> Result<messages::WebUiConsumeUserActivationResponse, Misbehavior> {
        Ok(message.apply())
    }

    fn process_snapshots(
        &mut self,
        message: messages::ProcessSnapshots,
    ) -> Result<messages::ProcessSnapshotsResponse, Misbehavior> {
        Ok(message.apply())
    }

    fn terminate_process(
        &mut self,
        message: messages::TerminateProcess,
    ) -> Result<messages::TerminateProcessResponse, Misbehavior> {
        Ok(message.apply())
    }

    fn view_needs_beforeunload_check(
        &mut self,
        message: messages::ViewNeedsBeforeunloadCheck,
    ) -> Result<messages::ViewNeedsBeforeunloadCheckResponse, Misbehavior> {
        let needs_check = self
            .browser
            .with_traversable(message.view_id)
            .is_some_and(|view| view.needs_beforeunload_check());
        Ok(messages::ViewNeedsBeforeunloadCheckResponse { needs_check })
    }

    fn view_close_preflight_state(
        &mut self,
        message: messages::ViewClosePreflightState,
    ) -> Result<messages::ViewClosePreflightStateResponse, Misbehavior> {
        let view = self.browser.with_traversable(message.view_id);
        Ok(message.apply(view))
    }

    fn view_confirm_extension_close(
        &mut self,
        message: messages::ViewConfirmExtensionClose,
    ) -> Result<messages::ViewConfirmExtensionCloseResponse, Misbehavior> {
        let view = self.browser.with_traversable(message.view_id);
        Ok(message.apply(view))
    }

    fn view_session_history_traversal_items(
        &mut self,
        message: messages::ViewSessionHistoryTraversalItems,
    ) -> Result<messages::ViewSessionHistoryTraversalItemsResponse, Misbehavior> {
        let view = match message.direction {
            -1 | 1 => self.browser.with_traversable(message.view_id),
            _ => None,
        };
        Ok(message.apply(view))
    }

    fn view_bookmark_menu_items(
        &mut self,
        message: messages::ViewBookmarkMenuItems,
    ) -> Result<messages::ViewBookmarkMenuItemsResponse, Misbehavior> {
        let view = self.browser.tab(message.view_id);
        Ok(message.apply(view))
    }

    fn view_tab_menu_items(
        &mut self,
        message: messages::ViewTabMenuItems,
    ) -> Result<messages::ViewTabMenuItemsResponse, Misbehavior> {
        let view = self.browser.tab(message.view_id);
        Ok(message.apply(view))
    }

    fn view_tools_menu_items(
        &mut self,
        message: messages::ViewToolsMenuItems,
    ) -> Result<messages::ViewToolsMenuItemsResponse, Misbehavior> {
        let view = self.browser.tab(message.view_id);
        Ok(message.apply(view))
    }

    fn view_session_history_snapshot(
        &mut self,
        message: messages::ViewSessionHistorySnapshot,
    ) -> Result<messages::ViewSessionHistorySnapshotResponse, Misbehavior> {
        let view = self.browser.with_traversable(message.view_id);
        Ok(message.apply(view))
    }

    fn view_restore_session_history_from_snapshot(
        &mut self,
        message: messages::ViewRestoreSessionHistoryFromSnapshot,
    ) -> Result<messages::ViewRestoreSessionHistoryFromSnapshotResponse, Misbehavior> {
        let view = self.browser.with_traversable(message.view_id);
        Ok(message.apply(view))
    }

    fn view_keep_state_for_discarding(
        &mut self,
        message: messages::ViewKeepStateForDiscarding,
    ) -> Result<messages::ViewKeepStateForDiscardingResponse, Misbehavior> {
        let discarded_tab_state_id = self
            .browser
            .with_traversable(message.view_id)
            .and_then(|view| view.keep_state_for_discarding(message.generation));
        Ok(messages::ViewKeepStateForDiscardingResponse { discarded_tab_state_id })
    }

    fn view_unload_by_user_check(
        &mut self,
        message: messages::ViewUnloadByUserCheck,
    ) -> Result<messages::ViewUnloadByUserCheckResponse, Misbehavior> {
        let view = self.browser.find(message.view_id);
        Ok(message.apply(view))
    }

    fn view_history_step_at_delta(
        &mut self,
        message: messages::ViewHistoryStepAtDelta,
    ) -> Result<messages::ViewHistoryStepAtDeltaResponse, Misbehavior> {
        let step = self
            .browser
            .with_traversable(message.view_id)
            .and_then(|view| view.history_step_at_delta(message.delta));
        Ok(messages::ViewHistoryStepAtDeltaResponse { step })
    }

    fn view_look_up_selected_text_at(
        &mut self,
        message: messages::ViewLookUpSelectedTextAt,
    ) -> Result<messages::ViewLookUpSelectedTextAtResponse, Misbehavior> {
        let view = self.browser.accepting_input(message.view_id);
        Ok(message.apply(view))
    }

    fn view_page_description(
        &mut self,
        message: messages::ViewPageDescription,
    ) -> Result<messages::ViewPageDescriptionResponse, Misbehavior> {
        let view = self.browser.find(message.view_id);
        Ok(message.apply(view))
    }

    // Extension commands and toolbar actions belong to tabs, never popups or picture-in-picture windows.
    view_commands! { tab {
        extension_command_activated => ExtensionCommandActivated,
        view_extension_omnibox_query => ViewExtensionOmniboxQuery,
        view_delete_extension_suggestion => ViewDeleteExtensionSuggestion,
        view_extension_omnibox_entered => ViewExtensionOmniboxEntered,
    } }

    fn extension_action_clicked(&mut self, message: messages::ExtensionActionClicked) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.tab(message.owner_view_id) {
            message.apply(view);
        } else {
            ak::dbgln!(
                "Hub: Cannot run an extension action for non-tab view {}",
                message.owner_view_id
            );
        }
        Ok(())
    }

    fn open_extension_options_page(&mut self, message: messages::OpenExtensionOptionsPage) -> Result<(), Misbehavior> {
        if let Some(view) = self.browser.tab(message.owner_view_id) {
            message.apply(view);
        }
        Ok(())
    }

    fn extension_button_menu_items(
        &mut self,
        message: messages::ExtensionButtonMenuItems,
    ) -> Result<messages::ExtensionButtonMenuItemsResponse, Misbehavior> {
        let view = self.browser.tab(message.owner_view_id);
        Ok(message.apply(view))
    }

    fn extension_keep_session_values(
        &mut self,
        message: messages::ExtensionKeepSessionValues,
    ) -> Result<(), Misbehavior> {
        let tab = if message.is_window {
            None
        } else {
            self.browser.tab_for_closed_session(message.source)
        };
        let view = tab.as_ref().map_or(std::ptr::null(), |tab| tab.as_ptr().cast_const());
        // SAFETY: We retain the optional tab for the duration of the call.
        unsafe { hub_keep_extension_session_values(message.source, message.is_window, view) };
        Ok(())
    }

    application_commands! {
        add_web_ui_page => AddWebUiPage,
        send_web_ui_message => SendWebUiMessage,
        attach_devtools => AttachDevtools,
        toggle_devtools_enabled => ToggleDevtoolsEnabled,
        check_for_updates => CheckForUpdates,
        skip_update_version => SkipUpdateVersion,
        download_update => DownloadUpdate,
        set_preferred_contrast => SetPreferredContrast,
        set_preferred_motion => SetPreferredMotion,
        set_user_agent_string => SetUserAgentString,
        set_navigator_compatibility_mode => SetNavigatorCompatibilityMode,
        set_scripting_enabled => SetScriptingEnabled,
        set_blocks_pop_ups => SetBlocksPopUps,
        set_shows_line_box_borders => SetShowsLineBoxBorders,
        set_shows_caret_hit_test_debug_overlay => SetShowsCaretHitTestDebugOverlay,
        set_shows_compositor_layers => SetShowsCompositorLayers,
        crash_compositor_process => CrashCompositorProcess,
        launch_devtools_client => LaunchDevtoolsClient,
        reset_private_browsing_session => ResetPrivateBrowsingSession,
        ui_info_changed => UiInfoChanged,
        forget_state_of_discarded_tab => ForgetStateOfDiscardedTab,
        release_held_navigation => ReleaseHeldNavigation,
        extension_sidebar_opened => ExtensionSidebarOpened,
        set_extension_pinned => SetExtensionPinned,
        extension_popup_did_show => ExtensionPopupDidShow,
        extension_popup_dismissed => ExtensionPopupDismissed,
        install_extension_from_file => InstallExtensionFromFile,
        notification_shown => NotificationShown,
        notification_failed => NotificationFailed,
        notification_clicked => NotificationClicked,
        notification_closed => NotificationClosed,
        media_session_action => MediaSessionAction,
        geolocation_authorization_changed => GeolocationAuthorizationChanged,
        default_browser_status_changed => DefaultBrowserStatusChanged,
        gamepad_connected => GamepadConnected,
        gamepad_disconnected => GamepadDisconnected,
        gamepad_states_changed => GamepadStatesChanged,
        system_time_zone_changed => SystemTimeZoneChanged,
        translator_languages_changed => TranslatorLanguagesChanged,
        cancel_download => CancelDownload,
        pause_download => PauseDownload,
        resume_download => ResumeDownload,
        retry_download => RetryDownload,
        remove_inactive_download => RemoveInactiveDownload,
        prune_inactive_downloads => PruneInactiveDownloads,
        remove_all_page_snapshots => RemoveAllPageSnapshots,
        pause_active_downloads => PauseActiveDownloads,
        cancel_unresumable_downloads => CancelUnresumableDownloads,
        window_did_report => WindowDidReport,
        bookmark_changed => BookmarkChanged,
        history_page_visited => HistoryPageVisited,
        history_title_changed => HistoryTitleChanged,
        history_pages_removed => HistoryPagesRemoved,
        closed_sessions_changed => ClosedSessionsChanged,
        extension_release_session_values => ExtensionReleaseSessionValues,
        update_settings => UpdateSettings,
        set_private_force_dark_for_host => SetPrivateForceDarkForHost,
        destroy_view => DestroyView,
        release_backing_store => ReleaseBackingStore,
        did_refresh_display => DidRefreshDisplay,
        page_host_create => PageHostCreate,
        page_host_destroy => PageHostDestroy,
        page_host_begin_synchronized_resize => PageHostBeginSynchronizedResize,
    }

    view_commands! { find {
        view_decline_discard => ViewDeclineDiscard,
        view_unload_by_user => ViewUnloadByUser,
        view_did_show_permission_prompt => ViewDidShowPermissionPrompt,
        view_did_choose_permission_prompt_device => ViewDidChoosePermissionPromptDevice,
        view_traverse_the_history_to_step => ViewTraverseTheHistoryToStep,
        view_traverse_the_history_by_delta => ViewTraverseTheHistoryByDelta,
        view_inspect_context_menu_element => ViewInspectContextMenuElement,
        view_ignore_misspelling => ViewIgnoreMisspelling,
        view_learn_misspelling => ViewLearnMisspelling,
        view_do_context_menu_navigation_action => ViewDoContextMenuNavigationAction,
        view_hide_extension_menu => ViewHideExtensionMenu,
        view_set_reports_session_history => ViewSetReportsSessionHistory,
        view_set_compositor_layer_hidden => ViewSetCompositorLayerHidden,
        view_set_selected_compositor_layers => ViewSetSelectedCompositorLayers,
        view_set_hovered_compositor_layer => ViewSetHoveredCompositorLayer,
        view_show_only_compositor_layers => ViewShowOnlyCompositorLayers,
        view_show_all_compositor_layers => ViewShowAllCompositorLayers,
        view_reset_compositor_layer_raster_counts => ViewResetCompositorLayerRasterCounts,
        view_save_screenshot => ViewSaveScreenshot,
        view_set_viewport => ViewSetViewport,
        view_set_system_theme => ViewSetSystemTheme,
        view_set_screen_rects => ViewSetScreenRects,
        view_allow_scripts_to_close => ViewAllowScriptsToClose,
        view_set_pinned => ViewSetPinned,
        view_set_current_tab_of_window => ViewSetCurrentTabOfWindow,
        view_get_source => ViewGetSource,
        view_debug_request => ViewDebugRequest,
        view_dump_gc_graph => ViewDumpGcGraph,
        view_unload_page_to_disk => ViewUnloadPageToDisk,
        view_deny_fullscreen_window => ViewDenyFullscreenWindow,
        view_exit_pointer_lock => ViewExitPointerLock,
        view_did_capture_pointer => ViewDidCapturePointer,
        view_stop_sharing_display => ViewStopSharingDisplay,
    }}

    view_commands! { find, push_state {
        view_set_site_permission => ViewSetSitePermission,
        view_set_page_background_color_to_system_canvas => ViewSetPageBackgroundColorToSystemCanvas,
        view_load => ViewLoad,
        view_find_in_page => ViewFindInPage,
        view_set_window_position => ViewSetWindowPosition,
        view_set_window_size => ViewSetWindowSize,
        view_set_system_visibility_state => ViewSetSystemVisibilityState,
        view_set_presents_from_cpu_memory => ViewSetPresentsFromCpuMemory,
        view_set_has_system_focus => ViewSetHasSystemFocus,
        view_open_url_in_new_tab => ViewOpenUrlInNewTab,
        view_open_url_in_new_window => ViewOpenUrlInNewWindow,
        view_set_next_history_visit_transition => ViewSetNextHistoryVisitTransition,
        view_reload => ViewReload,
        view_load_if_deferred => ViewLoadIfDeferred,
        view_load_page_snapshot => ViewLoadPageSnapshot,
        view_run_command_for_document => ViewRunCommandForDocument,
        view_stop_loading => ViewStopLoading,
        view_zoom_in => ViewZoomIn,
        view_zoom_out => ViewZoomOut,
        view_reset_zoom => ViewResetZoom,
        view_set_display_metadata => ViewSetDisplayMetadata,
        view_set_scales_frames_to_fit => ViewSetScalesFramesToFit,
        view_enable_picture_in_picture_controls => ViewEnablePictureInPictureControls,
        view_update_interface_color_scheme => ViewUpdateInterfaceColorScheme,
        view_find_in_page_next_match => ViewFindInPageNextMatch,
        view_find_in_page_previous_match => ViewFindInPagePreviousMatch,
        view_find_in_page_end => ViewFindInPageEnd,
        view_report_website_issue => ViewReportWebsiteIssue,
        view_request_accessibility_tree => ViewRequestAccessibilityTree,
        view_clear_node_picker => ViewClearNodePicker,
        view_node_picker_hover => ViewNodePickerHover,
        view_node_picker_pick => ViewNodePickerPick,
        view_node_picker_preview => ViewNodePickerPreview,
        view_node_picker_cancel => ViewNodePickerCancel,
        view_color_picker_update => ViewColorPickerUpdate,
        view_toggle_page_mute_state => ViewTogglePageMuteState,
        view_take_and_save_screenshot => ViewTakeAndSaveScreenshot,
        view_request_close => ViewRequestClose,
        view_exit_fullscreen => ViewExitFullscreen,
        view_set_is_fullscreen => ViewSetIsFullscreen,
        view_reset_site_permissions => ViewResetSitePermissions,
    }}

    view_commands! { with_traversable {
        view_translate_to => ViewTranslateTo,
        view_show_original => ViewShowOriginal,
        view_download_translation_languages => ViewDownloadTranslationLanguages,
        view_prefer_higher_quality_translation => ViewPreferHigherQualityTranslation,
    }}

    view_commands! { accepting_input {
        view_replace_context_menu_misspelling => ViewReplaceContextMenuMisspelling,
        view_do_context_menu_media_action => ViewDoContextMenuMediaAction,
        view_copy_context_menu_image => ViewCopyContextMenuImage,
        view_click_extension_menu_item => ViewClickExtensionMenuItem,
        view_set_context_menu_media_playback_rate => ViewSetContextMenuMediaPlaybackRate,
        view_undo => ViewUndo,
        view_redo => ViewRedo,
        view_copy_selection => ViewCopySelection,
        view_cut_selection => ViewCutSelection,
        view_paste => ViewPaste,
        view_select_all => ViewSelectAll,
    }}

    view_commands! { enqueue_input {
        view_enqueue_key_event => ViewEnqueueKeyEvent,
        view_enqueue_mouse_event => ViewEnqueueMouseEvent,
        view_enqueue_drag_event => ViewEnqueueDragEvent,
    }}

    view_commands! { accepting_input, push_state {
        view_enqueue_pinch_event => ViewEnqueuePinchEvent,
        view_perform_accessibility_action => ViewPerformAccessibilityAction,
        view_set_marked_text_from_input_method => ViewSetMarkedTextFromInputMethod,
        view_commit_text_from_input_method => ViewCommitTextFromInputMethod,
    }}
}
