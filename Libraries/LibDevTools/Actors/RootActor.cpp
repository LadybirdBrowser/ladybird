/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonObject.h>
#include <LibDevTools/Actors/DeviceActor.h>
#include <LibDevTools/Actors/ParentAccessibilityActor.h>
#include <LibDevTools/Actors/PreferenceActor.h>
#include <LibDevTools/Actors/ProcessActor.h>
#include <LibDevTools/Actors/RootActor.h>
#include <LibDevTools/Actors/TabActor.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/DevToolsServer.h>

namespace DevTools {

// https://firefox-source-docs.mozilla.org/devtools/backend/protocol.html#the-root-actor
NonnullRefPtr<RootActor> RootActor::create(DevToolsServer& devtools, String name)
{
    auto actor = adopt_ref(*new RootActor(devtools, move(name)));

    JsonObject traits;
    traits.set("sources"sv, true);
    traits.set("highlightable"sv, true);
    traits.set("customHighlighters"sv, true);
    traits.set("networkMonitor"sv, true);

    JsonObject message;
    message.set("applicationType"sv, "browser"sv);
    message.set("traits"sv, move(traits));
    actor->send_message(move(message));

    return actor;
}

RootActor::RootActor(DevToolsServer& devtools, String name)
    : Actor(devtools, move(name))
{
}

RootActor::~RootActor() = default;

void RootActor::handle_message(Message const& message)
{
    JsonObject response;

    if (message.type == "connect") {
        send_response(message, move(response));
        return;
    }

    if (message.type == "getRoot"sv) {
        response.set("selected"sv, 0);

        for (auto const& actor : devtools().actor_registry()) {
            if (is<DeviceActor>(*actor.value))
                response.set("deviceActor"sv, actor.key);
            else if (is<ParentAccessibilityActor>(*actor.value))
                response.set("parentAccessibilityActor"sv, actor.key);
            else if (is<PreferenceActor>(*actor.value))
                response.set("preferenceActor"sv, actor.key);
        }

        send_response(message, move(response));
        return;
    }

    if (message.type == "getProcess"sv) {
        auto id = get_required_parameter<u64>(message, "id"sv);
        if (!id.has_value())
            return;

        for (auto const& actor : devtools().actor_registry()) {
            auto const* process_actor = as_if<ProcessActor>(*actor.value);
            if (!process_actor)
                continue;
            if (process_actor->description().id != *id)
                continue;

            response.set("processDescriptor"sv, process_actor->serialize_description());
            break;
        }

        send_response(message, move(response));
        return;
    }

    if (message.type == "getTab"sv) {
        auto browser_id = get_required_parameter<u64>(message, "browserId"sv);
        if (!browser_id.has_value())
            return;

        TabActor const* tab_actor = nullptr;

        for (auto const& actor : devtools().actor_registry()) {
            auto const* candidate = as_if<TabActor>(*actor.value);

            if (candidate && candidate->description().id == *browser_id) {
                tab_actor = candidate;
                break;
            }
        }

        // The tab might not have been registered yet if the client did not request the tab list on this connection,
        // e.g. when a toolbox connects directly to a tab known from a previous connection.
        if (!tab_actor) {
            for (auto& tab_description : devtools().delegate().tab_list()) {
                if (tab_description.id == *browser_id) {
                    tab_actor = &devtools().register_actor<TabActor>(move(tab_description));
                    break;
                }
            }
        }

        if (tab_actor)
            response.set("tab"sv, tab_actor->serialize_description());

        send_response(message, move(response));
        return;
    }

    if (message.type == "listAddons"sv) {
        response.set("addons"sv, JsonArray {});
        send_response(message, move(response));
        return;
    }

    if (message.type == "listProcesses"sv) {
        JsonArray processes;

        for (auto const& actor : devtools().actor_registry()) {
            if (auto const* process_actor = as_if<ProcessActor>(*actor.value))
                processes.must_append(process_actor->serialize_description());
        }

        response.set("processes"sv, move(processes));
        send_response(message, move(response));
        return;
    }

    if (message.type == "listServiceWorkerRegistrations"sv) {
        response.set("registrations"sv, JsonArray {});
        send_response(message, move(response));
        return;
    }

    if (message.type == "listTabs"sv) {
        m_has_sent_tab_list_changed_since_last_list_tabs_request = false;

        HashMap<u64, TabActor*> actors;
        for (auto const& actor : devtools().actor_registry()) {
            if (auto* tab = as_if<TabActor>(*actor.value))
                actors.set(tab->description().id, tab);
        }

        JsonArray tabs;
        for (auto& description : devtools().delegate().tab_list()) {
            auto* actor = actors.get(description.id).value_or(nullptr);
            if (actor)
                actor->set_description(move(description));
            else
                actor = &devtools().register_actor<TabActor>(move(description));
            tabs.must_append(actor->serialize_description());
        }

        response.set("tabs"sv, move(tabs));
        send_response(message, move(response));
        return;
    }

    if (message.type == "listWorkers"sv) {
        response.set("workers"sv, JsonArray {});
        send_response(message, move(response));
        return;
    }

    send_unrecognized_packet_type_error(message);
}

void RootActor::send_tab_list_changed_message()
{
    if (m_has_sent_tab_list_changed_since_last_list_tabs_request)
        return;

    JsonObject message;
    message.set("type"sv, "tabListChanged"sv);
    send_message(move(message));

    m_has_sent_tab_list_changed_since_last_list_tabs_request = true;
}

}
