/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/PermissionsPolicy/PermissionsPolicy.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/DisplayCaptureManager.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/ScreenCaptureServerControlClient.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <RustFFI.h>

namespace WebView {

// A command of the state machine, with copies of the label and the platform payload that the state machine lends only
// for the call that hands the command over.
struct DisplayCaptureCommand {
    FFI::FfiDisplayCaptureCommand ffi;
    String label;
    ByteBuffer platform_payload;
};

using Commands = Vector<DisplayCaptureCommand>;

static void collect_command(void* commands, FFI::FfiDisplayCaptureCommand const* command)
{
    auto label = String::from_utf8_with_replacement_character(StringView { command->label.data, command->label.length });
    auto platform_payload = MUST(ByteBuffer::copy(command->platform_payload.data, command->platform_payload.length));
    static_cast<Commands*>(commands)->append({ *command, move(label), move(platform_payload) });
}

static FFI::FfiDisplayCaptureEvent event_of_kind(FFI::FfiDisplayCaptureEventKind kind)
{
    FFI::FfiDisplayCaptureEvent event {};
    event.kind = kind;
    return event;
}

DisplayCaptureManager& DisplayCaptureManager::the()
{
    static auto& manager = *new DisplayCaptureManager;
    return manager;
}

DisplayCaptureManager::DisplayCaptureManager()
    : m_machine(*FFI::display_capture_create())
{
}

static FFI::FfiDisplayCaptureSurfaceKind ffi_surface_kind(ScreenCapture::SurfaceKind kind)
{
    switch (kind) {
    case ScreenCapture::SurfaceKind::Monitor:
        return FFI::FfiDisplayCaptureSurfaceKind::Monitor;
    case ScreenCapture::SurfaceKind::Window:
        return FFI::FfiDisplayCaptureSurfaceKind::Window;
    }
    VERIFY_NOT_REACHED();
}

static ScreenCapture::SurfaceKind surface_kind(FFI::FfiDisplayCaptureSurfaceKind kind)
{
    switch (kind) {
    case FFI::FfiDisplayCaptureSurfaceKind::Monitor:
        return ScreenCapture::SurfaceKind::Monitor;
    case FFI::FfiDisplayCaptureSurfaceKind::Window:
        return ScreenCapture::SurfaceKind::Window;
    }
    VERIFY_NOT_REACHED();
}

static ScreenCapture::DisplayCaptureDenial denial(FFI::FfiDisplayCaptureDenial denial)
{
    switch (denial) {
    case FFI::FfiDisplayCaptureDenial::CancelledByUser:
        return ScreenCapture::DisplayCaptureDenial::CancelledByUser;
    case FFI::FfiDisplayCaptureDenial::NotAllowed:
        return ScreenCapture::DisplayCaptureDenial::NotAllowed;
    case FFI::FfiDisplayCaptureDenial::NotAvailable:
        return ScreenCapture::DisplayCaptureDenial::NotAvailable;
    case FFI::FfiDisplayCaptureDenial::AnotherRequestPending:
        return ScreenCapture::DisplayCaptureDenial::AnotherRequestPending;
    case FFI::FfiDisplayCaptureDenial::Failed:
        return ScreenCapture::DisplayCaptureDenial::Failed;
    }
    VERIFY_NOT_REACHED();
}

static FFI::FfiDisplayCaptureSelectionFailure ffi_selection_failure(ScreenCapture::SelectionFailure failure)
{
    switch (failure) {
    case ScreenCapture::SelectionFailure::CancelledByUser:
        return FFI::FfiDisplayCaptureSelectionFailure::CancelledByUser;
    case ScreenCapture::SelectionFailure::CancelledByHub:
        return FFI::FfiDisplayCaptureSelectionFailure::CancelledByHub;
    case ScreenCapture::SelectionFailure::NotAvailable:
        return FFI::FfiDisplayCaptureSelectionFailure::NotAvailable;
    case ScreenCapture::SelectionFailure::Failed:
        return FFI::FfiDisplayCaptureSelectionFailure::Failed;
    }
    VERIFY_NOT_REACHED();
}

// NB: Commands for a process that is being destroyed are carried out too, as its pages close and it lets go of its
//     server, so this takes no reference to it.
static WebContentClient* renderer_with_child_id(u64 child_id)
{
    WebContentClient* renderer = nullptr;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (client.child_id() != child_id)
            return IterationDecision::Continue;
        renderer = &client;
        return IterationDecision::Break;
    });
    return renderer;
}

static bool is_potentially_trustworthy(URL::Origin const& origin)
{
    return Web::SecureContexts::is_origin_potentially_trustworthy(origin) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy;
}

// What Hub itself knows of the document that asks, which must be the active document of a navigable that the page
// hosts. A renderer that an attacker controls would say whatever lets it capture.
static Optional<FFI::FfiDisplayCaptureRequest> asking_document_facts(WebContentPage& page, Web::HTML::CrossProcessId document_id)
{
    // NB: A page can host a document before it has a view, and after its view is gone.
    if (!page.is_open() || !page.has_traversable())
        return {};
    auto* view = page.view_if_exists();
    if (!view)
        return {};
    auto tab_view = view->tab_view();
    if (!tab_view.has_value())
        return {};

    Optional<FFI::FfiDisplayCaptureRequest> facts;
    page.for_each_navigable_with_a_hosted_active_document([&](CanonicalNavigable const& navigable) {
        auto const& document = navigable.active_document();
        if (document.id() != document_id)
            return IterationDecision::Continue;
        auto top_level_origin = document.top_level_origin();
        if (!top_level_origin.has_value())
            return IterationDecision::Break;

        FFI::FfiDisplayCaptureRequest found {};
        found.has_document = true;
        found.document_namespace_id = document_id.namespace_id;
        found.document_local_id = document_id.local_id;
        found.tab = tab_view->view_id();

        // A window that is part of the tab is held to the document that it acts for too, or a frame could get past its
        // policy by opening one.
        auto const* owner_document = view->owner_document();
        found.is_allowed_by_permissions_policy = (!owner_document || owner_document->is_allowed_to_use(Web::PermissionsPolicy::PolicyControlledFeature::DisplayCapture))
            && document.is_allowed_to_use(Web::PermissionsPolicy::PolicyControlledFeature::DisplayCapture);

        // As for the camera and the microphone, a file: page counts as a secure context.
        auto is_file = top_level_origin->is_opaque() && view->url().scheme() == "file"sv;
        found.is_secure_context = is_file || (is_potentially_trustworthy(*top_level_origin) && is_potentially_trustworthy(document.origin()));

        // A tab that the user does not look at does not get to bring up the picker of the system, which shows over
        // whatever the user is doing.
        found.tab_has_user_attention = navigable.top_level_traversable().has_user_attention();

        facts = found;
        return IterationDecision::Break;
    });
    return facts;
}

// Where the user selects a source. ScreenCaptureKit captures only what its own picker selected, in the process that
// showed it, so on macOS the server shows the system's picker. On Windows the browser shows its own, as the sandboxed
// server can neither list the windows of the desktop nor make a capture item, and on Linux the browser has the
// desktop's ScreenCast portal ask the user, which the sandboxed server cannot reach. Synthetic sources are selected in
// the server, unless a test has the browser's picker answer the tab's next request.
static FFI::FfiDisplayCaptureSourcePicker source_picker_for(WebContentPage& page)
{
    auto* view = page.view_if_exists();
    auto tab_view = view ? view->tab_view() : Optional<ViewImplementation&> {};
    if (tab_view.has_value() && tab_view->has_next_display_capture_choice_for_testing())
        return FFI::FfiDisplayCaptureSourcePicker::Browser;
    if (screen_capture_server_uses_synthetic_sources())
        return FFI::FfiDisplayCaptureSourcePicker::Server;
#if defined(AK_OS_WINDOWS) || defined(AK_OS_LINUX)
    return FFI::FfiDisplayCaptureSourcePicker::Browser;
#else
    return FFI::FfiDisplayCaptureSourcePicker::Server;
#endif
}

void DisplayCaptureManager::did_request_display_capture(WebContentPage& page, Web::HTML::CrossProcessId document_id, ScreenCapture::SelectionOptions options, bool show_cursor, IPC::Reply<Variant<ScreenCapture::DisplayCaptureGrant, ScreenCapture::DisplayCaptureDenial>> reply)
{
    auto& renderer = page.client();
    // NB: A server that died before Hub heard of it is forgotten first, so that the selection goes to its successor.
    renderer.forget_screen_capture_server_if_it_is_gone();

    auto facts = asking_document_facts(page, document_id);
    // A page asks for a display only from a gesture, and Hub holds it to the activation it delivered itself, consuming
    // it as the renderer does: a renderer that skipped its own check gets no picker.
    if (facts.has_value())
        facts->page_has_transient_user_activation = page.consume_transient_user_activation();
    auto request = facts.value_or(FFI::FfiDisplayCaptureRequest {});
    request.renderer = renderer.child_id();
    request.page = page.id().value();
    request.offer_monitors = options.offer_monitors;
    request.offer_windows = options.offer_windows;
    request.show_cursor = show_cursor;
    request.picker = source_picker_for(page);

    Commands commands;
    if (!FFI::display_capture_request(&m_machine, &request, &commands, collect_command)) {
        renderer.did_misbehave("did_request_display_capture"sv, "no kind of surface is offered"sv);
        return;
    }
    // The state machine allows one selection at a time. A refusal here answers only this request.
    if (commands.first().ffi.kind == FFI::FfiDisplayCaptureCommandKind::Deny) {
        reply(denial(commands.first().ffi.denial));
        return;
    }
    m_selection_reply = move(reply);
    carry_out(commands);
}

void DisplayCaptureManager::display_capture_choice_answered(u64 view_id, u64 choice_id, Optional<DisplayCaptureChoice> const& choice, Optional<bool> shows_cursor)
{
    auto event = event_of_kind(choice.has_value() ? FFI::FfiDisplayCaptureEventKind::ChoiceMade : FFI::FfiDisplayCaptureEventKind::ChoiceCancelled);
    event.tab = view_id;
    event.session = choice_id;
    if (choice.has_value()) {
        auto label = choice->label.bytes();
        event.surface_kind = ffi_surface_kind(choice->kind);
        // NB: A synthetic source is no source of the platform, and has no handle of it.
        event.has_native_handle = !screen_capture_server_uses_synthetic_sources();
        event.native_handle = choice->native_handle;
        event.settles_cursor = shows_cursor.has_value();
        event.shows_cursor = shows_cursor.value_or(false);
        event.label = { label.data(), label.size() };
    }
    handle(event);
}

void DisplayCaptureManager::source_selected(WebContentClient& renderer, u64 session_id, ScreenCapture::SourceDescription const& source)
{
    auto label = source.label.bytes();
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::SourceSelected);
    event.renderer = renderer.child_id();
    event.session = session_id;
    event.surface_kind = ffi_surface_kind(source.kind);
    event.label = { label.data(), label.size() };
    handle(event);
}

void DisplayCaptureManager::selection_failed(WebContentClient& renderer, u64 session_id, ScreenCapture::SelectionFailure failure)
{
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::SelectionFailed);
    event.renderer = renderer.child_id();
    event.session = session_id;
    event.selection_failure = ffi_selection_failure(failure);
    handle(event);
}

void DisplayCaptureManager::session_ended(WebContentClient& renderer, u64 session_id)
{
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::SessionEnded);
    event.renderer = renderer.child_id();
    event.session = session_id;
    handle(event);
}

void DisplayCaptureManager::screen_capture_server_is_gone(WebContentClient& renderer)
{
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::ServerGone);
    event.renderer = renderer.child_id();
    handle(event);
}

void DisplayCaptureManager::did_fail_to_start_display_capture(WebContentPage& page, u64 session_id)
{
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::StartFailed);
    event.renderer = page.client().child_id();
    event.page = page.id().value();
    event.session = session_id;
    handle(event);
}

void DisplayCaptureManager::document_did_go_away(WebContentPage const& page, Web::HTML::CrossProcessId document_id)
{
    // NB: The sessions of a page that closed or lost its process have already ended.
    auto* client = page.routed_connection();
    if (!client)
        return;
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::DocumentGone);
    event.renderer = client->child_id();
    event.page = page.id().value();
    event.document_namespace_id = document_id.namespace_id;
    event.document_local_id = document_id.local_id;
    handle(event);
}

void DisplayCaptureManager::page_did_close(WebContentPage& page)
{
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::PageClosed);
    event.renderer = page.client().child_id();
    event.page = page.id().value();
    handle(event);
}

void DisplayCaptureManager::tab_will_close(u64 view_id)
{
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::TabClosed);
    event.tab = view_id;
    handle(event);
}

void DisplayCaptureManager::stop_sharing(u64 view_id)
{
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::Stop);
    event.tab = view_id;
    handle(event);
}

Vector<ScreenCapture::SourceDescription> DisplayCaptureManager::sources_shared_by(u64 view_id) const
{
    Vector<ScreenCapture::SourceDescription> sources;
    FFI::display_capture_for_each_source_shared_by(&m_machine, view_id, &sources, [](void* sources, u64, FFI::FfiDisplayCaptureSurfaceKind kind, FFI::FfiBytes label) {
        static_cast<Vector<ScreenCapture::SourceDescription>*>(sources)->append({
            .kind = surface_kind(kind),
            .label = String::from_utf8_with_replacement_character(StringView { label.data, label.length }),
        });
    });
    return sources;
}

Vector<u64> DisplayCaptureManager::live_sessions_of(WebContentPage const& page) const
{
    Vector<u64> sessions;
    FFI::display_capture_for_each_live_session_of_page(&m_machine, page.client().child_id(), page.id().value(), &sessions, [](void* sessions, u64 session) {
        static_cast<Vector<u64>*>(sessions)->append(session);
    });
    return sessions;
}

void DisplayCaptureManager::handle(FFI::FfiDisplayCaptureEvent const& event)
{
    Commands commands;
    FFI::display_capture_handle_event(&m_machine, &event, &commands, collect_command);
    carry_out(commands);
}

void DisplayCaptureManager::carry_out(Commands const& commands)
{
    Optional<IPC::Reply<Variant<ScreenCapture::DisplayCaptureGrant, ScreenCapture::DisplayCaptureDenial>>> answer;
    for (auto const& command : commands) {
        if (command.ffi.kind == FFI::FfiDisplayCaptureCommandKind::Grant || command.ffi.kind == FFI::FfiDisplayCaptureCommandKind::Deny)
            answer = m_selection_reply.release_value();
    }
    for (auto const& collected_command : commands) {
        auto const& command = collected_command.ffi;
        auto* renderer = renderer_with_child_id(command.renderer);
        // NB: The renderer asked for the request just now, or its pages would have closed and taken the request with
        //     them, so it is gone only if its connection closed while the commands were carried out, with its server.
        auto forget_server_of_renderer_that_is_gone = [&] {
            auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::ServerGone);
            event.renderer = command.renderer;
            handle(event);
        };
        switch (command.kind) {
        case FFI::FfiDisplayCaptureCommandKind::StartSelection: {
            if (!renderer) {
                forget_server_of_renderer_that_is_gone();
                break;
            }
            if (auto result = renderer->start_display_capture_selection(command.session, { .offer_monitors = command.offer_monitors, .offer_windows = command.offer_windows }); result.is_error()) {
                warnln("Unable to start a display capture selection: {}", result.error());
                selection_failed(*renderer, command.session, ScreenCapture::SelectionFailure::Failed);
            }
            break;
        }
        case FFI::FfiDisplayCaptureCommandKind::RequestChoice: {
            // NB: A tab without a view is closing, and there is nobody to ask. The picker names the document that asks
            //     by the origin that Hub knows it by, so a document that its page no longer hosts gets no picker.
            auto tab_view = ViewImplementation::find_view_by_id(command.tab);
            auto* page = renderer ? renderer->page(Web::PageId { command.page }) : nullptr;
            auto asking_document = page ? page->hosted_document_with_id({ command.document_namespace_id, command.document_local_id }) : nullptr;
            if (!tab_view.has_value() || !asking_document) {
                display_capture_choice_answered(command.tab, command.session, {});
                break;
            }
            ScreenCapture::SelectionOptions options { .offer_monitors = command.offer_monitors, .offer_windows = command.offer_windows };
#if defined(AK_OS_LINUX)
            // Tests never reach the desktop: the tab's own picker answers them as they set it up.
            if (!screen_capture_server_uses_synthetic_sources() && !tab_view->has_next_display_capture_choice_for_testing()) {
                choose_through_screen_cast_portal(command.tab, command.session, options, command.show_cursor);
                break;
            }
#endif
            tab_view->request_display_capture_choice(command.session, options, asking_document->origin());
            break;
        }
        case FFI::FfiDisplayCaptureCommandKind::WithdrawChoice:
#if defined(AK_OS_LINUX)
            if (m_screen_cast_portal && m_screen_cast_portal->is_choosing(command.session)) {
                m_screen_cast_portal->withdraw(command.session);
                break;
            }
#endif
            if (auto tab_view = ViewImplementation::find_view_by_id(command.tab); tab_view.has_value())
                tab_view->withdraw_display_capture_choice(command.session);
            break;
        case FFI::FfiDisplayCaptureCommandKind::UseChosenSource: {
            if (!renderer) {
                forget_server_of_renderer_that_is_gone();
                break;
            }
            Optional<IPC::File> platform_file;
#if defined(AK_OS_LINUX)
            if (auto choice = m_screen_cast_choices.take(command.session); choice.has_value()) {
                keep_screen_cast_session(command.session, choice->session);
                platform_file = move(choice->pipewire_remote);
            }
#endif
            ScreenCapture::ChosenSource source {
                .kind = surface_kind(command.surface_kind),
                .label = collected_command.label,
                .platform_payload = collected_command.platform_payload,
            };
            if (auto result = renderer->use_chosen_display_capture_source(command.session, move(source), move(platform_file)); result.is_error()) {
                warnln("Unable to hand a ScreenCaptureServer the display that the user chose: {}", result.error());
                selection_failed(*renderer, command.session, ScreenCapture::SelectionFailure::Failed);
            }
            break;
        }
        case FFI::FfiDisplayCaptureCommandKind::CancelSelection:
            if (auto* server = renderer ? renderer->screen_capture_server() : nullptr)
                server->async_cancel_selection(command.session);
            break;
        case FFI::FfiDisplayCaptureCommandKind::EndSession:
            if (auto* server = renderer ? renderer->screen_capture_server() : nullptr)
                server->async_end_session(command.session);
            break;
        case FFI::FfiDisplayCaptureCommandKind::Grant:
            if (auto* page = renderer ? renderer->page(Web::PageId { command.page }) : nullptr) {
                // NB: The user's choice of a source gives the asking window transient activation anew as its capture
                //     starts, so Hub renews what it holds the page to.
                page->give_user_activation();
                (*answer)(ScreenCapture::DisplayCaptureGrant { .session_id = command.session, .kind = surface_kind(command.surface_kind), .shows_cursor = command.show_cursor });
            }
            break;
        case FFI::FfiDisplayCaptureCommandKind::Deny:
            (*answer)(denial(command.denial));
            break;
        case FFI::FfiDisplayCaptureCommandKind::TabSharingChanged:
            if (auto tab_view = ViewImplementation::find_view_by_id(command.tab); tab_view.has_value())
                tab_view->update_display_sharing({});
            break;
        // NB: The state machine's side of the C ABI let go of what it keeps for the source as it handed this over.
        case FFI::FfiDisplayCaptureCommandKind::ReleaseChosenSource:
#if defined(AK_OS_LINUX)
            if (auto session = m_screen_cast_sessions.take(command.session); session.has_value()) {
                session.value()->on_closed_by_desktop = nullptr;
                session.value()->close();
            }
#endif
            break;
        }
    }
}

#if defined(AK_OS_LINUX)
void DisplayCaptureManager::choose_through_screen_cast_portal(u64 view_id, u64 choice_id, ScreenCapture::SelectionOptions options, bool show_cursor)
{
    if (!m_screen_cast_portal)
        m_screen_cast_portal = make<ScreenCastPortal>();
    m_screen_cast_portal->choose(choice_id, options, show_cursor, [this, view_id, choice_id](ScreenCastPortal::Answer answer) {
        screen_cast_choice_answered(view_id, choice_id, move(answer));
    });
}

void DisplayCaptureManager::screen_cast_choice_answered(u64 view_id, u64 choice_id, ScreenCastPortal::Answer answer)
{
    if (answer.is_error()) {
        if (answer.error() == ScreenCastFailure::CancelledByUser) {
            display_capture_choice_answered(view_id, choice_id, {});
            return;
        }
        auto failure = answer.error() == ScreenCastFailure::NotAvailable ? FFI::FfiDisplayCaptureChoiceFailure::NotAvailable : FFI::FfiDisplayCaptureChoiceFailure::Failed;
        auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::ChoiceFailed);
        event.tab = view_id;
        event.session = choice_id;
        event.choice_failure = failure;
        handle(event);
        return;
    }
    auto choice = answer.release_value();
    DisplayCaptureChoice chosen { .kind = choice.kind, .native_handle = choice.node_id, .label = {} };
    auto shows_cursor = choice.shows_cursor;
    m_screen_cast_choices.set(choice_id, move(choice));
    display_capture_choice_answered(view_id, choice_id, chosen, shows_cursor);
    // A choice that the server was not handed, such as one of a kind that the page did not offer, lets go of its session.
    m_screen_cast_choices.remove(choice_id);
}

// Hub keeps the session of the portal until the state machine says to release the source that was chosen through it,
// and ends the session of the state machine when the desktop closes the portal's.
void DisplayCaptureManager::keep_screen_cast_session(u64 session_id, NonnullRefPtr<ScreenCastSession> session)
{
    session->on_closed_by_desktop = [this, session_id] {
        source_taken_back(session_id);
    };
    m_screen_cast_sessions.set(session_id, move(session));
}

void DisplayCaptureManager::source_taken_back(u64 session_id)
{
    auto event = event_of_kind(FFI::FfiDisplayCaptureEventKind::SourceTakenBack);
    event.session = session_id;
    handle(event);
}
#endif

}
