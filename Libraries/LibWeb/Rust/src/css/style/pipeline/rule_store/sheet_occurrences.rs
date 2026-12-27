/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::super::super::*;
use super::ScopeSheets;

#[derive(Clone)]
struct SheetOccurrence {
    identity: u64,
    sheet: SheetID,
    conditions_hold: bool,
}

#[derive(Clone, Default)]
pub(in crate::css::style) struct ScopeSheetOccurrences {
    occurrences: Vec<SheetOccurrence>,
    published: ScopeSheets,
    highest_identity: u64,
}

impl StyleEngine {
    pub(in crate::css::style) fn attach_sheet_occurrence(
        &mut self,
        sheet: SheetID,
        scope: TreeScopeID,
        identity: u64,
        before: u64,
        conditions_hold: bool,
    ) {
        debug_assert_ne!(identity, 0);
        let state = self.host.sheet_occurrences.entry(scope).or_default();
        let entry = SheetOccurrence {
            identity,
            sheet,
            conditions_hold,
        };
        // A replacement can inherit an identity. Only a new maximum rules out a move or replacement.
        let is_new = identity > state.highest_identity;
        state.highest_identity = state.highest_identity.max(identity);
        if is_new && before == 0 {
            state.occurrences.push(entry);
            // The last active occurrence wins. Keep even redundant copies for later
            // removals and condition changes.
            if !conditions_hold || state.published.last() == Some(&sheet) {
                return;
            }
            let mut active = state.published.clone();
            active.retain(|published| *published != sheet);
            active.push(sheet);
            self.publish_active_sheets(scope, active);
            return;
        }
        let entries = &mut state.occurrences;
        entries.retain(|entry| entry.identity != identity);
        let position = entries
            .iter()
            .position(|entry| entry.identity == before)
            .unwrap_or(entries.len());
        entries.insert(position, entry);
        self.publish_sheet_occurrences(scope);
    }

    pub(in crate::css::style) fn detach_sheet_occurrence(&mut self, scope: TreeScopeID, identity: u64) {
        let Some(state) = self.host.sheet_occurrences.get_mut(&scope) else {
            return;
        };
        state.occurrences.retain(|entry| entry.identity != identity);
        self.publish_sheet_occurrences(scope);
    }

    pub(in crate::css::style) fn set_sheet_occurrence_conditions(
        &mut self,
        scope: TreeScopeID,
        identity: u64,
        conditions_hold: bool,
    ) {
        let Some(entry) = self
            .host
            .sheet_occurrences
            .get_mut(&scope)
            .and_then(|state| state.occurrences.iter_mut().find(|entry| entry.identity == identity))
        else {
            return;
        };
        if entry.conditions_hold == conditions_hold {
            return;
        }
        entry.conditions_hold = conditions_hold;
        self.publish_sheet_occurrences(scope);
    }

    fn publish_sheet_occurrences(&mut self, scope: TreeScopeID) {
        let state = self.host.sheet_occurrences.get_mut(&scope).unwrap();
        // A shadow tree often has just one or two active sheets. The last occurrence wins.
        let mut active = ScopeSheets::new();
        let mut seen = (state.occurrences.len() > 8).then(HashSet::default);
        for entry in state.occurrences.iter().rev().filter(|entry| entry.conditions_hold) {
            let first = match &mut seen {
                Some(seen) => seen.insert(entry.sheet),
                None => !active.contains(&entry.sheet),
            };
            if first {
                active.push(entry.sheet);
            }
        }
        active.reverse();
        self.publish_active_sheets(scope, active);
    }

    fn publish_active_sheets(&mut self, scope: TreeScopeID, active: ScopeSheets) {
        let state = self.host.sheet_occurrences.get_mut(&scope).unwrap();
        let old = std::mem::replace(&mut state.published, active.clone());

        if state.occurrences.is_empty() {
            self.host.sheet_occurrences.remove(&scope);
            if self.host.sheet_occurrences.is_empty() {
                self.host.sheet_occurrences.shrink_to_fit();
            }
        }

        if old == active {
            return;
        }

        // Preserve legacy attachments, including the document's user and user-agent sheets.
        let current = self.current_sheets_in_scope(scope);
        let mut sheets = if let Some(legacy) = current.strip_suffix(old.as_slice()) {
            ScopeSheets::from_slice(legacy)
        } else {
            let old_set: HashSet<_> = old.iter().copied().collect();
            current
                .iter()
                .copied()
                .filter(|sheet| !old_set.contains(sheet))
                .collect()
        };
        sheets.extend_from_slice(&active);
        self.stage_sheets_in_scope(scope, sheets);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_occurrences_preserve_positions_while_inactive() {
        let mut engine = StyleEngine::new();
        let shared = engine.add_sheet(CascadeOrigin::Author);
        let other = engine.add_sheet(CascadeOrigin::Author);
        let scope = TreeScopeID::DOCUMENT;
        engine.attach_sheet_occurrence(shared, scope, 1, 0, true);
        engine.attach_sheet_occurrence(other, scope, 2, 0, true);
        engine.attach_sheet_occurrence(shared, scope, 3, 0, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[other, shared]);

        engine.set_sheet_occurrence_conditions(scope, 3, false);
        assert_eq!(engine.current_sheets_in_scope(scope), &[shared, other]);
        engine.set_sheet_occurrence_conditions(scope, 1, false);
        assert_eq!(engine.current_sheets_in_scope(scope), &[other]);
        engine.set_sheet_occurrence_conditions(scope, 3, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[other, shared]);
        engine.set_sheet_occurrence_conditions(scope, 1, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[other, shared]);
        engine.detach_sheet_occurrence(scope, 3);
        assert_eq!(engine.current_sheets_in_scope(scope), &[shared, other]);
        engine.attach_sheet_occurrence(shared, scope, 1, 0, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[other, shared]);
        engine.attach_sheet_occurrence(shared, scope, 1, 2, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[shared, other]);
    }

    #[test]
    fn appended_copies_can_later_be_moved_or_disabled() {
        let mut engine = StyleEngine::new();
        let scope = TreeScopeID::DOCUMENT;
        let first = engine.add_sheet(CascadeOrigin::Author);
        let last = engine.add_sheet(CascadeOrigin::Author);
        engine.attach_sheet_occurrence(first, scope, 1, 0, true);
        engine.attach_sheet_occurrence(last, scope, 2, 0, true);
        engine.attach_sheet_occurrence(first, scope, 3, 0, false);
        engine.attach_sheet_occurrence(last, scope, 4, 0, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[first, last]);

        engine.set_sheet_occurrence_conditions(scope, 3, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[first, last]);
        engine.set_sheet_occurrence_conditions(scope, 4, false);
        assert_eq!(engine.current_sheets_in_scope(scope), &[last, first]);

        engine.attach_sheet_occurrence(last, scope, 2, 0, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[first, last]);
        engine.detach_sheet_occurrence(scope, 2);
        assert_eq!(engine.current_sheets_in_scope(scope), &[first]);
        engine.set_sheet_occurrence_conditions(scope, 4, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[first, last]);

        // Replacing the highest identity must remove its previous sheet.
        engine.attach_sheet_occurrence(first, scope, 4, 0, true);
        assert_eq!(engine.current_sheets_in_scope(scope), &[first]);
    }

    #[test]
    fn the_last_occurrence_wins_as_a_scope_gains_and_loses_sheets() {
        let mut engine = StyleEngine::new();
        let scope = TreeScopeID(1);
        let sheets: [SheetID; 10] = std::array::from_fn(|_| engine.add_sheet(CascadeOrigin::Author));
        for (index, &sheet) in sheets.iter().enumerate() {
            engine.attach_sheet_occurrence(sheet, scope, index as u64 + 1, 0, true);
        }
        engine.commit_staged_program();
        assert_eq!(engine.rules.sheets_in_scope(scope), &sheets);

        engine.attach_sheet_occurrence(sheets[0], scope, 11, 0, true);
        for id in 3..=10 {
            engine.set_sheet_occurrence_conditions(scope, id, false);
        }
        engine.commit_staged_program();
        assert_eq!(engine.rules.sheets_in_scope(scope), &[sheets[1], sheets[0]]);

        engine.detach_sheet_occurrence(scope, 11);
        assert_eq!(engine.current_sheets_in_scope(scope), &sheets[..2]);
        for id in 3..=10 {
            engine.set_sheet_occurrence_conditions(scope, id, true);
        }
        engine.commit_staged_program();
        assert_eq!(engine.rules.sheets_in_scope(scope), &sheets);
    }

    #[test]
    fn occurrence_conditions_are_local_to_their_scope_and_storage_is_released() {
        let mut engine = StyleEngine::new();
        let shared = engine.add_sheet(CascadeOrigin::Author);
        let first = TreeScopeID(1);
        let second = TreeScopeID(2);
        engine.attach_sheet_occurrence(shared, first, 1, 0, true);
        engine.attach_sheet_occurrence(shared, second, 2, 0, true);
        engine.set_sheet_occurrence_conditions(first, 1, false);
        assert!(engine.current_sheets_in_scope(first).is_empty());
        assert_eq!(engine.current_sheets_in_scope(second), &[shared]);
        assert!(engine.rules.sheet_conditions_hold(shared));
        engine.detach_sheet_occurrence(first, 1);
        engine.detach_sheet_occurrence(second, 2);
        assert!(engine.host.sheet_occurrences.is_empty());
        assert_eq!(engine.host.sheet_occurrences.capacity(), 0);
    }
}
