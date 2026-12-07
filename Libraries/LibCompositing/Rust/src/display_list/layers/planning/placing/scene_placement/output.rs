/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Emit the chosen slots and replay intervals in paint order.

use super::*;
use crate::display_list::layers::{
    CompositingNode, ForeignLayer, GroupIndex, MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS, PaintedLayer,
};
use crate::display_list::storage::ListSpan;

struct OpenGroup<'a> {
    index: GroupIndex,
    effect: EffectNodeIndex,
    children: &'a [usize],
}

fn empty_painted_layer(placement: LayerPlacement) -> CompositingNode {
    CompositingNode::Painted(PaintedLayer {
        placement,
        reach: IntRect::default(),
        runs: Vec::new(),
    })
}

impl GroupChildren {
    fn paint(&mut self, slot: usize, location: LayerPlacement, reach: IntRect, span: ListSpan) {
        if slot == self.0.len() {
            self.0.push(empty_painted_layer(location));
        } else {
            debug_assert_eq!(self.0[slot].placement(), &location);
        }
        let CompositingNode::Painted(layer) = &mut self.0[slot] else {
            unreachable!("a painted slot holds painted runs");
        };
        if reach.is_empty() {
            return;
        }
        layer.reach = layer.reach.united(reach);
        if let Some(last) = layer.runs.last_mut()
            && last.end == span.begin
        {
            last.end = span.end;
        } else {
            layer.runs.push(span);
        }
    }
}

impl ScenePlacement<'_, '_> {
    pub(super) fn emit(
        &mut self,
        roots: &[usize],
        mut prefix: Option<PaintedPrefix>,
        composited_reader_bounds: &mut CompositedReaderBounds,
    ) -> Result<Vec<GroupChildren>, WhyListIsOneLayer> {
        let base = empty_painted_layer(LayerPlacement {
            raster_space_index: self.base,
            composite_clips: Default::default(),
        });
        let mut groups = vec![GroupChildren(vec![base])];
        self.result.placement.composited_effects_by_group_index.push(None);
        let mut open = vec![OpenGroup {
            index: GroupIndex(0),
            effect: EffectNodeIndex::NONE,
            children: roots,
        }];
        let mut ordinals = HashMap::new();
        let mut deepest = 0;
        while let Some(parent) = open.last_mut() {
            let (slot, runs, location, media) = if let Some(mut prefix) = prefix.take() {
                let covered = parent
                    .children
                    .partition_point(|&i| self.scene.items[i].runs.start < prefix.runs.end);
                parent.children = &parent.children[covered..];
                let space = prefix.location.raster_space_index;
                if is_animated_space(&self.graph.spaces[space.0]) && self.result.swept[space.0].is_none() {
                    prefix.location = prefix.location.in_parent_space(self.graph.spaces[space.0].parent_index);
                }
                (prefix.slot, prefix.runs, prefix.location, None)
            } else if let Some((&index, rest)) = parent.children.split_first() {
                parent.children = rest;
                let child = &mut self.resolved[index];
                let Some(slot) = child.slot else { continue };
                let item = &self.scene.items[index];
                if let SceneItem::EffectScope { effect, children } = &item.kind
                    && let Some(why) = child.group
                {
                    let group = GroupIndex(groups.len());
                    let siblings = &mut groups[parent.index.0].0;
                    debug_assert_eq!(slot, siblings.len());
                    siblings.push(CompositingNode::EffectGroup {
                        effect: *effect,
                        placement: child.location.clone(),
                        reach: Reach::Within(child.reach).united(child.read),
                        children: group,
                    });
                    groups.push(GroupChildren::default());
                    self.result
                        .placement
                        .composited_effects_by_group_index
                        .push(Some((why, child.read)));
                    if !self.placing.tree.visual_animations().is_empty()
                        && self.placing.facts_of(*effect).backdrop_reader.is_some()
                    {
                        composited_reader_bounds.insert(
                            (item.runs.start, *effect),
                            (child.location.raster_space_index, child.reach),
                        );
                    }
                    prefix = child.flat_prefix.take();
                    open.push(OpenGroup {
                        index: group,
                        effect: *effect,
                        children,
                    });
                    continue;
                }
                (slot, item.runs.clone(), child.location.clone(), child.media)
            } else {
                // Final rasterization can leave a slot with no visible records. Keep its index
                // until all siblings have been emitted. The frame always keeps its base layer.
                let mut keep_base = parent.index == GroupIndex(0);
                let siblings = &mut groups[parent.index.0].0;
                siblings.retain(|node| {
                    std::mem::take(&mut keep_base)
                        || !matches!(node, CompositingNode::Painted(layer) if layer.runs.is_empty())
                });
                open.pop();
                if siblings.is_empty() {
                    groups.pop();
                    self.result.placement.composited_effects_by_group_index.pop();
                    let enclosing = open.last().unwrap().index;
                    let slot = groups[enclosing.0].0.last_mut().unwrap();
                    *slot = empty_painted_layer(slot.placement().clone());
                } else {
                    deepest = deepest.max(open.len());
                }
                continue;
            };
            let reach = self.rasterize_in_group(runs.clone(), &location, parent.effect);
            let siblings = &mut groups[parent.index.0];
            if let Some(media) = media.and_then(|index| self.media_for_layer(index, reach, &mut ordinals)) {
                debug_assert_eq!(slot, siblings.0.len());
                siblings.0.push(CompositingNode::Foreign(ForeignLayer {
                    placement: location,
                    reach,
                    content: media.content,
                    ordinal: media.ordinal,
                    record_span: media.record_span,
                }));
            } else {
                if self.result.placement.runs[runs.clone()]
                    .iter()
                    .any(|run| run.moves_within_space)
                {
                    self.result.moving_tiles[location.raster_space_index.0] = true;
                }
                siblings.paint(
                    slot,
                    location,
                    reach,
                    ListSpan {
                        begin: self.placing.list.span_of_run(runs.start).begin,
                        end: self.placing.list.span_of_run(runs.end - 1).end,
                    },
                );
            }
        }

        if deepest > MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS {
            return Err(WhyListIsOneLayer::CompositedEffectsNestTooDeep);
        }
        Ok(groups)
    }

    fn media_for_layer(
        &mut self,
        index: PlacedMediaIndex,
        reach: IntRect,
        ordinals: &mut HashMap<LiveContent, u32>,
    ) -> Option<PlacedMedia> {
        let placement = &mut self.result.placement;
        let media = &mut placement.placed_media[index.0];
        let run = media.run_index.0 as usize;
        if reach.is_empty() || media.content.is_drawn_by_its_record() && placement.runs[run].moves_within_space {
            return None;
        }
        let ordinal = ordinals.entry(media.content).or_default();
        media.ordinal = *ordinal;
        *ordinal += 1;
        media.reach = reach;
        self.media_of_run[run] = None;
        Some(*media)
    }

    pub(super) fn finish_placement(&mut self) {
        // Emitting a foreign layer clears its entry. A raster-only prefix may have absorbed other candidates.
        let placement = &mut self.result.placement;
        placement.placed_media.retain(|media| {
            let i = media.run_index.0 as usize;
            if self.media_of_run[i].is_none() {
                return true;
            }
            placement.media_without_layers.push((
                media.content,
                if placement.runs[i].reach.is_empty() {
                    WhyMediaHasNoLayer::DrawsNothingVisible
                } else if media.content.is_drawn_by_its_record() && placement.runs[i].moves_within_space {
                    WhyMediaHasNoLayer::MovesWithinItsSpace
                } else {
                    WhyMediaHasNoLayer::ReplayedWithBackdrop
                },
            ));
            false
        });
        let mut used = vec![false; self.graph.spaces.len()];
        for run in &self.result.placement.runs {
            used[run.location.raster_space_index.0] = true;
        }
        for (i, swept) in self.result.swept.iter_mut().enumerate() {
            if !used[i] {
                *swept = None;
            }
        }
    }

    fn rasterize_in_group(
        &mut self,
        runs: Range<usize>,
        location: &LayerPlacement,
        boundary: EffectNodeIndex,
    ) -> IntRect {
        let reach = self.rasterize(runs.clone(), location);
        if !boundary.is_none() {
            for i in runs {
                let run = &mut self.result.placement.runs[i];
                if run.moves_within_space {
                    run.moves_within_space = self.placing.tables.context_moves_within_space(
                        self.placing.tree,
                        self.placing.list.run(i).context,
                        location.raster_space_index,
                        boundary,
                    );
                }
            }
        }
        reach
    }
}
