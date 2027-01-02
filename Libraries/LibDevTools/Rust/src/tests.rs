/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What sessions do for every actor, tried out with an actor that does as it is told.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libcore_rust::test_support::ManuallyPumpedEventLoop;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, weak_callback};
use crate::actors::root::RootActor;
use crate::actors::tab::TabActor;
use crate::fake_host::{FakeHost, RecordingSink, TAB, TestBench, TestClient};
use crate::host::dom::NodeIdentifier;
use crate::host::network::{NetworkEvent, RequestTimingInfo};
use crate::host::storage::{Cookie, StorageEndpoint};
use crate::host::{HostCall, HostRequest, HostTopic, InspectedTab, Subscription};
use crate::packet::{Limits, frame};
use crate::reply::{Reply, Request, error};
use crate::scope::Scope;
use crate::server::Server;
use crate::session::CloseReason;

const LIMITS: Limits = Limits {
    incoming_packet_size: 1000,
    outgoing_packet_size: 4000,
    unacknowledged_size: 8000,
};

struct TestActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    held_replies: RefCell<Vec<Reply>>,
    subscription: RefCell<Option<Subscription>>,
    closed_count: Rc<Cell<usize>>,
}

impl TestActor {
    fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        parent.register_child("test", |context| Self {
            context,
            tab: tab.clone(),
            held_replies: RefCell::default(),
            subscription: RefCell::default(),
            closed_count: Rc::default(),
        })
    }

    fn name(&self) -> String {
        self.context.name().to_owned()
    }
}

impl Actor for TestActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "echo" => {
                let Some(value) = reply.required::<&Value>(&data, "value") else {
                    return;
                };
                reply.send(json!({ "value": value }));
            }
            "hold" => self.held_replies.borrow_mut().push(reply),
            "release" => {
                let held_reply = self.held_replies.borrow_mut().pop().unwrap();
                held_reply.send(json!({ "released": true }));
                reply.done();
            }
            "drop" => drop(reply),
            "silent" => reply.none(),
            "html" => self
                .tab
                .get_dom_node_outer_html(7, reply.with(|html| json!({ "value": html }))),
            "pick" => {
                let subscription = self.tab.start_node_picker(weak_callback(&self, |actor, event| {
                    actor.context.emit(json!({ "type": "picker", "event": event }));
                }));
                self.subscription.replace(Some(subscription));
                reply.done();
            }
            "large" => {
                let text = "x".repeat(LIMITS.outgoing_packet_size);
                self.context.emit(json!({ "text": &*text }));
                reply.send(json!({ "text": text }));
            }
            "flood" => {
                for _ in 0..3 {
                    self.context
                        .emit(json!({ "text": "x".repeat(LIMITS.outgoing_packet_size - 100) }));
                }
                reply.done();
            }
            "unregister" => {
                self.context.unregister();
                self.held_replies.borrow_mut().push(reply);
            }
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        self.closed_count.update(|count| count + 1);
        self.tab.highlight_dom_node(NodeIdentifier {
            id: 1,
            pseudo_element: None,
        });
        self.tab.clear_highlighted_dom_node();
    }
}

fn open_with_actor(bench: &TestBench, scope: Scope) -> (TestClient, Rc<TestActor>) {
    let client = bench.open(scope);
    let tab = client.inspected_tab(TAB);
    let actor = TestActor::register(&client.context(), &tab);
    (client, actor)
}

#[test]
fn replies_go_out_in_the_order_of_the_requests() {
    let bench = TestBench::new();
    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    let to = actor.name();
    client.send(&json!({ "to": to, "type": "html" }));
    client.send(&json!({ "to": to, "type": "echo", "value": 1 }));
    actor.context.emit(json!({ "type": "event" }));
    client.send(&json!({ "to": to, "type": "silent" }));
    client.send(&json!({ "to": to, "type": "echo", "value": 2 }));
    assert_eq!(client.take_packets(), Vec::<Value>::new());
    // Another actor does not wait for this one.
    assert_eq!(
        client.request(json!({ "to": "root", "type": "connect" })),
        json!({ "from": "root" })
    );

    bench.complete(HostRequest::GetDomNodeOuterHtml, Ok(json!("<p>")));
    assert_eq!(
        client.take_packets(),
        [
            json!({ "value": "<p>", "from": to }),
            json!({ "value": 1, "from": to }),
            json!({ "type": "event", "from": to }),
            json!({ "value": 2, "from": to }),
        ]
    );
}

#[test]
fn from_is_the_last_member() {
    let bench = TestBench::new();
    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    let reply = client.request(json!({ "to": actor.name(), "type": "echo", "value": 1 }));
    assert_eq!(reply.to_string(), format!(r#"{{"value":1,"from":"{}"}}"#, actor.name()));
}

#[test]
fn every_request_gets_a_reply() {
    let bench = TestBench::new();
    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    let to = actor.name();
    let request = |kind: &str| client.request(json!({ "to": to, "type": kind }));
    assert_eq!(request("drop")["error"], error::UNKNOWN_ERROR);
    assert_eq!(
        request("echo"),
        json!({ "error": "missingParameter", "message": "Missing parameter: 'value'", "from": to })
    );
    assert_eq!(
        request("nonsense"),
        json!({
            "error": "unrecognizedPacketType",
            "message": "Unrecognized packet type: 'nonsense'",
            "from": to,
        })
    );
    bench
        .host
        .set_answer(HostRequest::GetDomNodeOuterHtml, Err("No such node"));
    assert_eq!(
        request("html"),
        json!({ "error": "unknownError", "message": "No such node", "from": to })
    );
    bench.host.set_answer(HostRequest::GetDomNodeOuterHtml, Ok(json!(3)));
    assert_eq!(request("html")["error"], error::UNKNOWN_ERROR);
}

#[test]
fn packets_without_an_actor_or_a_type() {
    let bench = TestBench::new();
    let client = bench.open(Scope::AllTabs);
    assert_eq!(
        client.request(json!({ "type": "connect" })),
        json!({ "error": "missingParameter", "message": "Missing parameter: 'to'", "from": "root" })
    );
    assert_eq!(
        client.request(json!({ "to": "root" })),
        json!({ "error": "missingParameter", "message": "Missing parameter: 'type'", "from": "root" })
    );
    assert_eq!(
        client.request(json!({ "to": "nobody", "type": "connect" })),
        json!({ "from": "nobody", "error": "unknownActor", "message": "Unknown actor: 'nobody'" })
    );
    client.send(&json!([1]));
    assert_eq!(client.take_packets(), Vec::<Value>::new());
    assert_eq!(client.close_reason(), None);
}

#[test]
fn invalid_packets_end_the_session() {
    let bench = TestBench::with_limits(LIMITS);
    for packet in [
        "{",
        "",
        &("[".repeat(200) + &"]".repeat(200)),
        &" ".repeat(LIMITS.incoming_packet_size + 1),
    ] {
        let client = bench.open(Scope::AllTabs);
        bench.server.receive(client.id(), packet);
        bench.pump();
        assert_eq!(client.close_reason(), Some(CloseReason::InvalidPacket));
    }
}

#[test]
fn a_stream_has_packets_in_any_pieces() {
    let bench = TestBench::new();
    let client = bench.open(Scope::AllTabs);
    let stream = frame(r#"{"to":"root","type":"connect"}"#).repeat(2);
    for piece in stream.as_bytes().chunks(7) {
        bench.server.receive_bytes(client.id(), piece);
    }
    bench.pump();
    assert_eq!(client.take_packets().len(), 2);
    bench.server.receive_bytes(client.id(), b"x:");
    assert_eq!(client.close_reason(), Some(CloseReason::InvalidPacket));
    bench.server.receive_bytes(client.id(), stream.as_bytes());
}

#[test]
fn a_packet_that_is_too_large_is_not_sent() {
    let bench = TestBench::with_limits(LIMITS);
    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    let reply = client.request(json!({ "to": actor.name(), "type": "large" }));
    assert_eq!(reply["error"], error::UNKNOWN_ERROR);
    assert_eq!(client.close_reason(), None);
}

#[test]
fn a_client_that_does_not_receive_is_cut_off() {
    let bench = TestBench::with_limits(LIMITS);
    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    client.send(&json!({ "to": actor.name(), "type": "flood" }));
    assert_eq!(client.close_reason(), Some(CloseReason::TooMuchData));

    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    // The greeting and the tab.
    let mut received = 2;
    for _ in 0..3 {
        actor
            .context
            .emit(json!({ "text": "x".repeat(LIMITS.outgoing_packet_size - 100) }));
        received += 1;
        bench.server.packets_received(client.id(), received);
    }
    assert_eq!(client.close_reason(), None);
    // A client cannot receive packets in advance.
    bench.server.packets_received(client.id(), u64::MAX);
    client.send(&json!({ "to": actor.name(), "type": "flood" }));
    assert_eq!(client.close_reason(), Some(CloseReason::TooMuchData));
}

#[test]
fn one_session_at_a_time_inspects_a_tab() {
    let bench = TestBench::new();
    bench.host.add_tab(2, "https://other.example/");
    let first = bench.open(Scope::AllTabs);
    let second = bench.open(Scope::OneTab(TAB));
    first.watcher_actor(TAB);
    first.watcher_actor(2);
    assert_eq!(bench.server.claiming_session(TAB), Some(first.id()));
    let tab = second.tab_actor(TAB);
    let refused = second.request(json!({ "to": tab, "type": "getWatcher" }));
    assert_eq!(refused["error"], error::TAB_IN_USE);

    bench.server.take_over(TAB);
    assert_eq!(first.close_reason(), Some(CloseReason::TakenOver));
    assert_eq!(bench.server.claiming_session(TAB), None);
    assert_eq!(bench.server.claiming_session(2), None);
    second.watcher_actor(TAB);
    assert_eq!(bench.server.claiming_session(TAB), Some(second.id()));
    second.close();
    assert_eq!(bench.server.claiming_session(TAB), None);
    bench.server.take_over(TAB);
}

#[test]
fn a_closed_tab_takes_its_actors_along() {
    let bench = TestBench::new();
    let all_tabs = bench.open(Scope::AllTabs);
    let watcher = all_tabs.watcher_actor(TAB);
    let one_tab = bench.open(Scope::OneTab(TAB));
    bench.server.view_closed(TAB);
    assert_eq!(one_tab.close_reason(), Some(CloseReason::TabClosed));
    assert_eq!(all_tabs.close_reason(), None);
    assert!(!bench.server.has_actor(all_tabs.id(), &watcher));
    assert_eq!(bench.server.claiming_session(TAB), None);
}

#[test]
fn a_session_for_one_tab_ends_at_a_page_of_the_browser() {
    let bench = TestBench::new();
    bench
        .host
        .set_answer(HostRequest::GetDomNodeOuterHtml, Ok(json!("<p>")));
    let html = |client: &TestClient, actor: &TestActor| {
        client.send(&json!({ "to": actor.name(), "type": "html" }));
        client.take_packets()
    };
    let (limited, limited_actor) = open_with_actor(&bench, Scope::OneTab(TAB));
    let (unlimited, unlimited_actor) = open_with_actor(&bench, Scope::AllTabs);
    // Any page of the web is as good as another.
    bench.host.set_target_process(TAB, 101, false);
    assert_eq!(html(&limited, &limited_actor)[0]["value"], "<p>");

    bench.host.set_target_process(TAB, 102, true);
    bench.host.take_requests();
    assert_eq!(html(&limited, &limited_actor), Vec::<Value>::new());
    assert_eq!(limited.close_reason(), Some(CloseReason::TargetBecamePrivileged));
    assert_eq!(bench.host.take_requests(), []);
    assert_eq!(html(&unlimited, &unlimited_actor)[0]["value"], "<p>");
}

#[test]
fn nothing_of_a_page_of_the_browser_reaches_a_session_for_one_tab() {
    let bench = TestBench::new();

    let (client, actor) = open_with_actor(&bench, Scope::OneTab(TAB));
    client.send(&json!({ "to": actor.name(), "type": "html" }));
    bench.host.set_target_process(TAB, 102, true);
    bench.complete(HostRequest::GetDomNodeOuterHtml, Ok(json!("<p>")));
    assert_eq!(client.take_packets(), Vec::<Value>::new());
    assert_eq!(client.close_reason(), Some(CloseReason::TargetBecamePrivileged));

    bench.host.set_target_process(TAB, 103, false);
    let (client, actor) = open_with_actor(&bench, Scope::OneTab(TAB));
    client.request(json!({ "to": actor.name(), "type": "pick" }));
    bench.host.set_target_process(TAB, 102, true);
    bench.event(HostTopic::NodePicker, &json!({ "type": "hovered", "nodeId": 3 }), &[]);
    assert_eq!(client.take_packets(), Vec::<Value>::new());
    assert_eq!(client.close_reason(), Some(CloseReason::TargetBecamePrivileged));
    assert_eq!(bench.host.subscription_count(), 0);
}

#[test]
fn a_page_of_the_browser_can_be_inspected_from_the_start() {
    let bench = TestBench::new();
    bench
        .host
        .set_answer(HostRequest::GetDomNodeOuterHtml, Ok(json!("<p>")));
    bench.host.set_target_process(TAB, 102, true);
    let (client, actor) = open_with_actor(&bench, Scope::OneTab(TAB));
    let request = json!({ "to": actor.name(), "type": "html" });
    assert_eq!(client.request(request.clone())["value"], "<p>");
    // From a page of the web, the way back is closed.
    bench.host.set_target_process(TAB, 103, false);
    assert_eq!(client.request(request.clone())["value"], "<p>");
    bench.host.set_target_process(TAB, 102, true);
    client.send(&request);
    assert_eq!(client.close_reason(), Some(CloseReason::TargetBecamePrivileged));
}

#[test]
fn a_tab_that_nothing_runs_gives_errors() {
    let bench = TestBench::new();
    let (client, actor) = open_with_actor(&bench, Scope::OneTab(TAB));
    bench.host.target_processes.borrow_mut().insert(TAB, None);
    let reply = client.request(json!({ "to": actor.name(), "type": "html" }));
    assert_eq!(reply["message"], "The tab is not available");
    assert_eq!(client.close_reason(), None);
}

#[test]
fn subscriptions_end_with_their_owner() {
    let bench = TestBench::new();
    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    let to = actor.name();
    client.request(json!({ "to": to, "type": "pick" }));
    bench.event(HostTopic::NodePicker, &json!({ "type": "picked", "nodeId": 3 }), &[]);
    bench.event(HostTopic::NodePicker, &json!({ "type": "nonsense" }), &[]);
    assert_eq!(
        client.take_packets(),
        [json!({ "type": "picker", "event": { "type": "picked", "nodeId": 3 }, "from": to })]
    );
    actor.subscription.replace(None);
    assert!(!bench.host.is_subscribed(HostTopic::NodePicker));

    client.request(json!({ "to": to, "type": "pick" }));
    client.close();
    assert_eq!(bench.host.subscription_count(), 0);
}

#[test]
fn closing_a_session_cleans_up_once() {
    let bench = TestBench::new();
    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    let to = actor.name();
    client.send(&json!({ "to": to, "type": "html" }));
    client.send(&json!({ "to": to, "type": "hold" }));
    bench.host.take_calls();
    client.close();
    client.close();
    assert_eq!(client.close_reason(), Some(CloseReason::ClientClosed));
    assert_eq!(actor.closed_count.get(), 1);
    // The actor highlights a node as it closes, which comes too late, and takes the highlight back, which does not.
    assert_eq!(
        bench.host.take_calls(),
        [(HostCall::ClearHighlightedDomNode, TAB, json!({}))]
    );
    bench.complete(HostRequest::GetDomNodeOuterHtml, Ok(json!("<p>")));
    client.send(&json!({ "to": "root", "type": "connect" }));
    actor.context.emit(json!({ "type": "event" }));
    actor.held_replies.take();
    assert_eq!(client.take_packets(), Vec::<Value>::new());
}

#[test]
fn an_actor_that_leaves_settles_what_it_owes() {
    let bench = TestBench::new();
    let (client, actor) = open_with_actor(&bench, Scope::AllTabs);
    let child = TestActor::register(&actor.context, &actor.tab);
    let adopted = TestActor::register(&actor.context, &actor.tab);
    client.context().adopt(&adopted.context);
    let to = actor.name();
    client.send(&json!({ "to": to, "type": "hold" }));
    client.send(&json!({ "to": to, "type": "echo", "value": 1 }));
    client.send(&json!({ "to": to, "type": "unregister" }));
    let unknown_actor = json!({
        "from": to, "error": "unknownActor", "message": format!("Unknown actor: '{to}'"),
    });
    assert_eq!(
        client.take_packets(),
        [
            unknown_actor.clone(),
            json!({ "value": 1, "from": to }),
            unknown_actor.clone()
        ]
    );
    assert_eq!(client.request(json!({ "to": to, "type": "echo" })), unknown_actor);
    let has_actor = |actor: &TestActor| bench.server.has_actor(client.id(), actor.context.name());
    assert!(!has_actor(&child));
    assert!(has_actor(&adopted));
    assert_eq!(child.closed_count.get(), 1);

    // A child of an actor that has left does not get into the registry.
    let late_child = TestActor::register(&actor.context, &actor.tab);
    assert!(!has_actor(&late_child));
    actor.held_replies.take();
    assert_eq!(client.take_packets(), Vec::<Value>::new());
}

#[test]
fn a_host_that_answers_at_once_does_not_get_ahead() {
    let bench = TestBench::new();
    bench
        .host
        .set_answer(HostRequest::GetDomNodeOuterHtml, Ok(json!("<p>")));
    let (_client, actor) = open_with_actor(&bench, Scope::AllTabs);
    let order = Rc::new(RefCell::new(Vec::new()));
    let task_order = order.clone();
    let task_actor = actor.clone();
    actor.context.defer(move || {
        let answer_order = task_order.clone();
        task_actor
            .tab
            .get_dom_node_outer_html(1, move |html| answer_order.borrow_mut().push(html.unwrap()));
        task_order.borrow_mut().push("asked".to_owned());
    });
    bench.pump();
    assert_eq!(*order.borrow(), ["asked", "<p>"]);
}

#[test]
fn dropping_the_server_ends_all_sessions() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let server = Server::new(Rc::new(FakeHost::default()), event_loop.handle(), LIMITS);
    let sink = Rc::new(RecordingSink::default());
    let session = server.open_session(Scope::AllTabs, Box::new(sink.clone()));
    server.receive(session, r#"{"to":"root","type":"connect"}"#);
    drop(server);
    assert_eq!(sink.close_reason(), Some(CloseReason::ServerClosed));
    event_loop.pump();
}

#[test]
fn dropping_the_server_from_a_task_calls_nobody_any_more() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let host = Rc::new(FakeHost::default());
    host.add_tab(TAB, "https://example.com/");
    let server = Server::new(host.clone(), event_loop.handle(), LIMITS);
    let sink = Rc::new(RecordingSink::default());
    let session = server.open_session(Scope::AllTabs, Box::new(sink.clone()));
    let root = server.session(session).unwrap().actor::<RootActor>("root").unwrap();
    let tab = TabActor::register(root.context(), host.tabs.borrow()[0].clone());
    let actor = TestActor::register(root.context(), tab.tab());
    actor.context.defer(move || drop(server));
    event_loop.pump();
    assert_eq!(actor.closed_count.get(), 1);
    assert_eq!(host.take_calls(), []);
    assert_eq!(sink.close_reason(), None);
}

fn cookie(name: &str, domain: &str, host_only: bool) -> Value {
    json!({
        "name": name,
        "value": "1",
        "sameSite": "Lax",
        "creationTime": 1_700_000_000_123_456_789_i64,
        "lastAccessTime": 0,
        "expiryTime": i64::MAX,
        "domain": domain,
        "path": "/",
        "secure": false,
        "httpOnly": true,
        "hostOnly": host_only,
        "persistent": true,
        "partitionKey": "",
    })
}

#[test]
fn only_cookies_of_the_tab_are_in_reach() {
    let bench = TestBench::new();
    bench.host.set_url(TAB, "https://www.example.com/page");
    let own = cookie("own", "www.example.com", true);
    let shared = cookie("shared", "example.com", false);
    let all = [
        own.clone(),
        shared.clone(),
        cookie("parent", "example.com", true),
        cookie("sibling", "mail.example.com", true),
        cookie("other", "other.example", false),
    ];
    bench.host.set_call_result(HostCall::Cookies, Ok(json!(all)));
    let client = bench.open(Scope::OneTab(TAB));
    let tab = client.inspected_tab(TAB);
    let cookies = tab.cookies();
    assert_eq!(json!(cookies), json!([own, shared]));

    let parse = |cookie: &Value| serde_json::from_value::<Cookie>(cookie.clone()).unwrap();
    let [own, .., other] = all.each_ref().map(parse);
    bench.host.take_calls();
    assert!(tab.set_cookie(None, &other).is_err());
    assert!(tab.set_cookie(Some(&other), &own).is_err());
    assert!(tab.set_cookie(Some(&own), &other).is_err());
    tab.delete_cookies(vec![other.clone()]);
    assert_eq!(bench.host.take_calls(), []);
    assert_eq!(tab.set_cookie(None, &own), Ok(()));
    tab.delete_cookies(vec![other, own.clone()]);
    assert_eq!(
        bench.host.take_calls(),
        [
            (HostCall::SetCookie, TAB, json!({ "oldCookie": null, "cookie": own })),
            (HostCall::DeleteCookies, TAB, json!({ "cookies": [own] })),
        ]
    );

    let changes = Rc::new(RefCell::new(Vec::new()));
    let seen_changes = changes.clone();
    let _subscription =
        tab.listen_for_host_cookie_changes(move |cookies| seen_changes.borrow_mut().push(json!(cookies)));
    bench.event(HostTopic::HostCookieChanges, &json!(all), &[]);
    assert_eq!(*changes.borrow(), [json!([all[0], all[1]])]);

    // The host that counts is that of the page that the tab shows now.
    bench.host.set_url(TAB, "https://other.example/");
    assert_eq!(tab.cookies().len(), 1);
    bench.host.set_url(TAB, "data:text/html,a");
    assert_eq!(tab.cookies(), []);
}

#[test]
fn only_storage_of_the_tab_can_change() {
    let bench = TestBench::new();
    bench.host.set_call_result(HostCall::SetStorageItem, Ok(json!("old")));
    let client = bench.open(Scope::AllTabs);
    let tab = client.inspected_tab(TAB);
    let endpoint = StorageEndpoint::LocalStorage;
    bench.host.take_calls();
    let refused = "Storage host is not available";
    let other = "https://other.example";
    assert_eq!(tab.set_storage_item(endpoint, other, "a", "b").unwrap_err(), refused);
    assert_eq!(tab.remove_storage_item(endpoint, other, "a").unwrap_err(), refused);
    assert_eq!(tab.clear_storage(endpoint, other).unwrap_err(), refused);
    assert_eq!(bench.host.take_calls(), []);
    let own = "https://example.com";
    assert_eq!(
        tab.set_storage_item(endpoint, own, "a", "b"),
        Ok(Some("old".to_owned()))
    );
    assert_eq!(tab.remove_storage_item(endpoint, own, "a"), Ok(None));
    assert_eq!(tab.clear_storage(endpoint, own), Ok(()));
    assert_eq!(
        bench.host.take_calls()[0],
        (
            HostCall::SetStorageItem,
            TAB,
            json!({ "endpoint": "localStorage", "host": own, "key": "a", "value": "b" })
        )
    );
}

#[test]
fn bodies_come_beside_network_events() {
    let bench = TestBench::new();
    let client = bench.open(Scope::AllTabs);
    let tab = client.inspected_tab(TAB);
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen_events = events.clone();
    let _subscription = tab.listen_for_network_events(move |event| seen_events.borrow_mut().push(event));
    let body = json!({ "type": "responseBodyReceived", "requestId": 4 });
    bench.event(HostTopic::NetworkEvents, &body, &[0, 255]);
    let finished = json!({
        "type": "requestFinished",
        "requestId": 4,
        "bodySize": 2,
        "timingInfo": RequestTimingInfo::default(),
        "failureReason": null,
        "blockedReason": 0,
    });
    bench.event(HostTopic::NetworkEvents, &finished, &[]);
    let events = events.borrow();
    assert!(matches!(&events[0], NetworkEvent::ResponseBodyReceived(body) if body.data == [0, 255]));
    assert_eq!(json!(events[1]), finished);
}
