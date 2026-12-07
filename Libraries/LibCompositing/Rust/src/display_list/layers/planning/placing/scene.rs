/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The effects of a list as scopes in paint order, each around what its effect applies to.
//! Children precede their parent in the arena, including for arbitrarily deep effect chains.
//!
//! WebContent paints what an effect that replays into a layer of its own applies to as one stretch of the list. A list
//! that enters such an effect twice, or whose depth sort replays some of what such an effect applies to, has no scene.

use super::*;
use crate::display_list::placement::DepthSorting;
use crate::display_list::summary::LiveContentRecord;
use std::ops::Range;

pub(super) enum SceneItem {
    DrawRun,
    Foreign(LiveContentRecord),
    SortingContext3D {
        root: SpatialNodeIndex,
        enclosing: EffectNodeIndex,
    },
    EffectScope {
        effect: EffectNodeIndex,
        children: Vec<usize>,
    },
}

pub(super) struct Item {
    pub kind: SceneItem,
    pub runs: Range<usize>,
}

pub(super) struct Scene {
    pub items: Vec<Item>,
    pub roots: Vec<usize>,
    /// An effect that only a depth sort replays has no scope.
    pub has_scope_by_effect_index: Vec<bool>,
}

struct OpenScope {
    effect: EffectNodeIndex,
    first_run: usize,
    children: Vec<usize>,
}

impl Scene {
    pub fn new(
        list: &DisplayListStorage,
        tree: &VisualContextTree,
        sorting: &DepthSorting,
        nesting: &NestingOfLiveEffects,
    ) -> Result<Self, WhyListIsOneLayer> {
        let mut scene = Self {
            items: Vec::new(),
            roots: Vec::new(),
            has_scope_by_effect_index: vec![false; tree.effect_nodes.len()],
        };
        const NOT_ENTERED: usize = usize::MAX;
        // Per effect, the first run of the scope or of the depth sort that enters it.
        let mut first_run_of_what_enters_effect = vec![NOT_ENTERED; tree.effect_nodes.len()];
        let mut open: Vec<OpenScope> = Vec::new();
        let mut entering = Vec::new();
        let mut foreign = list
            .summary()
            .live_content_records
            .iter()
            .filter(|entry| {
                !matches!(entry.content, LiveContent::ImageFrame(_))
                    && list
                        .record_at(entry.record.position)
                        .0
                        .command_type
                        .is_alone_in_its_run()
            })
            .peekable();
        let layers = crate::display_list::effect_geometry::nearest_effects_at_or_above_where(tree, |effect, _| {
            tree.effect_pushes_layer_at_replay(effect)
        });
        let nearest_layer =
            |effect: EffectNodeIndex| layers.get(effect.0 as usize).copied().unwrap_or(EffectNodeIndex::NONE);
        let mut runs = list.runs().enumerate().peekable();
        while let Some((first, run)) = runs.next() {
            let context = run.context;
            let mut effect = nearest_layer(context.effect);
            let mut end = first + 1;
            let kind = if let Some(root) = sorting.root_of_context_sorting_planes_by_depth(context.spatial) {
                while let Some((next_index, next)) = runs.next_if(|(_, next)| {
                    sorting.root_of_context_sorting_planes_by_depth(next.context.spatial) == Some(root)
                }) {
                    while !effect.is_none() && !nesting.is_or_is_inside(next.context.effect, effect) {
                        effect = nearest_layer(tree.effect_nodes[effect.0 as usize].parent);
                    }
                    end = next_index + 1;
                }
                // Effects on the planes are replayed as part of the depth sort.
                while !effect.is_none()
                    && sorting.root_of_context_sorting_planes_by_depth(tree.effect_nodes[effect.0 as usize].spatial)
                        == Some(root)
                {
                    effect = nearest_layer(tree.effect_nodes[effect.0 as usize].parent);
                }
                for run_of_depth_sort in first..end {
                    let mut replayed = nearest_layer(list.run(run_of_depth_sort).context.effect);
                    while replayed != effect && !replayed.is_none() {
                        let entered_at = &mut first_run_of_what_enters_effect[replayed.0 as usize];
                        if *entered_at == first {
                            break;
                        }
                        if *entered_at != NOT_ENTERED {
                            return Err(WhyListIsOneLayer::EffectIsEnteredTwice);
                        }
                        *entered_at = first;
                        replayed = nearest_layer(tree.effect_nodes[replayed.0 as usize].parent);
                    }
                }
                SceneItem::SortingContext3D {
                    root,
                    enclosing: effect,
                }
            } else {
                while foreign
                    .next_if(|entry| (entry.record.run_index as usize) < first)
                    .is_some()
                {}
                foreign
                    .next_if(|entry| entry.record.run_index as usize == first)
                    .map_or(SceneItem::DrawRun, |entry| SceneItem::Foreign(*entry))
            };
            while open
                .last()
                .is_some_and(|scope| !nesting.is_or_is_inside(effect, scope.effect))
            {
                scene.close(&mut open, first);
            }
            let enclosing = open.last().map_or(EffectNodeIndex::NONE, |scope| scope.effect);
            while effect != enclosing {
                entering.push(effect);
                effect = nearest_layer(tree.effect_nodes[effect.0 as usize].parent);
            }
            for effect in entering.drain(..).rev() {
                let entered_at = &mut first_run_of_what_enters_effect[effect.0 as usize];
                if *entered_at != NOT_ENTERED {
                    return Err(WhyListIsOneLayer::EffectIsEnteredTwice);
                }
                *entered_at = first;
                scene.has_scope_by_effect_index[effect.0 as usize] = true;
                open.push(OpenScope {
                    effect,
                    first_run: first,
                    children: Vec::new(),
                });
            }
            scene.append(&mut open, Item { kind, runs: first..end });
        }
        while !open.is_empty() {
            scene.close(&mut open, list.run_count());
        }
        Ok(scene)
    }

    fn append(&mut self, open: &mut [OpenScope], item: Item) {
        let index = self.items.len();
        self.items.push(item);
        match open.last_mut() {
            Some(scope) => scope.children.push(index),
            None => self.roots.push(index),
        }
    }

    fn close(&mut self, open: &mut Vec<OpenScope>, end: usize) {
        let scope = open.pop().unwrap();
        self.append(
            open,
            Item {
                runs: scope.first_run..end,
                kind: SceneItem::EffectScope {
                    effect: scope.effect,
                    children: scope.children,
                },
            },
        );
    }
}
