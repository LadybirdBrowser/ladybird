/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::declaration_block::{DeclarationBlock, SharedDeclarationBlock};
use crate::css::static_data::{StaticArc, StaticSlice};

pub struct KeyframeData {
    pub keys: StaticSlice<f64>,
    pub declarations: SharedDeclarationBlock,
}

pub struct FfiKeyframe {
    data: StaticArc<KeyframeData>,
    declarations: DeclarationBlock,
}

impl FfiKeyframe {
    pub(crate) fn declaration_block(&self) -> &DeclarationBlock {
        &self.declarations
    }

    pub(crate) fn keys(&self) -> &[f64] {
        &self.data.keys
    }

    pub(crate) fn declarations(&self) -> SharedDeclarationBlock {
        self.declarations.data()
    }

    pub(crate) fn new(data: StaticArc<KeyframeData>) -> Self {
        Self {
            declarations: DeclarationBlock::new(data.declarations.clone()),
            data,
        }
    }
}
