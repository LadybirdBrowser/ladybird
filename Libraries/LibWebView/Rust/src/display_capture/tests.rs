/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

const RENDERER: u64 = 10;
const OTHER_RENDERER: u64 = 20;
const PAGE: u64 = 100;
const OTHER_PAGE: u64 = 200;
const TAB: u64 = 1000;
const OTHER_TAB: u64 = 2000;
const DOCUMENT: DocumentId = DocumentId {
    namespace_id: 1,
    local_id: 1,
};
const OTHER_DOCUMENT: DocumentId = DocumentId {
    namespace_id: 1,
    local_id: 2,
};
const BOTH_KINDS: SurfaceKinds = SurfaceKinds {
    monitors: true,
    windows: true,
};

fn document(id: DocumentId, tab: u64) -> AskingDocument {
    AskingDocument {
        id,
        tab,
        is_allowed_by_permissions_policy: true,
        is_secure_context: true,
        tab_has_user_attention: true,
        page_has_transient_user_activation: true,
    }
}

fn request(renderer: u64, page: u64, request_id: u64, document: Option<AskingDocument>) -> Request {
    Request {
        renderer,
        page,
        request_id,
        document,
        surface_kinds: BOTH_KINDS,
        show_cursor: true,
        picker: SourcePicker::Server,
    }
}

fn request_through_browser_picker(
    renderer: u64,
    page: u64,
    request_id: u64,
    document: Option<AskingDocument>,
) -> Request {
    Request {
        picker: SourcePicker::Browser,
        ..request(renderer, page, request_id, document)
    }
}

fn chosen_window() -> Choice {
    Choice {
        kind: SurfaceKind::Window,
        native_handle: Some(0x1234),
        label: "Notes".to_string(),
        shows_cursor: None,
    }
}

fn use_chosen_window(renderer: u64, session: u64) -> Command {
    Command::UseChosenSource {
        renderer,
        session,
        kind: SurfaceKind::Window,
        native_handle: Some(0x1234),
        label: "Notes".to_string(),
    }
}

fn release_chosen_source(session: u64) -> Command {
    Command::ReleaseChosenSource { session }
}

fn monitor() -> Source {
    Source {
        kind: SurfaceKind::Monitor,
        label: "Built-in display".to_string(),
    }
}

fn window() -> Source {
    Source {
        kind: SurfaceKind::Window,
        label: "Notes".to_string(),
    }
}

fn start_selection(renderer: u64, session: u64) -> Command {
    Command::StartSelection {
        renderer,
        session,
        surface_kinds: BOTH_KINDS,
    }
}

fn deny(renderer: u64, page: u64, request_id: u64, denial: Denial) -> Command {
    Command::Deny {
        renderer,
        page,
        request_id,
        denial,
    }
}

fn grant(renderer: u64, page: u64, request_id: u64, session: u64, kind: SurfaceKind) -> Command {
    Command::Grant {
        renderer,
        page,
        request_id,
        session,
        kind,
        shows_cursor: true,
    }
}

/// A machine whose renderer was granted a session of the source for its page's document in the tab, which is the
/// session's ID.
fn granted_session(machine: &mut DisplayCapture, request_id: u64, document_id: DocumentId, tab: u64) -> u64 {
    let commands = machine
        .request(request(RENDERER, PAGE, request_id, Some(document(document_id, tab))))
        .unwrap();
    let [Command::StartSelection { session, .. }] = commands[..] else {
        panic!("expected a selection to start, got {commands:?}");
    };
    assert_eq!(
        machine.source_selected(RENDERER, session, monitor()),
        vec![
            grant(RENDERER, PAGE, request_id, session, SurfaceKind::Monitor),
            Command::TabSharingChanged { tab },
        ]
    );
    session
}

fn shared_by(machine: &DisplayCapture, tab: u64) -> Vec<(u64, Source)> {
    machine
        .shared_by(tab)
        .map(|(session, source)| (session, source.clone()))
        .collect()
}

fn live_sessions(machine: &DisplayCapture, renderer: u64, page: u64) -> Vec<u64> {
    machine.live_sessions_of_page(renderer, page).collect()
}

#[test]
fn a_request_for_no_kind_of_surface_is_misbehaviour() {
    let mut machine = DisplayCapture::new();
    let mut request = request(RENDERER, PAGE, 1, Some(document(DOCUMENT, TAB)));
    request.surface_kinds = SurfaceKinds {
        monitors: false,
        windows: false,
    };
    assert!(machine.request(request).is_err());
    assert!(!machine.is_selecting());
}

#[test]
fn a_request_without_a_document_of_a_tab_is_not_allowed() {
    let mut machine = DisplayCapture::new();
    assert_eq!(
        machine.request(request(RENDERER, PAGE, 7, None)),
        Ok(vec![deny(RENDERER, PAGE, 7, Denial::NotAllowed)])
    );
    assert!(!machine.is_selecting());
}

#[test]
fn a_document_that_policy_context_or_attention_keeps_from_capturing_is_not_allowed() {
    let refusals: [fn(&mut AskingDocument); 3] = [
        |document| document.is_allowed_by_permissions_policy = false,
        |document| document.is_secure_context = false,
        |document| document.tab_has_user_attention = false,
    ];
    for refuse in refusals {
        let mut machine = DisplayCapture::new();
        let mut asking_document = document(DOCUMENT, TAB);
        refuse(&mut asking_document);
        assert_eq!(
            machine.request(request(RENDERER, PAGE, 3, Some(asking_document))),
            Ok(vec![deny(RENDERER, PAGE, 3, Denial::NotAllowed)])
        );
        assert!(!machine.is_selecting());
    }
}

#[test]
fn a_page_that_asks_without_transient_user_activation_is_not_allowed() {
    let mut machine = DisplayCapture::new();
    let mut asking_document = document(DOCUMENT, TAB);
    asking_document.page_has_transient_user_activation = false;
    assert_eq!(
        machine.request(request(RENDERER, PAGE, 5, Some(asking_document))),
        Ok(vec![deny(RENDERER, PAGE, 5, Denial::NotAllowed)])
    );
    assert!(!machine.is_selecting());
}

#[test]
fn a_request_starts_a_selection_with_the_kinds_it_offers() {
    let mut machine = DisplayCapture::new();
    let mut windows_only = request(RENDERER, PAGE, 1, Some(document(DOCUMENT, TAB)));
    windows_only.surface_kinds = SurfaceKinds {
        monitors: false,
        windows: true,
    };
    assert_eq!(
        machine.request(windows_only),
        Ok(vec![Command::StartSelection {
            renderer: RENDERER,
            session: 1,
            surface_kinds: windows_only.surface_kinds,
        }])
    );
    assert!(machine.is_selecting());
    assert_eq!(shared_by(&machine, TAB), vec![]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), Vec::<u64>::new());
}

#[test]
fn a_selected_source_is_granted_and_shared_by_the_tab() {
    let mut machine = DisplayCapture::new();
    assert_eq!(
        machine.request(request(RENDERER, PAGE, 4, Some(document(DOCUMENT, TAB)))),
        Ok(vec![start_selection(RENDERER, 1)])
    );
    assert_eq!(
        machine.source_selected(RENDERER, 1, window()),
        vec![
            grant(RENDERER, PAGE, 4, 1, SurfaceKind::Window),
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    assert!(!machine.is_selecting());
    assert_eq!(shared_by(&machine, TAB), vec![(1, window())]);
    assert_eq!(shared_by(&machine, OTHER_TAB), vec![]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), vec![1]);
    assert_eq!(live_sessions(&machine, RENDERER, OTHER_PAGE), Vec::<u64>::new());
}

#[test]
fn a_second_request_anywhere_while_one_selects_is_denied() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request(RENDERER, PAGE, 1, Some(document(DOCUMENT, TAB))))
        .unwrap();
    assert_eq!(
        machine.request(request(RENDERER, PAGE, 2, Some(document(DOCUMENT, TAB)))),
        Ok(vec![deny(RENDERER, PAGE, 2, Denial::AnotherRequestPending)])
    );
    assert_eq!(
        machine.request(request(
            OTHER_RENDERER,
            OTHER_PAGE,
            1,
            Some(document(OTHER_DOCUMENT, OTHER_TAB))
        )),
        Ok(vec![deny(OTHER_RENDERER, OTHER_PAGE, 1, Denial::AnotherRequestPending)])
    );

    // A document that may not capture hears as much, whatever else is under way.
    let mut hidden = document(OTHER_DOCUMENT, OTHER_TAB);
    hidden.tab_has_user_attention = false;
    assert_eq!(
        machine.request(request(OTHER_RENDERER, OTHER_PAGE, 2, Some(hidden))),
        Ok(vec![deny(OTHER_RENDERER, OTHER_PAGE, 2, Denial::NotAllowed)])
    );
}

#[test]
fn a_failed_selection_is_denied_for_its_reason_and_lets_the_next_request_start() {
    let cases = [
        (SelectionFailure::CancelledByUser, Denial::CancelledByUser),
        (SelectionFailure::NotAvailable, Denial::NotAvailable),
        (SelectionFailure::Failed, Denial::Failed),
        // A server that says Hub cancelled a selection that Hub did not give up on is wrong, and nothing is granted.
        (SelectionFailure::CancelledByHub, Denial::Failed),
    ];
    for (failure, denial) in cases {
        let mut machine = DisplayCapture::new();
        machine
            .request(request(RENDERER, PAGE, 5, Some(document(DOCUMENT, TAB))))
            .unwrap();
        assert_eq!(
            machine.selection_failed(RENDERER, 1, failure),
            vec![deny(RENDERER, PAGE, 5, denial)]
        );
        assert!(!machine.is_selecting());
        assert_eq!(shared_by(&machine, TAB), vec![]);

        // The ID of the failed session is never used again.
        assert_eq!(
            machine.request(request(RENDERER, PAGE, 6, Some(document(DOCUMENT, TAB)))),
            Ok(vec![start_selection(RENDERER, 2)])
        );
    }
}

#[test]
fn session_ids_are_never_used_again() {
    let mut machine = DisplayCapture::new();
    let first = granted_session(&mut machine, 1, DOCUMENT, TAB);
    machine.server_gone(RENDERER);
    let second = granted_session(&mut machine, 2, DOCUMENT, TAB);
    machine.session_ended(RENDERER, second);
    let third = granted_session(&mut machine, 3, DOCUMENT, TAB);
    assert!(first < second && second < third);
}

#[test]
fn a_tab_can_share_several_sources() {
    let mut machine = DisplayCapture::new();
    let first = granted_session(&mut machine, 1, DOCUMENT, TAB);
    let second = granted_session(&mut machine, 2, OTHER_DOCUMENT, TAB);
    assert_eq!(shared_by(&machine, TAB), vec![(first, monitor()), (second, monitor())]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), vec![first, second]);
}

#[test]
fn a_session_that_the_server_ends_is_forgotten() {
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    assert_eq!(
        machine.session_ended(RENDERER, session),
        vec![Command::TabSharingChanged { tab: TAB }]
    );
    assert_eq!(shared_by(&machine, TAB), vec![]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), Vec::<u64>::new());
    assert_eq!(machine.session_ended(RENDERER, session), vec![]);
}

#[test]
fn what_a_server_says_of_sessions_it_does_not_hold_changes_nothing() {
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    assert_eq!(machine.session_ended(OTHER_RENDERER, session), vec![]);
    assert_eq!(machine.source_selected(OTHER_RENDERER, session, window()), vec![]);
    assert_eq!(
        machine.selection_failed(OTHER_RENDERER, session, SelectionFailure::Failed),
        vec![]
    );
    assert_eq!(machine.session_ended(RENDERER, 99), vec![]);
    assert_eq!(machine.source_selected(RENDERER, 99, window()), vec![]);
    assert_eq!(machine.selection_failed(RENDERER, 99, SelectionFailure::Failed), vec![]);

    // A selection is answered once, and a live session stays as it is.
    assert_eq!(machine.source_selected(RENDERER, session, window()), vec![]);
    assert_eq!(
        machine.selection_failed(RENDERER, session, SelectionFailure::Failed),
        vec![]
    );
    assert_eq!(shared_by(&machine, TAB), vec![(session, monitor())]);

    // A selection never ends as a session does.
    machine
        .request(request(RENDERER, PAGE, 2, Some(document(OTHER_DOCUMENT, TAB))))
        .unwrap();
    assert_eq!(machine.session_ended(RENDERER, session + 1), vec![]);
    assert!(machine.is_selecting());
}

#[test]
fn a_session_ends_when_its_document_goes_away() {
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    let other = granted_session(&mut machine, 2, OTHER_DOCUMENT, TAB);
    assert_eq!(
        machine.document_gone(RENDERER, PAGE, DOCUMENT),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session,
            },
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    // The tab no longer shares what Hub ended, though the server has yet to say that it ended.
    assert_eq!(shared_by(&machine, TAB), vec![(other, monitor())]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), vec![other]);
    assert_eq!(machine.document_gone(RENDERER, PAGE, DOCUMENT), vec![]);
    assert_eq!(machine.session_ended(RENDERER, session), vec![]);
}

#[test]
fn document_gone_is_scoped_to_the_hosting_page() {
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    assert_eq!(machine.document_gone(OTHER_RENDERER, PAGE, DOCUMENT), vec![]);
    assert_eq!(machine.document_gone(RENDERER, OTHER_PAGE, DOCUMENT), vec![]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), vec![session]);
}

#[test]
fn a_session_ends_when_its_page_closes() {
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    assert_eq!(machine.page_closed(RENDERER, OTHER_PAGE), vec![]);
    assert_eq!(machine.page_closed(OTHER_RENDERER, PAGE), vec![]);
    assert_eq!(
        machine.page_closed(RENDERER, PAGE),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session,
            },
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), Vec::<u64>::new());
}

#[test]
fn a_session_ends_when_its_tab_closes() {
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    assert_eq!(machine.tab_closed(OTHER_TAB), vec![]);
    assert_eq!(
        machine.tab_closed(TAB),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session,
            },
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    assert_eq!(shared_by(&machine, TAB), vec![]);
}

#[test]
fn stopping_ends_every_session_of_the_tab_and_no_other() {
    let mut machine = DisplayCapture::new();
    let first = granted_session(&mut machine, 1, DOCUMENT, TAB);
    let second = granted_session(&mut machine, 2, OTHER_DOCUMENT, TAB);
    let elsewhere = granted_session(
        &mut machine,
        3,
        DocumentId {
            namespace_id: 2,
            local_id: 1,
        },
        OTHER_TAB,
    );
    assert_eq!(
        machine.stop(TAB),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: first,
            },
            Command::EndSession {
                renderer: RENDERER,
                session: second,
            },
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    assert_eq!(shared_by(&machine, TAB), vec![]);
    assert_eq!(shared_by(&machine, OTHER_TAB), vec![(elsewhere, monitor())]);
    assert_eq!(machine.stop(TAB), vec![]);
}

#[test]
fn a_session_that_its_renderer_did_not_start_ends_as_one_that_the_user_stops() {
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    let other = granted_session(&mut machine, 2, OTHER_DOCUMENT, TAB);
    assert_eq!(
        machine.start_failed(RENDERER, PAGE, session),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session,
            },
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    assert_eq!(shared_by(&machine, TAB), vec![(other, monitor())]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), vec![other]);

    // Hub ended it once, which the user stopping the tab's sharing does not do again.
    assert_eq!(
        machine.stop(TAB),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: other,
            },
            Command::TabSharingChanged { tab: TAB },
        ]
    );
}

#[test]
fn a_renderer_that_did_not_start_a_session_of_another_renderer_or_page_changes_nothing() {
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    assert_eq!(machine.start_failed(OTHER_RENDERER, PAGE, session), vec![]);
    assert_eq!(machine.start_failed(RENDERER, OTHER_PAGE, session), vec![]);
    assert_eq!(shared_by(&machine, TAB), vec![(session, monitor())]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), vec![session]);
}

#[test]
fn a_renderer_that_did_not_start_a_session_that_is_not_live_changes_nothing() {
    let mut machine = DisplayCapture::new();
    assert_eq!(machine.start_failed(RENDERER, PAGE, 99), vec![]);

    // A session that Hub ended already waits for the server to say so.
    let ending = granted_session(&mut machine, 1, DOCUMENT, TAB);
    machine.document_gone(RENDERER, PAGE, DOCUMENT);
    assert_eq!(machine.start_failed(RENDERER, PAGE, ending), vec![]);
    assert_eq!(machine.session_ended(RENDERER, ending), vec![]);

    // No renderer is granted a session whose source is being selected.
    machine
        .request(request(RENDERER, PAGE, 2, Some(document(OTHER_DOCUMENT, TAB))))
        .unwrap();
    let selecting = ending + 1;
    assert_eq!(machine.start_failed(RENDERER, PAGE, selecting), vec![]);
    assert!(machine.is_selecting());
    assert_eq!(
        machine.source_selected(RENDERER, selecting, window()),
        vec![
            grant(RENDERER, PAGE, 2, selecting, SurfaceKind::Window),
            Command::TabSharingChanged { tab: TAB },
        ]
    );
}

#[test]
fn a_session_that_its_renderer_did_not_start_ends_once_whoever_says_so_first() {
    // The server ends the session as its stream fails, and the renderer says that it did not start it after.
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    assert_eq!(
        machine.session_ended(RENDERER, session),
        vec![Command::TabSharingChanged { tab: TAB }]
    );
    assert_eq!(machine.start_failed(RENDERER, PAGE, session), vec![]);
    assert_eq!(shared_by(&machine, TAB), vec![]);

    // The renderer says so first, and Hub forgets the session once the server says that it ended.
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 1, DOCUMENT, TAB);
    machine.start_failed(RENDERER, PAGE, session);
    assert_eq!(machine.start_failed(RENDERER, PAGE, session), vec![]);
    assert_eq!(machine.session_ended(RENDERER, session), vec![]);
    assert_eq!(machine.start_failed(RENDERER, PAGE, session), vec![]);
    assert_eq!(machine.session_ended(RENDERER, session), vec![]);
    assert_eq!(shared_by(&machine, TAB), vec![]);
}

#[test]
fn a_selection_given_up_on_is_cancelled_and_answered_when_the_server_answers() {
    type GiveUp = fn(&mut DisplayCapture) -> Vec<Command>;
    let cases: [(GiveUp, Denial); 4] = [
        (
            |machine| machine.document_gone(RENDERER, PAGE, DOCUMENT),
            Denial::Failed,
        ),
        (|machine| machine.page_closed(RENDERER, PAGE), Denial::Failed),
        (|machine| machine.tab_closed(TAB), Denial::Failed),
        (|machine| machine.stop(TAB), Denial::CancelledByUser),
    ];
    for (give_up, denial) in cases {
        let mut machine = DisplayCapture::new();
        machine
            .request(request(RENDERER, PAGE, 8, Some(document(DOCUMENT, TAB))))
            .unwrap();
        assert_eq!(
            give_up(&mut machine),
            vec![Command::CancelSelection {
                renderer: RENDERER,
                session: 1,
            }]
        );
        // The picker may be up until the server answers.
        assert!(machine.is_selecting());
        assert_eq!(
            machine.request(request(
                OTHER_RENDERER,
                OTHER_PAGE,
                1,
                Some(document(OTHER_DOCUMENT, OTHER_TAB))
            )),
            Ok(vec![deny(OTHER_RENDERER, OTHER_PAGE, 1, Denial::AnotherRequestPending)])
        );
        assert_eq!(give_up(&mut machine), vec![]);

        assert_eq!(
            machine.selection_failed(RENDERER, 1, SelectionFailure::CancelledByHub),
            vec![deny(RENDERER, PAGE, 8, denial)]
        );
        assert!(!machine.is_selecting());
        assert_eq!(
            machine.request(request(
                OTHER_RENDERER,
                OTHER_PAGE,
                2,
                Some(document(OTHER_DOCUMENT, OTHER_TAB))
            )),
            Ok(vec![start_selection(OTHER_RENDERER, 2)])
        );
    }
}

#[test]
fn a_user_who_cancels_before_the_server_hears_that_hub_gave_up_gets_the_answer_of_hub() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request(RENDERER, PAGE, 8, Some(document(DOCUMENT, TAB))))
        .unwrap();
    machine.stop(TAB);
    assert_eq!(
        machine.selection_failed(RENDERER, 1, SelectionFailure::Failed),
        vec![deny(RENDERER, PAGE, 8, Denial::CancelledByUser)]
    );
}

#[test]
fn a_source_selected_after_hub_gave_up_is_ended_and_never_granted() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request(RENDERER, PAGE, 9, Some(document(DOCUMENT, TAB))))
        .unwrap();
    machine.document_gone(RENDERER, PAGE, DOCUMENT);

    // The server selected the source before it heard of the cancellation, which it then left alone.
    assert_eq!(
        machine.source_selected(RENDERER, 1, window()),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: 1,
            },
            deny(RENDERER, PAGE, 9, Denial::Failed),
        ]
    );
    assert!(!machine.is_selecting());
    assert_eq!(shared_by(&machine, TAB), vec![]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), Vec::<u64>::new());

    // Hub ends it once, and forgets it once the server says that it ended.
    assert_eq!(machine.stop(TAB), vec![]);
    assert_eq!(machine.session_ended(RENDERER, 1), vec![]);
    assert_eq!(machine.session_ended(RENDERER, 1), vec![]);
}

#[test]
fn a_stop_while_selecting_ends_the_live_sessions_of_the_tab_too() {
    let mut machine = DisplayCapture::new();
    let live = granted_session(&mut machine, 1, DOCUMENT, TAB);
    machine
        .request(request(RENDERER, PAGE, 2, Some(document(OTHER_DOCUMENT, TAB))))
        .unwrap();
    let selecting = live + 1;
    assert_eq!(
        machine.stop(TAB),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: live,
            },
            Command::CancelSelection {
                renderer: RENDERER,
                session: selecting,
            },
            Command::TabSharingChanged { tab: TAB },
        ]
    );
}

#[test]
fn a_server_that_goes_away_while_selecting_denies_the_request_and_forgets_its_sessions() {
    let mut machine = DisplayCapture::new();
    let live = granted_session(&mut machine, 1, DOCUMENT, TAB);
    let ending = granted_session(&mut machine, 2, OTHER_DOCUMENT, OTHER_TAB);
    machine.document_gone(RENDERER, PAGE, OTHER_DOCUMENT);
    let elsewhere_document = DocumentId {
        namespace_id: 3,
        local_id: 1,
    };
    let commands = machine
        .request(request(
            OTHER_RENDERER,
            OTHER_PAGE,
            1,
            Some(document(elsewhere_document, OTHER_TAB)),
        ))
        .unwrap();
    let [Command::StartSelection { session: elsewhere, .. }] = commands[..] else {
        panic!("expected a selection to start, got {commands:?}");
    };
    machine.source_selected(OTHER_RENDERER, elsewhere, monitor());
    machine
        .request(request(RENDERER, PAGE, 3, Some(document(DOCUMENT, TAB))))
        .unwrap();

    assert_eq!(
        machine.server_gone(RENDERER),
        vec![
            Command::TabSharingChanged { tab: TAB },
            deny(RENDERER, PAGE, 3, Denial::Failed),
        ]
    );
    assert!(!machine.is_selecting());
    assert_eq!(shared_by(&machine, TAB), vec![]);
    assert_eq!(shared_by(&machine, OTHER_TAB), vec![(elsewhere, monitor())]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), Vec::<u64>::new());

    // What the server that is gone said last changes nothing.
    assert_eq!(machine.session_ended(RENDERER, live), vec![]);
    assert_eq!(machine.session_ended(RENDERER, ending), vec![]);
    assert_eq!(machine.server_gone(RENDERER), vec![]);

    // The next request of the renderer starts a selection, which its next server makes.
    let commands = machine
        .request(request(RENDERER, PAGE, 4, Some(document(DOCUMENT, TAB))))
        .unwrap();
    assert!(matches!(
        commands[..],
        [Command::StartSelection { renderer: RENDERER, .. }]
    ));
}

#[test]
fn a_server_that_goes_away_after_hub_gave_up_on_its_selection_answers_as_hub_gave_up() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request(RENDERER, PAGE, 3, Some(document(DOCUMENT, TAB))))
        .unwrap();
    machine.stop(TAB);
    assert_eq!(
        machine.server_gone(RENDERER),
        vec![deny(RENDERER, PAGE, 3, Denial::CancelledByUser)]
    );
}

#[test]
fn a_document_that_goes_away_while_selecting_leaves_the_sessions_of_other_documents() {
    let mut machine = DisplayCapture::new();
    let live = granted_session(&mut machine, 1, OTHER_DOCUMENT, TAB);
    machine
        .request(request(RENDERER, PAGE, 2, Some(document(DOCUMENT, TAB))))
        .unwrap();
    assert_eq!(
        machine.document_gone(RENDERER, PAGE, DOCUMENT),
        vec![Command::CancelSelection {
            renderer: RENDERER,
            session: live + 1,
        }]
    );
    assert_eq!(shared_by(&machine, TAB), vec![(live, monitor())]);
}

#[test]
fn a_request_through_the_browsers_picker_asks_the_ui_of_its_tab_and_not_the_server() {
    let mut machine = DisplayCapture::new();
    let mut windows_only = request_through_browser_picker(RENDERER, PAGE, 1, Some(document(DOCUMENT, TAB)));
    windows_only.surface_kinds = SurfaceKinds {
        monitors: false,
        windows: true,
    };
    assert_eq!(
        machine.request(windows_only),
        Ok(vec![Command::RequestChoice {
            tab: TAB,
            session: 1,
            renderer: RENDERER,
            page: PAGE,
            document: DOCUMENT,
            surface_kinds: windows_only.surface_kinds,
            show_cursor: true,
        }])
    );
    assert!(machine.is_selecting());
    assert_eq!(shared_by(&machine, TAB), vec![]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), Vec::<u64>::new());
}

#[test]
fn a_choice_is_handed_to_the_server_and_granted_once_the_server_takes_it() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            4,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    assert_eq!(
        machine.choice_made(TAB, 1, chosen_window()),
        vec![use_chosen_window(RENDERER, 1)]
    );
    // The server may still fail to take it.
    assert!(machine.is_selecting());
    assert_eq!(
        machine.source_selected(RENDERER, 1, window()),
        vec![
            grant(RENDERER, PAGE, 4, 1, SurfaceKind::Window),
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    assert!(!machine.is_selecting());
    assert_eq!(shared_by(&machine, TAB), vec![(1, window())]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), vec![1]);
}

#[test]
fn a_grant_says_that_the_cursor_shows_as_the_page_wants_unless_the_choice_settled_it() {
    let shows_cursor_once_granted = |picker, show_cursor, settled_by_choice: Option<bool>| {
        let mut machine = DisplayCapture::new();
        let commands = machine
            .request(Request {
                show_cursor,
                picker,
                ..request(RENDERER, PAGE, 1, Some(document(DOCUMENT, TAB)))
            })
            .unwrap();
        if picker == SourcePicker::Browser {
            assert_eq!(
                commands,
                vec![Command::RequestChoice {
                    tab: TAB,
                    session: 1,
                    renderer: RENDERER,
                    page: PAGE,
                    document: DOCUMENT,
                    surface_kinds: BOTH_KINDS,
                    show_cursor,
                }]
            );
            let choice = Choice {
                shows_cursor: settled_by_choice,
                ..chosen_window()
            };
            assert_eq!(
                machine.choice_made(TAB, 1, choice),
                vec![use_chosen_window(RENDERER, 1)]
            );
        }
        let commands = machine.source_selected(RENDERER, 1, window());
        let [Command::Grant { shows_cursor, .. }, Command::TabSharingChanged { .. }] = commands[..] else {
            panic!("expected a grant, got {commands:?}");
        };
        shows_cursor
    };
    for show_cursor in [false, true] {
        assert_eq!(
            shows_cursor_once_granted(SourcePicker::Server, show_cursor, None),
            show_cursor
        );
        assert_eq!(
            shows_cursor_once_granted(SourcePicker::Browser, show_cursor, None),
            show_cursor
        );
        // The desktop's portal may have no way to show the cursor as the page wants.
        for settled in [false, true] {
            assert_eq!(
                shows_cursor_once_granted(SourcePicker::Browser, show_cursor, Some(settled)),
                settled
            );
        }
    }
}

#[test]
fn a_cancelled_choice_is_denied_as_cancelled_by_the_user_and_lets_the_next_request_start() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            5,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    assert_eq!(
        machine.choice_cancelled(TAB, 1),
        vec![deny(RENDERER, PAGE, 5, Denial::CancelledByUser)]
    );
    assert!(!machine.is_selecting());
    assert_eq!(
        machine.request(request(RENDERER, PAGE, 6, Some(document(DOCUMENT, TAB)))),
        Ok(vec![start_selection(RENDERER, 2)])
    );
}

#[test]
fn the_ui_answers_a_choice_once_and_only_for_the_tab_it_was_asked() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            1,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    assert_eq!(machine.choice_made(OTHER_TAB, 1, chosen_window()), vec![]);
    assert_eq!(machine.choice_cancelled(OTHER_TAB, 1), vec![]);
    assert_eq!(machine.choice_made(TAB, 99, chosen_window()), vec![]);
    assert_eq!(machine.choice_cancelled(TAB, 99), vec![]);
    assert_eq!(
        machine.choice_made(TAB, 1, chosen_window()),
        vec![use_chosen_window(RENDERER, 1)]
    );
    assert_eq!(machine.choice_made(TAB, 1, chosen_window()), vec![]);
    assert_eq!(machine.choice_cancelled(TAB, 1), vec![]);

    // Nor does the UI choose for a selection that the server makes.
    let mut machine = DisplayCapture::new();
    machine
        .request(request(RENDERER, PAGE, 1, Some(document(DOCUMENT, TAB))))
        .unwrap();
    assert_eq!(machine.choice_made(TAB, 1, chosen_window()), vec![]);
    assert_eq!(machine.choice_cancelled(TAB, 1), vec![]);
    assert!(machine.is_selecting());
}

#[test]
fn a_choice_of_a_kind_that_was_not_offered_is_denied() {
    let mut machine = DisplayCapture::new();
    let mut windows_only = request_through_browser_picker(RENDERER, PAGE, 3, Some(document(DOCUMENT, TAB)));
    windows_only.surface_kinds = SurfaceKinds {
        monitors: false,
        windows: true,
    };
    machine.request(windows_only).unwrap();
    assert_eq!(
        machine.choice_made(
            TAB,
            1,
            Choice {
                kind: SurfaceKind::Monitor,
                ..chosen_window()
            }
        ),
        vec![deny(RENDERER, PAGE, 3, Denial::Failed)]
    );
    assert!(!machine.is_selecting());
}

#[test]
fn the_label_of_a_choice_is_cut_to_what_a_server_takes() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            1,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    // Each character is two bytes, and one more would make the label longer than the server takes.
    let commands = machine.choice_made(
        TAB,
        1,
        Choice {
            label: "\u{e9}".repeat(MAX_LABEL_BYTES / 2) + "x\u{e9}",
            ..chosen_window()
        },
    );
    let [Command::UseChosenSource { ref label, .. }] = commands[..] else {
        panic!("expected the source to be handed to the server, got {commands:?}");
    };
    assert_eq!(*label, "\u{e9}".repeat(MAX_LABEL_BYTES / 2));
}

#[test]
fn a_choice_given_up_on_is_withdrawn_and_denied_at_once() {
    type GiveUp = fn(&mut DisplayCapture) -> Vec<Command>;
    let cases: [(GiveUp, Denial); 4] = [
        (
            |machine| machine.document_gone(RENDERER, PAGE, DOCUMENT),
            Denial::Failed,
        ),
        (|machine| machine.page_closed(RENDERER, PAGE), Denial::Failed),
        (|machine| machine.tab_closed(TAB), Denial::Failed),
        (|machine| machine.stop(TAB), Denial::CancelledByUser),
    ];
    for (give_up, denial) in cases {
        let mut machine = DisplayCapture::new();
        machine
            .request(request_through_browser_picker(
                RENDERER,
                PAGE,
                8,
                Some(document(DOCUMENT, TAB)),
            ))
            .unwrap();
        assert_eq!(
            give_up(&mut machine),
            vec![
                Command::WithdrawChoice { tab: TAB, session: 1 },
                deny(RENDERER, PAGE, 8, denial),
            ]
        );
        assert!(!machine.is_selecting());
        assert_eq!(give_up(&mut machine), vec![]);

        // What the UI answered before it heard of the withdrawal changes nothing.
        assert_eq!(machine.choice_made(TAB, 1, chosen_window()), vec![]);
        assert_eq!(machine.choice_cancelled(TAB, 1), vec![]);
        assert_eq!(
            machine.request(request_through_browser_picker(
                OTHER_RENDERER,
                OTHER_PAGE,
                1,
                Some(document(OTHER_DOCUMENT, OTHER_TAB))
            )),
            Ok(vec![Command::RequestChoice {
                tab: OTHER_TAB,
                session: 2,
                renderer: OTHER_RENDERER,
                page: OTHER_PAGE,
                document: OTHER_DOCUMENT,
                surface_kinds: BOTH_KINDS,
                show_cursor: true,
            }])
        );
    }
}

#[test]
fn a_second_request_anywhere_while_one_chooses_is_denied() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            1,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    assert_eq!(
        machine.request(request_through_browser_picker(
            RENDERER,
            PAGE,
            2,
            Some(document(DOCUMENT, TAB))
        )),
        Ok(vec![deny(RENDERER, PAGE, 2, Denial::AnotherRequestPending)])
    );
    assert_eq!(
        machine.request(request(
            OTHER_RENDERER,
            OTHER_PAGE,
            1,
            Some(document(OTHER_DOCUMENT, OTHER_TAB))
        )),
        Ok(vec![deny(OTHER_RENDERER, OTHER_PAGE, 1, Denial::AnotherRequestPending)])
    );

    // So is one while the server takes what was chosen.
    machine.choice_made(TAB, 1, chosen_window());
    assert_eq!(
        machine.request(request_through_browser_picker(
            RENDERER,
            PAGE,
            3,
            Some(document(DOCUMENT, TAB))
        )),
        Ok(vec![deny(RENDERER, PAGE, 3, Denial::AnotherRequestPending)])
    );
}

#[test]
fn what_a_server_says_of_a_choice_changes_nothing() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            1,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    assert_eq!(machine.source_selected(RENDERER, 1, window()), vec![]);
    assert_eq!(machine.selection_failed(RENDERER, 1, SelectionFailure::Failed), vec![]);
    assert_eq!(machine.session_ended(RENDERER, 1), vec![]);
    // The renderer's server is not involved in the choice, which goes on without it.
    assert_eq!(machine.server_gone(RENDERER), vec![]);
    assert!(machine.is_selecting());
    assert_eq!(
        machine.choice_made(TAB, 1, chosen_window()),
        vec![use_chosen_window(RENDERER, 1)]
    );
}

#[test]
fn a_chosen_source_given_up_on_before_the_server_answers_is_cancelled_as_a_selection_is() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            2,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    machine.choice_made(TAB, 1, chosen_window());
    assert_eq!(
        machine.stop(TAB),
        vec![Command::CancelSelection {
            renderer: RENDERER,
            session: 1,
        }]
    );
    assert!(machine.is_selecting());
    assert_eq!(
        machine.selection_failed(RENDERER, 1, SelectionFailure::CancelledByHub),
        vec![
            deny(RENDERER, PAGE, 2, Denial::CancelledByUser),
            release_chosen_source(1)
        ]
    );

    // A server that took it before it heard of the cancellation has it ended.
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            3,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    machine.choice_made(TAB, 1, chosen_window());
    machine.document_gone(RENDERER, PAGE, DOCUMENT);
    assert_eq!(
        machine.source_selected(RENDERER, 1, window()),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: 1,
            },
            deny(RENDERER, PAGE, 3, Denial::Failed),
        ]
    );
}

#[test]
fn a_server_that_fails_to_take_a_chosen_source_denies_the_request_for_its_reason() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            6,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    machine.choice_made(TAB, 1, chosen_window());
    assert_eq!(
        machine.selection_failed(RENDERER, 1, SelectionFailure::NotAvailable),
        vec![deny(RENDERER, PAGE, 6, Denial::NotAvailable), release_chosen_source(1)]
    );
    assert!(!machine.is_selecting());

    // A server that goes away while it takes the source answers as a failure.
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            7,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    machine.choice_made(TAB, 2, chosen_window());
    assert_eq!(
        machine.server_gone(RENDERER),
        vec![deny(RENDERER, PAGE, 7, Denial::Failed), release_chosen_source(2)]
    );
    assert!(!machine.is_selecting());
}

#[test]
fn a_server_that_takes_another_kind_of_source_than_was_chosen_is_never_granted() {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            9,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    machine.choice_made(TAB, 1, chosen_window());
    assert_eq!(
        machine.source_selected(RENDERER, 1, monitor()),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: 1,
            },
            deny(RENDERER, PAGE, 9, Denial::Failed),
        ]
    );
    assert!(!machine.is_selecting());
    assert_eq!(shared_by(&machine, TAB), vec![]);
    assert_eq!(machine.session_ended(RENDERER, 1), vec![release_chosen_source(1)]);
}

#[test]
fn a_stop_while_choosing_ends_the_live_sessions_of_the_tab_too() {
    let mut machine = DisplayCapture::new();
    let live = granted_session(&mut machine, 1, DOCUMENT, TAB);
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            2,
            Some(document(OTHER_DOCUMENT, TAB)),
        ))
        .unwrap();
    let choosing = live + 1;
    assert_eq!(
        machine.stop(TAB),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: live,
            },
            Command::WithdrawChoice {
                tab: TAB,
                session: choosing,
            },
            deny(RENDERER, PAGE, 2, Denial::CancelledByUser),
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    assert!(!machine.is_selecting());
}

/// A machine whose renderer's server was handed the window that the user chose for session 1.
fn machine_handing_over_a_chosen_window(request_id: u64) -> DisplayCapture {
    let mut machine = DisplayCapture::new();
    machine
        .request(request_through_browser_picker(
            RENDERER,
            PAGE,
            request_id,
            Some(document(DOCUMENT, TAB)),
        ))
        .unwrap();
    assert_eq!(
        machine.choice_made(TAB, 1, chosen_window()),
        vec![use_chosen_window(RENDERER, 1)]
    );
    machine
}

#[test]
fn a_chosen_source_is_released_once_hub_forgets_its_session() {
    // The server fails to take the source.
    let mut machine = machine_handing_over_a_chosen_window(1);
    assert_eq!(
        machine.selection_failed(RENDERER, 1, SelectionFailure::Failed),
        vec![deny(RENDERER, PAGE, 1, Denial::Failed), release_chosen_source(1)]
    );

    // The server takes the source, and ends the session later.
    let mut machine = machine_handing_over_a_chosen_window(2);
    machine.source_selected(RENDERER, 1, window());
    assert_eq!(
        machine.session_ended(RENDERER, 1),
        vec![Command::TabSharingChanged { tab: TAB }, release_chosen_source(1)]
    );

    // The user stops the sharing, which the server confirms.
    let mut machine = machine_handing_over_a_chosen_window(3);
    machine.source_selected(RENDERER, 1, window());
    assert!(!machine.stop(TAB).contains(&release_chosen_source(1)));
    assert_eq!(machine.session_ended(RENDERER, 1), vec![release_chosen_source(1)]);

    // The server goes away while it takes the source, and while it captures it.
    let mut machine = machine_handing_over_a_chosen_window(4);
    assert_eq!(
        machine.server_gone(RENDERER),
        vec![deny(RENDERER, PAGE, 4, Denial::Failed), release_chosen_source(1)]
    );
    let mut machine = machine_handing_over_a_chosen_window(5);
    machine.source_selected(RENDERER, 1, window());
    assert_eq!(
        machine.server_gone(RENDERER),
        vec![Command::TabSharingChanged { tab: TAB }, release_chosen_source(1)]
    );

    // Hub gives up on the source before the server answers, and the server answers either way.
    let mut machine = machine_handing_over_a_chosen_window(6);
    assert!(!machine.tab_closed(TAB).contains(&release_chosen_source(1)));
    assert_eq!(
        machine.selection_failed(RENDERER, 1, SelectionFailure::CancelledByHub),
        vec![deny(RENDERER, PAGE, 6, Denial::Failed), release_chosen_source(1)]
    );
    let mut machine = machine_handing_over_a_chosen_window(7);
    machine.tab_closed(TAB);
    assert!(
        !machine
            .source_selected(RENDERER, 1, window())
            .contains(&release_chosen_source(1))
    );
    assert_eq!(machine.session_ended(RENDERER, 1), vec![release_chosen_source(1)]);

    // The renderer did not start capturing the source, and the server confirms that Hub ended the session.
    let mut machine = machine_handing_over_a_chosen_window(8);
    machine.source_selected(RENDERER, 1, window());
    assert!(
        !machine
            .start_failed(RENDERER, PAGE, 1)
            .contains(&release_chosen_source(1))
    );
    assert_eq!(machine.session_ended(RENDERER, 1), vec![release_chosen_source(1)]);

    // The system takes the source back, and the server confirms that Hub ended the session.
    let mut machine = machine_handing_over_a_chosen_window(9);
    machine.source_selected(RENDERER, 1, window());
    assert!(!machine.source_taken_back(1).contains(&release_chosen_source(1)));
    assert_eq!(machine.session_ended(RENDERER, 1), vec![release_chosen_source(1)]);

    // A source that the server's own picker selected has nothing to release.
    let mut machine = DisplayCapture::new();
    let session = granted_session(&mut machine, 10, DOCUMENT, TAB);
    assert_eq!(
        machine.session_ended(RENDERER, session),
        vec![Command::TabSharingChanged { tab: TAB }]
    );
}

#[test]
fn a_choice_that_the_desktop_cannot_offer_or_fails_is_denied_for_its_reason() {
    for (failure, denial) in [
        (ChoiceFailure::NotAvailable, Denial::NotAvailable),
        (ChoiceFailure::Failed, Denial::Failed),
    ] {
        let mut machine = DisplayCapture::new();
        machine
            .request(request_through_browser_picker(
                RENDERER,
                PAGE,
                3,
                Some(document(DOCUMENT, TAB)),
            ))
            .unwrap();
        assert_eq!(machine.choice_failed(OTHER_TAB, 1, failure), vec![]);
        assert_eq!(
            machine.choice_failed(TAB, 1, failure),
            vec![deny(RENDERER, PAGE, 3, denial)]
        );
        assert!(!machine.is_selecting());
        assert_eq!(machine.choice_failed(TAB, 1, failure), vec![]);
        assert_eq!(machine.choice_made(TAB, 1, chosen_window()), vec![]);
    }
}

#[test]
fn a_source_that_the_system_takes_back_ends_its_session_and_no_other() {
    let mut machine = machine_handing_over_a_chosen_window(1);
    machine.source_selected(RENDERER, 1, window());
    let other_session = granted_session(&mut machine, 2, DOCUMENT, TAB);
    assert_eq!(
        machine.source_taken_back(1),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: 1,
            },
            Command::TabSharingChanged { tab: TAB },
        ]
    );
    assert_eq!(shared_by(&machine, TAB), vec![(other_session, monitor())]);
    // A session that ends already, or is over, or was never there, has no source to take back.
    assert_eq!(machine.source_taken_back(1), vec![]);
    assert_eq!(machine.session_ended(RENDERER, 1), vec![release_chosen_source(1)]);
    assert_eq!(machine.source_taken_back(1), vec![]);
    assert_eq!(machine.source_taken_back(99), vec![]);
    assert_eq!(live_sessions(&machine, RENDERER, PAGE), vec![other_session]);
}

#[test]
fn a_source_taken_back_while_the_server_takes_it_is_cancelled_and_denied_as_failed() {
    let mut machine = machine_handing_over_a_chosen_window(4);
    assert_eq!(
        machine.source_taken_back(1),
        vec![Command::CancelSelection {
            renderer: RENDERER,
            session: 1,
        }]
    );
    assert!(machine.is_selecting());
    assert_eq!(
        machine.selection_failed(RENDERER, 1, SelectionFailure::CancelledByHub),
        vec![deny(RENDERER, PAGE, 4, Denial::Failed), release_chosen_source(1)]
    );

    // A server that took the source before it heard that Hub gave up has it ended, and the request is still denied.
    let mut machine = machine_handing_over_a_chosen_window(5);
    machine.source_taken_back(1);
    assert_eq!(
        machine.source_selected(RENDERER, 1, window()),
        vec![
            Command::EndSession {
                renderer: RENDERER,
                session: 1,
            },
            deny(RENDERER, PAGE, 5, Denial::Failed),
        ]
    );
}
