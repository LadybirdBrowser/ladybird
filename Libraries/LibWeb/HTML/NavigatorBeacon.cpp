/*
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/RustIntegration.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Request.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::HTML {

extern "C" {

// Called by Bindings/Rust/src/html/navigator.rs.
u64 web_html_beacon_keepalive_maximum_size();
void web_html_beacon_fetch(EnvironmentSettingsObject*, URL::FFI::RustUrl const*, URL::FFI::FfiOrigin const*, HTTP::HeaderList*, Fetch::Infrastructure::Body*, u8 cors_mode);
}

u64 web_html_beacon_keepalive_maximum_size()
{
    return Fetch::Fetching::keepalive_maximum_size;
}

// https://w3c.github.io/beacon/#sendbeacon-method
void web_html_beacon_fetch(EnvironmentSettingsObject* relevant_settings_object, URL::FFI::RustUrl const* rust_url, URL::FFI::FfiOrigin const* origin, HTTP::HeaderList* header_list, Fetch::Infrastructure::Body* transmitted_data, u8 cors_mode)
{
    URL::URL parsed_url;
    parsed_url.set_from_rust(*rust_url);

    // 7.1 Let req be a new request, initialized as follows:
    auto req = Fetch::Infrastructure::Request::create();
    req->set_method("POST"sv);                                       // method: POST
    req->set_client(relevant_settings_object->address());            // client: this's relevant settings object
    req->set_url_list({ move(parsed_url) });                         // url: parsedUrl
    req->set_header_list(*header_list);                              // header list: headerList
    req->set_origin(URL::RustIntegration::origin_from_ffi(*origin)); // origin: origin
    req->set_keepalive(true);                                        // keepalive: true
    if (transmitted_data)
        req->set_body(transmitted_data->fetch_body());                                   // body: transmittedData
    req->set_mode(Fetch::request_mode_from_idl_index(cors_mode));                        // mode: corsMode
    req->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::Include); // credentials mode: include
    req->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Beacon);      // initiator type: "beacon"
    // INTEROP: Other browsers make a CORS preflight for a beacon with a non-safelisted Content-Type, but the spec
    //          does not set the unsafe-request flag that main fetch needs to make one. Set it, as fetch() and
    //          XMLHttpRequest do.
    req->set_unsafe_request(true);

    // 7.2 Fetch req.
    (void)Fetch::Fetching::fetch(*relevant_settings_object, req, Fetch::Infrastructure::FetchAlgorithms::create(Fetch::Infrastructure::FetchAlgorithms::Input { Fetch::Engine::BodyIntent::DrainAndDiscard }));
}

}
