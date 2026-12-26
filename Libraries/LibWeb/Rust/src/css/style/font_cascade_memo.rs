/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::font_cascade::{names_any_family, resolve_font_cascade};
use super::font_face_snapshot::FontFaceSnapshot;
use super::font_resolution::FontRequest;
use super::pointer_key::{PointerKey, PointerLookup};
use super::{HashMap, HashSet};
use libgfx_rust::font::{FrozenFontFills, FrozenFontList};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};

/// A request by the content of the values it names, whatever generation it was made for.
#[derive(Clone)]
struct MemoKey(FontRequest);

impl PartialEq for MemoKey {
    fn eq(&self, other: &Self) -> bool {
        self.0.asks_for_the_same_as(&other.0)
    }
}

impl Eq for MemoKey {}

impl Hash for MemoKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash_content(state);
    }
}

struct MemoizedCascade {
    font_list: Arc<FrozenFontList>,
    /// The generation of the table the cascade was resolved against.
    resolved_at_generation: u64,
}

struct ResolutionAgainstOlderTable {
    key: MemoKey,
    font_list: Arc<FrozenFontList>,
}

#[derive(Default)]
struct MemoState {
    cascades: HashMap<MemoKey, MemoizedCascade>,
    /// The newest snapshot generation resolved against or forgotten under. An older one would write a stale cascade
    /// where every later request reads it.
    generation: u64,
    resolutions_against_older_tables: Vec<ResolutionAgainstOlderTable>,
}

/// The cascades already resolved for a document, by request: a memo of a pure function of the snapshot and the request,
/// which the document forgets entries of when a change to its `@font-face` table makes them stale.
/// The style engine holds a reference beside the document's and resolves through it from whichever thread it runs on.
#[derive(Default)]
pub(super) struct FontCascadeMemo {
    /// NB: A resolution runs under the lock, so a cascade is resolved once however many threads want it.
    state: Mutex<MemoState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolvedFor {
    Engine,
    /// An answer against an older table than the memo's that the memo does not keep is the fork's alone, which the
    /// bookkeeping of answers against older tables does not take in.
    Fork,
}

/// What a change to the `@font-face` table did to a cascade of the memo.
pub(super) enum ChangedCascade {
    /// Its request resolves differently now, so the memo forgot it.
    Invalidated(Arc<FrozenFontList>),
    /// Only loads of faces it waits on tell it apart from the cascade its request resolves to now, which filling those
    /// faces in makes it select as. It stays the answer of the memo.
    Filled {
        font_list: Arc<FrozenFontList>,
        resolved: Arc<FrozenFontList>,
    },
}

impl MemoState {
    /// Resolves against the newest table.
    fn resolve(&mut self, snapshot: &FontFaceSnapshot, key: MemoKey) -> Arc<FrozenFontList> {
        assert!(snapshot.generation() >= self.generation);
        self.generation = snapshot.generation();
        if let Some(cascade) = self.cascades.get(&key) {
            return cascade.font_list.clone();
        }
        let font_list = resolve_font_cascade(snapshot, &key.0);
        self.remember(key, font_list.clone());
        font_list
    }

    fn remember(&mut self, key: MemoKey, font_list: Arc<FrozenFontList>) {
        self.cascades.insert(
            key,
            MemoizedCascade {
                font_list,
                resolved_at_generation: self.generation,
            },
        );
    }

    /// The memo's cascade for the request where it also answers for the table of the generation.
    fn cascade_resolved_by(&self, generation: u64, key: &MemoKey) -> Option<Arc<FrozenFontList>> {
        // NB: Each change to the @font-face table since a cascade was resolved forgot it unless it resolves the same
        //     under the changed table, so a cascade the memo keeps answers for every table from the one it was resolved
        //     against on. A transaction that flew, or a fork of the render state, then names the same cascade as the
        //     memo.
        let cascade = self.cascades.get(key)?;
        (cascade.resolved_at_generation <= generation).then(|| cascade.font_list.clone())
    }
}

impl FontCascadeMemo {
    fn state(&self) -> MutexGuard<'_, MemoState> {
        self.state.lock().expect("no thread panicked while resolving a font")
    }

    pub(super) fn resolve(
        &self,
        snapshot: &FontFaceSnapshot,
        request: FontRequest,
        resolved_for: ResolvedFor,
    ) -> Arc<FrozenFontList> {
        let key = MemoKey(request);
        let mut state = self.state();
        // A style update that flew resolves against the snapshot it was sealed with, which a change to the
        // @font-face table beside it leaves older than the memo. Where the memo keeps a cascade that answers for that
        // table as well, it is the answer; any other answer is the transaction's own, and stays out of the memo.
        if snapshot.generation() < state.generation {
            if let Some(font_list) = state.cascade_resolved_by(snapshot.generation(), &key) {
                return font_list;
            }
            let font_list = resolve_font_cascade(snapshot, &key.0);
            if resolved_for == ResolvedFor::Engine {
                state
                    .resolutions_against_older_tables
                    .push(ResolutionAgainstOlderTable {
                        key,
                        font_list: font_list.clone(),
                    });
            }
            return font_list;
        }
        state.resolve(snapshot, key)
    }

    /// Moves the memo on to a font environment generation newer than any resolved against, which changes the faces of
    /// some families. Answers whether a request of the memo names any of them.
    pub(super) fn begin_change(&self, generation: u64, families: &[ak::Utf16FlyString]) -> bool {
        let mut state = self.state();
        assert!(generation > state.generation);
        state.generation = generation;
        state.cascades.keys().any(|key| names_any_family(&key.0, families))
    }

    /// Resolves the requests that name any of some families, whose faces changed, against the newest table.
    /// NB: Font-face changes can leave a selection unchanged, including its pending subsets. This compares the frozen
    ///     selections before retiring cascades or invalidating their users.
    pub(super) fn update_changed_cascades(
        &self,
        snapshot: &FontFaceSnapshot,
        families: &[ak::Utf16FlyString],
        fills_loaded_faces: bool,
    ) -> Vec<ChangedCascade> {
        let mut changed = Vec::new();
        self.state().cascades.retain(|key, cascade| {
            if !names_any_family(&key.0, families) {
                return true;
            }
            let font_list = &cascade.font_list;
            let resolved = resolve_font_cascade(snapshot, &key.0);
            if font_list.resolves_like(&resolved) {
                return true;
            }
            // NB: A face that finished its load fills in where the cascade waited on it, as a font fallback list resolves
            //     a loaded face in place: the cascade stays the memo's answer, and the styles naming it stay.
            if fills_loaded_faces && FrozenFontFills::toward(font_list.clone(), &resolved).is_some() {
                changed.push(ChangedCascade::Filled {
                    font_list: font_list.clone(),
                    resolved,
                });
                return true;
            }
            changed.push(ChangedCascade::Invalidated(font_list.clone()));
            false
        });
        changed
    }

    /// Moves the memo on to a newer font environment generation, and forgets the requests that a predicate names.
    /// Whoever names a forgotten cascade holds a reference to it.
    pub(super) fn forget_matching(
        &self,
        generation: u64,
        mut predicate: impl FnMut(&FontRequest, &Arc<FrozenFontList>) -> bool,
    ) {
        // NB: The memo may hold the last reference to a cascade it forgets, which goes away outside the lock.
        let mut forgotten = Vec::new();
        let mut state = self.state();
        assert!(generation > state.generation);
        state.generation = generation;
        state.cascades.retain(|key, cascade| {
            if !predicate(&key.0, &cascade.font_list) {
                return true;
            }
            forgotten.push(cascade.font_list.clone());
            false
        });
    }

    /// Forgets the cascades that nothing holds but the memo and the font resolution cache of the engine, and answers
    /// them. `held_by_cache` says how many times that cache holds each, beside the key itself.
    #[expect(
        clippy::mutable_key_type,
        reason = "a PointerKey hashes and compares the address of its font list"
    )]
    pub(super) fn forget_unused(
        &self,
        held_by_cache: &HashMap<PointerKey<Arc<FrozenFontList>>, usize>,
    ) -> HashSet<PointerKey<Arc<FrozenFontList>>> {
        // NB: This holds what the memo forgets, which goes away outside the lock.
        let mut forgotten = HashSet::default();
        self.state().cascades.retain(|_, cascade| {
            let font_list = &cascade.font_list;
            let held = held_by_cache
                .get(&PointerLookup::new(font_list, ()))
                .map_or(0, |count| count + 1);
            if Arc::strong_count(font_list) > held + 1 {
                return true;
            }
            forgotten.insert(PointerKey::new(font_list, ()));
            false
        });
        forgotten
    }

    #[cfg(test)]
    pub(super) fn remember_for_test(&self, request: FontRequest, font_list: Arc<FrozenFontList>) {
        self.state().remember(MemoKey(request), font_list);
    }

    pub(super) fn cascade_count(&self) -> usize {
        self.state().cascades.len()
    }

    pub(super) fn has_resolutions_against_older_tables(&self) -> bool {
        !self.state().resolutions_against_older_tables.is_empty()
    }

    /// Takes in the cascades resolved against an older table since last asked, which may answer their requests
    /// differently now, where the memo holds none for a request and the cascade resolves the same under the newest
    /// table. Answers the other ones that are not the memo's very answers, whose elements resolve again.
    pub(super) fn adopt_resolutions_against_older_tables(
        &self,
        snapshot: &FontFaceSnapshot,
    ) -> Vec<Arc<FrozenFontList>> {
        let mut state = self.state();
        let mut resolutions = std::mem::take(&mut state.resolutions_against_older_tables);
        assert!(snapshot.generation() >= state.generation);
        resolutions.retain(|ResolutionAgainstOlderTable { key, font_list }| {
            if let Some(cascade) = state.cascades.get(key) {
                return !Arc::ptr_eq(&cascade.font_list, font_list);
            }
            // NB: No element holds a cascade of the memo for the request yet, so the one the transaction resolved, where
            //     it answers the same under the newest table, is the memo's answer from here on, and the elements
            //     holding it keep it.
            state.generation = snapshot.generation();
            let resolved = resolve_font_cascade(snapshot, &key.0);
            let adopted = resolved.resolves_like(font_list);
            state.remember(key.clone(), if adopted { font_list.clone() } else { resolved });
            !adopted
        });
        drop(state);
        resolutions.into_iter().map(|resolution| resolution.font_list).collect()
    }
}
