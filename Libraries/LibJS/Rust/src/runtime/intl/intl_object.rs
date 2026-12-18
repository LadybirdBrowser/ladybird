/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::runtime::abstract_operations::OptionType;
use crate::runtime::property_key::PropertyKey;

// https://tc39.es/ecma402/#resolution-option-descriptor
pub struct ResolutionOptionDescriptor {
    pub key: &'static str,
    pub property: &'static PropertyKey,
    pub type_: OptionType,
    pub values: &'static [&'static str],
}

impl ResolutionOptionDescriptor {
    pub fn string(key: &'static str, property: &'static PropertyKey) -> Self {
        Self {
            key,
            property,
            type_: OptionType::String,
            values: &[],
        }
    }
}

/// The Intl service objects ResolveOptions resolves the options of: what their constructors' [[RelevantExtensionKeys]]
/// and [[ResolutionOptionDescriptors]] are.
pub trait IntlObject {
    fn relevant_extension_keys(&self) -> &'static [&'static str];
    fn resolution_option_descriptors(&self) -> Vec<ResolutionOptionDescriptor>;
}
