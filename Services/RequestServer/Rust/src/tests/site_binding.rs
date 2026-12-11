/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libhttp_rust::cache::CacheMode;

use super::harness::{TestClient, TestService, default_options, network_isolation_key, run_test, start_request};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    HTTP_NetworkIsolationKey, RequestServer_SiteBinding, Requests_NetworkError, request_server, request_server_control,
    request_server_control_client,
};

/// Starts a request that touches neither the cache nor the cookies of the UI process, and returns the network error
/// that it finishes with.
async fn fetch(
    client: &mut TestClient,
    request_id: u64,
    url: &str,
    network_isolation_key: HTTP_NetworkIsolationKey,
) -> Option<Requests_NetworkError> {
    client.post(request_server::messages::StartRequest {
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        network_isolation_key: Some(network_isolation_key),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        ..start_request(request_id, url)
    });
    client.wait_for_request_finished(request_id).await.network_error
}

async fn bind_to_site(service: &mut TestService, client: &TestClient, top_level_site: &str, frame_site: Option<&str>) {
    service
        .bind_client_to_site(client.id, top_level_site, frame_site, true, true)
        .await;
}

#[test]
fn bound_client_uses_only_the_network_isolation_keys_of_its_sites() {
    run_test(default_options(), async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Bound).await;
        let mut request_id = 0;

        // NB: Port 2 has no listener, so a request the client may make fails to connect, and one it may not make fails
        //     before that.
        let mut can_use_key = async |client: &mut TestClient, top_level_site: &str, frame_site: &str| {
            request_id += 1;
            let key = network_isolation_key(top_level_site, Some(frame_site));
            fetch(client, request_id, "http://localhost:2/", key).await == Some(Requests_NetworkError::UnableToConnect)
        };

        assert!(!can_use_key(&mut client, "https://a.example", "https://a.example").await);

        bind_to_site(&mut service, &client, "https://a.example", Some("https://a.example")).await;
        assert!(can_use_key(&mut client, "https://a.example", "https://a.example").await);

        // Neither another top-level site nor another frame site under the bound one is reachable.
        assert!(!can_use_key(&mut client, "https://b.example", "https://b.example").await);
        assert!(!can_use_key(&mut client, "https://b.example", "https://a.example").await);
        assert!(!can_use_key(&mut client, "https://a.example", "https://b.example").await);

        bind_to_site(&mut service, &client, "https://a.example", Some("https://b.example")).await;
        assert!(can_use_key(&mut client, "https://a.example", "https://b.example").await);
    });
}

#[test]
fn bound_client_claims_only_what_its_bindings_grant() {
    struct Claim {
        has_cross_site_ancestor: bool,
        is_same_site: bool,
        is_top_level_navigation: bool,
    }

    run_test(default_options(), async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Bound).await;
        let mut request_id = 0;

        // NB: The service asks the UI process for the cookies of a request with what is left of the claims of the
        //     client, which is how the UI process sees what the bindings of the client grant.
        let mut restrict = async |service: &mut TestService, client: &mut TestClient, frame_site: Option<&str>| {
            request_id += 1;
            client.post(request_server::messages::StartRequest {
                cache_mode: HTTP_CacheMode(CacheMode::NoStore),
                network_isolation_key: Some(network_isolation_key("https://a.example", frame_site)),
                same_site_context: HTTP_Cookie_SameSiteContext {
                    status: HTTP_Cookie_SameSiteStatus::SameSite,
                    is_top_level_navigation: true,
                    is_safe_method: false,
                },
                ..start_request(request_id, "http://localhost:2/")
            });

            let retrieve = service
                .wait_for(|message| match message {
                    request_server_control_client::Message::RetrieveHttpCookie(retrieve)
                        if retrieve.request_id == request_id =>
                    {
                        Some(retrieve)
                    }
                    _ => None,
                })
                .await;
            let claim = Claim {
                has_cross_site_ancestor: retrieve
                    .partition_context
                    .as_ref()
                    .expect("a request with a network isolation key has a partition")
                    .has_cross_site_ancestor,
                is_same_site: retrieve.same_site_context.status == HTTP_Cookie_SameSiteStatus::SameSite,
                is_top_level_navigation: retrieve.same_site_context.is_top_level_navigation,
            };

            service.post(request_server_control::messages::RetrievedHttpCookie {
                client_id: retrieve.client_id,
                request_id: retrieve.request_id,
                request_type: retrieve.request_type,
                cookie_request_id: retrieve.cookie_request_id,
                cookie: "".into(),
                authorization: None,
                authentication_entry_id: None,
            });
            client.wait_for_request_finished(request_id).await;
            claim
        };
        const FRAME_SITES: [Option<&str>; 2] = [Some("https://a.example"), None];

        // A process hosting only documents with a cross-site ancestor and a null site for cookies under the top-level
        // site claims neither, whether its document has the top-level site or an opaque origin.
        service
            .bind_client_to_site(client.id, "https://a.example", Some("https://a.example"), false, false)
            .await;
        service
            .bind_client_to_site(client.id, "https://a.example", None, false, false)
            .await;
        for frame_site in FRAME_SITES {
            let claim = restrict(&mut service, &mut client, frame_site).await;
            assert!(claim.has_cross_site_ancestor);
            assert!(!claim.is_same_site);
            assert!(!claim.is_top_level_navigation);
        }

        // A sandboxed frame of the top-level site has a cross-site ancestor, but makes same-site requests.
        service
            .bind_client_to_site(client.id, "https://a.example", None, false, true)
            .await;
        for frame_site in FRAME_SITES {
            let claim = restrict(&mut service, &mut client, frame_site).await;
            assert!(claim.has_cross_site_ancestor);
            assert!(claim.is_same_site);
            assert!(claim.is_top_level_navigation);
        }

        // Once it hosts a document under the top-level site without a cross-site ancestor, its claims stand.
        service
            .bind_client_to_site(client.id, "https://a.example", Some("https://a.example"), true, true)
            .await;
        for frame_site in FRAME_SITES {
            let claim = restrict(&mut service, &mut client, frame_site).await;
            assert!(!claim.has_cross_site_ancestor);
            assert!(claim.is_same_site);
            assert!(claim.is_top_level_navigation);
        }
    });
}

#[test]
fn bound_client_requests_only_for_its_sites() {
    run_test(default_options(), async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Bound).await;
        bind_to_site(&mut service, &client, "http://localhost", Some("http://localhost")).await;

        // NB: Port 2 has no listener. Port 1 would fail the bad-port check before reaching the network.
        let key = network_isolation_key("http://localhost", Some("http://localhost"));
        assert_eq!(
            fetch(&mut client, 1, "http://localhost:2/", key).await,
            Some(Requests_NetworkError::UnableToConnect)
        );

        // A subresource request for a site the client is not bound to is refused.
        let key = network_isolation_key("https://b.example", Some("https://c.example"));
        assert_eq!(
            fetch(&mut client, 2, "http://localhost:2/", key).await,
            Some(Requests_NetworkError::Unknown)
        );

        // Neither a cross-site navigation request nor a child navigable's navigation request for the site of its URL
        // may be made outside the bound keys, as the UI process makes navigation requests.
        let key = HTTP_NetworkIsolationKey {
            is_cross_site_main_frame_navigation: true,
            ..network_isolation_key("http://127.0.0.1", Some("http://127.0.0.1"))
        };
        assert_eq!(
            fetch(&mut client, 3, "http://127.0.0.1:2/", key).await,
            Some(Requests_NetworkError::Unknown)
        );
        let key = HTTP_NetworkIsolationKey {
            is_subframe_document: true,
            ..network_isolation_key("http://localhost", Some("http://127.0.0.1"))
        };
        assert_eq!(
            fetch(&mut client, 4, "http://127.0.0.1:2/", key).await,
            Some(Requests_NetworkError::Unknown)
        );
    });
}

#[test]
fn site_of_a_request_server_arrives_before_any_client() {
    run_test(default_options(), async |mut service| {
        service.post(request_server_control::messages::SetTopLevelSite {
            top_level_site: "http://localhost".into(),
        });

        let mut client = service.connect_client(RequestServer_SiteBinding::Bound).await;
        bind_to_site(&mut service, &client, "http://localhost", Some("http://localhost")).await;
        bind_to_site(&mut service, &client, "http://127.0.0.1", Some("http://127.0.0.1")).await;

        // NB: Port 2 has no listener, so a request the client may make fails to connect, and one it may not make fails
        //     before that.
        let key = network_isolation_key("http://localhost", Some("http://localhost"));
        assert_eq!(
            fetch(&mut client, 1, "http://localhost:2/", key.clone()).await,
            Some(Requests_NetworkError::UnableToConnect)
        );

        // A site's RequestServer makes no requests under another top-level site, even for a client bound to that site.
        let other_key = network_isolation_key("http://127.0.0.1", Some("http://127.0.0.1"));
        assert_eq!(
            fetch(&mut client, 2, "http://127.0.0.1:2/", other_key.clone()).await,
            Some(Requests_NetworkError::Unknown)
        );

        // And the site can't change once it's set.
        service.post(request_server_control::messages::SetTopLevelSite {
            top_level_site: "http://127.0.0.1".into(),
        });
        service.wait_until_closed().await;
        assert_eq!(
            fetch(&mut client, 3, "http://localhost:2/", key).await,
            Some(Requests_NetworkError::UnableToConnect)
        );
        assert_eq!(
            fetch(&mut client, 4, "http://127.0.0.1:2/", other_key).await,
            Some(Requests_NetworkError::Unknown)
        );
    });
}

#[test]
fn site_of_a_request_server_is_refused_after_a_client_connects() {
    run_test(default_options(), async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Bound).await;
        bind_to_site(&mut service, &client, "http://localhost", Some("http://localhost")).await;
        bind_to_site(&mut service, &client, "http://127.0.0.1", Some("http://127.0.0.1")).await;

        service.post(request_server_control::messages::SetTopLevelSite {
            top_level_site: "http://localhost".into(),
        });
        service.wait_until_closed().await;

        // The process serves no site in particular, so the client still makes requests under each site that it is
        // bound to.
        let key = network_isolation_key("http://localhost", Some("http://localhost"));
        assert_eq!(
            fetch(&mut client, 1, "http://localhost:2/", key).await,
            Some(Requests_NetworkError::UnableToConnect)
        );
        let key = network_isolation_key("http://127.0.0.1", Some("http://127.0.0.1"));
        assert_eq!(
            fetch(&mut client, 2, "http://127.0.0.1:2/", key).await,
            Some(Requests_NetworkError::UnableToConnect)
        );
    });
}
