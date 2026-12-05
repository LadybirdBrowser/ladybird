/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::LayoutNodeArena;
use super::formatting_context::FormattingContextType;
use super::layout_node_arena::IntrinsicSizeCacheKind;
use super::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use std::ffi::c_void;
use std::fmt::Write;

type AppendText = unsafe extern "C" fn(*mut c_void, *const u8, usize);
/// Describes the row in the slot of the document whose host it is handed, as the row's layout node describes itself.
pub(crate) type DescribeNode =
    unsafe extern "C" fn(*const DocumentHost, &crate::render_state::BegunRead, NodeSlotId, *mut c_void, AppendText);

#[derive(Clone)]

struct Trace {
    lines: Vec<Line>,
    depth: usize,
    records_tree_builds: bool,
}

/// One traced event: what it says, and the box it names, if any. The box is named once the pass is
/// over, since naming it asks the document, which a pass cannot do.
#[derive(Clone)]
struct Line {
    depth: usize,
    prefix: &'static str,
    owner: Option<NodeSlotId>,
    owner_name: Option<String>,
    text: String,
}

/// Observation belongs to the document, not to a single pass: geometry reads and
/// style stabilization can cause several passes within one measured mutation. The document keeps
/// the trace here between passes, and the layout stage's recorder takes it over for each pass.
#[derive(Clone, Default)]
pub(crate) struct TraceRecord(Option<Trace>);

/// What a layout pass records its events into: the trace it took over from the document.
#[derive(Default)]
pub(crate) struct LayoutTrace(std::sync::Mutex<Option<Trace>>);

/// The events traced while a scope lives nest under the line that opened it.
pub(super) struct Scope<'a> {
    trace: &'a LayoutTrace,
    line: usize,
}

impl Scope<'_> {
    /// Adds `text` to the end of the line that opened the scope.
    pub(super) fn append(&self, text: &str) {
        self.trace.state().as_mut().unwrap().lines[self.line]
            .text
            .push_str(text);
    }
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        self.trace.state().as_mut().unwrap().depth -= 1;
    }
}

fn begun_trace(previous: Option<&Trace>, records_tree_builds: bool) -> Trace {
    assert!(previous.is_none_or(|trace| trace.depth == 0));
    Trace {
        lines: Vec::new(),
        depth: 0,
        records_tree_builds,
    }
}

fn text_of(trace: Option<Trace>) -> String {
    let Some(trace) = trace else {
        return String::new();
    };
    assert_eq!(trace.depth, 0, "incomplete layout trace");
    let mut text = String::new();
    for line in trace.lines {
        writeln!(
            text,
            "{}{}{}{}",
            "  ".repeat(line.depth),
            line.prefix,
            line.owner_name.unwrap_or_default(),
            line.text
        )
        .unwrap();
    }
    text
}

impl TraceRecord {
    pub(super) fn begin(&mut self, records_tree_builds: bool) {
        self.0 = Some(begun_trace(self.0.as_ref(), records_tree_builds));
    }

    pub(super) fn records_tree_builds(&self) -> bool {
        self.0.as_ref().is_some_and(|trace| trace.records_tree_builds)
    }

    /// Traces a layout tree build: whether it built the whole tree again, or escaped the subtrees it rebuilt, the
    /// boxes whose subtrees it rebuilt, and the boxes it created that are still live. A build of the whole tree
    /// created every box, which it does not list.
    pub(super) fn note_tree_build(
        &mut self,
        rebuilt_whole_tree: bool,
        escaped_rebuild_roots: bool,
        rebuilt_subtree_roots: &[NodeSlotId],
        created: &[NodeSlotId],
    ) {
        let Some(trace) = self.0.as_mut().filter(|trace| trace.records_tree_builds) else {
            return;
        };
        let depth = trace.depth;
        let header = match (rebuilt_whole_tree, escaped_rebuild_roots) {
            (true, _) => "build WHOLE TREE",
            (false, true) => "build ESCAPED",
            (false, false) => "build",
        };
        trace.lines.push(Line {
            depth,
            prefix: header,
            owner: None,
            owner_name: None,
            text: String::new(),
        });
        let mut push = |owner: NodeSlotId, text: &str| {
            trace.lines.push(Line {
                depth: depth + 1,
                prefix: "",
                owner: Some(owner),
                owner_name: None,
                text: text.into(),
            });
        };
        for &root in rebuilt_subtree_roots {
            push(root, " REBUILD");
        }
        if !rebuilt_whole_tree {
            for &box_ in created {
                push(box_, " CREATE");
            }
        }
    }

    pub(super) fn take(&mut self) -> String {
        text_of(self.0.take())
    }

    /// The boxes the traced events name and that are not named yet, each by its line. A box whose row says what it is
    /// is named from the row; the host describes the rest.
    fn unnamed_owners(&self, arena: &LayoutNodeArena) -> Vec<UnnamedOwner> {
        let Some(trace) = self.0.as_ref() else {
            return Vec::new();
        };
        trace
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.owner_name.is_none())
            .filter_map(|(line, Line { owner, .. })| {
                let row = (*owner)?;
                Some(UnnamedOwner {
                    line,
                    row,
                    name: name_from_row(arena, row),
                })
            })
            .collect()
    }

    /// Names the boxes of the traced events at the lines `names` gives.
    fn name_owners(&mut self, names: Vec<(usize, String)>) {
        let Some(trace) = self.0.as_mut() else {
            return;
        };
        for (line, name) in names {
            trace.lines[line].owner_name = Some(name);
        }
    }
}

impl LayoutTrace {
    fn state(&self) -> std::sync::MutexGuard<'_, Option<Trace>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(test)]
    fn begin(&self) {
        let begun = begun_trace(self.state().as_ref(), false);
        *self.state() = Some(begun);
    }

    #[cfg(test)]
    fn take(&self) -> String {
        text_of(self.state().take())
    }

    fn scope(
        &self,
        prefix: &'static str,
        owner: Option<NodeSlotId>,
        text: impl FnOnce() -> String,
    ) -> Option<Scope<'_>> {
        let mut state = self.state();
        let trace = state.as_mut()?;
        let line = trace.lines.len();
        trace.lines.push(Line {
            depth: trace.depth,
            prefix,
            owner,
            owner_name: None,
            text: text(),
        });
        trace.depth += 1;
        Some(Scope { trace: self, line })
    }

    pub(super) fn is_recording(&self) -> bool {
        self.state().is_some()
    }

    /// Takes over the trace the document kept in `record`, for a pass to go on with it.
    pub(super) fn take_over_from(&self, record: &mut TraceRecord) {
        *self.state() = record.0.take();
    }

    /// Hands the trace back to `record` once the pass is over.
    pub(super) fn hand_back_to(&self, record: &mut TraceRecord) {
        record.0 = self.state().take();
    }

    pub(super) fn pass(&self, partial_root: Option<NodeSlotId>) -> Option<Scope<'_>> {
        match partial_root {
            Some(root) => self.scope("layout PARTIAL ", Some(root), String::new),
            None => self.scope("layout FULL", None, String::new),
        }
    }
}

/// Where a pass view records the events of its runs: the pass's trace, or nowhere for the view of a run whose result is
/// discarded.
#[derive(Clone, Copy)]
pub(crate) struct LayoutTraceTarget<'a>(Option<&'a LayoutTrace>);

impl<'a> LayoutTraceTarget<'a> {
    pub(super) fn recording_into(trace: &'a LayoutTrace) -> Self {
        Self(Some(trace))
    }

    pub(super) fn recording_nothing() -> Self {
        Self(None)
    }

    /// How many lines the trace holds so far, where it records.
    pub(super) fn line_count(self) -> Option<usize> {
        self.0?.state().as_ref().map(|trace| trace.lines.len())
    }

    /// Forgets the lines traced since the trace held `count` of them, as for work done only to check other work.
    pub(super) fn forget_lines_since(self, count: usize) {
        if let Some(trace) = self.0
            && let Some(trace) = trace.state().as_mut()
        {
            trace.lines.truncate(count);
        }
    }

    fn scope(
        self,
        prefix: &'static str,
        owner: Option<NodeSlotId>,
        text: impl FnOnce() -> String,
    ) -> Option<Scope<'a>> {
        self.0?.scope(prefix, owner, text)
    }

    /// An in-flow block whose subtree is reused from the previous layout, moved to where the flow now puts it.
    pub(super) fn reused_in_flow_subtree(self, node: NodeSlotId) {
        drop(self.scope("", Some(node), || " REUSE IN-FLOW SUBTREE".into()));
    }

    /// A clean block-level box that its container moved by its shift record, without laying it out or placing it again.
    pub(super) fn shifted_block_level_box(self, node: NodeSlotId) {
        drop(self.scope("", Some(node), || " SHIFT".into()));
    }

    /// An intrinsic size of `node` that the measurement cache holds.
    pub(super) fn intrinsic_size_hit(self, node: NodeSlotId, kind: IntrinsicSizeCacheKind) {
        drop(self.scope("", Some(node), || {
            format!(" MEASURE {} (cache=hit)", intrinsic_size_name(kind))
        }));
    }

    /// An intrinsic size of `node` that the measurement cache does not hold. The work that measures it nests under it.
    pub(super) fn intrinsic_size_miss(self, node: NodeSlotId, kind: IntrinsicSizeCacheKind) -> Option<Scope<'a>> {
        self.scope("", Some(node), || {
            format!(" MEASURE {} (cache=miss)", intrinsic_size_name(kind))
        })
    }

    pub(super) fn run(
        self,
        root: NodeSlotId,
        fc_type: FormattingContextType,
        action: impl FnOnce() -> &'static str,
    ) -> Option<Scope<'a>> {
        self.scope("", Some(root), || {
            let context = match fc_type {
                FormattingContextType::Block => "block",
                FormattingContextType::Flex => "flex",
                FormattingContextType::Grid => "grid",
                FormattingContextType::Table => "table",
                FormattingContextType::Svg => "svg",
                FormattingContextType::Math => "math",
                FormattingContextType::ReplacedWithChildren => "replaced-with-children",
                FormattingContextType::InternalReplaced => "internal-replaced",
                FormattingContextType::FrameSet => "frameset",
            };
            format!("/{context} {}", action())
        })
    }
}

fn intrinsic_size_name(kind: IntrinsicSizeCacheKind) -> &'static str {
    match kind {
        IntrinsicSizeCacheKind::MinContentInline => "min-content inline",
        IntrinsicSizeCacheKind::MaxContentInline => "max-content inline",
        IntrinsicSizeCacheKind::MaxContentBlock => "max-content block",
    }
}

/// A box a traced event names that is not named yet: the event's line, its row, and its name where the row says what
/// it is.
struct UnnamedOwner {
    line: usize,
    row: NodeSlotId,
    name: Option<String>,
}

/// The name of the box in `root` where its row says what it is: the viewport, or an anonymous or text row, which is
/// named the way its layout node describes itself, which saves making one.
fn name_from_row(arena: &LayoutNodeArena, root: NodeSlotId) -> Option<String> {
    let data = arena.data(root);
    let kind = data.kind.get();
    if kind == NodeKind::Viewport {
        return Some("@viewport".into());
    }
    if data.flags.get() & NodeFlag::Anonymous as u32 != 0 {
        return Some(format!("{kind:?}(anonymous)"));
    }
    (kind == NodeKind::TextNode).then(|| format!("{kind:?}<#text>"))
}

/// Has a running layout trace of `host`'s document name the boxes the passes it traced ran for. This runs once the
/// outermost pass is over, while the boxes the pass ran for are still live: a later mutation may remove them or reuse
/// their arena slots before JavaScript takes the trace. The host describes them through the callback it registered
/// when tracing began. Nothing happens without a trace.
pub(crate) fn name_layout_trace_owners(main_thread: &MainThread, read: &crate::render_state::BegunRead) {
    let Some(host) = main_thread.host() else {
        return;
    };
    // Only a trace that began registered the callback, so the host knows a document never traced has nothing to name.
    let Some(describe) = host.host_tables().layout_trace_describe_node.get() else {
        return;
    };
    let owners = super::shell_reads::read_arena(host, read, (), |arena, ()| arena.layout_trace.unnamed_owners(arena));
    if owners.is_empty() {
        return;
    }
    let names = owners
        .into_iter()
        .map(|owner| {
            (
                owner.line,
                owner
                    .name
                    .unwrap_or_else(|| describe_node(host, read, owner.row, describe)),
            )
        })
        .collect();
    super::layout_changes::queue(host, super::layout_changes::LayoutChange::NameLayoutTraceOwners(names));
}

fn describe_node(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    row: NodeSlotId,
    describe: DescribeNode,
) -> String {
    unsafe extern "C" fn append(sink: *mut c_void, bytes: *const u8, length: usize) {
        // SAFETY: describe receives this live vector and supplies bytes valid for this call.
        unsafe { &mut *sink.cast::<Vec<u8>>() }.extend_from_slice(unsafe { ak::slice_from_raw_parts(bytes, length) });
    }
    let mut bytes = Vec::<u8>::new();
    // SAFETY: The pass is over, and the rows it ran for are live; describe copies the row's description synchronously
    // without changing layout.
    unsafe { describe(host, read, row, (&raw mut bytes).cast(), append) };
    String::from_utf8(bytes).expect("layout trace label must be UTF-8")
}

impl LayoutNodeArena {
    /// Names the boxes of the traced events at the lines `names` gives.
    pub(crate) fn name_layout_trace_owners(&mut self, names: Vec<(usize, String)>) {
        self.layout_trace.name_owners(names);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_begin_layout_trace(host: &DocumentHost, describe_node: DescribeNode, tree_builds: bool) {
    host.host_tables().layout_trace_describe_node.set(Some(describe_node));
    super::layout_changes::queue(
        host,
        super::layout_changes::LayoutChange::BeginLayoutTrace { tree_builds },
    );
}

/// # Safety
///
/// `host` must be a live document host, on its document's thread, and `append_text` must synchronously copy the
/// supplied bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_take_layout_trace(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    context: *mut c_void,
    append_text: AppendText,
) {
    let text = super::shell_reads::read_arena(host, read, (), |arena, ()| arena.layout_trace.take());
    unsafe { append_text(context, text.as_ptr(), text.len()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_trace_does_not_construct_labels() {
        let trace = LayoutTrace::default();
        assert!(trace.scope("", None, || panic!("disabled observation")).is_none());
        assert_eq!(trace.take(), "");
    }

    #[test]
    fn preserves_nesting_repeated_runs_and_multiple_passes() {
        let trace = LayoutTrace::default();
        trace.begin();
        {
            let _pass = trace.scope("layout FULL", None, String::new);
            let _run = trace.scope("@viewport/block RUN (cache=bypass)", None, String::new);
            {
                let _child = trace.scope("#child/block REUSE SUBTREE", None, String::new);
            }
            let _child = trace.scope("#child/block RUN (cache=miss)", None, String::new);
        }
        {
            let _pass = trace.scope("layout PARTIAL #boundary", None, String::new);
        }
        assert_eq!(
            trace.take(),
            "layout FULL\n  @viewport/block RUN (cache=bypass)\n    #child/block REUSE SUBTREE\n    #child/block RUN (cache=miss)\nlayout PARTIAL #boundary\n"
        );
        assert!(trace.scope("", None, || panic!("take must disable tracing")).is_none());
        assert_eq!(trace.take(), "");
    }

    #[test]
    fn measurement_misses_hold_their_work_and_hits_hold_nothing() {
        let trace = LayoutTrace::default();
        trace.begin();
        {
            let _pass = trace.scope("layout FULL", None, String::new);
            let target = LayoutTraceTarget::recording_into(&trace);
            {
                let miss = target
                    .intrinsic_size_miss(NodeSlotId::new(1, 1), IntrinsicSizeCacheKind::MaxContentInline)
                    .unwrap();
                drop(target.intrinsic_size_miss(NodeSlotId::new(2, 1), IntrinsicSizeCacheKind::MaxContentInline));
                miss.append(" FROM ITEMS");
            }
            target.intrinsic_size_hit(NodeSlotId::new(1, 1), IntrinsicSizeCacheKind::MinContentInline);
        }
        // The owners are not named, so each line starts with the indentation and the space before the event.
        assert_eq!(
            trace.take(),
            concat!(
                "layout FULL\n",
                "   MEASURE max-content inline (cache=miss) FROM ITEMS\n",
                "     MEASURE max-content inline (cache=miss)\n",
                "   MEASURE min-content inline (cache=hit)\n",
            )
        );
    }

    #[test]
    fn begin_discards_previous_events() {
        let trace = LayoutTrace::default();
        trace.begin();
        drop(trace.scope("old pass", None, String::new));
        trace.begin();
        assert_eq!(trace.take(), "");
    }

    #[test]
    fn owners_are_named_through_the_registered_callback_once_the_pass_is_over() {
        unsafe extern "C" fn describe(
            _: *const DocumentHost,
            _: &crate::render_state::BegunRead,
            _: NodeSlotId,
            sink: *mut c_void,
            append: AppendText,
        ) {
            let name = b"Box<div>#owner";
            // SAFETY: The trace hands a live sink and its append function.
            unsafe { append(sink, name.as_ptr(), name.len()) };
        }
        let mut arena = LayoutNodeArena::new();
        let owner = arena.allocate_for_test();
        arena.write_shape(owner.slot).set_kind(NodeKind::BlockContainer);
        let host = crate::render_state::DocumentHost::for_test();
        let host_tables = host.host_tables();
        host_tables.layout_trace_describe_node.set(Some(describe));
        let main_thread = MainThread::for_test_with_host(&host);

        arena.layout_trace.begin(false);
        arena.begin_active_layout_pass();
        let recorder = LayoutTrace::default();
        recorder.take_over_from(&mut arena.layout_trace);
        drop(LayoutTraceTarget::recording_into(&recorder).run(owner.slot, FormattingContextType::Block, || "RUN"));
        recorder.hand_back_to(&mut arena.layout_trace);
        assert!(arena.leave_active_layout_pass());
        let names = arena
            .layout_trace
            .unnamed_owners(&arena)
            .into_iter()
            .map(|owner| {
                (
                    owner.line,
                    owner
                        .name
                        .unwrap_or_else(|| describe_node(&host, host.read_for_test(), owner.row, describe)),
                )
            })
            .collect();
        arena.name_layout_trace_owners(names);
        assert_eq!(arena.layout_trace.take(), "Box<div>#owner/block RUN\n");
        arena
            .free_subtree(owner.slot)
            .destroy_shells_and_invoke_callbacks(&main_thread);
    }
}
