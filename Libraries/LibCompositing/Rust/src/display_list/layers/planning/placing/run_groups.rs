/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Places the run groups of a list: the space of each, the clips it is composited within, and where it can show.

use super::*;

fn one_composite_clip_per_space_sorted_by_space(clips: &[CompositeClip]) -> Vec<CompositeClip> {
    let mut clip_per_space: Vec<CompositeClip> = Vec::with_capacity(clips.len());
    for clip in clips {
        match clip_per_space
            .iter_mut()
            .find(|clip_of_same_space| clip_of_same_space.raster_space_index == clip.raster_space_index)
        {
            Some(clip_of_same_space) => clip_of_same_space.rect = clip_of_same_space.rect.intersected(clip.rect),
            None => clip_per_space.push(*clip),
        }
    }
    clip_per_space.sort_by_key(|clip| clip.raster_space_index);
    clip_per_space
}

impl ListBeingPlaced<'_> {
    pub(super) fn place_run_groups(&self) -> (RunGroupsPlaced, Vec<(AnimatedNode, WhyAnimationHasNoLayer)>) {
        let (tree, list, tables, run_groups) = (self.tree, self.list, &self.tables, &*self.run_groups);
        let spaces = tables.spaces();
        let runs_reaching_outside = &self.runs_reaching_outside;
        let innermost_effect_holding_content_of_several_spaces_at_or_around_by_effect_index =
            self.innermost_effect_holding_content_of_several_spaces_at_or_around_by_effect_index();
        let mut run_blends_with_root_group_by_run_index = vec![false; list.run_count()];
        for record in &list.summary().destination_blending_records {
            let effect = list.run(record.run_index as usize).context.effect;
            if tree.content_under_effect_composites_into_root_group(effect) {
                run_blends_with_root_group_by_run_index[record.run_index as usize] = true;
            }
        }
        let mut reach_of_run_by_run_index = vec![IntRect::default(); list.run_count()];
        let mut run_moves_within_space_by_run_index = vec![false; list.run_count()];

        let mut runs_of_animated_space_by_space_index: Vec<Vec<usize>> = vec![Vec::new(); spaces.len()];
        if self.some_space_is_animated {
            for run_index in 0..list.run_count() {
                let space = tables.deepest_space_of(list.run(run_index).context.spatial);
                if is_animated_space(&spaces[space.0]) {
                    runs_of_animated_space_by_space_index[space.0].push(run_index);
                }
            }
        }
        let mut animated_space_is_decided = vec![false; spaces.len()];
        let mut animated_space_is_refused = vec![false; spaces.len()];
        let mut swept_reach_in_parent_space_by_space_index: Vec<Option<IntRect>> = vec![None; spaces.len()];
        let mut animations_without_layers: Vec<(AnimatedNode, WhyAnimationHasNoLayer)> = Vec::new();

        let mut placed_run_groups: Vec<PlacedRunGroup> =
            Vec::with_capacity(run_groups.first_and_last_run_of_groups().len());
        for &(first_run_index, last_run_index) in run_groups.first_and_last_run_of_groups() {
            if self.some_space_is_animated {
                for run_index in first_run_index as usize..=last_run_index as usize {
                    let space = tables.deepest_space_of(list.run(run_index).context.spatial);
                    if !is_animated_space(&spaces[space.0]) || animated_space_is_decided[space.0] {
                        continue;
                    }
                    animated_space_is_decided[space.0] = true;
                    let canvases_and_videos_placed_before = list
                        .summary()
                        .live_content_records
                        .iter()
                        .filter(|media| matches!(media.content, LiveContent::Canvas(_) | LiveContent::VideoFrame(_)))
                        .filter_map(|media| {
                            let media_run_index = media.record.run_index as usize;
                            let placed_group = placed_run_groups.get(run_groups.group_of_run(media_run_index).0)?;
                            Some((
                                placed_group.raster_space_index,
                                reach_of_run_by_run_index[media_run_index],
                            ))
                        });
                    match self.swept_reach_of_animated_space_in_parent_space(
                        space,
                        &runs_of_animated_space_by_space_index[space.0],
                        canvases_and_videos_placed_before,
                    ) {
                        Ok(swept_reach) => swept_reach_in_parent_space_by_space_index[space.0] = Some(swept_reach),
                        Err(why_no_layer) => {
                            animated_space_is_refused[space.0] = true;
                            animations_without_layers
                                .push((AnimatedNode::Transform(spaces[space.0].anchor), why_no_layer));
                        }
                    }
                }
            }
            placed_run_groups.push({
                let run_indices = first_run_index as usize..=last_run_index as usize;
                let mut raster_space_index = run_indices
                    .clone()
                    .map(|run_index| {
                        runs_reaching_outside.deepest_space_of_run(
                            tree,
                            tables,
                            run_index,
                            list.run(run_index),
                            &animated_space_is_refused,
                        )
                    })
                    .reduce(|first, second| lowest_common_ancestor_space(spaces, first, second))
                    .unwrap_or(RasterSpaceIndex::VIEWPORT);
                let composite_clips = loop {
                    let mut clips_of_runs = run_indices.clone().map(|run_index| {
                        runs_reaching_outside.composite_clips_of_run_in(
                            tree,
                            tables,
                            run_index,
                            list.run(run_index),
                            raster_space_index,
                            &animated_space_is_refused,
                        )
                    });
                    let first_clips = clips_of_runs.next().flatten();
                    if let Some(first_clips) = first_clips
                        && clips_of_runs.all(|clips| clips.as_deref() == Some(&*first_clips))
                    {
                        break one_composite_clip_per_space_sorted_by_space(&first_clips);
                    }
                    if raster_space_index == RasterSpaceIndex::VIEWPORT {
                        break Vec::new();
                    }
                    raster_space_index = spaces[raster_space_index.0].parent_index;
                };
                let geometry = &self.geometries[raster_space_index.0];
                let mut moves_within_space = false;
                for run_index in run_indices.clone() {
                    let run_moves_within_space =
                        tables.context_moves_within_space(tree, list.run(run_index).context, raster_space_index)
                            || runs_reaching_outside.inline_clips_of_run_move_within_space(
                                tree,
                                tables,
                                run_index,
                                raster_space_index,
                            );
                    run_moves_within_space_by_run_index[run_index] = run_moves_within_space;
                    moves_within_space |= run_moves_within_space;
                }
                let mut reach_of_run_group = IntRect::default();
                let mut reach_read_by_records_blending_with_root_group = Reach::Nothing;
                for run_index in run_indices {
                    let run = list.run(run_index);
                    let ink_bounds_unless_moving_within_space =
                        (!moves_within_space).then(|| run.ink_bounds.to_float());
                    let reach_of_run = geometry.part_of_extent_reached_by(geometry.reach_of_content(
                        &self.filters_and_clips,
                        ink_bounds_unless_moving_within_space,
                        run.context,
                    ));
                    reach_of_run_by_run_index[run_index] = reach_of_run;
                    reach_of_run_group = reach_of_run_group.united(reach_of_run);
                    if run_blends_with_root_group_by_run_index[run_index] {
                        let blend_reads_below_where_it_draws = Reach::Within(reach_of_run);
                        reach_read_by_records_blending_with_root_group =
                            reach_read_by_records_blending_with_root_group.united(blend_reads_below_where_it_draws);
                    }
                }
                let paints_within_root_group = match tree.root_isolation_effect {
                    None => true,
                    Some(root_isolation_effect) => (first_run_index..=last_run_index).any(|run_index| {
                        self.nesting_of_live_effects
                            .is_or_is_inside(list.run(run_index as usize).context.effect, root_isolation_effect)
                    }),
                };
                let effect_of_first_run = list.run(first_run_index as usize).context.effect;
                let inside_effect_holding_content_of_several_spaces =
                    innermost_effect_holding_content_of_several_spaces_at_or_around_by_effect_index
                        .get(effect_of_first_run.0 as usize)
                        .copied()
                        .filter(|effect| !effect.is_none());
                PlacedRunGroup {
                    raster_space_index,
                    composite_clips,
                    reach: reach_of_run_group,
                    moves_within_space,
                    paints_within_root_group,
                    reach_read_by_records_blending_with_root_group,
                    inside_effect_holding_content_of_several_spaces,
                }
            });
        }
        let node_by_effect_holding_content_of_several_spaces = self
            .place_nodes_of_effects_holding_content_of_several_spaces(&placed_run_groups, &reach_of_run_by_run_index);
        let runs = RunGroupsPlaced {
            groups: placed_run_groups,
            reach_of_run_by_run_index,
            run_moves_within_space_by_run_index,
            swept_reach_in_parent_space_by_space_index,
            reach_by_effect_index_once_worked_out: std::cell::OnceCell::new(),
            node_by_effect_holding_content_of_several_spaces,
        };
        (runs, animations_without_layers)
    }

    /// Where content of `space`, whose anchor the compositor animates, can show in the raster coordinates of the space
    /// it is in wherever the animation takes it, or why the space holds none of it: content that a frame cannot
    /// composite through the anchor's transform, or whose reach nothing bounds, which would cut every tile around it,
    /// or that can show over a canvas or video painted before it, which would take those from the window server for the
    /// whole animation.
    fn swept_reach_of_animated_space_in_parent_space(
        &self,
        space: RasterSpaceIndex,
        run_indices_of_space: &[usize],
        canvases_and_videos_placed_before: impl Iterator<Item = (RasterSpaceIndex, IntRect)>,
    ) -> Result<IntRect, WhyAnimationHasNoLayer> {
        let (tree, list, tables, geometries) = (self.tree, self.list, &self.tables, self.geometries);
        let filters_and_clips = &self.filters_and_clips;
        let raster_space = tables.spaces()[space.0];
        let RasterSpaceAnchorKind::AnimatedTransform { raster_scale } = raster_space.anchor_kind else {
            unreachable!("only spaces whose anchor the compositor animates are swept");
        };
        if list
            .summary()
            .destination_blending_records
            .iter()
            .any(|record| run_indices_of_space.binary_search(&(record.run_index as usize)).is_ok())
        {
            return Err(WhyAnimationHasNoLayer::ItHoldsRecordsThatBlendWithWhatIsBelowThem);
        }
        for &run_index in run_indices_of_space {
            for effect in tree.effect_chain_from(list.run(run_index).context.effect) {
                let effect_spatial = tree.effect_nodes[effect.0 as usize].spatial;
                let composited_around_space = tables.animated_space_holding_every_run_of_effect(effect) == Some(space)
                    && !tables.moves_with(effect_spatial, space);
                if composited_around_space {
                    if effect_reads_below_it(tree, effect) {
                        return Err(WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt);
                    }
                    if let Some(why) = self.facts_of(effect).why_compositor_cannot_composite {
                        return Err(WhyAnimationHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
                    }
                }
            }
        }

        let geometry = &geometries[space.0];
        // Content that moves within the space, as a sample of an animation inside it moves it or spreads it, reaches
        // wherever its clips fixed in the space let it.
        let content_reach_in_space = run_indices_of_space.iter().fold(Reach::Nothing, |reach, &run_index| {
            let run = list.run(run_index);
            if run.ink_bounds.is_empty() {
                return reach;
            }
            let drawn_within =
                (!tables.context_moves_within_space(tree, run.context, space)).then(|| run.ink_bounds.to_float());
            reach.united(geometry.reach_of_content(filters_and_clips, drawn_within, run.context))
        });
        let content_rect_in_anchor_space = match content_reach_in_space {
            Reach::Nothing => return Ok(IntRect::default()),
            Reach::Anywhere => return Err(WhyAnimationHasNoLayer::NothingBoundsWhereItMoves),
            Reach::Within(rect) => libgfx_rust::FloatRect::new(
                rect.x as f32 / raster_scale,
                rect.y as f32 / raster_scale,
                rect.width as f32 / raster_scale,
                rect.height as f32 / raster_scale,
            ),
        };

        let parent_space = raster_space.parent_index;
        let parent_geometry = &geometries[parent_space.0];
        let parent_of_anchor = tree.spatial_nodes[raster_space.anchor.0 as usize].parent;
        let reach_within_clips_fixed_in_parent_space =
            run_indices_of_space.iter().fold(Reach::Nothing, |reach, &run_index| {
                reach.united(parent_geometry.reach_of_content(filters_and_clips, None, list.run(run_index).context))
            });
        let swept_bounds_in_parent_space = (!tables.spatial_moves_within_space(parent_of_anchor, parent_space))
            .then(|| {
                crate::display_list::animated_transform_spaces::swept_bounds_in_parent(
                    tree,
                    raster_space.anchor,
                    content_rect_in_anchor_space,
                )
            })
            .flatten()
            .map(|bounds| parent_geometry.raster.world.map_rect_to_root(parent_of_anchor, bounds))
            .filter(|bounds| is_finite_rect(*bounds));
        let swept_reach = match swept_bounds_in_parent_space {
            Some(bounds) => {
                let margin = crate::display_list::placement::ANTIALIASING_MARGIN_IN_DEVICE_PIXELS;
                let swept_rect =
                    enclosing_int_rect_within_extent_limit(bounds).inflated_edges(margin, margin, margin, margin);
                reach_within_clips_fixed_in_parent_space.limited_to(swept_rect)
            }
            None => reach_within_clips_fixed_in_parent_space,
        };
        if swept_reach == Reach::Anywhere {
            return Err(WhyAnimationHasNoLayer::NothingBoundsWhereItMoves);
        }
        let swept_reach = parent_geometry.part_of_extent_reached_by(swept_reach);

        for (space_of_media, reach_of_media) in canvases_and_videos_placed_before {
            if space_of_media != parent_space || !reach_of_media.intersected(swept_reach).is_empty() {
                return Err(WhyAnimationHasNoLayer::ItCanShowOverAnEarlierCanvasOrVideo);
            }
        }
        Ok(swept_reach)
    }
}
