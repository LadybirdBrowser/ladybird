/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Emit the chosen slots and replay intervals in paint order.

use super::*;
use crate::display_list::storage::ListSpan;

impl ScenePlacement<'_, '_> {
    pub(super) fn emit(&mut self, roots: &[usize], prefix: Option<PaintedPrefix>) {
        let mut pending = Vec::new();
        self.enqueue_children(&mut pending, roots, None, prefix);
        while let Some((index, parent)) = pending.pop() {
            let item = &self.scene.items[index];
            let child = &self.resolved[index];
            let Some(slot) = child.slot else {
                continue;
            };
            if let SceneItem::EffectScope { effect, children } = &item.kind
                && let Some(why) = child.group
            {
                let placed = &mut self.result.placement.placed_effects;
                let index = PlacedEffectIndex(placed.len());
                placed.push(PlacedEffect {
                    slot,
                    first_record: self.placing.list.span_of_run(item.runs.start).begin,
                    effect: *effect,
                    placed_effect_around_index: parent,
                    reach: child.reach,
                    backdrop_read_reach: child.read,
                    why,
                    location: child.location.clone(),
                });
                self.enqueue_children(&mut pending, children, Some(index), child.flat_prefix.clone());
            } else {
                let location = child.location.clone();
                let (read, media) = (child.read, child.media);
                self.emit_stretch(item.runs.clone(), &location, read, media, parent, slot);
            }
        }
        let mut used = vec![false; self.graph.spaces.len()];
        for run in &self.result.placement.runs {
            used[run.location.raster_space_index.0] = true;
        }
        for (i, swept) in self.result.swept.iter_mut().enumerate() {
            if !used[i] {
                *swept = None;
            }
        }

        // A raster-only prefix may have absorbed otherwise promotable media. Retain the media actually
        // emitted, assigning ordinals in the same paint order as their record stretches.
        let mut emitted = vec![false; self.result.placement.placed_media.len()];
        let mut media = Vec::new();
        let mut ordinals = HashMap::new();
        for stretch in &mut self.result.placement.record_stretches {
            if let Some(old) = stretch.placed_media_index {
                emitted[old.0] = true;
                let mut placed = self.result.placement.placed_media[old.0];
                placed.reach = stretch.reach;
                let ordinal = ordinals.entry(placed.content).or_insert(0);
                placed.ordinal = *ordinal;
                *ordinal += 1;
                stretch.placed_media_index = Some(PlacedMediaIndex(media.len()));
                media.push(placed);
            }
        }
        for (old, emitted) in self.result.placement.placed_media.iter().zip(emitted) {
            if !emitted {
                self.result.placement.media_without_layers.push((
                    old.content,
                    if old.content.is_drawn_by_its_record()
                        && self.result.placement.runs[old.run_index.0 as usize].moves_within_space
                    {
                        WhyMediaHasNoLayer::MovesWithinItsSpace
                    } else {
                        WhyMediaHasNoLayer::ReplayedWithBackdrop
                    },
                ));
            }
        }
        self.result.placement.placed_media = media;
    }

    fn enqueue_children(
        &mut self,
        pending: &mut Vec<(usize, Option<PlacedEffectIndex>)>,
        children: &[usize],
        parent: Option<PlacedEffectIndex>,
        prefix: Option<PaintedPrefix>,
    ) {
        let mut end = 0;
        if let Some(mut prefix) = prefix {
            let space = prefix.location.raster_space_index;
            if is_animated_space(&self.graph.spaces[space.0]) && self.result.swept[space.0].is_none() {
                prefix.location = prefix.location.in_parent_space(self.graph.spaces[space.0].parent_index);
            }
            end = prefix.runs.end;
            self.emit_stretch(
                prefix.runs,
                &prefix.location,
                Reach::Anywhere,
                None,
                parent,
                prefix.slot,
            );
        }
        pending.extend(
            children
                .iter()
                .rev()
                .filter(|&&i| self.scene.items[i].runs.start >= end)
                .map(|&i| (i, parent)),
        );
    }

    fn emit_stretch(
        &mut self,
        runs: Range<usize>,
        location: &LayerPlacement,
        read: Reach<IntRect>,
        media: Option<PlacedMediaIndex>,
        parent: Option<PlacedEffectIndex>,
        slot: usize,
    ) {
        let reach = self.rasterize(runs.clone(), location);
        if let Some(parent) = parent {
            let boundary = self.result.placement.placed_effects[parent.0].effect;
            for i in runs.clone() {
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
        let media = media.filter(|index| {
            !self.result.placement.placed_media[index.0]
                .content
                .is_drawn_by_its_record()
                || !self.result.placement.runs[runs.start].moves_within_space
        });
        if media.is_none()
            && self.result.placement.runs[runs.clone()]
                .iter()
                .any(|run| run.moves_within_space)
        {
            self.result.moving_tiles[location.raster_space_index.0] = true;
        }
        self.result.placement.record_stretches.push(PlacedRecordStretch {
            slot,
            record_span: ListSpan {
                begin: self.placing.list.span_of_run(runs.start).begin,
                end: self.placing.list.span_of_run(runs.end - 1).end,
            },
            first_run: RunIndexInList(runs.start as u32),
            reach,
            backdrop_read_reach: read,
            placed_media_index: media,
            placed_effect_index: parent,
        });
    }
}
