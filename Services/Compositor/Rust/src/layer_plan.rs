/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The inputs of a scene's plan and the work of planning its layers.

use crate::core::messages::display_list_timing_enabled;
use libcompositing_rust::display_list::commands::{CanvasId, SpatialNodeIndex};
use libcompositing_rust::display_list::layers::LayerStack;
use libcompositing_rust::display_list::layers::planning::InputsOfLayerPlan;
use libcompositing_rust::display_list::placement::spatial_nodes_whose_scroll_offset_placement_leaves_out;
use libcompositing_rust::display_list::storage::DisplayListStorage;
use libcompositing_rust::scrolling::DisplayList;
use libcompositing_rust::visual_context::VisualContextTree;
use libgfx_rust::{FloatPoint, IntRect};
use std::borrow::Cow;
use std::io::Write;
use std::rc::Weak;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(crate) struct LayerPlan {
    pub inputs: Arc<InputsOfLayerPlan>,
    pub stack: Arc<LayerStack>,
    /// What geometry updates must watch. A stack that replays the whole list reads all its offsets during replay.
    pub nodes_whose_scroll_offset_plan_reads: Arc<[u32]>,
    pub note_lines: Arc<[String]>,
}

pub(crate) enum LayerPlanForFrame {
    Held(LayerPlan),
    Pending,
    NotDrawnAsPlanned,
}

impl LayerPlanForFrame {
    pub fn held(&self) -> Option<&LayerPlan> {
        match self {
            Self::Held(plan) => Some(plan),
            Self::Pending | Self::NotDrawnAsPlanned => None,
        }
    }
}

/// A snapshot of the scene's inputs. The job works out the anchors if the previous plan's tree did not stand.
pub(crate) struct WantedLayerPlan<'a> {
    pub list: Arc<DisplayListStorage>,
    pub tree: Arc<VisualContextTree>,
    pub scroll_offsets: Cow<'a, [FloatPoint]>,
    pub viewport_rect: IntRect,
    pub scrollers_in_use: Arc<[SpatialNodeIndex]>,
    pub still_canvases: Arc<[CanvasId]>,
    pub earlier: Option<Arc<InputsOfLayerPlan>>,
}

impl WantedLayerPlan<'_> {
    fn into_owned(self) -> WantedLayerPlan<'static> {
        WantedLayerPlan {
            list: self.list,
            tree: self.tree,
            scroll_offsets: Cow::Owned(self.scroll_offsets.into_owned()),
            viewport_rect: self.viewport_rect,
            scrollers_in_use: self.scrollers_in_use,
            still_canvases: self.still_canvases,
            earlier: self.earlier,
        }
    }

    pub fn inputs(&self) -> InputsOfLayerPlan {
        InputsOfLayerPlan::new_after(
            self.earlier.as_deref(),
            self.list.clone(),
            self.tree.clone(),
            self.scrollers_in_use.clone(),
            &self.scroll_offsets,
            self.viewport_rect,
        )
        .with_still_canvases(self.still_canvases.clone())
    }

    pub fn matches(&self, inputs: &InputsOfLayerPlan) -> bool {
        // With identical list and tree objects only the viewport, the scrollers in use, the still canvases and the
        // offsets the plan reads can differ.
        Arc::ptr_eq(&self.list, inputs.list())
            && Arc::ptr_eq(&self.tree, inputs.tree())
            && self.viewport_rect == inputs.viewport_rect()
            && (Arc::ptr_eq(&self.scrollers_in_use, inputs.scrollers_in_use())
                || self.scrollers_in_use == *inputs.scrollers_in_use())
            && (Arc::ptr_eq(&self.still_canvases, inputs.still_canvases())
                || self.still_canvases == *inputs.still_canvases())
            && inputs.reads_same_offsets(&self.scroll_offsets)
    }
}

pub(crate) struct PreparedLayerPlan {
    pub plan: LayerPlan,
    timing: Option<LayerPlanTiming>,
}

struct LayerPlanTiming {
    inputs: Arc<InputsOfLayerPlan>,
    asked_at: Instant,
    duration: Duration,
    layer_count: usize,
    outcome: &'static str,
}

impl Drop for LayerPlanTiming {
    fn drop(&mut self) {
        let _ = writeln!(
            std::io::stderr(),
            "LAYER_PLAN layers={} runs={} plan={} waited={} outcome={}",
            self.layer_count,
            self.inputs.list().run_count(),
            self.duration.as_micros(),
            self.asked_at.elapsed().as_micros(),
            self.outcome,
        );
    }
}

impl PreparedLayerPlan {
    pub fn new(wanted: WantedLayerPlan<'_>, asked_at: Instant) -> Self {
        let started_at = Instant::now();
        let inputs = Arc::new(wanted.inputs());
        let planned = inputs.plan();
        let note_lines = planned.note_lines_for_layers_overlay().into();
        let stack = Arc::new(planned.stack);
        // The extra spaces are at the anchors the planner chose for the tree. Frames of one layer do not use
        // this shortcut for keeping geometries.
        let nodes_whose_scroll_offset_plan_reads =
            nodes_read_by_stack(&stack, inputs.tree(), inputs.scrollers_in_use()).into();
        let duration = started_at.elapsed();
        let timing = display_list_timing_enabled().then(|| LayerPlanTiming {
            inputs: inputs.clone(),
            asked_at,
            duration,
            layer_count: stack.layers().len(),
            outcome: "dropped",
        });
        Self {
            plan: LayerPlan {
                inputs,
                stack,
                nodes_whose_scroll_offset_plan_reads,
                note_lines,
            },
            timing,
        }
    }

    pub fn into_plan(mut self, outcome: &'static str) -> LayerPlan {
        if let Some(timing) = &mut self.timing {
            timing.outcome = outcome;
        }
        self.plan
    }
}

fn nodes_read_by_stack(
    stack: &LayerStack,
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
) -> Vec<u32> {
    if stack.replays_whole_list() {
        return Vec::new();
    }
    let anchors: Vec<SpatialNodeIndex> = stack.spaces.iter().skip(1).map(|space| space.anchor).collect();
    spatial_nodes_whose_scroll_offset_placement_leaves_out(tree, scrollers_in_use, &anchors)
        .into_iter()
        .enumerate()
        .filter(|&(_, leaves_out)| !leaves_out)
        .map(|(node_index, _)| node_index as u32)
        .collect()
}

/// Publishes to the context's result slot and reports whether it needs a wake.
pub(crate) type StackPreparationTask = Box<dyn FnOnce() -> bool + Send>;

/// A result slot owned by the context, with the identity of the list on the event loop.
pub(crate) struct PendingLayerPlan {
    display_list: Weak<DisplayList>,
    result: Arc<Mutex<Option<PreparedLayerPlan>>>,
}

impl PendingLayerPlan {
    pub fn new(display_list: Weak<DisplayList>, wanted: WantedLayerPlan<'_>) -> (Self, StackPreparationTask) {
        let result = Arc::new(Mutex::new(None));
        let pending = Arc::downgrade(&result);
        let asked_at = Instant::now();
        let wanted = wanted.into_owned();
        let task = Box::new(move || {
            if pending.strong_count() == 0 {
                return false;
            }
            let plan = PreparedLayerPlan::new(wanted, asked_at);
            let Some(result) = pending.upgrade() else {
                return false;
            };
            *result.lock().unwrap() = Some(plan);
            true
        });
        (Self { display_list, result }, task)
    }

    pub fn is_ready(&self) -> bool {
        self.result.lock().unwrap().is_some()
    }

    pub fn take(self) -> (Weak<DisplayList>, PreparedLayerPlan) {
        let result = self.result.lock().unwrap().take().expect("planning has completed");
        (self.display_list, result)
    }
}
