/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The FFI entry points of the parent module that mint a main thread token. The token's marker
//! can be made only here, and this module is private, so the parent's own code can neither mint
//! a token nor call an entry that does.

use super::*;
use crate::dom::entry_node::EntryHost;
use crate::layout::layout_changes::relayout_position_options_after_scroll;
use crate::render_state::BegunRead;

/// Runs the document's layout update to a fixed point: style, then the layout tree build, then
/// either a partial relayout of the registered boundaries or a full pass, until nothing is
/// pending. The document-side steps run through the registered layout update host.
///
/// `host` must have registered layout and layout update hosts, with no layout update running.
pub(crate) fn run_layout_update(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    inputs: &FfiLayoutUpdateInputs,
) {
    let running = &host.host_tables().update_layout_running;
    assert!(!running.replace(true), "a layout update is already running");
    relayout_position_options_after_scroll(host);
    update_layout(main_thread, host, read, inputs);
    attach_owed_image_resources(main_thread, host, read);
    assert!(running.replace(false), "no layout update is running");
}

/// Attaches the image resources the tree builds of a layout update owe, once its layout is done.
fn attach_owed_image_resources(main_thread: &mut MainThread, host: &DocumentHost, read: &BegunRead) {
    host.host_tables()
        .layout_update_host
        .get()
        .expect("the document has no layout update host")
        .attach_owed_image_resources(main_thread, host, read);
}

/// Lets the first round of the layout of a rendering update whose style is up to date fly beside the host, in `read`,
/// where the document's layout is not up to date and `blocker` is none: the host's next layout update pays it first.
///
/// # Safety
///
/// As for [`run_layout_update`], with no frame of the document in flight.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_let_first_layout_round_fly(
    host: EntryHost<'_>,
    read: &BegunRead,
    inputs: &FfiLayoutUpdateInputs,
    blocker: crate::painting::ffi::FfiFlightBlocker,
) -> FfiFirstLayoutRoundFlight {
    let (mut main_thread, host) = host.enter();
    abort_on_panic(|| {
        relayout_position_options_after_scroll(host);
        let Some(license) = FlightLicense::for_blocker(blocker) else {
            return FfiFirstLayoutRoundFlight::DoesNotFly;
        };
        // NB: A read that finds the round unbegun has it skipped, but where an element may remember its size, that is the
        //     one this round gives it.
        let keeps_unbegun_round = crate::css::style::engine_calls::may_have_elements_remembering_size(host, read);
        let flight = fly_first_round(&mut main_thread, host, read, inputs, &license);
        if keeps_unbegun_round && !matches!(flight, FfiFirstLayoutRoundFlight::DoesNotFly) {
            host.keep_unbegun_round();
        }
        flight
    })
}

/// Takes in the layout round that flew in the frame of `host`'s document, in `read`, and pays it, where it left the
/// document laid out as of the frame. Answers whether it did; what the host wrote since the frame flew stays the next
/// layout update's either way.
///
/// `host` has registered layout and layout update hosts, and no layout update is running.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_take_flown_layout_in(host: EntryHost<'_>, read: &BegunRead) -> bool {
    let (mut main_thread, host) = host.enter();
    abort_on_panic(|| {
        let running = &host.host_tables().update_layout_running;
        assert!(!running.replace(true), "a layout update is already running");
        let laid_out = take_flown_layout_in(&mut main_thread, host, read);
        attach_owed_image_resources(&mut main_thread, host, read);
        assert!(running.replace(false), "no layout update is running");
        laid_out
    })
}
