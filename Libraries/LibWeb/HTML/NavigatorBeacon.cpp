/*
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/CORS.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/HTML/Navigator.h>
#include <LibWeb/HTML/NavigatorBeacon.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>

namespace Web::HTML {

// https://w3c.github.io/beacon/#sendbeacon-method
WebIDL::ExceptionOr<bool> NavigatorBeaconPartial::send_beacon(Utf16View url, Fetch::BodyInitABI const* data)
{
    auto& navigator = as<Navigator>(*this);
    auto& relevant_settings_object = HTML::relevant_settings_object(navigator.window());

    // 1. Set base to this's relevant settings object's API base URL.
    // NB: This is handled by the encoding_parse_url() call below.

    // 2. Set origin to this's relevant settings object's origin.
    auto origin = relevant_settings_object.origin();

    // 3. Set parsedUrl to the result of the URL parser steps with url and base. If the algorithm returns an error, or if parsedUrl's scheme is not "http" or "https", throw a "TypeError" exception and terminate these steps.
    auto parsed_url = relevant_settings_object.encoding_parse_url(url);
    if (!parsed_url.has_value())
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, Utf16String::formatted("Beacon URL {} is invalid.", url) };
    if (parsed_url->scheme() != "http" && parsed_url->scheme() != "https")
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, Utf16String::formatted("Beacon URL {} must be either http:// or https://.", url) };

    // 4. Let headerList be an empty list.
    auto header_list = HTTP::HeaderList::create();

    // 5. Let corsMode be "no-cors".
    auto cors_mode = Fetch::Infrastructure::Request::Mode::NoCORS;

    // 6. If data is not null:
    GC::Ptr<Fetch::Infrastructure::Body> transmitted_data;
    if (data) {
        // 6.1 Set transmittedData and contentType to the result of extracting data's byte stream with the keepalive flag set.
        // NB: Script does not see the stream of transmittedData, whose bytes the request takes.
        auto object = Fetch::body_init_from_abi(*data);
        auto body_with_type = TRY(Fetch::extract_body(Fetch::create_stream_of_body_to_extract(relevant_settings_object, object), object, true));
        transmitted_data = body_with_type.body;
        auto& content_type = body_with_type.type;

        // 6.2 If the amount of data that can be queued to be sent by keepalive enabled requests is exceeded by the size of transmittedData (as defined in HTTP-network-or-cache fetch), set the return value to false and terminate these steps.
        if (transmitted_data->length().has_value() && transmitted_data->length().value() > Fetch::Fetching::keepalive_maximum_size)
            return false;

        // 6.3 If contentType is not null:
        if (content_type.has_value()) {
            // Set corsMode to "cors".
            cors_mode = Fetch::Infrastructure::Request::Mode::CORS;

            // If contentType value is a CORS-safelisted request-header value for the Content-Type header, set corsMode to "no-cors".
            auto content_type_header = HTTP::Header::isomorphic_encode("Content-Type"sv, content_type.value());
            if (Fetch::Infrastructure::is_cors_safelisted_request_header(content_type_header))
                cors_mode = Fetch::Infrastructure::Request::Mode::NoCORS;

            // Append a Content-Type header with value contentType to headerList.
            header_list->append(move(content_type_header));
        }
    }

    // FIXME: 7. Set the return value to true, return the sendBeacon() call, and continue to run the following steps in parallel:

    // 7.1 Let req be a new request, initialized as follows:
    auto req = Fetch::Infrastructure::Request::create();
    req->set_method("POST"sv);                           // method: POST
    req->set_client(relevant_settings_object.address()); // client: this's relevant settings object
    req->set_url_list({ parsed_url.release_value() });   // url: parsedUrl
    req->set_header_list(header_list);                   // header list: headerList
    req->set_origin(origin);                             // origin: origin
    req->set_keepalive(true);                            // keepalive: true
    if (transmitted_data)
        req->set_body(transmitted_data->fetch_body());                                   // body: transmittedData
    req->set_mode(cors_mode);                                                            // mode: corsMode
    req->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::Include); // credentials mode: include
    req->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Beacon);      // initiator type: "beacon"
    // INTEROP: Other browsers make a CORS preflight for a beacon with a non-safelisted Content-Type, but the spec
    //          does not set the unsafe-request flag that main fetch needs to make one. Set it, as fetch() and
    //          XMLHttpRequest do.
    req->set_unsafe_request(true);

    // 7.2 Fetch req.
    (void)Fetch::Fetching::fetch(relevant_settings_object, req, Fetch::Infrastructure::FetchAlgorithms::create(Fetch::Infrastructure::FetchAlgorithms::Input { Fetch::Engine::BodyIntent::DrainAndDiscard }));

    return true;
}

}
