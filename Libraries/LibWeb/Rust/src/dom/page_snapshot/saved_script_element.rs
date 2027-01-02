/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of a script element whose script has run, or that has none to run.

use ak::Utf16String;
use libsnapshot_rust::{Refusal, SavedFlags, Snapshot, SnapshotFlags};

use crate::dom::bindings::node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::script::*;
use crate::stage::OnMainThread;

#[derive(Snapshot)]
pub struct SavedScriptElement {
    #[snapshot("flags")]
    pub(crate) flags: SavedFlags<ScriptFlags>,
    #[snapshot("had a duplicate attribute")]
    pub(crate) had_duplicate_attribute_during_tokenization: bool,
    #[snapshot("type")]
    pub(crate) script_type: ScriptType,
    #[snapshot("source line number")]
    pub(crate) source_line_number: u32,
    #[snapshot("[[ScriptText]]")]
    pub(crate) script_text: Utf16String,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(crate) enum ScriptFlags {
    #[snapshot("force async")]
    ForceAsync = SCRIPT_FORCE_ASYNC,
    #[snapshot("already started")]
    AlreadyStarted = SCRIPT_ALREADY_STARTED,
    #[snapshot("from an external file")]
    FromAnExternalFile = SCRIPT_FROM_AN_EXTERNAL_FILE,
    #[snapshot(made_again = "only a script that is to run needs it")]
    ReadyToBeParserExecuted = SCRIPT_READY_TO_BE_PARSER_EXECUTED,
    #[snapshot(waits_for = "a script element that is parsed")]
    ParserIsChangingChildren = SCRIPT_PARSER_IS_CHANGING_CHILDREN,
    #[snapshot("children were changed by an API")]
    ChildrenChangedByApi = SCRIPT_CHILDREN_CHANGED_BY_API,
    #[snapshot("children were changed by the main world")]
    ChildrenChangedByMainWorld = SCRIPT_CHILDREN_CHANGED_BY_MAIN_WORLD,
    #[snapshot("from the source of the document")]
    FromDocumentSource = SCRIPT_FROM_DOCUMENT_SOURCE,
}

impl SavedScriptElement {
    pub(super) fn of(element: NodeRef) -> Option<Self> {
        if element.class_id() != NodeClassId::HTMLScriptElement {
            return None;
        }
        // SAFETY: This is the payload of the class.
        let core = unsafe { element.payload::<ScriptCore>() };
        Some(Self {
            flags: SavedFlags::new(core.flags.get()),
            had_duplicate_attribute_during_tokenization: core.had_duplicate_attribute_during_tokenization.get(),
            script_type: core.script_type.get(),
            source_line_number: core.source_line_number.get(),
            script_text: core.script_text.borrow().clone(),
        })
    }

    /// Gives `element`, which has joined its tree, the state. Before that, its attributes have changed it. Runs no
    /// script.
    pub fn restore(self, cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
        let element = node(cx, element);
        if element.class_id() != NodeClassId::HTMLScriptElement {
            return Err(Refusal::damaged("a state of a script element in another element"));
        }
        // SAFETY: This is the payload of the class.
        let core = unsafe { element.payload::<ScriptCore>() };
        self.flags.put_into(&core.flags);
        core.had_duplicate_attribute_during_tokenization
            .set(self.had_duplicate_attribute_during_tokenization);
        core.script_type.set(self.script_type);
        core.source_line_number.set(self.source_line_number);
        core.script_text.replace(self.script_text);
        Ok(())
    }
}
