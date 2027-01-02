/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The actors, which are what a client can send requests to. Each has a constructor `register()`, which takes the actor
//! that it is the child of.

pub mod accessibility;
pub mod accessibility_node;
pub mod accessibility_walker;
pub mod blackboxing;
pub mod breakpoint_list;
pub mod console;
pub mod cookies;
pub mod css_properties;
pub mod debugger_frame;
pub mod device;
pub mod environment;
pub mod frame;
pub mod highlighter;
pub mod indexed_db;
pub mod inspector;
pub mod layers;
pub mod layout_inspector;
pub mod network_event;
pub mod network_parent;
pub mod node;
pub mod node_list;
pub mod object;
pub mod page_style;
pub mod parent_accessibility;
pub mod preference;
pub mod process;
pub mod property_iterator;
pub mod root;
pub mod source;
pub mod storage;
pub mod style_rule;
pub mod style_sheets;
pub mod symbol_iterator;
pub mod tab;
pub mod target_configuration;
pub mod thread;
pub mod thread_configuration;
pub mod walker;
pub mod watcher;

use std::rc::Rc;

use crate::actor::Actor;
use crate::session::Session;

/// Registers the actors that do not belong to a tab. The client learns their names from the root actor, which greets
/// it first.
pub(crate) fn register_global_actors(session: &Rc<Session>) {
    let root = root::RootActor::register(session);
    let root = root.context();
    device::DeviceActor::register(root);
    preference::PreferenceActor::register(root);
    process::ProcessActor::register(root);
    parent_accessibility::ParentAccessibilityActor::register(root);
}
