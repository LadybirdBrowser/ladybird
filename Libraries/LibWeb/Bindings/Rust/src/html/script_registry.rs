/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The JavaScript sources of the scripts that a document has run, which DevTools reads, finds the positions to set
//! breakpoints at in, and sets breakpoints in, and the source of the document itself, which inline scripts are part of.
//!
//! C++ (HTML/Scripting/ScriptRegistry.cpp) keeps the descriptions of the scripts as typed data, and holds the sources
//! here as an opaque ScriptSources, which it frees with the registry. Creating a script (scripts.rs) registers the
//! source code of its record here, then hands C++ the identifier to describe the script under.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{JSSourceCode, ProgramType, SourceCode, breakpoint_positions_for_source, source_code_into_abi};

use crate::bindings::lent_string::LentUtf16String;

/// A position that a breakpoint can be set at, with its line and its column counted from 1.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ScriptRegistryBreakpointPosition {
    pub line: u32,
    pub column: u32,
}

struct JavaScriptSource {
    source_code: Rc<SourceCode>,
    program_type: ProgramType,
    line_number_offset: usize,
    /// Found the first time that DevTools asks for them, see breakpoint_positions().
    breakpoint_positions: OnceCell<Vec<ScriptRegistryBreakpointPosition>>,
}

/// The sources that the script registry of a document holds.
pub struct ScriptSources {
    next_script_id: Cell<u64>,
    sources: RefCell<HashMap<u64, JavaScriptSource>>,
    document_source: RefCell<Option<Rc<SourceCode>>>,
}

impl ScriptSources {
    fn new() -> Self {
        Self {
            next_script_id: Cell::new(1),
            sources: RefCell::new(HashMap::new()),
            document_source: RefCell::new(None),
        }
    }

    /// Registers the source code, and returns the identifier of its script.
    fn register(&self, source_code: Rc<SourceCode>, program_type: ProgramType, line_number_offset: usize) -> u64 {
        // FIXME: Support WebAssembly sources once WebAssembly modules retain their original binary module bytes.
        let script_id = self.next_script_id.get();
        self.next_script_id.set(script_id + 1);
        self.sources.borrow_mut().insert(
            script_id,
            JavaScriptSource {
                source_code,
                program_type,
                line_number_offset,
                breakpoint_positions: OnceCell::new(),
            },
        );
        script_id
    }
}

/// The sources that the slot of a script registry holds, which this creates if it holds none yet.
///
/// # Safety
///
/// The slot must be that of a live script registry.
pub(crate) unsafe fn ensure_script_sources<'a>(slot: *mut *mut ScriptSources) -> &'a ScriptSources {
    // SAFETY: The caller passes the slot of a live registry, which owns what the slot points to.
    unsafe {
        if (*slot).is_null() {
            *slot = Box::into_raw(Box::new(ScriptSources::new()));
        }
        &**slot
    }
}

/// Registers the source code of a script with the script registry whose slot this is, and returns the identifier of
/// the script.
///
/// # Safety
///
/// As for ensure_script_sources().
pub(crate) unsafe fn register_javascript_source(
    slot: *mut *mut ScriptSources,
    source_code: &Rc<SourceCode>,
    is_module: bool,
    source_line_number: usize,
) -> u64 {
    let program_type = if is_module {
        ProgramType::Module
    } else {
        ProgramType::Script
    };
    // SAFETY: The caller passes the slot of a live registry.
    unsafe { ensure_script_sources(slot) }.register(Rc::clone(source_code), program_type, source_line_number)
}

/// Frees the sources of a script registry.
///
/// # Safety
///
/// The sources must be ones that ensure_script_sources() created, which nothing uses after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_destroy_script_sources(sources: *mut ScriptSources) {
    // SAFETY: The caller passes sources that ensure_script_sources() boxed, which it gives up.
    drop(unsafe { Box::from_raw(sources) });
}

/// Sets the source of the document whose script registry has the slot, which the caller lends for the call.
///
/// # Safety
///
/// As for ensure_script_sources().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_sources_set_document_source(
    slot: *mut *mut ScriptSources,
    source: LentUtf16String,
) {
    // SAFETY: The caller passes the slot of a live registry.
    let sources = unsafe { ensure_script_sources(slot) };
    *sources.document_source.borrow_mut() = Some(SourceCode::create(Utf16String::default(), source.to_utf16_string()));
}

/// Forgets the source of the document, if it has any sources.
///
/// # Safety
///
/// The sources must be live, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_sources_clear_document_source(sources: *const ScriptSources) {
    // SAFETY: The caller passes live sources, or null.
    if let Some(sources) = unsafe { sources.as_ref() } {
        sources.document_source.borrow_mut().take();
    }
}

/// The source of the document, as a string that the caller owns, which is empty if it has none.
///
/// # Safety
///
/// The sources must be live, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_sources_document_source(sources: *const ScriptSources) -> usize {
    // SAFETY: The caller passes live sources, or null.
    let source = unsafe { sources.as_ref() }
        .and_then(|sources| sources.document_source.borrow().as_ref().map(|source| source.code()))
        .unwrap_or_default();
    source.into_raw()
}

/// The length of the source of the document, in code units.
///
/// # Safety
///
/// The sources must be live, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_sources_document_source_length(sources: *const ScriptSources) -> usize {
    // SAFETY: The caller passes live sources, or null.
    unsafe { sources.as_ref() }
        .and_then(|sources| {
            sources
                .document_source
                .borrow()
                .as_ref()
                .map(|source| source.length_in_code_units())
        })
        .unwrap_or(0)
}

/// Writes the text of the source code of the script, as a string that the caller owns, and returns true, or returns
/// false if there is no such script.
///
/// # Safety
///
/// The sources must be live, or null, and the text must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_sources_text(
    sources: *const ScriptSources,
    script_id: u64,
    text: *mut usize,
) -> bool {
    // SAFETY: The caller passes live sources, or null.
    let Some(sources) = (unsafe { sources.as_ref() }) else {
        return false;
    };
    let Some(code) = sources
        .sources
        .borrow()
        .get(&script_id)
        .map(|source| source.source_code.code())
    else {
        return false;
    };
    // SAFETY: The caller passes writable memory for the text.
    unsafe { text.write(code.into_raw()) };
    true
}

/// The positions that a breakpoint can be set at in the script, sorted and without repeats, whose count this writes.
/// They stay valid as long as the sources do.
///
/// # Safety
///
/// The sources must be live, or null, and the count must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_sources_breakpoint_positions(
    sources: *const ScriptSources,
    script_id: u64,
    count: *mut usize,
) -> *const ScriptRegistryBreakpointPosition {
    // SAFETY: The caller passes writable memory for the count.
    unsafe { count.write(0) };
    // SAFETY: The caller passes live sources, or null.
    let Some(sources) = (unsafe { sources.as_ref() }) else {
        return core::ptr::null();
    };
    let map = sources.sources.borrow();
    let Some(source) = map.get(&script_id) else {
        return core::ptr::null();
    };
    // NB: Function bodies are compiled lazily, so the live executables do not necessarily contain every breakpoint
    //     position. This compiles a copy of the source that needs no VM, once, when DevTools first asks.
    let positions = source.breakpoint_positions.get_or_init(|| {
        breakpoint_positions_for_source(
            &source.source_code.code(),
            source.program_type,
            source.line_number_offset,
        )
        .into_iter()
        .map(|position| ScriptRegistryBreakpointPosition {
            line: position.line,
            column: position.column,
        })
        .collect()
    });
    // SAFETY: The caller passes writable memory for the count.
    unsafe { count.write(positions.len()) };
    // NB: The positions live on the heap of their vector, which keeps them where they are as long as the source is
    //     registered, which it is for as long as the sources live.
    positions.as_ptr()
}

/// The source code of the script, with a reference that the caller owns, or null if there is no such script.
///
/// # Safety
///
/// The sources must be live, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_sources_source_code(
    sources: *const ScriptSources,
    script_id: u64,
) -> *const JSSourceCode {
    // SAFETY: The caller passes live sources, or null.
    let Some(sources) = (unsafe { sources.as_ref() }) else {
        return core::ptr::null();
    };
    let map = sources.sources.borrow();
    let Some(source) = map.get(&script_id) else {
        return core::ptr::null();
    };
    let source_code = Rc::clone(&source.source_code);
    let pointer = source_code_into_abi(&source_code);
    core::mem::forget(source_code);
    pointer
}

/// The identifier of the script whose source code this is, or 0 if there is no such script.
///
/// # Safety
///
/// The sources must be live, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_sources_script_id_of_source_code(
    sources: *const ScriptSources,
    source_code: *const JSSourceCode,
) -> u64 {
    // SAFETY: The caller passes live sources, or null.
    let Some(sources) = (unsafe { sources.as_ref() }) else {
        return 0;
    };
    sources
        .sources
        .borrow()
        .iter()
        .find(|(_, source)| source_code_into_abi(&source.source_code) == source_code)
        .map_or(0, |(script_id, _)| *script_id)
}
