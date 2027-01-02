/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ops::ControlFlow;
use liballocator::Vector;

use ak::Utf16String;
use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, StandsFor, Wire, Writer};

use crate::gc::class::{ExternalMemorySize, GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::RecordedCell;
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::ecmascript_function_object::forwards_its_call;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::weak_map::WeakMap;
use crate::snapshot::{RealmLoader, expect};
use crate::source_range::SourceRange;
use crate::utf16::{Utf16View, utf16_string_external_memory_size};

#[derive(Snapshot)]
pub struct TracebackFrame {
    #[snapshot("function name")]
    pub function_name: Utf16String,
    #[snapshot("place")]
    pub cached_source_range: Option<SourceRange>,
}

impl TracebackFrame {
    /// The filename, line and column of the frame's source range, which are empty for a frame without one.
    pub fn source_position(&self) -> (Utf16View<'_>, u32, u32) {
        match &self.cached_source_range {
            Some(source_range) => (
                Utf16View::of_string(source_range.filename()),
                source_range.start.line,
                source_range.start.column,
            ),
            None => (Utf16View::Ascii(b""), 0, 0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactTraceback {
    No,
    Yes,
}

/// How a stack string writes each frame: indented, as "    at f (url:line:col)", or with an at sign, as
/// "f@url:line:col". The embedder picks the syntax, since scripts read it to tell engines apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum StackFrameSyntax {
    #[default]
    Indented = 0,
    AtSign = 1,
}

impl StackFrameSyntax {
    pub fn from_abi(syntax: u8) -> Self {
        match syntax {
            1 => Self::AtSign,
            _ => Self::Indented,
        }
    }
}

/// The initial value of Error.stackTraceLimit.
pub const DEFAULT_STACK_TRACE_LIMIT: i32 = 10;

/// How many frames an error keeps at least while the VM keeps long stack traces, as it does for a debugger that lists
/// them.
pub const LONG_STACK_TRACE_FRAME_COUNT: usize = 200;

/// How many frames a new error keeps: the value of Error.stackTraceLimit on the %Error% of the realm whose script the
/// frames are captured for, cut to an integer, with negative numbers and NaN as 0 and Infinity as every frame, and the
/// initial value for no realm. None, for no stack at all, when the property is not a number, which includes an accessor
/// (whose getter is never called) and a deleted property. The other engines limit their stacks too, and pages read and
/// set this property to see the frames they expect.
///
/// NB: The realm is that of the frames, not the current one: the host may create an error in steps that run in the
///     realm of its choice while code of another realm runs, and the length of a stack is for the script that sees it.
pub fn stack_trace_limit(vm: &Vm, realm: Option<Gc<Realm>>) -> Option<usize> {
    let Some(realm) = realm else {
        return Some(DEFAULT_STACK_TRACE_LIMIT as usize);
    };
    let error_constructor = realm.intrinsics().error_constructor(vm);
    let value = error_constructor.storage_get(vm, &NAMES.stackTraceLimit)?.value;
    if value.is_int32() {
        return Some(usize::try_from(value.as_i32()).unwrap_or(0));
    }
    if !value.is_number() {
        return None;
    }
    // NB: The cast saturates, and takes NaN to 0.
    Some(value.as_f64() as usize)
}

/// Which of the innermost frames a stack leaves out.
#[derive(Clone, Copy)]
pub enum SkippedFrames {
    /// That many frames.
    Count(usize),
    /// Every frame up to the innermost frame of the function, and that frame too: all of them if the function has no
    /// frame on the stack.
    UpToFrameOf(Gc<FunctionObject>),
}

/// [[ErrorData]]: the call stack an error was created on.
#[derive(Trace, Snapshot)]
pub struct ErrorData {
    #[gc(untraced)]
    #[snapshot("frames")]
    traceback: Vec<TracebackFrame>,
    /// How many of the frames, from the innermost, the stack string shows, or None for an error without a stack, whose
    /// stack is undefined. Such an error has frames only while the VM keeps long stack traces.
    #[snapshot("frames shown")]
    shown_frame_count: Option<usize>,
    /// How many of the frames, from the innermost, the error would keep if the VM kept no long stack traces. What script
    /// can observe, such as the location of an error event, reads only these, so it does not change while a debugger is
    /// attached. Unlike shown_frame_count, it counts the outermost execution context when the walk got to it inside the
    /// limit.
    #[snapshot("frames for script")]
    script_visible_frame_count: usize,
    #[snapshot("stack")]
    cached_string: RecordedCell<Option<Gc<PrimitiveString>>>,
    /// Whether the error data keeps the stack string of its object itself, see ErrorData::set_cached_string().
    #[snapshot(made_again = "an Error keeps its stack itself", init = true)]
    caches_string: bool,
}

impl ErrorData {
    pub(crate) fn check_loaded(&self) -> Result<(), Refusal> {
        let shown_or_visible = self.shown_frame_count.unwrap_or(0).max(self.script_visible_frame_count);
        expect(
            shown_or_visible <= self.traceback.len(),
            "an error shows more frames than it has",
        )
    }

    /// Error data of an error of the realm, with the frames that script of the realm may see (see
    /// Vm::realm_may_see_frame()).
    pub fn new(vm: &Vm, realm: Option<Gc<Realm>>) -> Self {
        Self::capture(vm, realm, SkippedFrames::Count(0), stack_trace_limit(vm, realm))
    }

    /// Error data with the frames below those that `skipped_frames` leaves out, as Error.captureStackTrace() captures
    /// it: the frames that script of the realm of the object may see, up to the limit of the current realm, that of
    /// the Error constructor that runs.
    pub fn new_skipping(vm: &Vm, realm: Option<Gc<Realm>>, skipped_frames: SkippedFrames) -> Self {
        Self::capture(vm, realm, skipped_frames, stack_trace_limit(vm, vm.current_realm()))
    }

    /// Error data captured by an Error constructor, whose own frame is the innermost one. A stack string shows the
    /// code that made the error, never the constructors that made it: the frames up to and including the innermost
    /// frame of `new_target`, which are those of the constructors of the subclasses an error class extends, are left
    /// out. When `new_target` has no frame on the stack, as with Reflect.construct(), only the frame of the
    /// constructor itself is.
    pub fn new_in_constructor(vm: &Vm, realm: Option<Gc<Realm>>, new_target: Gc<FunctionObject>) -> Self {
        let mut frames_up_to_new_target = 0;
        let mut found_new_target = false;
        vm.for_each_stack_frame_top_to_bottom(|frame| {
            // NB: The count is of the frames that capture() walks, which are not those of forwarding builtins.
            if frame.function.is_some_and(|function| forwards_its_call(vm, function)) {
                return ControlFlow::Continue(());
            }
            frames_up_to_new_target += 1;
            if frame.function == Some(new_target) {
                found_new_target = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        let skipped_frames = if found_new_target { frames_up_to_new_target } else { 1 };
        Self::capture(
            vm,
            realm,
            SkippedFrames::Count(skipped_frames),
            stack_trace_limit(vm, realm),
        )
    }

    /// Error data with every frame of the call stack, whatever Error.stackTraceLimit is, for a trace of the running code
    /// that is not the stack of an error.
    pub fn with_whole_stack(vm: &Vm) -> Self {
        Self::capture(vm, vm.current_realm(), SkippedFrames::Count(0), Some(usize::MAX))
    }

    /// Error data with a stack of no frames, as an error created while no code runs has.
    fn without_frames() -> Self {
        Self {
            traceback: Vec::new(),
            shown_frame_count: Some(0),
            script_visible_frame_count: 0,
            cached_string: RecordedCell::new(None),
            caches_string: true,
        }
    }

    /// Error data for an exception whose source location came from another agent.
    pub fn from_source_range(source_range: SourceRange) -> Self {
        Self {
            traceback: vec![TracebackFrame {
                function_name: Utf16String::default(),
                cached_source_range: Some(source_range),
            }],
            shown_frame_count: Some(0),
            script_visible_frame_count: 1,
            cached_string: RecordedCell::new(None),
            caches_string: true,
        }
    }

    /// Error data with at most `limit` frames below those that `skipped_frames` leaves out, or with no stack for a
    /// `limit` of None. While the VM keeps long stack traces, it keeps at least LONG_STACK_TRACE_FRAME_COUNT frames for
    /// the debugger, even with no stack, but the stack string and the script-visible frames stay as without them.
    fn capture(vm: &Vm, realm: Option<Gc<Realm>>, skipped_frames: SkippedFrames, limit: Option<usize>) -> Self {
        let captured_limit = match limit {
            Some(limit) if vm.keeps_long_stack_traces() => limit.max(LONG_STACK_TRACE_FRAME_COUNT),
            Some(limit) => limit,
            None if vm.keeps_long_stack_traces() => LONG_STACK_TRACE_FRAME_COUNT,
            None => {
                return Self {
                    traceback: Vec::new(),
                    shown_frame_count: None,
                    script_visible_frame_count: 0,
                    cached_string: RecordedCell::new(None),
                    caches_string: true,
                };
            }
        };
        let (traceback, reached_limit, outermost_frame_is_hidden) =
            Self::populate_stack(vm, realm, skipped_frames, captured_limit);
        // NB: A stack string leaves out the outermost execution context, the last frame when the walk got to it.
        let frame_count = if reached_limit || outermost_frame_is_hidden {
            traceback.len()
        } else {
            traceback.len().saturating_sub(1)
        };
        let shown_frame_count = limit.map(|limit| frame_count.min(limit));
        let script_visible_frame_count = limit.map_or(0, |limit| traceback.len().min(limit));
        Self {
            traceback,
            shown_frame_count,
            script_visible_frame_count,
            cached_string: RecordedCell::new(None),
            caches_string: true,
        }
    }

    pub fn traceback_storage_size(&self) -> usize {
        self.traceback.capacity() * size_of::<TracebackFrame>()
    }

    pub fn external_memory_size(&self) -> usize {
        let function_names_size: usize = self
            .traceback
            .iter()
            .map(|frame| utf16_string_external_memory_size(&frame.function_name))
            .sum();
        self.traceback_storage_size() + function_names_size
    }

    /// The frames from the running one down, after those `skipped_frames` leaves out, until there are `limit` of
    /// them, and whether the walk stopped there with frames left below. The walk never goes further, so capture costs
    /// the same at any depth, except for the walk to the frame of a function that has none.
    ///
    /// The frames that script of the realm whose error this is may not see are left out, as if they were not there (see
    /// Vm::realm_may_see_frame()). That realm need not be the current one, as for an error that the host creates in
    /// the realm of a script while code of another realm runs. The frames are left out here, at capture, so that no
    /// script of another realm can read them from the error later. The last value says whether the outermost frame the
    /// walk got to was one of them. The frames that run no code count as such frames, as script knows nothing of them.
    ///
    /// The frames of the builtins that forward their call to another function are left out too, as JIT code calls
    /// and constructs their targets without them (see forwards_its_call()).
    fn populate_stack(
        vm: &Vm,
        observer: Option<Gc<Realm>>,
        mut skipped_frames: SkippedFrames,
        limit: usize,
    ) -> (Vec<TracebackFrame>, bool, bool) {
        let mut traceback = Vec::new();
        let mut reached_limit = false;
        let mut outermost_frame_is_hidden = false;
        vm.for_each_stack_frame_top_to_bottom(|frame| {
            if frame.function.is_some_and(|function| forwards_its_call(vm, function)) {
                return ControlFlow::Continue(());
            }
            match skipped_frames {
                SkippedFrames::Count(0) => {}
                SkippedFrames::Count(count) => {
                    skipped_frames = SkippedFrames::Count(count - 1);
                    return ControlFlow::Continue(());
                }
                SkippedFrames::UpToFrameOf(function) => {
                    if frame.function == Some(function) {
                        skipped_frames = SkippedFrames::Count(0);
                    }
                    return ControlFlow::Continue(());
                }
            }
            // NB: A full traceback stops the walk at the next frame, hidden or not, so that capture never walks all the
            //     hidden frames below. That does not change what script sees: capture() shows every frame of a traceback
            //     that reached the limit, as of one whose outermost frame is hidden.
            if traceback.len() == limit {
                reached_limit = true;
                return ControlFlow::Break(());
            }
            if !frame.runs_code() || !vm.realm_may_see_frame(observer, &frame) {
                outermost_frame_is_hidden = true;
                return ControlFlow::Continue(());
            }
            outermost_frame_is_hidden = false;
            traceback.push(TracebackFrame {
                function_name: frame
                    .function
                    .map(|function| function.name_for_call_stack())
                    .unwrap_or_default(),
                cached_source_range: frame.source_range(),
            });
            ControlFlow::Continue(())
        });
        (traceback, reached_limit, outermost_frame_is_hidden)
    }

    /// Every frame the error kept, for a debugger that lists them.
    pub fn traceback(&self) -> &[TracebackFrame] {
        &self.traceback
    }

    /// The frames the error would keep if the VM kept no long stack traces, for what script can observe.
    pub fn script_visible_traceback(&self) -> &[TracebackFrame] {
        &self.traceback[..self.script_visible_frame_count]
    }

    /// Whether the error has a stack string; its stack is undefined if not, even with frames kept for a debugger.
    pub fn has_stack(&self) -> bool {
        self.shown_frame_count.is_some()
    }

    /// Keeps the stack string that the stack getter built for the object, whose error data this is. Each object builds
    /// its stack string from its own name and message, so the string of an object whose error data the objects of
    /// several realms share, that of an error data cell, goes in a map of the object's realm, keyed weakly by the object.
    pub fn set_cached_string(&self, vm: &Vm, object: &Object, string: Gc<PrimitiveString>) {
        if self.caches_string {
            self.cached_string.set(Some(string));
            return;
        }
        let realm = object.shape().realm();
        let strings = &realm.storage.stack_strings_of_objects_with_shared_error_data;
        let map = match strings.get() {
            Some(map) => map,
            None => {
                let map = WeakMap::create(vm, realm);
                strings.set(Some(map));
                map
            }
        };
        map.weak_map_set(
            vm,
            Value::from_object(object.as_gc()).as_cell(),
            Value::from_string(string),
        );
    }

    /// The stack string that set_cached_string() kept for the object, whose error data this is.
    pub fn cached_string(&self, object: &Object) -> Option<Gc<PrimitiveString>> {
        if self.caches_string {
            return self.cached_string.get();
        }
        let map = object
            .shape()
            .realm()
            .storage
            .stack_strings_of_objects_with_shared_error_data
            .get()?;
        Some(
            map.weak_map_get(Value::from_object(object.as_gc()).as_cell())?
                .as_string(),
        )
    }

    pub fn stack_string(&self, compact: CompactTraceback) -> Utf16String {
        self.stack_string_with_syntax(compact, StackFrameSyntax::Indented)
    }

    pub fn stack_string_with_syntax(&self, compact: CompactTraceback, syntax: StackFrameSyntax) -> Utf16String {
        let used_frames = self.shown_frame_count.unwrap_or(0);
        if used_frames == 0 {
            return Utf16String::default();
        }

        let mut stack_string_builder: Vector<u16> = Vector::new();

        let append_frame = |builder: &mut Vector<u16>, frame: &TracebackFrame| {
            let function_name = Utf16View::of_string(&frame.function_name);
            let (filename, line, column) = frame.source_position();
            if syntax == StackFrameSyntax::AtSign {
                // "f@url:line:col", "@url:line:col" for a frame without a name, and "[native code]" in place of a
                // location for a frame without one.
                function_name.append_to(builder);
                builder.push(u16::from(b'@'));
                if !filename.is_empty() || line != 0 || column != 0 {
                    filename.append_to(builder);
                    builder.extend(format!(":{line}:{column}\n").encode_utf16());
                } else {
                    builder.extend("[native code]\n".encode_utf16());
                }
                return;
            }
            builder.extend("    at ".encode_utf16());
            // Note: Since we don't know whether we have a valid SourceRange here we just check for some default values.
            if !filename.is_empty() || line != 0 || column != 0 {
                if function_name.is_empty() {
                    filename.append_to(builder);
                    builder.extend(format!(":{line}:{column}\n").encode_utf16());
                } else {
                    function_name.append_to(builder);
                    builder.extend(" (".encode_utf16());
                    filename.append_to(builder);
                    builder.extend(format!(":{line}:{column})\n").encode_utf16());
                }
            } else {
                if function_name.is_empty() {
                    builder.extend("<unknown>".encode_utf16());
                } else {
                    function_name.append_to(builder);
                }
                builder.push(u16::from(b'\n'));
            }
        };

        let is_same_frame = |a: &TracebackFrame, b: &TracebackFrame| {
            if a.function_name.is_empty() && b.function_name.is_empty() {
                let (filename_a, line_a, _) = a.source_position();
                let (filename_b, line_b, _) = b.source_position();
                return filename_a == filename_b && line_a == line_b;
            }
            a.function_name == b.function_name
        };

        // Note: The error's name and message get prepended by Error.prototype.stack
        let mut repetitions: usize = 0;
        for i in 0..used_frames {
            let frame = &self.traceback[i];
            if compact == CompactTraceback::Yes && i + 1 < used_frames {
                let next_traceback_frame = &self.traceback[i + 1];
                if is_same_frame(frame, next_traceback_frame) {
                    repetitions += 1;
                    continue;
                }
            }
            if repetitions > 4 {
                // If more than 5 (1 + >4) consecutive function calls with the same name, print
                // the name only once and show the number of repetitions instead. This prevents
                // printing ridiculously large call stacks of recursive functions.
                append_frame(&mut stack_string_builder, frame);
                stack_string_builder.extend(format!("    {repetitions} more calls\n").encode_utf16());
            } else {
                for _ in 0..repetitions + 1 {
                    append_frame(&mut stack_string_builder, frame);
                }
            }
            repetitions = 0;
        }
        for _ in 0..repetitions {
            append_frame(&mut stack_string_builder, &self.traceback[used_frames - 1]);
        }

        Utf16String::from_utf16(&stack_string_builder)
    }
}

/// The [[ErrorData]] of a host object that is not an Error, such as a DOMException, in a cell of its own, which the
/// embedder keeps alive with the object.
#[repr(C)]
#[derive(Trace)]
pub struct ErrorDataCell {
    header: CellHeader,
    error_data: ErrorData,
    /// The realm whose script may see the frames of the error data, for the objects of other realms that give the cell
    /// as their error data. See ErrorDataCell::error_data_for().
    realm: Option<Gc<Realm>>,
}

define_cell!(ErrorDataCell, Other, external_memory_size: external_memory_size);

/// The [[ErrorData]] of a host object, as a part of the record of the object.
pub struct SavedErrorData(Gc<ErrorDataCell>);

impl SnapshotField for SavedErrorData {
    fn wire() -> Wire {
        <(Option<Gc<Realm>>, ErrorData)>::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.0.realm.write(writer);
        self.0.error_data.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (realm, error_data) = <(Option<Gc<Realm>>, ErrorData)>::read(loader)?;
        error_data.check_loaded()?;
        let vm = RealmLoader::of(loader).vm;
        Ok(Self(ErrorDataCell::create(vm, error_data, realm)))
    }
}

impl StandsFor<Gc<ErrorDataCell>> for SavedErrorData {
    fn of(cell: &Gc<ErrorDataCell>, _: &mut Writer<'_>) -> Self {
        Self(*cell)
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<Gc<ErrorDataCell>, Refusal> {
        Ok(self.0)
    }
}

impl ExternalMemorySize for ErrorDataCell {
    fn external_memory_size(&self) -> usize {
        self.error_data.external_memory_size()
    }
}

impl ErrorDataCell {
    /// ErrorDataCell::capture(vm): error data with the call stack of the running execution context, as script of the
    /// realm of the running code may see it.
    ///
    /// NB: The host creates such objects in steps that run in a realm of its choice, as that of a settings object, which
    ///     is not that of the script whose code caused them and reads them, so the frames are those of the running code.
    pub fn capture(vm: &Vm) -> Gc<ErrorDataCell> {
        // NB: With no code running, as in a task, the stack has no frames of script, only the execution contexts of the
        //     host, which would show as frames without a location. A stack of no frames is also what a reader that may
        //     not see the frames of a cell gets, so it cannot tell the two apart.
        let Some(realm) = vm.realm_of_running_code() else {
            return Self::create(vm, ErrorData::without_frames(), None);
        };
        Self::create(vm, ErrorData::new(vm, Some(realm)), Some(realm))
    }

    /// Error data for an exception whose source location came from another agent.
    pub fn from_source_range(vm: &Vm, source_range: SourceRange) -> Gc<ErrorDataCell> {
        Self::create(vm, ErrorData::from_source_range(source_range), None)
    }

    /// Error data with a stack of no frames, which the VM keeps one cell of for every reader that may not see the
    /// frames of a cell (see Vm::error_data_cell_without_frames()).
    pub(crate) fn without_frames(vm: &Vm) -> Gc<ErrorDataCell> {
        Self::create(vm, ErrorData::without_frames(), None)
    }

    fn create(vm: &Vm, mut error_data: ErrorData, realm: Option<Gc<Realm>>) -> Gc<ErrorDataCell> {
        error_data.caches_string = false;
        let cell = vm.heap().allocate(|_| Self {
            header: CellHeader::for_class(Self::CLASS),
            error_data,
            realm,
        });
        vm.heap()
            .did_allocate_external_memory(cell.error_data.traceback_storage_size());
        cell
    }

    pub fn error_data(&self) -> &ErrorData {
        &self.error_data
    }

    /// The error data that an object of the reading realm gives: a stack of no frames, as an error created while no
    /// code runs has, if script of that realm may not see the frames of the realm that the cell captured them for, as a
    /// host object that the objects of several realms share may have been created while code of another realm ran.
    ///
    /// NB: The reader cannot tell this from an object that the host created in a task. The readers share that error data,
    ///     which keeps no stack string itself, as no error data of a cell does. What it gives is always the error data of
    ///     an error data cell, as error_data_into_abi() requires.
    pub fn error_data_for<'a>(&'a self, vm: &'a Vm, reading_realm: Gc<Realm>) -> &'a ErrorData {
        match self.realm {
            Some(realm) if !vm.realm_may_see_frames_of_realm(reading_realm, realm) => {
                vm.error_data_cell_without_frames().error_data()
            }
            _ => &self.error_data,
        }
    }
}
