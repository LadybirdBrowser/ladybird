/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::partial_relayout::PlannedBoundary;
use super::*;
use rayon::prelude::*;
use std::sync::LazyLock;

#[derive(PartialEq, Eq)]
enum ForkMode {
    Sequential,
    OnStyleLayoutThreads,
    ReversedOnCallingThread,
}

struct ForkSettings {
    mode: ForkMode,
    forces_forks: bool,
    verifies_subtree_leases: bool,
}

static SUBTREE_LEASES_ARE_VERIFIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static FORK_SETTINGS: LazyLock<ForkSettings> = LazyLock::new(|| {
    let verification = std::env::var("LIBWEB_VERIFY_LAYOUT_FORKS").unwrap_or_default();
    let mode = if verification == "reversed" {
        ForkMode::ReversedOnCallingThread
    } else if std::env::var("LIBWEB_LAYOUT_THREADS").is_ok_and(|threads| threads == "1") {
        ForkMode::Sequential
    } else {
        ForkMode::OnStyleLayoutThreads
    };
    let verifies_subtree_leases = std::env::var("LIBWEB_VERIFY_LAYOUT_FORK_SCOPE").is_ok_and(|value| value == "1");
    SUBTREE_LEASES_ARE_VERIFIED.store(verifies_subtree_leases, std::sync::atomic::Ordering::Relaxed);
    ForkSettings {
        mode,
        forces_forks: matches!(verification.as_str(), "always" | "reversed"),
        verifies_subtree_leases,
    }
});

/// Whether layout forks its runs however few boxes they hold: where `LIBWEB_VERIFY_LAYOUT_FORKS` asks for it, or where the
/// document forces parallel layout (see [`LayoutNodeArena::forces_parallel_layout`]).
pub(super) fn forces_forks(pass: &LayoutPass<'_>) -> bool {
    FORK_SETTINGS.forces_forks || pass.arena().forces_parallel_layout()
}

const BOXES_COUNTED_PER_JOB: usize = 16;
const MINIMUM_BOXES_FORKED_FROM_A_STYLE_LAYOUT_THREAD: usize = 64;
pub(super) const MINIMUM_BOXES_FORKED_ONTO_STYLE_LAYOUT_THREADS: usize = 128;

/// Whether the siblings starting at `first` could supply enough jobs for a fork.
pub(super) fn may_fork_siblings(pass: &LayoutPass<'_>, first: Node) -> bool {
    pass.forks_runs()
        && !matches!(FORK_SETTINGS.mode, ForkMode::Sequential)
        && (!pass.next_sibling(first).is_invalid() || forces_forks(pass))
}

pub(super) fn can_fork_runs(pass: &LayoutPass<'_>) -> bool {
    pass.forks_runs()
        && match FORK_SETTINGS.mode {
            ForkMode::Sequential => false,
            ForkMode::ReversedOnCallingThread => true,
            ForkMode::OnStyleLayoutThreads => {
                rayon::current_thread_index().is_some() || style_layout_pool(pass).is_some()
            }
        }
}

pub(crate) fn fork_candidates<T: Copy>(
    pass: &LayoutPass<'_>,
    items: impl IntoIterator<Item = T>,
    root_of: impl Fn(T) -> Node,
) -> Vec<T> {
    if !can_fork_runs(pass) {
        return Vec::new();
    }
    let on_style_layout_thread = rayon::current_thread_index().is_some();
    let arena = pass.arena();
    let candidates: Vec<_> = items
        .into_iter()
        .filter(|&item| !arena.data(root_of(item)).first_child.get().is_invalid())
        .collect();
    if forces_forks(pass) {
        return candidates;
    }
    if candidates.len() < 2 {
        return Vec::new();
    }

    // Only count until we have enough work for a fork. When starting
    // outside the pool we also accept a few large jobs if each supplies
    // its share of the threshold. Give them that budget on the first walk.
    let (threshold, limit) = if on_style_layout_thread {
        (MINIMUM_BOXES_FORKED_FROM_A_STYLE_LAYOUT_THREAD, BOXES_COUNTED_PER_JOB)
    } else {
        let threshold = MINIMUM_BOXES_FORKED_ONTO_STYLE_LAYOUT_THREADS;
        (
            threshold,
            BOXES_COUNTED_PER_JOB.max(threshold.div_ceil(candidates.len())),
        )
    };
    let mut boxes = 0;
    let mut sizeable_jobs = 0;
    for &item in &candidates {
        let counted = work_in_subtree_up_to(arena, root_of(item), limit);
        boxes += counted;
        sizeable_jobs += usize::from(counted >= BOXES_COUNTED_PER_JOB);
        if boxes >= threshold || (on_style_layout_thread && sizeable_jobs >= 2) {
            return candidates;
        }
    }
    Vec::new()
}

/// Whether the boundaries of a partial relayout have enough to lay out for a fork. Most boxes under a boundary are
/// often clean, and layout reuses what it knows about them. Passing one by takes a small part of the time of laying one
/// out.
pub(super) fn boundaries_have_enough_work_to_fork(pass: &LayoutPass<'_>, boundaries: &[PlannedBoundary]) -> bool {
    const CLEAN_BOXES_PER_DIRTY_BOX: usize = 16;
    const ENOUGH_WORK: usize = MINIMUM_BOXES_FORKED_ONTO_STYLE_LAYOUT_THREADS * CLEAN_BOXES_PER_DIRTY_BOX;

    if !can_fork_runs(pass) {
        return false;
    }
    if forces_forks(pass) {
        return true;
    }
    if boundaries.len() < 2 {
        return false;
    }
    let arena = pass.arena();
    let mut work = 0;
    for boundary in boundaries {
        let root = boundary.root();
        let mut current = Some(root);
        while let Some(node) = current {
            // NB: The ancestors of a dirty box are dirty up to the boundary, so there is none under a clean box.
            current = if arena.node_needs_layout_update(node) {
                work += CLEAN_BOXES_PER_DIRTY_BOX;
                arena.next_node_in_layout_subtree_in_pre_order(root, node)
            } else {
                work += 1;
                arena.next_node_after_layout_subtree_in_pre_order(root, node)
            };
            if work >= ENOUGH_WORK {
                return true;
            }
        }
    }
    false
}

pub(crate) fn lay_out_shapes_ahead(pass: &LayoutPass<'_>, shapes: Vec<formatting_context::ChildRunShape>) {
    let _ = lay_out_speculatively_in_parallel(
        pass,
        shapes,
        |shape| shape.node,
        |pass, shape| {
            formatting_context::lay_out_shape_for_its_result(pass, shape);
        },
    );
}

/// Keep a speculative task's findings local. Only a run whose result gets
/// used will report its own findings, through the run or fragment it keeps.
pub(super) fn lay_out_speculatively_in_parallel<J: Send, R: Send>(
    pass: &LayoutPass<'_>,
    jobs: Vec<J>,
    root_of: impl Fn(&J) -> Node + Sync,
    run: impl Fn(LayoutPass<'_>, J) -> R + Sync,
) -> Result<Vec<R>, Vec<J>> {
    lay_out_in_parallel(pass, jobs, root_of, |pass, job| {
        let findings = run_state::HostFindingsSink::default();
        run(pass.noting_host_findings_in(&findings), job)
    })
}

/// Only overlap placement with an independent run when the thread doing
/// the placement is outside the pool. Leave nested forks to the jobs.
pub(super) fn pool_for_sibling_during_placement(pass: &LayoutPass<'_>) -> Option<std::sync::Arc<rayon::ThreadPool>> {
    if FORK_SETTINGS.mode != ForkMode::OnStyleLayoutThreads || rayon::current_thread_index().is_some() {
        return None;
    }
    style_layout_pool(pass).filter(|pool| pool.current_num_threads() > 1)
}

/// The walk can write the subtrees of the siblings up to, but excluding,
/// the independent run. Both sides can read the rows of common ancestors.
/// Join before even probing the cache of the sibling laid out here.
pub(super) fn while_laying_out_sibling<R>(
    pool: &rayon::ThreadPool,
    pass: LayoutPass<'_>,
    first: Node,
    later: formatting_context::ChildRunShape,
    walk: impl FnOnce() -> R,
) -> R {
    let stop = later.node;
    pool.in_place_scope(|scope| {
        scope.spawn(move |_| {
            with_subtree_lease(
                || SubtreeLease::of(pass.arena(), stop),
                || {
                    let findings = run_state::HostFindingsSink::default();
                    formatting_context::lay_out_shape_for_its_result(
                        pass.on_this_thread().noting_host_findings_in(&findings),
                        later,
                    );
                },
            );
        });
        with_subtree_lease(
            || SubtreeLease {
                label_past_subtree: pass.arena().node_pre_order_label(stop),
                ..SubtreeLease::of(pass.arena(), first)
            },
            walk,
        )
    })
}

/// Run each task on its own thread's pass. The task chooses whether
/// to keep the findings it collects for its caller.
pub(super) fn lay_out_in_parallel<J: Send, R: Send>(
    pass: &LayoutPass<'_>,
    jobs: Vec<J>,
    root_of: impl Fn(&J) -> Node + Sync,
    run: impl Fn(LayoutPass<'_>, J) -> R + Sync,
) -> Result<Vec<R>, Vec<J>> {
    let settings = &*FORK_SETTINGS;
    if matches!(settings.mode, ForkMode::Sequential)
        || !pass.forks_runs()
        || jobs.is_empty()
        || (jobs.len() < 2 && !forces_forks(pass))
    {
        return Err(jobs);
    }
    let pass = *pass;
    let run_task = |job: J| {
        let lease = settings
            .verifies_subtree_leases
            .then(|| SubtreeLease::of(pass.arena(), root_of(&job)));
        let run_job = || run(pass.on_this_thread(), job);
        match lease {
            Some(lease) => lease.while_held(run_job),
            None => run_job(),
        }
    };
    match settings.mode {
        ForkMode::Sequential => Err(jobs),
        ForkMode::OnStyleLayoutThreads => {
            if rayon::current_thread_index().is_some() {
                if !stack_has_room_for_forked_jobs(pass.arena()) {
                    return Err(jobs);
                }
                return Ok(jobs.into_par_iter().map(run_task).collect());
            }
            let Some(pool) = style_layout_pool(&pass) else {
                return Err(jobs);
            };
            Ok(pool.install(|| jobs.into_par_iter().map(run_task).collect()))
        }
        ForkMode::ReversedOnCallingThread => {
            if !stack_has_room_for_forked_jobs(pass.arena()) {
                return Err(jobs);
            }
            let mut tasks: Vec<_> = jobs.into_iter().rev().map(run_task).collect();
            tasks.reverse();
            Ok(tasks)
        }
    }
}

/// How many elements a layout tree build plans afresh at least before its jobs run on more than one thread.
// NB: Handing jobs to the threads of the pool and waiting for them costs a few hundred microseconds, more than a build
//     of fewer elements saves by running on several: a build of 3000 elements takes as long or longer on the pool as
//     on one thread, while one of 7000 to 10000 takes a tenth less. What counts is what the build plans, not how big
//     the document is: a small change of a big document plans few elements.
const MIN_ELEMENTS_FOR_PARALLEL_TREE_BUILD: usize = 4096;

/// How many threads a layout tree build may use. Count the elements the walk will plan afresh only
/// if their number can decide whether to fork. The document's element slots bound any such count.
pub(crate) fn tree_build_thread_count(
    engine: &crate::css::style::RetainedState,
    forced: bool,
    planned_elements: impl FnOnce() -> usize,
) -> usize {
    match FORK_SETTINGS.mode {
        ForkMode::Sequential => return 1,
        ForkMode::ReversedOnCallingThread => return 4,
        ForkMode::OnStyleLayoutThreads => {}
    }
    if !forced && !plans_enough_for_parallel_tree_build(engine.element_slot_count()) {
        return 1;
    }
    let threads = if rayon::current_thread_index().is_some() {
        rayon::current_num_threads()
    } else {
        // NB: The thread that starts the build runs jobs too, once its walk is done.
        engine
            .started_style_layout_pool()
            .map_or(1, |pool| pool.current_num_threads() + 1)
    };
    if threads > 1 && !forced && !plans_enough_for_parallel_tree_build(planned_elements()) {
        return 1;
    }
    threads
}

fn plans_enough_for_parallel_tree_build(planned_elements: usize) -> bool {
    planned_elements >= MIN_ELEMENTS_FOR_PARALLEL_TREE_BUILD
}

/// How many elements the subtrees of `roots` hold, themselves included, counting no further than the number a build has
/// to plan to run on several threads. `elements_below` adds the elements a node's subtree continues with.
// OPTIMIZATION: The count stops at the threshold, so a small change of a big document costs what it changes.
pub(crate) fn planned_elements_up_to_parallel_threshold<N: Copy>(
    roots: impl IntoIterator<Item = N>,
    mut elements_below: impl FnMut(N, &mut Vec<N>),
) -> usize {
    let mut pending: Vec<N> = roots.into_iter().collect();
    let mut count = 0;
    while let Some(node) = pending.pop() {
        count += 1;
        if plans_enough_for_parallel_tree_build(count) {
            break;
        }
        elements_below(node, &mut pending);
    }
    count
}

/// Runs the jobs of a layout tree build, on the style layout threads where it may, and answers their results in the
/// order of the jobs. Each job only reads the arena and the style engine.
pub(super) fn run_tree_build_jobs<J: Send, R: Send>(
    arena: &LayoutNodeArena,
    engine: &crate::css::style::RetainedState,
    progress: &tree_plan::planner::JobProgress,
    jobs: Vec<J>,
    run: impl Fn(J) -> R + Sync,
) -> Vec<R> {
    let in_order = |jobs: Vec<J>| jobs.into_iter().map(&run).collect::<Vec<_>>();
    match FORK_SETTINGS.mode {
        ForkMode::Sequential => in_order(jobs),
        ForkMode::ReversedOnCallingThread => {
            let mut results: Vec<R> = jobs.into_iter().rev().map(&run).collect();
            results.reverse();
            results
        }
        ForkMode::OnStyleLayoutThreads => {
            if jobs.len() < 2 || !stack_has_room_for_forked_jobs(arena) {
                return in_order(jobs);
            }
            if rayon::current_thread_index().is_some() {
                return jobs.into_par_iter().map(&run).collect();
            }
            let Some(pool) = engine.started_style_layout_pool() else {
                return in_order(jobs);
            };
            // ThreadPool::install would wait without waking a worker sleeping on JobProgress.
            // Hand the pool these jobs the same way a walk hands it a subtree.
            let mut results = Vec::new();
            pool.in_place_scope(|scope| {
                progress.spawn(scope, || jobs.into_par_iter().map(&run).collect_into_vec(&mut results));
            });
            results
        }
    }
}

/// Runs `walk`, the walk of a layout tree build that may make jobs, with the scope that hands each job it makes to the
/// style layout threads as soon as it made it, where they run them: on the pool of the thread that runs the walk, or on
/// that of the style engine. There is none where every job runs on the thread that runs the walk.
pub(crate) fn in_tree_build_job_scope<'scope, R>(
    arena: &LayoutNodeArena,
    engine: &crate::css::style::RetainedState,
    makes_jobs: bool,
    walk: impl FnOnce(Option<&rayon::Scope<'scope>>) -> R,
) -> R {
    if !makes_jobs || FORK_SETTINGS.mode != ForkMode::OnStyleLayoutThreads || !stack_has_room_for_forked_jobs(arena) {
        return walk(None);
    }
    if rayon::current_thread_index().is_some() {
        return rayon::in_place_scope(|scope| walk(Some(scope)));
    }
    match engine.started_style_layout_pool() {
        Some(pool) => pool.in_place_scope(|scope| walk(Some(scope))),
        None => walk(None),
    }
}

/// Whether the jobs of a layout tree build that run on the thread of the walk that made them run in the reverse of the
/// order it made them in, as `LIBWEB_VERIFY_LAYOUT_FORKS=reversed` asks.
pub(crate) fn tree_build_jobs_run_reversed() -> bool {
    FORK_SETTINGS.mode == ForkMode::ReversedOnCallingThread
}

fn style_layout_pool(pass: &LayoutPass<'_>) -> Option<std::sync::Arc<rayon::ThreadPool>> {
    pass.arena()
        .with_style_store(crate::css::style::RetainedState::started_style_layout_pool)
}

/// About how much work laying out the subtree of `root` is, in boxes, counting no further than `limit`. Long text takes
/// as much time as many boxes.
pub(super) fn work_in_subtree_up_to(arena: &LayoutNodeArena, root: Node, limit: usize) -> usize {
    const CODE_UNITS_PER_BOX: usize = 64;

    let mut counted = 0;
    let mut current = Some(root);
    while let Some(node) = current {
        counted += 1;
        if node_facts::kind_is_text(arena.data(node).kind.get())
            && let Some(content) = arena.text_content(node)
        {
            counted += content.text.len() / CODE_UNITS_PER_BOX;
        }
        if counted >= limit {
            return limit;
        }
        current = arena.next_node_in_layout_subtree_in_pre_order(root, node);
    }
    counted
}

pub(crate) fn stack_has_room_for_forked_jobs(arena: &LayoutNodeArena) -> bool {
    let element_depth = arena.with_style_store(crate::css::style::RetainedState::deepest_element_depth);
    let box_depth = element_depth.saturating_mul(2).saturating_add(32);
    crate::render_state::stack_has_room_for_render_job(box_depth.saturating_mul(2))
}

#[derive(Clone, Copy)]
struct SubtreeLease {
    arena: *const LayoutNodeArena,
    root: Node,
    first_label: u64,
    label_past_subtree: u64,
}

thread_local! {
    static SUBTREE_LEASE_OF_THIS_THREAD: std::cell::Cell<Option<SubtreeLease>> = const { std::cell::Cell::new(None) };
}

fn with_subtree_lease<R>(lease: impl FnOnce() -> SubtreeLease, run: impl FnOnce() -> R) -> R {
    if FORK_SETTINGS.verifies_subtree_leases {
        lease().while_held(run)
    } else {
        run()
    }
}

impl SubtreeLease {
    fn of(arena: &LayoutNodeArena, root: Node) -> Self {
        Self {
            arena: std::ptr::from_ref(arena),
            root,
            first_label: arena.node_pre_order_label(root),
            label_past_subtree: arena.pre_order_label_of_subtree_successor(root),
        }
    }

    fn while_held<R>(self, run: impl FnOnce() -> R) -> R {
        let enclosing = SUBTREE_LEASE_OF_THIS_THREAD.replace(Some(self));
        let result = run();
        SUBTREE_LEASE_OF_THIS_THREAD.set(enclosing);
        result
    }

    fn covers(&self, arena: &LayoutNodeArena, node: Node) -> bool {
        (self.first_label..self.label_past_subtree).contains(&arena.node_pre_order_label(node))
    }
}

#[inline]
pub(super) fn check_row_reached_by_forked_task(slot: usize, writes: bool) {
    if SUBTREE_LEASES_ARE_VERIFIED.load(std::sync::atomic::Ordering::Relaxed) {
        check_row_reached_under_the_lease_of_this_thread(slot, writes);
    }
}

#[cold]
#[inline(never)]
fn check_row_reached_under_the_lease_of_this_thread(slot: usize, writes: bool) {
    let Some(lease) = SUBTREE_LEASE_OF_THIS_THREAD.get() else {
        return;
    };
    // SAFETY: A lease is held only while the task it names runs, which borrows the arena.
    let arena = unsafe { &*lease.arena };
    let Some(node) = u32::try_from(slot).ok().and_then(|slot| arena.live_slot_at(slot)) else {
        panic!(
            "a forked layout task rooted at {:?} reached the row of slot {slot}, which holds no box",
            lease.root
        );
    };
    if lease.covers(arena, node) || (!writes && is_inclusive_ancestor(arena, node, lease.root)) {
        return;
    }
    panic!(
        "a forked layout task rooted at {:?} {} the row of {node:?}, outside its subtree",
        lease.root,
        if writes { "wrote" } else { "read" }
    );
}

fn is_inclusive_ancestor(arena: &LayoutNodeArena, ancestor: Node, node: Node) -> bool {
    let mut current = node;
    while !current.is_invalid() {
        if current == ancestor {
            return true;
        }
        current = arena.data(current).parent.get();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree of `depth` levels below one root, each node with `fan_out` children, numbered breadth first.
    fn children(fan_out: usize, depth: u32) -> impl FnMut((usize, u32), &mut Vec<(usize, u32)>) {
        move |(index, level), pending| {
            if level < depth {
                pending.extend((0..fan_out).map(|child| (index * fan_out + child + 1, level + 1)));
            }
        }
    }

    #[test]
    fn a_build_of_a_few_elements_runs_on_one_thread_and_a_big_one_forks() {
        // 1 + 4 + 16 + 64 elements.
        let small = planned_elements_up_to_parallel_threshold([(0, 0)], children(4, 3));
        assert_eq!(small, 85);
        assert!(!plans_enough_for_parallel_tree_build(small));
        let big = planned_elements_up_to_parallel_threshold([(0, 0)], children(8, 5));
        assert!(plans_enough_for_parallel_tree_build(big));
    }

    #[test]
    fn the_count_stops_at_the_threshold() {
        let mut visited = 0;
        let mut below = children(16, 6);
        let count = planned_elements_up_to_parallel_threshold([(0, 0)], |node, pending| {
            visited += 1;
            below(node, pending);
        });
        assert_eq!(count, MIN_ELEMENTS_FOR_PARALLEL_TREE_BUILD);
        assert!(visited < MIN_ELEMENTS_FOR_PARALLEL_TREE_BUILD);
    }

    #[test]
    fn several_roots_count_together() {
        let roots = (0..3).map(|root| (root * 1000, 0));
        assert_eq!(planned_elements_up_to_parallel_threshold(roots, children(2, 2)), 3 * 7);
    }
}
