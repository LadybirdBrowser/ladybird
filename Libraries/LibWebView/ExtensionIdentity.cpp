/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonObject.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionIdentity.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/FetchController.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionIdentity {

struct Flow {
    RefPtr<WebContentPage> page;
    Web::HTML::CrossProcessId document_id;
    ExtensionAPIReply reply;
    String extension_uuid;
    String redirect;
    Optional<u64> view_id;
    Optional<URL::URL> start_url;
    RefPtr<FetchController> fetch;
    bool closing { false };

    void answer(Optional<String> error, Optional<String> result = {})
    {
        auto recipient = exchange(page, nullptr);
        if (recipient && recipient->is_open())
            reply(move(error), move(result));
    }

    void close()
    {
        if (exchange(closing, true))
            return;
        if (fetch)
            fetch->cancel();
        if (view_id.has_value()) {
            Core::deferred_invoke([id = *view_id] {
                if (auto view = ViewImplementation::find_view_by_id(id); view.has_value())
                    ExtensionTabs::close_tab(*view);
            });
        }
    }
};

static HashMap<u64, Flow>& flows()
{
    static NeverDestroyed<HashMap<u64, Flow>> flows;
    return *flows;
}

static Flow* flow_of(u64 view_id)
{
    for (auto& entry : flows()) {
        if (entry.value.view_id == view_id)
            return &entry.value;
    }
    return nullptr;
}

static bool is_redirect_endpoint(URL::URL const& url)
{
    if (url.port().has_value())
        return false;
    return (url.scheme() == "https"sv && url.serialized_host().ends_with(".extensions.allizom.org"sv))
        || (url.scheme() == "http"sv && url.serialized_host() == "127.0.0.1"sv && url.serialize_path().starts_with("/mozoauth2/"sv));
}

static void complete(Flow& flow, URL::URL const& url)
{
    if (url.serialize().starts_with_bytes(flow.redirect))
        flow.answer({}, JsonValue(url.serialize()).serialized());
    else
        flow.answer("redirect_uri not allowed"_string);
    flow.close();
}

bool intercept_navigation(CanonicalNavigable const& navigable, URL::URL const& url)
{
    if (flows().is_empty() || !is_redirect_endpoint(url))
        return false;
    auto view = navigable.top_level_traversable().view();
    auto* flow = view.has_value() ? flow_of(view->view_id()) : nullptr;
    if (!flow)
        return false;
    if (!flow->closing && !flow->start_url.has_value() && navigable.is_top_level_traversable())
        complete(*flow, url);
    return true;
}

static void received_response(u64 id, Web::Fetch::Infrastructure::Response const& response)
{
    auto pending = flows().get(id);
    if (!pending.has_value())
        return;
    auto const& unfiltered = response.type() == Web::Fetch::Infrastructure::Response::Type::OpaqueRedirect ? *response.unsafe_response() : response;
    auto location = unfiltered.location_url(unfiltered.url().has_value() ? unfiltered.url()->fragment() : Optional<StringView> {});
    if (!location.is_error() && location.value().has_value()) {
        auto const& url = *location.value();
        if (is_redirect_endpoint(url)) {
            auto flow = flows().take(id).release_value();
            complete(flow, url);
            return;
        }
        if (url.scheme().is_one_of("http"sv, "https"sv)) {
            pending->fetch->process_the_next_manual_redirect();
            return;
        }
    }
    auto flow = flows().take(id).release_value();
    flow.answer(response.is_network_error() || location.is_error() ? "Invalid request"_string : "Requires user interaction"_string);
    flow.close();
}

static NonnullRefPtr<FetchController> start_silent_flow(u64 id, URL::URL url)
{
    using Request = Web::Fetch::Infrastructure::Request;
    auto request = Request::create();
    request->set_url(move(url));
    request->set_origin(URL::Origin::create_opaque());
    request->set_mode(Request::Mode::Navigate);
    request->set_destination(Request::Destination::Document);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    request->set_redirect_mode(Request::RedirectMode::Manual);
    request->set_referrer(Request::Referrer::NoReferrer);
    request->set_service_workers_mode(Request::ServiceWorkersMode::None);
    request->set_policy_container(Web::HTML::PolicyContainer::create());
    request->set_traversable_for_user_prompts(Request::TraversableForUserPrompts::NoTraversable);

    auto& session = Application::default_session();
    auto blocking = Application::the().content_blocking_enabled() ? NetworkLoader::ContentBlocking::Enabled : NetworkLoader::ContentBlocking::Disabled;
    auto loader = NetworkLoader::create(NetworkLoader::client_provider_for(session, {}), blocking, MayReadLocalFile::No);
    if (Application::web_content_options().proxy_autoconfig_url.has_value())
        loader->set_uses_proxy_autoconfig();
    loader->set_is_silent_web_auth_flow();
    FetchController::FetchAlgorithms algorithms {
        .process_response = [id](auto response, auto) { received_response(id, *response); },
        .on_violation = {},
        .on_transport_activity = {},
    };
    return WebView::fetch(session, request, move(loader), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, move(algorithms));
}

void launch(Extension const& extension, WebContentPage& page, Web::HTML::CrossProcessId document_id, ExtensionAPIReply reply, Optional<ViewImplementation&> opener, String const& details)
{
    auto options = MUST(JsonValue::from_string(details)).as_object();
    auto url = URL::Parser::basic_parse(*options.get_string("url"sv)).release_value();
    Flow flow { &page, document_id, move(reply), extension.uuid(), *options.get_string("redirect"sv), {}, {}, {} };
    if (is_redirect_endpoint(url)) {
        flow.answer("details.url is invalid"_string);
        return;
    }
    static u64 next_id = 0;
    auto id = ++next_id;
    if (!options.get_bool("interactive"sv).value()) {
        flow.fetch = start_silent_flow(id, move(url));
        flows().set(id, move(flow));
        return;
    }
    if (!opener.has_value() || opener->is_extension_popup()) {
        if (auto tab_id = ExtensionTabs::tab_of_page(page); tab_id.has_value())
            opener = ViewImplementation::find_view_by_id(*tab_id);
    }
    auto view = opener.has_value() ? opener->open_blank_new_tab_for_extension(Web::HTML::ActivateTab::Yes, IsPrivate::No) : Optional<ViewImplementation&> {};
    if (!view.has_value() || !ExtensionTabs::is_tab(*view) || view->is_private() == IsPrivate::Yes) {
        flow.answer("Couldn't open a sign-in tab"_string);
        return;
    }
    flow.view_id = view->view_id();
    flow.start_url = move(url);
    flows().set(id, move(flow));
    if (view->on_activate_tab_and_window)
        view->on_activate_tab_and_window();
    if (view->traversable().system_visibility_state() == Web::HTML::VisibilityState::Visible)
        view_did_become_visible(*view);
}

void view_did_become_visible(ViewImplementation& view)
{
    if (auto* flow = flow_of(view.view_id()); flow && !flow->closing && flow->start_url.has_value())
        view.load_from_browser_ui(flow->start_url.release_value());
}

void view_will_close(ViewImplementation const& view)
{
    flows().remove_all_matching([&](u64, Flow& flow) {
        if (flow.view_id != view.view_id())
            return false;
        flow.answer("User cancelled or denied access."_string);
        return true;
    });
}

static void detach_caller(auto matches)
{
    flows().remove_all_matching([&](u64, Flow& flow) {
        if (!flow.page || !matches(flow))
            return false;
        flow.page = nullptr;
        if (flow.view_id.has_value())
            return false;
        flow.close();
        return true;
    });
}

void page_did_close(WebContentPage& page)
{
    detach_caller([&](Flow const& flow) { return flow.page == &page; });
}

void document_did_go_away(WebContentPage const& page, Web::HTML::CrossProcessId document_id)
{
    detach_caller([&](Flow const& flow) { return flow.page == &page && flow.document_id == document_id; });
    ExtensionWebRequests::documents_may_have_gone_away();
}

void cancel_for_extension(String const& uuid)
{
    flows().remove_all_matching([&](u64, Flow& flow) {
        if (flow.extension_uuid != uuid)
            return false;
        flow.answer("The extension can no longer use the identity API"_string);
        flow.close();
        return !flow.view_id.has_value();
    });
}

}
