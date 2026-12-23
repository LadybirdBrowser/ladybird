/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use ladybird_build_support::{generate_ffi_header, generate_ffi_header_strict, rerun_if_changed_recursively};

// Mirrors title_casify() in Meta/Utils/utils.py.
fn title_casify(dashy_name: &str) -> String {
    dashy_name
        .split('-')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            let first = chars.next().unwrap().to_ascii_uppercase();
            format!("{first}{}", chars.as_str())
        })
        .collect()
}

fn generate_math_functions(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let math_functions_path = manifest_dir.parent().unwrap().join("CSS/MathFunctions.json");
    println!("cargo:rerun-if-changed={}", math_functions_path.display());

    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&math_functions_path)?)?;
    let functions = value
        .as_object()
        .ok_or("MathFunctions.json does not contain a JSON object")?;
    let mut output = String::from(
        "// This file is generated from CSS/MathFunctions.json.\n\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n\
         pub(crate) enum MathFunction {\n\
             Calc,\n",
    );
    for name in functions.keys() {
        writeln!(output, "    {},", title_casify(name))?;
    }
    output.push_str("}\n\npub(crate) fn math_function_from_name(name: &[u16]) -> Option<MathFunction> {\n");
    output.push_str("    let equals = |expected: &[u8]| {\n");
    output.push_str("        name.len() == expected.len() && name.iter().zip(expected).all(|(&left, &right)| {\n");
    output.push_str("            u8::try_from(left).is_ok_and(|left| left.eq_ignore_ascii_case(&right))\n");
    output.push_str("        })\n    };\n");
    output.push_str("    if equals(b\"calc\") { return Some(MathFunction::Calc); }\n");
    for name in functions.keys() {
        writeln!(
            output,
            "    if equals(b\"{name}\") {{ return Some(MathFunction::{}); }}",
            title_casify(name)
        )?;
    }
    output.push_str("    None\n}\n");
    std::fs::write(out_dir.join("math_functions_generated.rs"), output)?;
    Ok(())
}

fn generate_media_features(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let media_features_path = manifest_dir.parent().unwrap().join("CSS/MediaFeatures.json");
    println!("cargo:rerun-if-changed={}", media_features_path.display());

    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&media_features_path)?)?;
    let features = value
        .as_object()
        .ok_or("MediaFeatures.json does not contain a JSON object")?;
    let mut output = String::from(
        "// This file is generated from CSS/MediaFeatures.json.\n\n\
         pub(crate) const MEDIA_FEATURE_VALUE_BOOLEAN: u8 = 1 << 0;\n\
         pub(crate) const MEDIA_FEATURE_VALUE_INTEGER: u8 = 1 << 1;\n\
         pub(crate) const MEDIA_FEATURE_VALUE_LENGTH: u8 = 1 << 2;\n\
         pub(crate) const MEDIA_FEATURE_VALUE_RATIO: u8 = 1 << 3;\n\
         pub(crate) const MEDIA_FEATURE_VALUE_RESOLUTION: u8 = 1 << 4;\n\
         pub(crate) const MEDIA_FEATURE_VALUE_NUMBER: u8 = 1 << 5;\n\n\
         pub(crate) struct MediaFeatureMetadata {\n\
             pub name: &'static str,\n\
             pub allows_range: bool,\n\
             pub accepted_value_types: u8,\n\
             pub accepted_keywords: &'static [u16],\n\
             pub false_keywords: &'static [u16],\n\
             pub implied_keywords: &'static [(u16, u16)],\n\
         }\n\n\
         pub(crate) const MEDIA_FEATURES: &[MediaFeatureMetadata] = &[\n",
    );
    let mut ids = String::from(
        "\n/// The ID of each media feature, the index of its metadata in MEDIA_FEATURES.\n\
         #[allow(dead_code, reason = \"a media feature may have no value in Rust yet\")]\n\
         pub(crate) mod media_feature_id {\n",
    );
    for (id, (name, feature)) in features.iter().enumerate() {
        writeln!(
            ids,
            "    pub(crate) const {}: usize = {id};",
            name.trim_start_matches('-').replace('-', "_").to_ascii_uppercase()
        )?;
        let allows_range = match feature["type"].as_str() {
            Some("discrete") => false,
            Some("range") => true,
            _ => return Err(format!("unknown media feature type for {name}").into()),
        };
        let values = feature["values"]
            .as_array()
            .ok_or("media feature values is not an array")?;
        let mut value_types = Vec::new();
        let mut keywords = Vec::new();
        for value in values {
            let value = value.as_str().ok_or("media feature value is not a string")?;
            match value {
                "<mq-boolean>" => value_types.push("MEDIA_FEATURE_VALUE_BOOLEAN"),
                "<integer>" => value_types.push("MEDIA_FEATURE_VALUE_INTEGER"),
                "<number>" => value_types.push("MEDIA_FEATURE_VALUE_NUMBER"),
                "<length>" => value_types.push("MEDIA_FEATURE_VALUE_LENGTH"),
                "<ratio>" => value_types.push("MEDIA_FEATURE_VALUE_RATIO"),
                "<resolution>" => value_types.push("MEDIA_FEATURE_VALUE_RESOLUTION"),
                value if !value.starts_with('<') => keywords.push(value),
                value => return Err(format!("unknown media feature value {value}").into()),
            }
        }
        let value_types = if value_types.is_empty() {
            "0".to_string()
        } else {
            value_types.join(" | ")
        };
        let keyword_constant = |keyword: &str| keyword.replace('-', "_").to_ascii_uppercase();
        let accepted_keywords = keywords
            .iter()
            .map(|keyword| format!("crate::css::css_enums::keyword::{}", keyword_constant(keyword)))
            .collect::<Vec<_>>()
            .join(", ");
        let false_keywords = feature
            .get("false-keywords")
            .and_then(serde_json::Value::as_array)
            .map(|keywords| {
                keywords
                    .iter()
                    .map(|keyword| {
                        let keyword = keyword.as_str().ok_or("false keyword is not a string")?;
                        Ok(format!("crate::css::css_enums::keyword::{}", keyword_constant(keyword)))
                    })
                    .collect::<Result<Vec<_>, Box<dyn Error>>>()
            })
            .transpose()?
            .unwrap_or_default()
            .join(", ");
        // Each environment keyword maps to the queried keywords that it matches as well as itself.
        let mut implied_keywords = Vec::new();
        if let Some(implications) = feature.get("implied-keywords") {
            let implications = implications.as_object().ok_or("implied keywords are not an object")?;
            for (environment_keyword, queried_keywords) in implications {
                let queried_keywords = queried_keywords
                    .as_array()
                    .ok_or("implied keywords of a keyword are not an array")?;
                for queried_keyword in queried_keywords {
                    let queried_keyword = queried_keyword.as_str().ok_or("implied keyword is not a string")?;
                    implied_keywords.push(format!(
                        "(crate::css::css_enums::keyword::{}, crate::css::css_enums::keyword::{})",
                        keyword_constant(environment_keyword),
                        keyword_constant(queried_keyword)
                    ));
                }
            }
        }
        let implied_keywords = implied_keywords.join(", ");
        writeln!(
            output,
            "    MediaFeatureMetadata {{ name: \"{name}\", allows_range: {allows_range}, accepted_value_types: {value_types}, accepted_keywords: &[{accepted_keywords}], false_keywords: &[{false_keywords}], implied_keywords: &[{implied_keywords}] }},"
        )?;
    }
    output.push_str("];\n");
    output.push_str(&ids);
    output.push_str("}\n");
    std::fs::write(out_dir.join("media_features_generated.rs"), output)?;
    Ok(())
}

fn generate_named_colors(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let colors_path = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("LibGfx/Color.cpp");
    println!("cargo:rerun-if-changed={}", colors_path.display());

    let source = std::fs::read_to_string(&colors_path)?;
    let table = source
        .split_once("constexpr Array web_colors {")
        .ok_or("Color.cpp has no web_colors table")?
        .1
        .split_once("    };")
        .ok_or("Color.cpp has no end of web_colors table")?
        .0;
    let mut colors = Vec::new();
    for line in table.lines().map(str::trim) {
        let Some(entry) = line.strip_prefix("WebColor { 0x") else {
            continue;
        };
        let (rgb, name) = entry.split_once(", \"").ok_or("malformed web_colors entry")?;
        let name = name.strip_suffix("\"sv },").ok_or("malformed web_colors name")?;
        if !rgb.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("malformed web_colors color".into());
        }
        let rgb = u32::from_str_radix(rgb, 16)?;
        colors.push((name, rgb));
    }
    if colors.is_empty() {
        return Err("Color.cpp web_colors table is empty".into());
    }

    let mut output = String::from(
        "// Generated by build.rs from LibGfx/Color.cpp. Do not edit.\n\n\
         #[allow(dead_code)]\n\
         pub(crate) fn named_color_from_name(name: crate::css::css_tokenizer::TokenizerInput<'_>) -> Option<[u8; 4]> {\n\
             let equals = |expected: &[u8]| {\n\
                 name.len() == expected.len() && (0..name.len()).zip(expected).all(|(index, &right)| {\n\
                     let left = name.code_unit_at(index);\n\
                     u8::try_from(left).is_ok_and(|left| left.eq_ignore_ascii_case(&right))\n\
                 })\n\
             };\n",
    );
    for (name, rgb) in colors {
        writeln!(
            output,
            "    if equals(b\"{name}\") {{ return Some([0x{:02x}, 0x{:02x}, 0x{:02x}, 0xff]); }}",
            rgb >> 16,
            (rgb >> 8) & 0xff,
            rgb & 0xff
        )?;
    }
    output.push_str("    None\n}\n");
    std::fs::write(out_dir.join("named_colors_generated.rs"), output)?;
    Ok(())
}

fn generate_descriptor_metadata(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let descriptors_path = manifest_dir.parent().unwrap().join("CSS/Descriptors.json");
    let properties_path = manifest_dir.parent().unwrap().join("CSS/Properties.json");
    println!("cargo:rerun-if-changed={}", descriptors_path.display());
    println!("cargo:rerun-if-changed={}", properties_path.display());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&descriptors_path)?)?;
    let properties: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&properties_path)?)?;
    let at_rules = value
        .as_object()
        .ok_or("Descriptors.json does not contain a JSON object")?;
    let properties = properties
        .as_object()
        .ok_or("Properties.json does not contain a JSON object")?;
    let mut descriptor_names = at_rules
        .values()
        .flat_map(|at_rule| at_rule["descriptors"].as_object().unwrap())
        .filter(|(_, descriptor)| descriptor.get("legacy-alias-for").is_none())
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    descriptor_names.sort_unstable();
    descriptor_names.dedup();
    if descriptor_names.len() >= usize::from(u8::MAX) {
        return Err("too many descriptors for u8 identifiers".into());
    }
    let descriptor_id = |name: &str| {
        descriptor_names
            .binary_search(&name)
            .map(|id| id as u8)
            .map_err(|_| format!("missing descriptor ID for {name}"))
    };
    let mut output = String::from(
        "// Generated by build.rs from CSS/Descriptors.json. Do not edit.\n\n\
         use crate::css::property_metadata::property_id;\n\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n\
         pub(crate) enum DescriptorSyntax { Keyword(&'static str), Property(u16), ValueType(DescriptorValueType) }\n\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n\
         pub(crate) enum DescriptorValueType { CounterStyleSystem, CounterStyleAdditiveSymbols, CounterStyleName, CounterStyleNegative, CounterStylePad, CounterStyleRange, CropOrCross, FamilyName, FamilyNames, FontSrcList, FontWeightAbsolutePair, FontWidthPair, Length, NonNegativeInteger, OptionalDeclarationValue, OverrideColors, PageSize, PositivePercentage, String, Symbol, Symbols, UnicodeRangeTokens }\n\n\
         pub(crate) struct DescriptorMetadata { pub id: u8, pub name: &'static str, pub syntax: &'static [DescriptorSyntax], pub allow_arbitrary_substitution_functions: bool, pub allow_css_wide_keywords: bool }\n\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n\
         pub(crate) struct DescriptorLonghand { pub descriptor_id: u8, pub property_id: u16, pub name: &'static str }\n\n\
         fn equals(value: &[u16], expected: &[u8]) -> bool { value.len() == expected.len() && value.iter().zip(expected).all(|(&left, &right)| u8::try_from(left).is_ok_and(|left| left.eq_ignore_ascii_case(&right))) }\n\n\
         pub(crate) fn descriptor_metadata(at_rule: u8, name: &[u16]) -> Option<DescriptorMetadata> {\n    match at_rule {\n",
    );
    for (at_rule_index, (_at_rule_name, at_rule)) in at_rules.iter().enumerate() {
        writeln!(output, "        {at_rule_index} => {{")?;
        let descriptors = at_rule["descriptors"].as_object().unwrap();
        for (name, descriptor) in descriptors {
            if let Some(alias) = descriptor.get("legacy-alias-for").and_then(serde_json::Value::as_str) {
                writeln!(
                    output,
                    "            if equals(name, b\"{name}\") {{ return descriptor_metadata(at_rule, &\"{alias}\".encode_utf16().collect::<Vec<_>>()); }}"
                )?;
                continue;
            }
            write!(
                output,
                "            if equals(name, b\"{name}\") {{ return Some(DescriptorMetadata {{ id: {}, name: \"{name}\", syntax: &[",
                descriptor_id(name)?
            )?;
            for syntax in descriptor["syntax"]
                .as_array()
                .ok_or("descriptor syntax is not an array")?
            {
                let syntax = syntax.as_str().ok_or("descriptor syntax is not a string")?;
                if let Some(property) = syntax.strip_prefix("<'").and_then(|value| value.strip_suffix("'>")) {
                    let constant = property.replace('-', "_").to_ascii_uppercase();
                    write!(output, "DescriptorSyntax::Property(property_id::{constant}),")?;
                } else if syntax.starts_with('<') {
                    let value_type = match syntax {
                        "<family-name>" => "FamilyName",
                        "<family-name>#" => "FamilyNames",
                        "<integer [0,∞]>" => "NonNegativeInteger",
                        "<font-src-list>" => "FontSrcList",
                        "<font-weight-absolute>{1,2}" => "FontWeightAbsolutePair",
                        "<'font-width'>{1,2}" => "FontWidthPair",
                        "<declaration-value>?" => "OptionalDeclarationValue",
                        "<length>" => "Length",
                        "<page-size>" => "PageSize",
                        "<percentage [0,∞]>" => "PositivePercentage",
                        "<string>" => "String",
                        "<unicode-range-token>#" => "UnicodeRangeTokens",
                        "<counter-style-system>" => "CounterStyleSystem",
                        "<counter-style-negative>" => "CounterStyleNegative",
                        "<symbol>" => "Symbol",
                        "<symbol>+" => "Symbols",
                        "<counter-style-range>" => "CounterStyleRange",
                        "<counter-style-pad>" => "CounterStylePad",
                        "<counter-style-name>" => "CounterStyleName",
                        "<counter-style-additive-symbols>" => "CounterStyleAdditiveSymbols",
                        other => return Err(format!("unknown descriptor syntax {other}").into()),
                    };
                    write!(
                        output,
                        "DescriptorSyntax::ValueType(DescriptorValueType::{value_type}),"
                    )?;
                } else if syntax == "crop || cross" {
                    write!(output, "DescriptorSyntax::ValueType(DescriptorValueType::CropOrCross),")?;
                } else if syntax == "[ <integer [0,∞]> <color> ]#" {
                    write!(
                        output,
                        "DescriptorSyntax::ValueType(DescriptorValueType::OverrideColors),"
                    )?;
                } else {
                    write!(output, "DescriptorSyntax::Keyword(\"{syntax}\"),")?;
                }
            }
            writeln!(
                output,
                "], allow_arbitrary_substitution_functions: {}, allow_css_wide_keywords: {} }}); }}",
                descriptor
                    .get("allow-arbitrary-substitution-functions")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                descriptor
                    .get("allow-css-wide-keywords")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
            )?;
        }
        if let Some(custom) = at_rule.get("custom-descriptors") {
            write!(
                output,
                "            if name.starts_with(&[u16::from(b'-'), u16::from(b'-')]) && name.len() > 2 {{ return Some(DescriptorMetadata {{ id: {}, name: \"\", syntax: &[",
                descriptor_names.len()
            )?;
            for syntax in custom["syntax"].as_array().unwrap() {
                let property = syntax.as_str().unwrap().trim_start_matches("<'").trim_end_matches("'>");
                let constant = property.replace('-', "_").to_ascii_uppercase();
                write!(output, "DescriptorSyntax::Property(property_id::{constant}),")?;
            }
            writeln!(
                output,
                "], allow_arbitrary_substitution_functions: true, allow_css_wide_keywords: true }}); }}"
            )?;
        }
        output.push_str("            None\n        }\n");
    }
    output.push_str("        _ => None,\n    }\n}\n");
    writeln!(
        output,
        "\npub(crate) const CUSTOM_DESCRIPTOR_ID: u8 = {};",
        descriptor_names.len()
    )?;
    output.push_str("\npub(crate) fn descriptor_longhands(at_rule: u8, descriptor_id: u8) -> &'static [DescriptorLonghand] {\n    match (at_rule, descriptor_id) {\n");
    for (at_rule_index, (_at_rule_name, at_rule)) in at_rules.iter().enumerate() {
        let descriptors = at_rule["descriptors"].as_object().unwrap();
        for (name, descriptor) in descriptors {
            if descriptor.get("legacy-alias-for").is_some() {
                continue;
            }
            let Some(property_name) = descriptor["syntax"]
                .as_array()
                .and_then(|syntax| (syntax.len() == 1).then(|| syntax[0].as_str()).flatten())
                .and_then(|syntax| syntax.strip_prefix("<'"))
                .and_then(|syntax| syntax.strip_suffix("'>"))
            else {
                continue;
            };
            let Some(longhands) = properties
                .get(property_name)
                .and_then(|property| property.get("longhands"))
                .and_then(serde_json::Value::as_array)
            else {
                continue;
            };
            if longhands.is_empty() {
                continue;
            }
            let mut generated_longhands = Vec::new();
            for longhand in longhands {
                let longhand = longhand.as_str().ok_or("property longhand is not a string")?;
                if !descriptors.contains_key(longhand) {
                    generated_longhands.clear();
                    break;
                }
                generated_longhands.push((
                    descriptor_id(longhand)?,
                    longhand.replace('-', "_").to_ascii_uppercase(),
                    longhand,
                ));
            }
            if generated_longhands.is_empty() {
                continue;
            }
            write!(output, "        ({at_rule_index}, {}) => &[", descriptor_id(name)?)?;
            for (longhand_id, property_constant, longhand_name) in generated_longhands {
                write!(
                    output,
                    "DescriptorLonghand {{ descriptor_id: {longhand_id}, property_id: property_id::{property_constant}, name: \"{longhand_name}\" }},"
                )?;
            }
            output.push_str("],\n");
        }
    }
    output.push_str("        _ => &[],\n    }\n}\n");
    std::fs::write(out_dir.join("descriptor_metadata_generated.rs"), output)?;
    Ok(())
}

fn ordered_pseudo_element_names(
    pseudo_elements: &serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut synthetic = Vec::new();
    let mut element_reference = Vec::new();
    let mut functional = Vec::new();
    for (name, value) in pseudo_elements {
        let object = value.as_object().unwrap();
        if object.contains_key("alias-for") {
            continue;
        }
        if object.get("type").and_then(|value| value.as_str()) == Some("function") {
            functional.push(name.clone());
            continue;
        }
        match object.get("implementation").and_then(|value| value.as_str()) {
            Some("synthetic") => synthetic.push(name.clone()),
            Some("element-reference") => element_reference.push(name.clone()),
            other => return Err(format!("invalid or missing implementation type for ::{name}: {other:?}").into()),
        }
    }
    synthetic.extend(element_reference);
    synthetic.extend(functional);
    Ok(synthetic)
}

fn load_property_groups(path: &Path) -> Result<std::collections::HashMap<String, Vec<String>>, Box<dyn Error>> {
    let mut groups = std::collections::HashMap::new();
    let mut current_group = None;
    for raw_line in std::fs::read_to_string(path)?.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(group) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            groups.insert(format!("#{group}"), Vec::new());
            current_group = Some(format!("#{group}"));
            continue;
        }
        let Some(group) = current_group.as_ref() else {
            return Err(format!("property outside a pseudo-element property group: {line}").into());
        };
        groups.get_mut(group).unwrap().push(line.to_string());
    }
    Ok(groups)
}

fn write_enum_and_from_ffi(output: &mut String, enum_name: &str, variants: &[String]) {
    writeln!(output, "#[derive(Clone, Copy, Debug, PartialEq, Eq)]").unwrap();
    writeln!(output, "#[repr(u8)]").unwrap();
    writeln!(output, "pub enum {enum_name} {{").unwrap();
    for variant in variants {
        writeln!(output, "    {variant},").unwrap();
    }
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();
    // The pseudo-classes cross the boundary as numbers, and parsed selectors hold both kinds as numbers.
    let function_name = match enum_name {
        "PseudoClassType" => "pseudo_class_from_ffi",
        "PseudoElementType" => "pseudo_element_from_ffi",
        _ => return,
    };
    writeln!(output, "pub(crate) fn {function_name}(value: u8) -> {enum_name} {{").unwrap();
    writeln!(output, "    match value {{").unwrap();
    for (index, variant) in variants.iter().enumerate() {
        writeln!(output, "        {index} => {enum_name}::{variant},").unwrap();
    }
    writeln!(output, "        _ => panic!(\"invalid {enum_name} {{value}}\"),").unwrap();
    writeln!(output, "    }}").unwrap();
    writeln!(output, "}}").unwrap();
    writeln!(output).unwrap();
}

// Generates the Rust twins of the C++ PseudoClass and PseudoElement enums from the same JSON
// sources as Meta/Generators/generate_libweb_css_pseudo_{class,element}.py, so the numeric
// values that cross the selector FFI cannot drift out of sync with the C++ side.
fn generate_selector_pseudo_types(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let css_dir = manifest_dir.parent().unwrap().join("CSS");
    let pseudo_classes_path = css_dir.join("PseudoClasses.json");
    let pseudo_elements_path = css_dir.join("PseudoElements.json");
    println!("cargo:rerun-if-changed={}", pseudo_classes_path.display());
    println!("cargo:rerun-if-changed={}", pseudo_elements_path.display());

    let parse_object = |path: &Path| -> Result<serde_json::Map<String, serde_json::Value>, Box<dyn Error>> {
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        match value {
            serde_json::Value::Object(object) => Ok(object),
            _ => Err(format!("{} does not contain a JSON object", path.display()).into()),
        }
    };

    let pseudo_classes = parse_object(&pseudo_classes_path)?;
    let pseudo_class_names = pseudo_classes
        .iter()
        .filter(|(_, value)| !value.as_object().unwrap().contains_key("legacy-alias-for"))
        .map(|(name, _)| title_casify(name))
        .collect::<Vec<_>>();
    let state_fact_names = pseudo_classes
        .iter()
        .filter(|(_, value)| value["style-engine-state"].as_bool() == Some(true))
        .map(|(name, _)| title_casify(name))
        .collect::<Vec<_>>();

    let pseudo_elements = parse_object(&pseudo_elements_path)?;
    let mut pseudo_element_names = ordered_pseudo_element_names(&pseudo_elements)?
        .iter()
        .map(|name| title_casify(name))
        .collect::<Vec<_>>();
    // NB: The C++ generator emits UnknownWebKit after KnownPseudoElementCount, so its FFI value is
    //     the number of known pseudo-elements.
    pseudo_element_names.push("UnknownWebKit".to_string());

    let mut output = String::new();
    writeln!(
        output,
        "// Generated by build.rs from CSS/PseudoClasses.json and CSS/PseudoElements.json."
    )
    .unwrap();
    writeln!(output).unwrap();
    write_enum_and_from_ffi(&mut output, "PseudoClassType", &pseudo_class_names);
    write_enum_and_from_ffi(&mut output, "PseudoElementType", &pseudo_element_names);

    writeln!(output, "#[allow(dead_code)]")?;
    writeln!(output, "impl PseudoClassType {{")?;
    writeln!(output, "    pub(crate) fn from_name(name: &[u16]) -> Option<Self> {{")?;
    for (name, value) in &pseudo_classes {
        let target = value
            .get("legacy-alias-for")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(name);
        writeln!(
            output,
            "        if equals_ascii_case_insensitive(name, b\"{name}\") {{ return Some(Self::{}); }}",
            title_casify(target)
        )?;
    }
    writeln!(output, "        None")?;
    writeln!(output, "    }}")?;
    writeln!(output, "    #[allow(dead_code)]")?;
    writeln!(output, "    pub(crate) fn name(self) -> &'static str {{")?;
    writeln!(output, "        match self {{")?;
    for (name, value) in &pseudo_classes {
        if value.as_object().unwrap().contains_key("legacy-alias-for") {
            continue;
        }
        writeln!(output, "            Self::{} => \"{name}\",", title_casify(name))?;
    }
    writeln!(output, "        }}")?;
    writeln!(output, "    }}")?;
    writeln!(output, "    pub(crate) fn metadata(self) -> PseudoClassMetadata {{")?;
    writeln!(output, "        match self {{")?;
    for (name, value) in &pseudo_classes {
        let object = value.as_object().unwrap();
        if object.contains_key("legacy-alias-for") {
            continue;
        }
        let mut argument = object["argument"].as_str().unwrap();
        let mut is_valid_as_identifier = argument.is_empty();
        let is_valid_as_function = !argument.is_empty();
        if argument.ends_with('?') {
            is_valid_as_identifier = true;
            argument = &argument[..argument.len() - 1];
        }
        let parameter_type = match argument {
            "" => "None",
            "<a-n-plus-b>" => "AnPlusB",
            "<a-n-plus-b-of>" => "AnPlusBOf",
            "<compound-selector>" => "CompoundSelector",
            "<forgiving-selector-list>" => "ForgivingSelectorList",
            "<forgiving-relative-selector-list>" => "ForgivingRelativeSelectorList",
            "<ident>" => "Ident",
            "<language-ranges>" => "LanguageRanges",
            "<level>#" => "LevelList",
            "<relative-selector-list>" => "RelativeSelectorList",
            "<selector-list>" => "SelectorList",
            _ => return Err(format!("unsupported pseudo-class parameter type {argument}").into()),
        };
        writeln!(
            output,
            "            Self::{} => PseudoClassMetadata {{ parameter_type: PseudoClassParameterType::{parameter_type}, is_valid_as_function: {is_valid_as_function}, is_valid_as_identifier: {is_valid_as_identifier} }},",
            title_casify(name)
        )?;
    }
    writeln!(output, "        }}")?;
    writeln!(output, "    }}")?;
    writeln!(output, "}}")?;

    writeln!(output, "#[allow(dead_code)]")?;
    writeln!(output, "impl PseudoElementType {{")?;
    writeln!(
        output,
        "    pub(crate) fn from_name(name: &[u16]) -> Option<(Self, Option<&'static str>)> {{"
    )?;
    for (name, value) in &pseudo_elements {
        let object = value.as_object().unwrap();
        if object.get("is-internal").and_then(serde_json::Value::as_bool) == Some(true) {
            continue;
        }
        let (target, serialized_alias) = match object.get("alias-for").and_then(serde_json::Value::as_str) {
            Some(target) => (target, format!("Some(\"{name}\")")),
            None => (name.as_str(), "None".to_string()),
        };
        writeln!(
            output,
            "        if equals_ascii_case_insensitive(name, b\"{name}\") {{ return Some((Self::{}, {serialized_alias})); }}",
            title_casify(target)
        )?;
    }
    writeln!(output, "        None")?;
    writeln!(output, "    }}")?;
    writeln!(output, "    #[allow(dead_code)]")?;
    writeln!(output, "    pub(crate) fn name(self) -> &'static str {{")?;
    writeln!(output, "        match self {{")?;
    for (name, value) in &pseudo_elements {
        if value.as_object().unwrap().contains_key("alias-for") {
            continue;
        }
        writeln!(output, "            Self::{} => \"{name}\",", title_casify(name))?;
    }
    writeln!(output, "            Self::UnknownWebKit => unreachable!(),")?;
    writeln!(output, "        }}")?;
    writeln!(output, "    }}")?;
    writeln!(output, "    pub(crate) fn metadata(self) -> PseudoElementMetadata {{")?;
    writeln!(output, "        match self {{")?;
    for (name, value) in &pseudo_elements {
        let object = value.as_object().unwrap();
        if object.contains_key("alias-for") {
            continue;
        }
        let is_valid_as_function = object.get("type").and_then(serde_json::Value::as_str) == Some("function");
        let is_valid_as_identifier = !is_valid_as_function;
        let function_syntax = object.get("function-syntax").and_then(serde_json::Value::as_str);
        if is_valid_as_function != function_syntax.is_some() {
            return Err(format!("pseudo-element {name} has inconsistent type and function-syntax").into());
        }
        let parameter_type = match function_syntax {
            None => "None",
            Some("<compound-selector>") => "CompoundSelector",
            Some("<highlight-name-selector>") => "HighlightNameSelector",
            Some("<ident>+") => "IdentList",
            Some("<pt-name-and-class-selector>") => "PTNameAndClassSelector",
            Some(argument) => return Err(format!("unsupported pseudo-element parameter type {argument}").into()),
        };
        writeln!(
            output,
            "            Self::{} => PseudoElementMetadata {{ parameter_type: PseudoElementParameterType::{parameter_type}, is_valid_as_function: {is_valid_as_function}, is_valid_as_identifier: {is_valid_as_identifier} }},",
            title_casify(name)
        )?;
    }
    writeln!(output, "            Self::UnknownWebKit => unreachable!(),")?;
    writeln!(output, "        }}")?;
    writeln!(output, "    }}")?;
    writeln!(output, "}}")?;

    std::fs::write(out_dir.join("selector_pseudo_generated.rs"), output)?;

    let mut state_facts = String::from(
        "// Generated by build.rs from CSS/PseudoClasses.json.\n\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]\n\
         #[repr(u8)]\n\
         pub enum StateFact {\n",
    );
    for name in &state_fact_names {
        writeln!(state_facts, "    {name},")?;
    }
    writeln!(state_facts, "}}\n\nimpl StateFact {{")?;
    writeln!(state_facts, "    pub const ALL: [Self; {}] = [", state_fact_names.len())?;
    for name in &state_fact_names {
        writeln!(state_facts, "        Self::{name},")?;
    }
    state_facts.push_str("    ];\n}\n");
    std::fs::write(out_dir.join("style_state_fact_generated.rs"), state_facts)?;

    let mut compiler_mapping = String::from(
        "// Generated by build.rs from CSS/PseudoClasses.json.\n\n\
         pub(super) fn state_fact_for(pseudo_class: PseudoClassType) -> Option<StateFact> {\n\
         \x20   match pseudo_class {\n",
    );
    for name in &state_fact_names {
        writeln!(
            compiler_mapping,
            "        PseudoClassType::{name} => Some(StateFact::{name}),"
        )?;
    }
    compiler_mapping.push_str("        _ => None,\n    }\n}\n");
    std::fs::write(out_dir.join("style_state_fact_compiler_generated.rs"), compiler_mapping)?;

    let mut ffi_state_facts = String::from(
        "// Generated by build.rs from CSS/PseudoClasses.json.\n\n\
         #[derive(Clone, Copy, PartialEq, Eq)]\n\
         #[repr(u8)]\n\
         #[expect(dead_code, reason = \"C++ constructs the variants\")]\n\
         pub enum FfiStateFact {\n",
    );
    for (index, name) in state_fact_names.iter().enumerate() {
        writeln!(ffi_state_facts, "    {name} = {index},")?;
    }
    ffi_state_facts.push_str(
        "}\n\n\
         fn decode_state_fact(fact: FfiStateFact) -> StateFact {\n\
         \x20   StateFact::ALL[fact as usize]\n\
         }\n",
    );
    std::fs::write(out_dir.join("ffi_state_fact_generated.rs"), ffi_state_facts)?;

    Ok(())
}

// Generates the property metadata tables for the Rust style computation core from
// Properties.json, replicating the C++ generator's identifier assignment exactly:
// Custom is 0, then shorthands, inherited longhands and non-inherited longhands in
// JSON order, skipping legacy aliases. A C++ unit test compares the tables against
// the C++-generated equivalents so the two generators cannot drift.
fn generate_property_metadata(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let properties_path = manifest_dir.parent().unwrap().join("CSS/Properties.json");
    println!("cargo:rerun-if-changed={}", properties_path.display());

    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&properties_path)?)?;
    let serde_json::Value::Object(properties) = value else {
        return Err("Properties.json does not contain a JSON object".into());
    };

    let enums_path = manifest_dir.parent().unwrap().join("CSS/Enums.json");
    let keywords_path = manifest_dir.parent().unwrap().join("CSS/Keywords.json");
    println!("cargo:rerun-if-changed={}", enums_path.display());
    println!("cargo:rerun-if-changed={}", keywords_path.display());
    let enums_value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&enums_path)?)?;
    let enums = enums_value
        .as_object()
        .ok_or("Enums.json does not contain a JSON object")?;
    let keywords_value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&keywords_path)?)?;
    let keywords = keywords_value.as_array().ok_or("Keywords.json is not an array")?;
    let keyword_codes = keywords
        .iter()
        .enumerate()
        .map(|(index, keyword)| (keyword.as_str().unwrap(), (index + 1) as u16))
        .collect::<std::collections::HashMap<_, _>>();

    // Logical alias properties take their metadata from the first physical property of
    // their logical group, with local overrides, mirroring the C++ generator.
    let groups_path = manifest_dir.parent().unwrap().join("CSS/LogicalPropertyGroups.json");
    println!("cargo:rerun-if-changed={}", groups_path.display());
    let groups_value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&groups_path)?)?;
    let serde_json::Value::Object(groups) = groups_value else {
        return Err("LogicalPropertyGroups.json does not contain a JSON object".into());
    };
    let first_physical_in_group =
        |group_name: &str| -> Option<&str> { groups[group_name]["physical"].as_object()?.values().next()?.as_str() };
    let property_field = |name: &str, field: &str| -> Option<serde_json::Value> {
        let object = properties[name].as_object().unwrap();
        if let Some(value) = object.get(field) {
            return Some(value.clone());
        }
        let group = object.get("logical-alias-for")?.as_object()?.get("group")?.as_str()?;
        let physical = first_physical_in_group(group)?;
        properties[physical].as_object().unwrap().get(field).cloned()
    };

    let mut shorthands = Vec::new();
    let mut inherited_longhands = Vec::new();
    let mut noninherited_longhands = Vec::new();
    for (name, value) in &properties {
        let object = value.as_object().unwrap();
        if object.contains_key("legacy-alias-for") {
            continue;
        }
        // NB: The C++ generator populates the "all" shorthand's longhand list
        //     programmatically, so it has no explicit "longhands" key.
        if object.contains_key("longhands") || name == "all" {
            shorthands.push(name.clone());
        } else if property_field(name, "inherited").unwrap().as_bool().unwrap() {
            inherited_longhands.push(name.clone());
        } else {
            noninherited_longhands.push(name.clone());
        }
    }

    // Identifier assignment: Custom = 0, then the three runs in order.
    let mut ids = std::collections::HashMap::new();
    for (index, name) in shorthands
        .iter()
        .chain(&inherited_longhands)
        .chain(&noninherited_longhands)
        .enumerate()
    {
        ids.insert(name.clone(), (index + 1) as u16);
    }
    let first_longhand = ids[&inherited_longhands[0]];
    let last_longhand = ids[noninherited_longhands.last().unwrap()];
    let first_inherited = ids[&inherited_longhands[0]];
    let last_inherited = ids[inherited_longhands.last().unwrap()];

    let pseudo_elements_path = manifest_dir.parent().unwrap().join("CSS/PseudoElements.json");
    let property_groups_path = manifest_dir
        .parent()
        .unwrap()
        .join("CSS/PseudoElementPropertyGroups.txt");
    println!("cargo:rerun-if-changed={}", pseudo_elements_path.display());
    println!("cargo:rerun-if-changed={}", property_groups_path.display());
    let pseudo_elements_value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&pseudo_elements_path)?)?;
    let serde_json::Value::Object(pseudo_elements) = pseudo_elements_value else {
        return Err("PseudoElements.json does not contain a JSON object".into());
    };
    let property_groups = load_property_groups(&property_groups_path)?;
    let property_id = |name: &str| -> Result<u16, Box<dyn Error>> {
        if name == "custom" {
            return Ok(0);
        }
        ids.get(name)
            .copied()
            .ok_or_else(|| format!("unknown pseudo-element property '{name}'").into())
    };
    let property_ids = |entries: &[String]| -> Result<Vec<u16>, Box<dyn Error>> {
        let mut result = std::collections::BTreeSet::new();
        for entry in entries {
            if entry.starts_with("FIXME:") {
                continue;
            }
            if let Some(properties) = property_groups.get(entry) {
                for property in properties {
                    result.insert(property_id(property)?);
                }
            } else if entry.starts_with('#') {
                return Err(format!("unknown pseudo-element property group '{entry}'").into());
            } else {
                result.insert(property_id(entry)?);
            }
        }
        Ok(result.into_iter().collect())
    };
    let transition_and_animation_pseudo_properties = property_ids(
        property_groups
            .get("#transition-and-animation-properties")
            .ok_or("missing transition and animation pseudo-element property group")?,
    )?;
    let mut pseudo_property_whitelist_rows = Vec::new();
    let mut pseudo_accepts_animations_rows = Vec::new();
    for name in ordered_pseudo_element_names(&pseudo_elements)? {
        let object = pseudo_elements[&name].as_object().unwrap();
        pseudo_accepts_animations_rows.push(
            object
                .get("accepts-animations")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
        );
        let Some(whitelist) = object.get("property-whitelist") else {
            pseudo_property_whitelist_rows.push("    None,".to_string());
            continue;
        };
        let entries = whitelist
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry.as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        let whitelist = property_ids(&entries)?;
        pseudo_property_whitelist_rows.push(format!("    Some(&{whitelist:?}),"));
    }
    // UnknownWebKit follows the known pseudo-elements and accepts all properties.
    pseudo_property_whitelist_rows.push("    None,".to_string());
    pseudo_accepts_animations_rows.push(true);

    // The longhands other longhands' computation reads, which are computed first.
    let manual_order = [
        // zoom is required to compute every length, including font-size.
        "zoom",
        // math-depth is required to compute font-size.
        "math-depth",
        // Font properties are required to absolutize font-relative units used in other properties, including line-height.
        "font-family",
        "font-feature-settings",
        "font-kerning",
        "font-optical-sizing",
        "font-palette",
        "font-size",
        "font-size-adjust",
        "font-style",
        "font-synthesis-small-caps",
        "font-synthesis-style",
        "font-synthesis-weight",
        "font-variant-alternates",
        "font-variant-caps",
        "font-variant-east-asian",
        "font-variant-emoji",
        "font-variant-ligatures",
        "font-variant-numeric",
        "font-variant-position",
        "font-variation-settings",
        "font-weight",
        "font-width",
        "text-rendering",
        // line-height is required to absolutize `lh` units used in other properties.
        "line-height",
        // color-scheme is required to compute light-dark() colors.
        "color-scheme",
        // background-image is required to compute the other background-* properties.
        "background-image",
        // direction and writing-mode are required to map logical properties to their physical counterparts.
        "direction",
        "writing-mode",
    ];
    let mut order = Vec::new();
    for name in manual_order {
        order.push(ids[name]);
    }
    // NB: The remainder follows Properties.json iteration order across all longhands,
    //     matching the C++ generator, not grouped by inheritance.
    for (name, value) in &properties {
        let object = value.as_object().unwrap();
        if object.contains_key("legacy-alias-for") || object.contains_key("longhands") || name == "all" {
            continue;
        }
        if !manual_order.contains(&name.as_str()) {
            order.push(ids[name]);
        }
    }

    let mut levels = vec![0u8; (last_longhand - first_longhand + 1) as usize];
    let mut animation_types = vec![0u8; levels.len()];
    let mut layout_geometry_effects = vec![false; levels.len()];
    let mut affects_layout = vec![false; levels.len()];
    let mut affects_stacking_context = vec![false; levels.len()];
    let mut affects_scrollable_overflow = vec![false; levels.len()];
    let mut affects_accumulated_visual_contexts = vec![false; levels.len()];
    let mut affects_hit_testing = vec![false; levels.len()];
    let mut style_group_indices = vec![u8::MAX; levels.len()];
    let mut initial_values = vec![String::new(); levels.len()];
    let value_types = [
        "anchor",
        "anchor-size",
        "angle",
        "angle-percentage",
        "background-position",
        "basic-shape",
        "color",
        "corner-shape",
        "counter",
        "counter-style",
        "custom-ident",
        "dashed-ident",
        "easing-function",
        "filter-value-list",
        "fit-content",
        "flex",
        "font-style",
        "font-variant-alternates",
        "font-variant-east-asian",
        "font-variant-ligatures",
        "font-variant-numeric",
        "frequency",
        "frequency-percentage",
        "image",
        "integer",
        "length",
        "length-percentage",
        "number",
        "opacity-value",
        "opentype-tag",
        "paint",
        "percentage",
        "position",
        "ratio",
        "rect",
        "resolution",
        "scroll-function",
        "string",
        "time",
        "time-percentage",
        "transform-function",
        "transform-list",
        "url",
        "view-function",
        "view-timeline-inset",
    ];
    for name in inherited_longhands.iter().chain(&noninherited_longhands) {
        let index = (ids[name] - first_longhand) as usize;
        let requires_computation = property_field(name, "requires-computation").unwrap();
        let level = match requires_computation.as_str().unwrap() {
            "never" => 0u8,
            "cascaded-value" => 1,
            "non-inherited-value" => 2,
            "always" => 3,
            other => return Err(format!("unknown requires-computation '{other}' for {name}").into()),
        };
        levels[index] = level;

        animation_types[index] = match property_field(name, "animation-type").unwrap().as_str().unwrap() {
            "discrete" => 0,
            "by-computed-value" => 1,
            "repeatable-list" => 2,
            "custom" => 3,
            "none" => 4,
            other => return Err(format!("unknown animation-type '{other}' for {name}").into()),
        };

        let metadata_flag = |field: &str, default| {
            property_field(name, field)
                .and_then(|value| value.as_bool())
                .unwrap_or(default)
        };
        // Animation controls can select or retime an animation of any property, so their own
        // direct layout metadata cannot bound the geometry they expose. Likewise, container-name
        // can change which descendant container queries apply without changing its own box,
        // color can change SVG bounds when stroke resolves currentColor, and the scroll-snap
        // properties can re-snap a scroll container, which moves every box inside it. A test in
        // property_metadata.rs checks this against property_may_resnap_scroll_container().
        let may_affect_layout_geometry_indirectly = property_field(name, "style-group")
            .is_some_and(|value| value.as_str() == Some("AnimationValues"))
            || matches!(
                name.as_str(),
                "color" | "container-name" | "scroll-snap-align" | "scroll-snap-stop" | "scroll-snap-type"
            );
        layout_geometry_effects[index] = metadata_flag("affects-layout", true)
            || metadata_flag("affects-accumulated-visual-contexts", false)
            || metadata_flag("affects-scrollable-overflow", false)
            || metadata_flag("affects-stacking-context", false)
            || may_affect_layout_geometry_indirectly;
        affects_layout[index] = metadata_flag("affects-layout", true);
        affects_stacking_context[index] = metadata_flag("affects-stacking-context", false);
        affects_scrollable_overflow[index] = metadata_flag("affects-scrollable-overflow", false);
        affects_accumulated_visual_contexts[index] = metadata_flag("affects-accumulated-visual-contexts", false);
        affects_hit_testing[index] = metadata_flag("affects-hit-testing", false);
        let style_group = property_field(name, "style-group").and_then(|value| value.as_str().map(str::to_owned));
        style_group_indices[index] = match style_group.as_deref() {
            Some("InheritedListTableValues") => 0,
            Some("InheritedUIValues") => 1,
            Some("InheritedSVGValues") => 2,
            Some("InheritedTextValues") => 3,
            Some("FontValues") => 4,
            Some("AnimationValues") => 5,
            Some("SVGResetValues") => 6,
            Some("GridValues") => 7,
            Some("AnchorValues") => 8,
            Some("ContentValues") => 9,
            Some("AlignmentValues") => 10,
            Some("MiscLayoutValues") => 11,
            Some("MiscInteractionValues") => 12,
            Some("EffectsValues") => 13,
            Some("MaskValues") => 14,
            Some("TextResetValues") => 15,
            Some("TransformValues") => 16,
            Some("BackgroundValues") => 17,
            Some("BorderValues") => 18,
            Some("SizingValues") => 19,
            Some("SurroundValues") => 20,
            Some("BoxValues") => 21,
            Some(group) => return Err(format!("unknown style group '{group}' for {name}").into()),
            None => u8::MAX,
        };

        initial_values[index] = property_field(name, "initial")
            .and_then(|value| value.as_str().map(str::to_string))
            .ok_or_else(|| format!("missing initial value for {name}"))?;
    }

    let mut output = String::new();
    output.push_str("// Generated by build.rs from CSS metadata. Do not edit.\n\n");
    // Shorthand expansion tables for the cascade. The "all" shorthand expands to every
    // longhand except direction and unicode-bidi, mirroring the C++ generator.
    let mut shorthand_rows = Vec::new();
    let mut immediate_longhands = Vec::new();
    for name in &shorthands {
        let longhand_names: Vec<String> = if name == "all" {
            properties
                .iter()
                .filter(|(name, value)| {
                    let object = value.as_object().unwrap();
                    !object.contains_key("longhands")
                        && !object.contains_key("legacy-alias-for")
                        && name.as_str() != "all"
                        && name.as_str() != "direction"
                        && name.as_str() != "unicode-bidi"
                })
                .map(|(name, _)| name.clone())
                .collect()
        } else {
            properties[name]["longhands"]
                .as_array()
                .unwrap()
                .iter()
                .map(|longhand| longhand.as_str().unwrap().to_string())
                .collect()
        };
        let ids_row: Vec<u16> = longhand_names.iter().map(|longhand| ids[longhand]).collect();
        shorthand_rows.push(format!("    &{ids_row:?},"));
        immediate_longhands.push(longhand_names);
    }
    output.push_str(&format!(
        "pub(crate) static SHORTHAND_EXPANSIONS: [&[u16]; {}] = [\n{}\n];\n\n",
        shorthand_rows.len(),
        shorthand_rows.join("\n")
    ));
    let property_names: Vec<&str> = shorthands
        .iter()
        .chain(&inherited_longhands)
        .chain(&noninherited_longhands)
        .map(String::as_str)
        .collect();
    // The C++ property-name generator accepts legacy aliases but maps them to
    // their canonical IDs instead of assigning separate IDs.
    let mut property_name_lookup: Vec<(&str, u16)> = properties
        .iter()
        .map(|(name, value)| {
            let object = value.as_object().unwrap();
            let target = object
                .get("legacy-alias-for")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(name);
            (name.as_str(), ids[target])
        })
        .collect();
    property_name_lookup.sort_unstable_by(|left, right| left.0.cmp(right.0));
    let longhand_names: Vec<&str> = inherited_longhands
        .iter()
        .chain(&noninherited_longhands)
        .map(String::as_str)
        .collect();
    const WRITING_MODE_COUNT: usize = 5;
    const DIRECTION_COUNT: usize = 2;
    const LOGICAL_CONTEXT_COUNT: usize = WRITING_MODE_COUNT * DIRECTION_COUNT;
    let mut logical_alias_to_physical = vec![0u16; longhand_names.len() * LOGICAL_CONTEXT_COUNT];
    for (longhand_index, name) in longhand_names.iter().enumerate() {
        let Some(alias) = properties[*name]
            .get("logical-alias-for")
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        let group_name = alias["group"].as_str().unwrap();
        let mapping = alias["mapping"].as_str().unwrap();
        let physical = groups[group_name]["physical"].as_object().unwrap();
        for writing_mode in 0..WRITING_MODE_COUNT {
            for direction in 0..DIRECTION_COUNT {
                let ltr = direction == 0;
                let physical_name = match mapping {
                    "block-end" => match writing_mode {
                        0 => "bottom",
                        1 | 3 => "left",
                        _ => "right",
                    },
                    "block-size" => {
                        if writing_mode == 0 {
                            "height"
                        } else {
                            "width"
                        }
                    }
                    "block-start" => match writing_mode {
                        0 => "top",
                        1 | 3 => "right",
                        _ => "left",
                    },
                    "block-xy" => {
                        if writing_mode == 0 {
                            "y"
                        } else {
                            "x"
                        }
                    }
                    "end-end" => match writing_mode {
                        0 => {
                            if ltr {
                                "bottom-right"
                            } else {
                                "bottom-left"
                            }
                        }
                        1 | 3 => {
                            if ltr {
                                "bottom-left"
                            } else {
                                "top-left"
                            }
                        }
                        2 => {
                            if ltr {
                                "bottom-right"
                            } else {
                                "top-right"
                            }
                        }
                        _ => {
                            if ltr {
                                "top-right"
                            } else {
                                "bottom-right"
                            }
                        }
                    },
                    "end-start" => match writing_mode {
                        0 => {
                            if ltr {
                                "bottom-left"
                            } else {
                                "bottom-right"
                            }
                        }
                        1 | 3 => {
                            if ltr {
                                "top-left"
                            } else {
                                "bottom-left"
                            }
                        }
                        2 => {
                            if ltr {
                                "top-right"
                            } else {
                                "bottom-right"
                            }
                        }
                        _ => {
                            if ltr {
                                "bottom-right"
                            } else {
                                "top-right"
                            }
                        }
                    },
                    "inline-end" => match writing_mode {
                        0 => {
                            if ltr {
                                "right"
                            } else {
                                "left"
                            }
                        }
                        1..=3 => {
                            if ltr {
                                "bottom"
                            } else {
                                "top"
                            }
                        }
                        _ => {
                            if ltr {
                                "top"
                            } else {
                                "bottom"
                            }
                        }
                    },
                    "inline-size" => {
                        if writing_mode == 0 {
                            "width"
                        } else {
                            "height"
                        }
                    }
                    "inline-start" => match writing_mode {
                        0 => {
                            if ltr {
                                "left"
                            } else {
                                "right"
                            }
                        }
                        1..=3 => {
                            if ltr {
                                "top"
                            } else {
                                "bottom"
                            }
                        }
                        _ => {
                            if ltr {
                                "bottom"
                            } else {
                                "top"
                            }
                        }
                    },
                    "inline-xy" => {
                        if writing_mode == 0 {
                            "x"
                        } else {
                            "y"
                        }
                    }
                    "start-end" => match writing_mode {
                        0 => {
                            if ltr {
                                "top-right"
                            } else {
                                "top-left"
                            }
                        }
                        1 | 3 => {
                            if ltr {
                                "bottom-right"
                            } else {
                                "top-right"
                            }
                        }
                        2 => {
                            if ltr {
                                "bottom-left"
                            } else {
                                "top-left"
                            }
                        }
                        _ => {
                            if ltr {
                                "top-left"
                            } else {
                                "bottom-left"
                            }
                        }
                    },
                    "start-start" => match writing_mode {
                        0 => {
                            if ltr {
                                "top-left"
                            } else {
                                "top-right"
                            }
                        }
                        1 | 3 => {
                            if ltr {
                                "top-right"
                            } else {
                                "bottom-right"
                            }
                        }
                        2 => {
                            if ltr {
                                "top-left"
                            } else {
                                "bottom-left"
                            }
                        }
                        _ => {
                            if ltr {
                                "bottom-left"
                            } else {
                                "top-left"
                            }
                        }
                    },
                    _ => return Err(format!("unknown logical property mapping '{mapping}'").into()),
                };
                let property_name = physical[physical_name].as_str().unwrap();
                let index = (longhand_index * WRITING_MODE_COUNT + writing_mode) * DIRECTION_COUNT + direction;
                logical_alias_to_physical[index] = ids[property_name];
            }
        }
    }
    let mut physical_to_logical_alias = vec![0u16; logical_alias_to_physical.len()];
    for (longhand_index, name) in longhand_names.iter().enumerate() {
        let logical_property_id = ids[*name];
        for writing_mode in 0..WRITING_MODE_COUNT {
            for direction in 0..DIRECTION_COUNT {
                let context_index = writing_mode * DIRECTION_COUNT + direction;
                let physical_property_id =
                    logical_alias_to_physical[longhand_index * LOGICAL_CONTEXT_COUNT + context_index];
                if physical_property_id == 0 {
                    continue;
                }
                let physical_index = usize::from(physical_property_id - first_longhand);
                let reverse_index = physical_index * LOGICAL_CONTEXT_COUNT + context_index;
                assert_eq!(physical_to_logical_alias[reverse_index], 0);
                physical_to_logical_alias[reverse_index] = logical_property_id;
            }
        }
    }
    fn expanded_longhands(
        name: &str,
        properties: &serde_json::Map<String, serde_json::Value>,
        all_longhands: &[String],
        result: &mut Vec<String>,
    ) {
        if name == "all" {
            result.extend_from_slice(all_longhands);
            return;
        }
        let Some(longhands) = properties[name].get("longhands").and_then(|value| value.as_array()) else {
            result.push(name.to_string());
            return;
        };
        for longhand in longhands {
            expanded_longhands(longhand.as_str().unwrap(), properties, all_longhands, result);
        }
    }
    let all_longhands: Vec<String> = inherited_longhands
        .iter()
        .chain(&noninherited_longhands)
        .filter(|name| name.as_str() != "direction" && name.as_str() != "unicode-bidi")
        .cloned()
        .collect();
    let expanded_shorthand_longhands: Vec<Vec<String>> = shorthands
        .iter()
        .map(|name| {
            let mut result = Vec::new();
            expanded_longhands(name, &properties, &all_longhands, &mut result);
            result
        })
        .collect();
    let camel_case_property_name = |name: &str| {
        let mut parts = name.split('-').filter(|part| !part.is_empty());
        let mut result = parts.next().unwrap_or_default().to_string();
        for part in parts {
            let mut characters = part.chars();
            if let Some(first) = characters.next() {
                result.extend(first.to_uppercase());
                result.extend(characters);
            }
        }
        result
    };
    let idl_names: Vec<String> = property_names
        .iter()
        .map(|name| camel_case_property_name(name))
        .collect();
    let logical_aliases: Vec<bool> = property_names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let name: &str = if index < shorthands.len() {
                expanded_shorthand_longhands[index][0].as_str()
            } else {
                name
            };
            properties[name].as_object().unwrap().contains_key("logical-alias-for")
        })
        .collect();
    if groups.len() >= u8::MAX as usize {
        return Err("too many logical property groups".into());
    }
    let mut logical_group_by_property = std::collections::HashMap::new();
    for (index, group) in groups.values().enumerate() {
        let group_id = (index + 1) as u8;
        for member_kind in ["physical", "logical"] {
            for property_name in group[member_kind].as_object().unwrap().values() {
                logical_group_by_property.insert(property_name.as_str().unwrap(), group_id);
            }
        }
    }
    let logical_groups: Vec<u8> = property_names
        .iter()
        .map(|name| logical_group_by_property.get(name).copied().unwrap_or(0))
        .collect();
    let expanded_longhand_counts: Vec<usize> = expanded_shorthand_longhands.iter().map(Vec::len).collect();
    let expanded_longhand_rows: Vec<String> = expanded_shorthand_longhands
        .iter()
        .map(|longhands| {
            let row: Vec<u16> = longhands.iter().map(|longhand| ids[longhand]).collect();
            format!("    &{row:?},")
        })
        .collect();

    // Each property's shorthands, in preferred order: the most longhands first, then those not starting with "-",
    // then those starting with "-webkit-", then lexicographically.
    // https://drafts.csswg.org/cssom/#concept-shorthands-preferred-order
    let is_legacy_shorthand = |name: &str| {
        properties[name]
            .get("legacy-shorthand")
            .and_then(|value| value.as_bool())
    };
    let mut immediate_shorthands = std::collections::HashMap::<&str, Vec<&str>>::new();
    for (name, longhands) in shorthands.iter().zip(&immediate_longhands) {
        if is_legacy_shorthand(name) == Some(true) {
            continue;
        }
        for longhand in longhands {
            immediate_shorthands.entry(longhand).or_default().push(name);
        }
    }
    fn shorthands_of<'a>(
        property: &str,
        immediate_shorthands: &std::collections::HashMap<&str, Vec<&'a str>>,
        result: &mut Vec<&'a str>,
    ) {
        for shorthand in immediate_shorthands.get(property).into_iter().flatten() {
            result.push(shorthand);
            shorthands_of(shorthand, immediate_shorthands, result);
        }
    }
    let expanded_longhand_count = |shorthand: &str| {
        let index = shorthands.iter().position(|name| name == shorthand).unwrap();
        expanded_longhand_counts[index]
    };
    let shorthands_for_longhand_rows: Vec<String> = property_names
        .iter()
        .map(|name| {
            let mut result = Vec::new();
            shorthands_of(name, &immediate_shorthands, &mut result);
            result.sort_by_key(|shorthand| {
                (
                    std::cmp::Reverse(expanded_longhand_count(shorthand)),
                    shorthand.starts_with('-'),
                    !shorthand.starts_with("-webkit-"),
                    *shorthand,
                )
            });
            let row: Vec<u16> = result.iter().map(|shorthand| ids[*shorthand]).collect();
            format!("    &{row:?},")
        })
        .collect();
    let mut legacy_shorthands: Vec<u16> = shorthands
        .iter()
        .filter(|name| is_legacy_shorthand(name) == Some(true))
        .map(|name| ids[name])
        .collect();
    legacy_shorthands.sort_unstable();

    // Accepted property keywords are a property's valid identifiers and the
    // keywords of the enums in its valid types.
    let mut accepted_keyword_rows = Vec::new();
    let mut accepted_value_type_rows = Vec::new();
    let mut custom_ident_blacklist_rows = Vec::new();
    let mut keyword_alias_rows = Vec::new();
    let mut keyword_only_rows = Vec::new();
    let mut coordinating_list_rows = Vec::new();
    let mut list_valued_rows = Vec::new();
    let mut maximum_value_count_rows = Vec::new();
    let mut percentages_resolve_to_rows = Vec::new();
    let mut numeric_range_rows = Vec::new();
    let mut unitless_length_quirk_rows = Vec::new();
    let mut hashless_hex_color_quirk_rows = Vec::new();
    for name in &property_names {
        let mut accepted_keywords = std::collections::BTreeSet::new();
        let mut keyword_aliases = Vec::new();
        if let Some(valid_identifiers) =
            property_field(name, "valid-identifiers").and_then(|value| value.as_array().cloned())
        {
            for identifier in valid_identifiers {
                let identifier = identifier.as_str().unwrap();
                let (accepted, resolved) = identifier.split_once('>').unwrap_or((identifier, identifier));
                accepted_keywords.insert(
                    *keyword_codes
                        .get(accepted)
                        .ok_or("property identifier is not a CSS keyword")?,
                );
                if accepted != resolved {
                    keyword_aliases.push((
                        *keyword_codes
                            .get(accepted)
                            .ok_or("property alias is not a CSS keyword")?,
                        *keyword_codes
                            .get(resolved)
                            .ok_or("property alias target is not a CSS keyword")?,
                    ));
                }
            }
        }

        let valid_types = property_field(name, "valid-types")
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
        let accepted_value_types = valid_types
            .iter()
            .filter_map(|valid_type| {
                let type_name = valid_type.as_str().unwrap().split(' ').next().unwrap();
                if enums.contains_key(type_name) {
                    return None;
                }
                Some(
                    value_types
                        .iter()
                        .position(|candidate| *candidate == type_name)
                        .ok_or_else(|| format!("unknown value type '{type_name}' for {name}")),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        accepted_value_type_rows.push(format!("    &{accepted_value_types:?},"));
        let custom_ident_blacklist = valid_types
            .iter()
            .filter_map(|valid_type| {
                let valid_type = valid_type.as_str().unwrap();
                let parameters = valid_type.strip_prefix("custom-ident ![")?.strip_suffix(']')?;
                Some(parameters.split(','))
            })
            .flatten()
            .collect::<Vec<_>>();
        custom_ident_blacklist_rows.push(format!("    &{custom_ident_blacklist:?},"));
        for valid_type in &valid_types {
            let type_name = valid_type.as_str().unwrap().split(' ').next().unwrap();
            let Some(values) = enums.get(type_name).and_then(serde_json::Value::as_array) else {
                continue;
            };
            for value in values {
                let value = value.as_str().unwrap();
                let accepted = value.split_once('=').map_or(value, |(alias, _)| alias);
                accepted_keywords.insert(*keyword_codes.get(accepted).ok_or("enum value is not a CSS keyword")?);
            }
        }

        accepted_keyword_rows.push(format!("    &{:?},", accepted_keywords.into_iter().collect::<Vec<_>>()));
        keyword_alias_rows.push(format!("    &{keyword_aliases:?},"));
        keyword_only_rows.push(
            (!valid_types.is_empty()
                && valid_types.iter().all(|valid_type| {
                    let type_name = valid_type.as_str().unwrap().split(' ').next().unwrap();
                    enums.contains_key(type_name)
                }))
                || (valid_types.is_empty()
                    && property_field(name, "valid-identifiers")
                        .and_then(|value| value.as_array().cloned())
                        .is_some_and(|identifiers| !identifiers.is_empty())),
        );
        coordinating_list_rows.push(
            property_field(name, "multiplicity").and_then(|value| value.as_str().map(str::to_string))
                == Some("coordinating-list".to_string()),
        );
        list_valued_rows.push(
            match property_field(name, "typed-om-multiplicity")
                .or_else(|| property_field(name, "multiplicity"))
                .as_ref()
                .and_then(serde_json::Value::as_str)
            {
                None | Some("single") => false,
                Some("list" | "coordinating-list") => true,
                Some(multiplicity) => return Err(format!("unknown multiplicity '{multiplicity}' for {name}").into()),
            },
        );
        maximum_value_count_rows.push(
            property_field(name, "max-values")
                .and_then(|value| value.as_u64())
                .unwrap_or(1),
        );
        percentages_resolve_to_rows.push(match property_field(name, "percentages-resolve-to") {
            Some(value) => {
                let type_name = value.as_str().unwrap();
                let value_type = value_types
                    .iter()
                    .position(|candidate| *candidate == type_name)
                    .ok_or_else(|| format!("unknown percentage resolution type '{type_name}' for {name}"))?;
                format!("    Some({value_type}),")
            }
            None => "    None,".to_string(),
        });
        let mut ranges = Vec::new();
        if let Some(valid_types) = property_field(name, "valid-types").and_then(|value| value.as_array().cloned()) {
            for valid_type in valid_types {
                let valid_type = valid_type.as_str().unwrap();
                let Some((type_name, range)) = valid_type.split_once(' ') else {
                    continue;
                };
                if !range.starts_with('[') || !range.ends_with(']') || !range.contains(',') {
                    continue;
                }
                if type_name == "custom-ident" {
                    continue;
                }
                let value_type = value_types
                    .iter()
                    .position(|candidate| *candidate == type_name)
                    .ok_or_else(|| format!("unknown ranged value type '{type_name}' for {name}"))?;
                let (min, max) = range[1..range.len() - 1]
                    .split_once(',')
                    .ok_or_else(|| format!("bad numeric range '{range}' for {name}"))?;
                let format_bound = |bound: &str| match (type_name, bound) {
                    ("integer", "-∞") => "i32::MIN as f64".to_string(),
                    ("integer", "∞") => "i32::MAX as f64".to_string(),
                    (_, "-∞") => "f32::MIN as f64".to_string(),
                    (_, "∞") => "f32::MAX as f64".to_string(),
                    _ if bound.contains('.') => bound.to_string(),
                    _ => format!("{bound}.0"),
                };
                ranges.push(format!(
                    "FfiPropertyNumericRange {{ value_type: {value_type}, min: {}, max: {} }}",
                    format_bound(min),
                    format_bound(max)
                ));
            }
        }
        numeric_range_rows.push(ranges.join(", "));
        unitless_length_quirk_rows.push(
            property_field(name, "quirks")
                .and_then(|value| value.as_array().cloned())
                .is_some_and(|quirks| quirks.iter().any(|quirk| quirk.as_str() == Some("unitless-length"))),
        );
        hashless_hex_color_quirk_rows.push(
            property_field(name, "quirks")
                .and_then(|value| value.as_array().cloned())
                .is_some_and(|quirks| quirks.iter().any(|quirk| quirk.as_str() == Some("hashless-hex-color"))),
        );
    }
    output.push_str(&format!(
        "pub(crate) static PROPERTY_NAMES: [&str; {}] = {:?};\n",
        property_names.len(),
        property_names
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_NAME_LOOKUP: [(&str, u16); {}] = {:?};\n",
        property_name_lookup.len(),
        property_name_lookup
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_IDL_NAMES: [&str; {}] = {:?};\n",
        idl_names.len(),
        idl_names
    ));
    // The IDL attribute names of the properties and of their legacy aliases, ASCII-lowercased and sorted, with the
    // ids they name, as the C++ generator's case-insensitive table of them looks them up. A later name wins where two
    // lowercase alike, as it does in that table.
    let mut camel_case_lookup: Vec<(String, u16)> = Vec::new();
    for (name, value) in &properties {
        let object = value.as_object().unwrap();
        let target = object
            .get("legacy-alias-for")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(name);
        let key = camel_case_property_name(name).to_ascii_lowercase();
        camel_case_lookup.retain(|(existing, _)| *existing != key);
        camel_case_lookup.push((key, ids[target]));
    }
    camel_case_lookup.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_CAMEL_CASE_LOOKUP: [(&str, u16); {}] = {:?};\n",
        camel_case_lookup.len(),
        camel_case_lookup
    ));
    output.push_str(&format!(
        "pub(crate) const PROPERTY_IS_LOGICAL_ALIAS: [bool; {}] = {:?};\n\n",
        logical_aliases.len(),
        logical_aliases
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_LOGICAL_GROUPS: [u8; {}] = {:?};\n\n",
        logical_groups.len(),
        logical_groups
    ));
    output.push_str(&format!(
        "pub(crate) const LOGICAL_ALIAS_TO_PHYSICAL: [u16; {}] = {:?};\n\n",
        logical_alias_to_physical.len(),
        logical_alias_to_physical
    ));
    output.push_str(&format!(
        "pub(crate) static PHYSICAL_TO_LOGICAL_ALIAS: [u16; {}] = {:?};\n\n",
        physical_to_logical_alias.len(),
        physical_to_logical_alias
    ));
    output.push_str(&format!(
        "pub(crate) static EXPANDED_LONGHANDS_FOR_SHORTHAND: [&[u16]; {}] = [\n{}\n];\n\n",
        expanded_longhand_rows.len(),
        expanded_longhand_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub(crate) static SHORTHANDS_FOR_LONGHAND: [&[u16]; {}] = [\n{}\n];\n\n",
        shorthands_for_longhand_rows.len(),
        shorthands_for_longhand_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub(crate) static LEGACY_SHORTHANDS: &[u16] = &{legacy_shorthands:?};\n\n"
    ));
    output.push_str(&format!(
        "pub(crate) static SHORTHAND_EXPANDED_LONGHAND_COUNTS: [usize; {}] = {:?};\n\n",
        expanded_longhand_counts.len(),
        expanded_longhand_counts
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_ACCEPTED_KEYWORDS: [&[u16]; {}] = [\n{}\n];\n\n",
        accepted_keyword_rows.len(),
        accepted_keyword_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_ACCEPTED_VALUE_TYPES: [&[u8]; {}] = [\n{}\n];\n\n",
        accepted_value_type_rows.len(),
        accepted_value_type_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_CUSTOM_IDENT_BLACKLISTS: [&[&str]; {}] = [\n{}\n];\n\n",
        custom_ident_blacklist_rows.len(),
        custom_ident_blacklist_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_KEYWORD_ALIASES: [&[(u16, u16)]; {}] = [\n{}\n];\n\n",
        keyword_alias_rows.len(),
        keyword_alias_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_ACCEPTS_ONLY_KEYWORDS: [bool; {}] = {:?};\n",
        keyword_only_rows.len(),
        keyword_only_rows
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_HAS_COORDINATING_LIST_MULTIPLICITY: [bool; {}] = {:?};\n\n",
        coordinating_list_rows.len(),
        coordinating_list_rows
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_IS_LIST_VALUED: [bool; {}] = {:?};\n\n",
        list_valued_rows.len(),
        list_valued_rows
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_MAXIMUM_VALUE_COUNTS: [u64; {}] = {:?};\n\n",
        maximum_value_count_rows.len(),
        maximum_value_count_rows
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_PERCENTAGES_RESOLVE_TO: [Option<u8>; {}] = [\n{}\n];\n",
        percentages_resolve_to_rows.len(),
        percentages_resolve_to_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_HAS_UNITLESS_LENGTH_QUIRK: [bool; {}] = {:?};\n\n",
        unitless_length_quirk_rows.len(),
        unitless_length_quirk_rows
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_HAS_HASHLESS_HEX_COLOR_QUIRK: [bool; {}] = {:?};\n\n",
        hashless_hex_color_quirk_rows.len(),
        hashless_hex_color_quirk_rows
    ));
    output.push_str(&format!(
        "pub const FIRST_SHORTHAND_PROPERTY_ID: u16 = {};\n",
        ids[&shorthands[0]]
    ));
    output.push_str(&format!(
        "pub const LAST_SHORTHAND_PROPERTY_ID: u16 = {};\n\n",
        ids[shorthands.last().unwrap()]
    ));
    output.push_str("#[allow(dead_code)]\npub mod property_id {\n");
    output.push_str("    pub const CUSTOM: u16 = 0;\n");
    for name in shorthands
        .iter()
        .chain(&inherited_longhands)
        .chain(&noninherited_longhands)
    {
        let constant = name.replace('-', "_").to_uppercase();
        output.push_str(&format!("    pub const {constant}: u16 = {};\n", ids[name]));
    }
    output.push_str("}\n\n");
    output.push_str(&format!(
        "pub const FIRST_LONGHAND_PROPERTY_ID: u16 = {first_longhand};\n"
    ));
    output.push_str(&format!(
        "pub const LAST_LONGHAND_PROPERTY_ID: u16 = {last_longhand};\n"
    ));
    output.push_str(&format!(
        "pub const FIRST_INHERITED_PROPERTY_ID: u16 = {first_inherited};\n"
    ));
    output.push_str(&format!(
        "pub const LAST_INHERITED_PROPERTY_ID: u16 = {last_inherited};\n\n"
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_COMPUTATION_ORDER: [u16; {}] = {:?};\n\n",
        order.len(),
        order
    ));
    output.push_str(&format!(
        "pub(crate) static REQUIRES_COMPUTATION_LEVELS: [u8; {}] = {:?};\n",
        levels.len(),
        levels
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_ANIMATION_TYPES: [u8; {}] = {:?};\n",
        animation_types.len(),
        animation_types
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_MAY_AFFECT_LAYOUT_GEOMETRY: [bool; {}] = {:?};\n",
        layout_geometry_effects.len(),
        layout_geometry_effects
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_AFFECTS_LAYOUT: [bool; {}] = {:?};\n",
        affects_layout.len(),
        affects_layout
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_AFFECTS_STACKING_CONTEXT: [bool; {}] = {:?};\n",
        affects_stacking_context.len(),
        affects_stacking_context
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_AFFECTS_SCROLLABLE_OVERFLOW: [bool; {}] = {:?};\n",
        affects_scrollable_overflow.len(),
        affects_scrollable_overflow
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_AFFECTS_ACCUMULATED_VISUAL_CONTEXTS: [bool; {}] = {:?};\n",
        affects_accumulated_visual_contexts.len(),
        affects_accumulated_visual_contexts
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_AFFECTS_HIT_TESTING: [bool; {}] = {:?};\n",
        affects_hit_testing.len(),
        affects_hit_testing
    ));
    output.push_str(&format!(
        "pub(crate) const PROPERTY_STYLE_GROUP_INDICES: [u8; {}] = {:?};\n",
        style_group_indices.len(),
        style_group_indices
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_INITIAL_VALUES: [&str; {}] = {:?};\n",
        initial_values.len(),
        initial_values
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_NUMERIC_RANGES: [&[FfiPropertyNumericRange]; {}] = [\n{}\n];\n",
        numeric_range_rows.len(),
        numeric_range_rows
            .iter()
            .map(|ranges| format!("    &[{ranges}],"))
            .collect::<Vec<_>>()
            .join("\n")
    ));
    output.push_str(&format!(
        "\npub(crate) static PSEUDO_ELEMENT_TRANSITION_AND_ANIMATION_PROPERTIES: &[u16] = &{transition_and_animation_pseudo_properties:?};\n"
    ));
    let positional_shorthands: Vec<u16> = properties
        .iter()
        .filter(|(_, value)| {
            value.as_object().is_some_and(|object| {
                object
                    .get("positional-value-list-shorthand")
                    .and_then(|flag| flag.as_bool())
                    == Some(true)
            })
        })
        .map(|(name, _)| ids[name])
        .collect();
    output.push_str(&format!(
        "\npub(crate) static POSITIONAL_VALUE_LIST_SHORTHANDS: &[u16] = &{positional_shorthands:?};\n"
    ));
    output.push_str(&format!(
        "pub(crate) static PSEUDO_ELEMENT_PROPERTY_WHITELISTS: [Option<&[u16]>; {}] = [\n{}\n];\n",
        pseudo_property_whitelist_rows.len(),
        pseudo_property_whitelist_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub(crate) static PSEUDO_ELEMENT_ACCEPTS_ANIMATIONS: [bool; {}] = {pseudo_accepts_animations_rows:?};\n",
        pseudo_accepts_animations_rows.len(),
    ));
    std::fs::write(out_dir.join("property_metadata_generated.rs"), output)?;
    Ok(())
}

// Generates the length unit table for the Rust style computation core from Units.json.
// Unit codes are the alphabetical index within the "length" object, matching the C++
// LengthUnit enum; absolute units carry their canonical px ratio.
fn generate_length_units(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let units_path = manifest_dir.parent().unwrap().join("CSS/Units.json");
    println!("cargo:rerun-if-changed={}", units_path.display());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&units_path)?)?;
    let lengths = value["length"].as_object().ok_or("Units.json has no length object")?;

    let mut names = Vec::new();
    let mut ratios = Vec::new();
    for (name, unit) in lengths {
        names.push(name.clone());
        let object = unit.as_object().unwrap();
        if object
            .get("is-canonical-unit")
            .is_some_and(|canonical| canonical.as_bool() == Some(true))
        {
            ratios.push("1.0".to_string());
        } else if let Some(ratio) = object.get("number-of-canonical-unit") {
            ratios.push(format!("{:?}", ratio.as_f64().unwrap()));
        } else {
            ratios.push("f64::NAN".to_string());
        }
    }

    let mut output = String::new();
    output.push_str("// Generated by build.rs from Units.json. Do not edit.\n\n");
    output.push_str(&format!(
        "pub(crate) static LENGTH_UNIT_NAMES: [&str; {}] = {:?};\n\n",
        names.len(),
        names
    ));
    output.push_str(&format!(
        "pub(crate) static LENGTH_UNIT_CANONICAL_PX_RATIOS: [f64; {}] = [{}];\n",
        ratios.len(),
        ratios.join(", ")
    ));
    std::fs::write(out_dir.join("length_units_generated.rs"), output)?;

    // Canonical-unit ratios for the other dimensions, indexed by unit code in JSON order.
    let mut output = String::from("// Generated by build.rs from Units.json. Do not edit.\n");
    for dimension in ["angle", "flex", "frequency", "resolution", "time"] {
        let units = value[dimension]
            .as_object()
            .ok_or_else(|| format!("Units.json has no {dimension} object"))?;
        let mut ratios = Vec::new();
        for (_, unit) in units {
            let object = unit.as_object().unwrap();
            if object
                .get("is-canonical-unit")
                .is_some_and(|canonical| canonical.as_bool() == Some(true))
            {
                ratios.push("1.0".to_string());
            } else if let Some(ratio) = object.get("number-of-canonical-unit") {
                ratios.push(format!("{:?}", ratio.as_f64().unwrap()));
            } else {
                ratios.push("f64::NAN".to_string());
            }
        }
        output.push_str(&format!(
            "\npub(crate) static {}_UNIT_CANONICAL_RATIOS: [f64; {}] = [{}];\n",
            dimension.to_uppercase(),
            ratios.len(),
            ratios.join(", ")
        ));
        let names: Vec<&str> = units.keys().map(String::as_str).collect();
        if dimension == "time" {
            // The time unit codes used by style computation and serialization.
            assert_eq!(names[0], "ms");
            assert_eq!(names[1], "s");
        }
        output.push_str(&format!(
            "\npub(crate) static {}_UNIT_NAMES: [&str; {}] = {:?};\n",
            dimension.to_uppercase(),
            names.len(),
            names
        ));
    }
    std::fs::write(out_dir.join("dimension_units_generated.rs"), output)?;
    Ok(())
}

fn generate_environment_variables(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let path = manifest_dir.parent().unwrap().join("CSS/EnvironmentVariables.json");
    println!("cargo:rerun-if-changed={}", path.display());
    let source = std::fs::read_to_string(path)?;
    let value: serde_json::Value = serde_json::from_str(&source)?;
    let variables = value.as_object().ok_or("EnvironmentVariables.json is not an object")?;
    let mut output = String::from("// Generated by build.rs from EnvironmentVariables.json. Do not edit.\n\n");
    output.push_str("pub(crate) static ENVIRONMENT_VARIABLES: &[(&str, usize, &str)] = &[\n");
    for (name, descriptor) in variables {
        let dimensions = descriptor["dimensions"]
            .as_u64()
            .ok_or_else(|| format!("environment variable {name} has no dimensions"))?;
        let value_type = descriptor["type"]
            .as_str()
            .ok_or_else(|| format!("environment variable {name} has no type"))?;
        output.push_str(&format!("    ({name:?}, {dimensions}, {value_type:?}),\n"));
    }
    output.push_str("];\n");
    std::fs::write(out_dir.join("environment_variables_generated.rs"), output)?;
    Ok(())
}

// Generates transform function names for the Rust serializer from TransformFunctions.json,
// following the C++ generator's enum member order (the file's key order).
fn generate_transform_functions(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let path = manifest_dir.parent().unwrap().join("CSS/TransformFunctions.json");
    println!("cargo:rerun-if-changed={}", path.display());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    let functions = value.as_object().ok_or("TransformFunctions.json is not an object")?;

    let mut output = String::new();
    output.push_str("// Generated by build.rs from TransformFunctions.json. Do not edit.\n\n");
    output.push_str(&format!(
        "pub(crate) static TRANSFORM_FUNCTION_NAMES: [&str; {}] = [\n",
        functions.len()
    ));
    for name in functions.keys() {
        output.push_str(&format!("    \"{name}\",\n"));
    }
    output.push_str("];\n\n");

    // Function index constants mirroring the C++ TransformFunction enum, which
    // the generator emits in the JSON object's order.
    output.push_str("pub(crate) mod transform_function {\n");
    for (index, name) in functions.keys().enumerate() {
        let mut constant = String::new();
        for character in name.chars() {
            if character.is_ascii_uppercase() {
                constant.push('_');
            }
            constant.push(character.to_ascii_uppercase());
        }
        output.push_str(&format!("    pub const {constant}: u8 = {index};\n"));
    }
    output.push_str("}\n\n");

    // Parameter types per function, as codes: angle 0, length 1, length-none 2,
    // length-percentage 3, number 4, number-percentage 5.
    let parameter_type_code = |name: &str| -> Result<u8, Box<dyn Error>> {
        Ok(match name {
            "angle" => 0,
            "length" => 1,
            "length-none" => 2,
            "length-percentage" => 3,
            "number" => 4,
            "number-percentage" => 5,
            _ => return Err(format!("unknown transform function parameter type {name}").into()),
        })
    };
    output.push_str(&format!(
        "pub(crate) static TRANSFORM_FUNCTION_PARAMETER_TYPES: [&[u8]; {}] = [\n",
        functions.len()
    ));
    for (name, function) in functions {
        let parameters = function
            .get("parameters")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("transform function {name} has no parameters array"))?;
        let mut codes = Vec::new();
        for parameter in parameters {
            let parameter_type = parameter
                .get("type")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("transform function {name} parameter has no type"))?;
            codes.push(parameter_type_code(parameter_type.trim_matches(['<', '>']))?.to_string());
        }
        output.push_str(&format!("    &[{}],\n", codes.join(", ")));
    }
    output.push_str("];\n\n");

    output.push_str(&format!(
        "pub(crate) static TRANSFORM_FUNCTION_PARAMETER_REQUIRED: [&[bool]; {}] = [\n",
        functions.len()
    ));
    for (name, function) in functions {
        let parameters = function
            .get("parameters")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("transform function {name} has no parameters array"))?;
        let required = parameters
            .iter()
            .map(|parameter| {
                parameter
                    .get("required")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                    .to_string()
            })
            .collect::<Vec<_>>();
        output.push_str(&format!("    &[{}],\n", required.join(", ")));
    }
    output.push_str("];\n");
    std::fs::write(out_dir.join("transform_functions_generated.rs"), output)?;
    Ok(())
}

// Generates keyword codes for the Rust style computation core from Keywords.json.
// Invalid is 0 and the codes follow the array order, matching the C++ Keyword enum.
fn generate_keywords(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let keywords_path = manifest_dir.parent().unwrap().join("CSS/Keywords.json");
    println!("cargo:rerun-if-changed={}", keywords_path.display());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&keywords_path)?)?;
    let keywords = value.as_array().ok_or("Keywords.json is not an array")?;

    let mut output = String::new();
    output.push_str("// Generated by build.rs from Keywords.json. Do not edit.\n\n");
    output.push_str("#[allow(dead_code)]\npub mod keyword {\n");
    output.push_str("    pub const INVALID: u16 = 0;\n");
    for (index, keyword) in keywords.iter().enumerate() {
        let name = keyword.as_str().unwrap();
        let constant = name.replace('-', "_").to_uppercase();
        output.push_str(&format!("    pub const {constant}: u16 = {};\n", index + 1));
    }
    // Keyword names indexed by code, for serialization; index 0 is the invalid keyword.
    output.push_str("    pub static NAMES: [&str; ");
    output.push_str(&format!("{}] = [\n        \"\",\n", keywords.len() + 1));
    for keyword in keywords {
        let name = keyword.as_str().unwrap();
        output.push_str(&format!("        \"{name}\",\n"));
    }
    output.push_str("    ];\n");
    let mut lookup_groups = std::collections::BTreeMap::<(usize, u8), Vec<(&str, u16)>>::new();
    for (index, keyword) in keywords.iter().enumerate() {
        let name = keyword.as_str().unwrap();
        lookup_groups
            .entry((name.len(), name.as_bytes()[0]))
            .or_default()
            .push((name, (index + 1) as u16));
    }
    output.push_str(
        "    pub(crate) fn from_ascii_case_insensitive(identifier: &[u16]) -> Option<u16> {\n\
             let equals = |expected: &[u8]| {\n\
                 identifier.iter().zip(expected).all(|(&left, &right)| {\n\
                     crate::css::ffi_support::ascii_lowercase(left) == u16::from(right)\n\
                 })\n\
             };\n\
             let first = crate::css::ffi_support::ascii_lowercase(*identifier.first()?);\n\
             match (identifier.len(), first) {\n",
    );
    for ((length, first), candidates) in lookup_groups {
        writeln!(output, "        ({length}, {}) => {{", u16::from(first))?;
        for (name, code) in candidates {
            writeln!(output, "            if equals(b\"{name}\") {{ return Some({code}); }}")?;
        }
        output.push_str("            None\n        }\n");
    }
    output.push_str("        _ => None,\n    }\n}\n");
    output.push_str("}\n");
    std::fs::write(out_dir.join("keywords_generated.rs"), output)?;
    Ok(())
}

// Generates enum value codes for the Rust style computation core from Enums.json.
// Values follow the array order skipping aliases, matching the C++ enum generator.
fn generate_css_enums(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let enums_path = manifest_dir.parent().unwrap().join("CSS/Enums.json");
    println!("cargo:rerun-if-changed={}", enums_path.display());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&enums_path)?)?;
    let enums = value.as_object().ok_or("Enums.json is not an object")?;

    let mut output = String::new();
    output.push_str("// Generated by build.rs from Enums.json. Do not edit.\n\n");
    for (name, values) in enums {
        let values = values.as_array().ok_or("enum values are not an array")?;
        let module = name.replace('-', "_");
        output.push_str(&format!("#[allow(dead_code)]\npub mod {module} {{\n"));
        let mut code: u8 = 0;
        for value in values {
            let value = value.as_str().ok_or("enum value is not a string")?;
            // Aliases are not included in the enum.
            if value.contains('=') {
                continue;
            }
            let constant = value.replace('-', "_").to_uppercase();
            output.push_str(&format!("    pub const {constant}: u8 = {code};\n"));
            code = code.checked_add(1).ok_or("enum has too many values for u8")?;
        }
        // Member names indexed by value code, for serialization; mirrors the C++
        // string_from_<enum> generator (aliases are not members and have no name slot).
        output.push_str(&format!("    pub static NAMES: [&str; {code}] = [\n"));
        for value in values {
            let value = value.as_str().ok_or("enum value is not a string")?;
            if value.contains('=') {
                continue;
            }
            output.push_str(&format!("        \"{value}\",\n"));
        }
        output.push_str("    ];\n");
        // The keyword of each member, indexed by value code, as a style holding the code reads it.
        output.push_str(&format!("    pub const KEYWORDS: [u16; {code}] = [\n"));
        for value in values {
            let value = value.as_str().ok_or("enum value is not a string")?;
            if value.contains('=') {
                continue;
            }
            let keyword_constant = value.replace('-', "_").to_uppercase();
            output.push_str(&format!("        super::keyword::{keyword_constant},\n"));
        }
        output.push_str("    ];\n");
        output.push_str("}\n\n");

        // The keyword-to-enum-value mapping, mirroring the C++ keyword_to_<enum> generator,
        // including its alias handling ("keyword=member" maps the keyword to member's value).
        let mut member_codes = std::collections::HashMap::new();
        let mut member_code: u8 = 0;
        for value in values {
            let value = value.as_str().ok_or("enum value is not a string")?;
            if value.contains('=') {
                continue;
            }
            member_codes.insert(value.to_string(), member_code);
            member_code = member_code.checked_add(1).ok_or("enum has too many values for u8")?;
        }
        output.push_str(&format!(
            "#[allow(dead_code)]\npub fn keyword_to_{module}(keyword: u16) -> Option<u8> {{\n    match keyword {{\n"
        ));
        for value in values {
            let value = value.as_str().ok_or("enum value is not a string")?;
            let (keyword_name, member_name) = match value.split_once('=') {
                Some((keyword, member)) => (keyword, member),
                None => (value, value),
            };
            let keyword_constant = keyword_name.replace('-', "_").to_uppercase();
            let code = member_codes
                .get(member_name)
                .ok_or("enum alias targets an unknown member")?;
            output.push_str(&format!("        keyword::{keyword_constant} => Some({code}),\n"));
        }
        output.push_str("        _ => None,\n    }\n}\n\n");
    }
    std::fs::write(out_dir.join("css_enums_generated.rs"), output)?;
    Ok(())
}

fn expose_css_pixel_types_as_web_types(config: &mut cbindgen::Config) {
    for (rust_name, cpp_name) in [
        ("CssPixels", "Web::CSSPixels"),
        ("FfiCssPixelPoint", "Web::CSSPixelPoint"),
        ("FfiCssPixelSize", "Web::CSSPixelSize"),
        ("FfiCssPixelRect", "Web::CSSPixelRect"),
    ] {
        config.export.exclude.push(rust_name.to_string());
        config.export.rename.insert(rust_name.to_string(), cpp_name.to_string());
    }
    config.includes.push("LibWebCommon/PixelUnits.h".to_string());
}

fn expose_shared_abi_types_as_cpp_types(config: &mut cbindgen::Config) {
    config.export.exclude.extend(
        [
            "OptionalFloatRect",
            "OptionalColor",
            "OptionalU32",
            "OptionalAffineTransform",
            "OptionalCssPixels",
            "OptionalCssPixelRect",
            "OptionalIntRect",
            "ClipMode",
            "FfiChromeMetrics",
            "SpatialNodeIndex",
            "ClipNodeIndex",
            "EffectNodeIndex",
            "ContextRef",
            "ReplayClip",
            "ReplayLayer",
        ]
        .map(String::from),
    );
    for (rust_name, cpp_name) in [
        ("IntPoint", "Gfx::IntPoint"),
        ("FloatPoint", "Gfx::FloatPoint"),
        ("IntSize", "Gfx::IntSize"),
        ("FloatSize", "Gfx::FloatSize"),
        ("FloatVector3", "Gfx::FloatVector3"),
        ("IntRect", "Gfx::IntRect"),
        ("FloatRect", "Gfx::FloatRect"),
        ("Color", "Gfx::Color"),
        ("AffineTransform", "Gfx::AffineTransform"),
        ("FloatMatrix4x4", "Gfx::FloatMatrix4x4"),
        ("CornerRadius", "Gfx::CornerRadius"),
        ("CornerRadii", "Gfx::CornerRadii"),
        ("GradientInterpolationMethod", "Gfx::GradientInterpolationMethod"),
        ("WindingRule", "Gfx::WindingRule"),
        ("MaskKind", "Gfx::MaskKind"),
        ("CompositingAndBlendingOperator", "Gfx::CompositingAndBlendingOperator"),
        ("ColorFilterType", "Gfx::ColorFilterType"),
        ("ScalingMode", "Gfx::ScalingMode"),
        ("InterpolationColorSpace", "Gfx::InterpolationColorSpace"),
        ("OptionalFloatRect", "Optional<Gfx::FloatRect>"),
        ("OptionalColor", "Optional<Gfx::Color>"),
        ("OptionalU32", "Optional<u32>"),
        ("OptionalAffineTransform", "Optional<Gfx::AffineTransform>"),
        ("OptionalCssPixels", "Optional<Web::CSSPixels>"),
        ("OptionalCssPixelRect", "Optional<Web::CSSPixelRect>"),
        ("OptionalIntRect", "Optional<Gfx::IntRect>"),
        ("ClipMode", "Compositing::ClipMode"),
        ("FfiChromeMetrics", "Web::ChromeMetrics"),
        ("SpatialNodeIndex", "Compositing::SpatialNodeIndex"),
        ("ClipNodeIndex", "Compositing::ClipNodeIndex"),
        ("EffectNodeIndex", "Compositing::EffectNodeIndex"),
        ("ContextRef", "Compositing::ContextRef"),
        ("ReplayClip", "Compositing::ReplayClip"),
        ("ReplayLayer", "Compositing::ReplayLayer"),
    ] {
        config.export.rename.insert(rust_name.to_string(), cpp_name.to_string());
    }

    config.includes.extend(
        [
            "AK/Optional.h",
            "LibGfx/AffineTransform.h",
            "LibGfx/Color.h",
            "LibGfx/ColorFilterType.h",
            "LibGfx/CompositingAndBlendingOperator.h",
            "LibGfx/CornerRadii.h",
            "LibGfx/GradientInterpolation.h",
            "LibGfx/InterpolationColorSpace.h",
            "LibGfx/Matrix4x4.h",
            "LibGfx/Point.h",
            "LibGfx/Rect.h",
            "LibGfx/ScalingMode.h",
            "LibGfx/Size.h",
            "LibGfx/Vector3.h",
            "LibGfx/WindingRule.h",
            "LibWeb/Forward.h",
            "LibCompositing/DisplayList/ContextRef.h",
            "LibWeb/Painting/ChromeMetrics.h",
            "LibCompositing/DisplayList/DisplayListCommandsGenerated.h",
        ]
        .map(String::from),
    );
}

// The types the compositing crate defines, which its own header declares.
fn expose_compositing_types_as_cpp_types(config: &mut cbindgen::Config) {
    for name in [
        "NodeSlotId",
        "FfiFilterFunction",
        "FfiFilterFunctionKind",
        "FfiVisualContextTreeInputs",
        "FfiVisualAnimationTargetKind",
        "FfiVisualAnimationTransformOperationKind",
        "FfiCompositorAnimationPublishOutcome",
        "FfiDisplayListReplayCallbacks",
        "FfiEasingDescriptor",
        "FfiEasingKind",
        "FfiLinearEasingPoint",
    ] {
        config.export.exclude.push(name.to_string());
        config
            .export
            .rename
            .insert(name.to_string(), format!("Compositing::RustFFI::{name}"));
    }
    config.includes.push("LibCompositing/RustFFI.h".to_string());
    config
        .includes
        .push("LibCompositing/Scrolling/ScrollSnapSelection.h".to_string());
}

/// Names an animation effect's identity as the animations header does, which declares it the same way.
fn declare_animation_effect_id_of_animations_header(config: &mut cbindgen::Config) {
    config.export.exclude.push("AnimationEffectId".to_string());
    config.export.rename.insert(
        "AnimationEffectId".to_string(),
        "Web::Animations::RustFFI::AnimationEffectId".to_string(),
    );
    config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Animations::RustFFI { using AnimationEffectId = uint64_t; }");
}

/// Names the groups of a style record, which are opaque to C++, in the namespace of the computed values that C++ reads
/// from them, for a header whose entries take them.
fn declare_style_record_groups_of_computed_values_header(config: &mut cbindgen::Config) {
    config.export.rename.insert(
        "StyleRecordGroups".to_string(),
        "Web::CSS::ComputedValuesFFI::StyleRecordGroups".to_string(),
    );
    config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::ComputedValuesFFI { struct StyleRecordGroups; }");
}

/// Names the document host and the begun read as the layout header declares them, for a header whose entries take them.
fn declare_document_host_of_layout_header(config: &mut cbindgen::Config) {
    for name in ["DocumentHost", "BegunRead"] {
        config
            .export
            .rename
            .insert(name.to_string(), format!("Web::Layout::RustFFI::{name}"));
    }
    config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Layout::RustFFI { struct DocumentHost; struct BegunRead; }");
}

/// A class of DOM nodes, as DOM/NodeClasses.json lists it.
struct NodeClass {
    /// The class's namespace in Web, such as "HTML".
    namespace: String,
    /// The class's name, which no other class of nodes has.
    name: String,
    /// The index of the class's parent class in the list, which only DOM::Node has none of.
    parent: Option<usize>,
    /// The index of the last class in the list that descends from this one, or this one's if none does.
    last_descendant: usize,
    /// Whether the class is a class of elements, whose objects libweb_rust defines (see src/dom/element_objects.rs).
    rust_owned: bool,
    /// For a class of elements that adds nothing to the class it derives from, whose C++ class is the header-only shell
    /// that generate_element_shells() writes: whether the class has an IDL interface of its own.
    shell: Option<ShellInterface>,
    /// The steps that Rust has for the class, which its shell forwards to.
    forwarded_steps: Vec<ForwardedStep>,
    /// Whether the shell has named properties, whose supported property names Rust works out.
    has_named_properties: bool,
    /// Whether the shell of the class ends by including the handwritten {name}Inlines.h next to it, which holds the
    /// inline functions that need the class to be complete, which DOM/NodeClasses.json says with "inlines".
    has_inlines: bool,
}

/// A step of a class of elements that Rust has, which its shell forwards to from its override of the C++ virtual
/// function that runs the step, after that of its base class, or for activation behavior, which the dispatch in
/// libweb_rust runs itself, which the shell says it has. DOM/NodeClasses.json names those of a shell after its kind, as
/// in ["shell", "insertion steps"].
#[derive(Clone, Copy, PartialEq)]
enum ForwardedStep {
    Insertion,
    Removing,
    Moving,
    PostConnection,
    ChildrenChanged,
    Adopting,
    ActivationBehavior,
}

impl ForwardedStep {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "insertion steps" => Some(Self::Insertion),
            "removing steps" => Some(Self::Removing),
            "moving steps" => Some(Self::Moving),
            "post-connection steps" => Some(Self::PostConnection),
            "children changed steps" => Some(Self::ChildrenChanged),
            "adopting steps" => Some(Self::Adopting),
            "activation behavior" => Some(Self::ActivationBehavior),
            _ => None,
        }
    }

    /// The name of the step's NODE_CLASS_HAS_* bit in libweb_rust.
    fn bit(self) -> &'static str {
        match self {
            Self::Insertion => "NODE_CLASS_HAS_INSERTION_STEPS",
            Self::Removing => "NODE_CLASS_HAS_REMOVING_STEPS",
            Self::Moving => "NODE_CLASS_HAS_MOVING_STEPS",
            Self::PostConnection => "NODE_CLASS_HAS_POST_CONNECTION_STEPS",
            Self::ChildrenChanged => "NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS",
            Self::Adopting => "NODE_CLASS_HAS_ADOPTING_STEPS",
            Self::ActivationBehavior => "NODE_CLASS_HAS_ACTIVATION_BEHAVIOR",
        }
    }

    /// The override of the step's C++ virtual function in a shell, which forwards to the step in Rust.
    fn forwarder(self) -> &'static str {
        match self {
            Self::Insertion => {
                "    virtual void inserted() override\n    \
                 {\n        \
                 Base::inserted();\n        \
                 DOM::RustFFI::rust_dom_run_class_insertion_steps(this);\n    \
                 }\n"
            }
            Self::Removing => {
                "    virtual void removed_from(IsSubtreeRoot is_subtree_root, Node* old_ancestor, Node& old_root) override\n    \
                 {\n        \
                 Base::removed_from(is_subtree_root, old_ancestor, old_root);\n        \
                 DOM::RustFFI::rust_dom_run_class_removing_steps(this, is_subtree_root, old_ancestor, &old_root);\n    \
                 }\n"
            }
            Self::Moving => {
                "    virtual void moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<Node> old_ancestor) override\n    \
                 {\n        \
                 Base::moved_from(is_subtree_root, old_ancestor);\n        \
                 DOM::RustFFI::rust_dom_run_class_moving_steps(this, is_subtree_root, old_ancestor.ptr());\n    \
                 }\n"
            }
            Self::PostConnection => {
                "    virtual void post_connection() override\n    \
                 {\n        \
                 Base::post_connection();\n        \
                 DOM::RustFFI::rust_dom_run_class_post_connection_steps(this);\n    \
                 }\n"
            }
            Self::ChildrenChanged => {
                "    virtual void children_changed(ChildrenChangedMetadata const& metadata) override\n    \
                 {\n        \
                 Base::children_changed(metadata);\n        \
                 DOM::RustFFI::rust_dom_run_class_children_changed_steps(this, static_cast<DOM::RustFFI::ChildrenChangeKind>(metadata.type), metadata.type == ChildrenChangedMetadata::Type::Removal ? metadata.node.ptr() : nullptr);\n    \
                 }\n"
            }
            Self::Adopting => {
                "    virtual void adopted_from(DOM::Document& old_document) override\n    \
                 {\n        \
                 Base::adopted_from(old_document);\n        \
                 DOM::RustFFI::rust_dom_run_class_adopting_steps(this, &old_document);\n    \
                 }\n"
            }
            // NB: Only the C++ callers of has_activation_behavior() reach this, as the dispatch in libweb_rust runs the
            //     activation behavior that Rust has without asking C++.
            Self::ActivationBehavior => {
                "    virtual bool has_activation_behavior() const override\n    \
                 {\n        \
                 return DOM::RustFFI::rust_dom_has_activation_behavior(this);\n    \
                 }\n"
            }
        }
    }
}

/// The overrides of the Bindings::Wrappable functions of a shell with named properties, which forward to Rust.
const NAMED_PROPERTY_FORWARDERS: &str = "    virtual bool is_supported_property_name(Utf16FlyString const& name) const override\n    \
     {\n        \
     return DOM::RustFFI::rust_dom_is_supported_property_name(this, name.raw_identity());\n    \
     }\n\n    \
     virtual Vector<Utf16FlyString> supported_property_names() const override\n    \
     {\n        \
     Vector<Utf16FlyString> names;\n        \
     DOM::RustFFI::rust_dom_supported_property_names(this, &names, [](void* names, size_t name) {\n            \
     static_cast<Vector<Utf16FlyString>*>(names)->append(Utf16FlyString::from_raw(name));\n        \
     });\n        \
     return names;\n    \
     }\n";

/// Whether the shell of a class of elements has an IDL interface of its own, which DOM/NodeClasses.json says by listing
/// the class as "shell" or as "non-IDL shell" rather than with its subclasses.
#[derive(Clone, Copy, PartialEq)]
enum ShellInterface {
    Idl,
    NonIdl,
}

/// The classes whose prefixes lay out the elements whose objects libweb_rust defines.
const ELEMENT_LAYOUT_CLASSES: [&str; 3] = ["Element", "HTMLElement", "MathMLElement"];

/// The classes other than the layout classes that add no member to theirs, and from which shells derive.
const MEMBERLESS_BASE_CLASSES: [&str; 1] = ["NavigableContainer"];

fn collect_node_classes(
    classes: &serde_json::Map<String, serde_json::Value>,
    parent: Option<usize>,
    list: &mut Vec<NodeClass>,
) -> Result<(), Box<dyn Error>> {
    for (qualified_name, subclasses) in classes {
        let (namespace, name) = qualified_name
            .split_once("::")
            .ok_or_else(|| format!("{qualified_name} in DOM/NodeClasses.json has no namespace"))?;
        if !["DOM", "HTML", "SVG", "MathML"].contains(&namespace) || name.contains(':') {
            return Err(format!("{qualified_name} in DOM/NodeClasses.json is not Namespace::Class").into());
        }
        if list.iter().any(|class| class.name == name) {
            return Err(format!("DOM/NodeClasses.json lists {name} twice").into());
        }
        let empty = serde_json::Map::new();
        let shell_kind = |kind: &str| match kind {
            "shell" => Some(ShellInterface::Idl),
            "non-IDL shell" => Some(ShellInterface::NonIdl),
            _ => None,
        };
        let mut has_inlines = false;
        let mut has_named_properties = false;
        let (subclasses, shell, forwarded_steps) = match subclasses {
            serde_json::Value::Object(subclasses) => (subclasses, None, Vec::new()),
            serde_json::Value::String(kind) if shell_kind(kind).is_some() => (&empty, shell_kind(kind), Vec::new()),
            serde_json::Value::Array(entries)
                if entries
                    .first()
                    .and_then(|kind| kind.as_str())
                    .and_then(shell_kind)
                    .is_some() =>
            {
                has_inlines = entries[1..].iter().any(|entry| entry.as_str() == Some("inlines"));
                has_named_properties = entries[1..]
                    .iter()
                    .any(|entry| entry.as_str() == Some("named properties"));
                let steps = entries[1..]
                    .iter()
                    .filter(|entry| !matches!(entry.as_str(), Some("inlines" | "named properties")))
                    .map(|step| step.as_str().and_then(ForwardedStep::from_name))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| {
                        format!("{qualified_name} in DOM/NodeClasses.json names a step that a shell cannot forward to")
                    })?;
                (&empty, entries[0].as_str().and_then(shell_kind), steps)
            }
            _ => {
                return Err(format!(
                    "{qualified_name} in DOM/NodeClasses.json lists neither its subclasses nor \"shell\" or \"non-IDL shell\""
                )
                .into());
            }
        };
        let rust_owned = name == "Element" || parent.is_some_and(|parent: usize| list[parent].rust_owned);
        let index = list.len();
        list.push(NodeClass {
            namespace: namespace.to_string(),
            name: name.to_string(),
            parent,
            last_descendant: index,
            rust_owned,
            shell,
            forwarded_steps,
            has_named_properties,
            has_inlines,
        });
        collect_node_classes(subclasses, Some(index), list)?;
        list[index].last_descendant = list.len() - 1;
    }
    Ok(())
}

// Numbers the classes of DOM nodes that DOM/NodeClasses.json lists, in depth-first order of the class hierarchy, from
// 1 for DOM::Node: the classes that descend from a class have the ids right after its own, so whether a node is of a
// class is whether its class id is in the class's range. Writes the ids for libweb_rust and, with each class's parent and
// last descendant, for C++, whose DOM/NodeClassId.h says how they are used.
fn generate_node_classes(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let node_classes_path = manifest_dir.parent().unwrap().join("DOM/NodeClasses.json");
    println!("cargo:rerun-if-changed={}", node_classes_path.display());

    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&node_classes_path)?)?;
    let root = value
        .as_object()
        .ok_or("DOM/NodeClasses.json does not contain a JSON object")?;
    if root.len() != 1 || !root.contains_key("DOM::Node") {
        return Err("DOM/NodeClasses.json lists DOM::Node and nothing else at its top".into());
    }
    let mut classes = Vec::new();
    collect_node_classes(root, None, &mut classes)?;
    // NB: Id 0 is no class, which every event target that is no node has.
    let id = |index: usize| index + 1;
    let count = classes.len() + 1;

    let mut rust = String::from(
        "// Generated by build.rs from DOM/NodeClasses.json.\n\n\
         #[allow(non_upper_case_globals, reason = \"the ids are named as the C++ classes are\")]\n\
         impl NodeClassId {\n",
    );
    for (index, class) in classes.iter().enumerate() {
        writeln!(rust, "    /// {}::{}", class.namespace, class.name)?;
        writeln!(rust, "    pub const {}: Self = Self({});", class.name, id(index))?;
    }
    rust.push_str("}\n\n");
    rust.push_str("pub mod node_classes {\n    use super::{NodeClass, NodeClassId, NodeSubclass};\n\n");
    for class in &classes {
        writeln!(rust, "    /// {}::{}", class.namespace, class.name)?;
        writeln!(rust, "    pub enum {} {{}}", class.name)?;
        writeln!(rust, "    impl NodeClass for {} {{", class.name)?;
        writeln!(
            rust,
            "        const ID: NodeClassId = NodeClassId::{};\n    }}",
            class.name
        )?;
        if let Some(parent) = class.parent {
            writeln!(rust, "    impl NodeSubclass for {} {{", class.name)?;
            writeln!(rust, "        type Parent = {};\n    }}", classes[parent].name)?;
        }
    }
    rust.push_str("}\n\n");
    writeln!(rust, "/// The number of class ids, the id of no class included.")?;
    writeln!(rust, "pub const NODE_CLASS_ID_COUNT: usize = {count};\n")?;
    rust.push_str(
        "/// The id of the last class that descends from each class, or the class's own, by the class's id.\n",
    );
    rust.push_str("const LAST_DESCENDANT_IDS: [u16; NODE_CLASS_ID_COUNT] = [0");
    for class in &classes {
        write!(rust, ", {}", id(class.last_descendant))?;
    }
    rust.push_str("];\n\n");

    // NB: The layout class of a class whose objects libweb_rust defines is the nearest of the layout classes it is.
    let layout_of = |mut index: usize| loop {
        if ELEMENT_LAYOUT_CLASSES.contains(&classes[index].name.as_str()) {
            return classes[index].name.as_str();
        }
        index = classes[index]
            .parent
            .expect("a class whose objects Rust defines is an element");
    };
    let rust_owned: Vec<usize> = (0..classes.len()).filter(|&index| classes[index].rust_owned).collect();
    if rust_owned.len() >= usize::from(u8::MAX) {
        return Err("DOM/NodeClasses.json lists too many classes of elements".into());
    }
    writeln!(
        rust,
        "/// The classes of elements whose objects Rust defines (see element_objects.rs), in the order of their ids, each\n\
         /// with its layout class, the nearest of DOM::Element, HTML::HTMLElement and MathML::MathMLElement it is, and its\n\
         /// name.\n\
         pub const RUST_OWNED_ELEMENT_CLASSES: [(NodeClassId, NodeClassId, &str); {}] = [",
        rust_owned.len()
    )?;
    for &index in &rust_owned {
        writeln!(
            rust,
            "    (NodeClassId::{}, NodeClassId::{}, \"{}\"),",
            classes[index].name,
            layout_of(index),
            classes[index].name
        )?;
    }
    rust.push_str("];\n\n");
    rust.push_str(
        "/// The index of each class in RUST_OWNED_ELEMENT_CLASSES by the class's id, or u8::MAX for a class whose objects\n\
         /// Rust does not define.\n\
         pub const RUST_OWNED_ELEMENT_CLASS_INDICES: [u8; NODE_CLASS_ID_COUNT] = [u8::MAX",
    );
    for index in 0..classes.len() {
        match rust_owned.iter().position(|&owned| owned == index) {
            Some(position) => write!(rust, ", {position}")?,
            None => rust.push_str(", u8::MAX"),
        }
    }
    rust.push_str("];\n\n");
    rust.push_str(
        "/// The NODE_CLASS_HAS_* bits of the steps that the shell of each class forwards to in Rust, by the class's id.\n\
         pub const SHELL_FORWARDED_STEPS: [u16; NODE_CLASS_ID_COUNT] = [0",
    );
    for class in &classes {
        let bits: Vec<&str> = class.forwarded_steps.iter().map(|step| step.bit()).collect();
        if bits.is_empty() {
            rust.push_str(", 0");
        } else {
            write!(rust, ", {}", bits.join(" | "))?;
        }
    }
    rust.push_str("];\n");
    std::fs::write(out_dir.join("node_classes_generated.rs"), rust)?;

    let mut cpp = String::from(
        "// Generated by Rust/build.rs from DOM/NodeClasses.json. See LibWeb/DOM/NodeClassId.h.\n\n\
         #pragma once\n\n\
         #include <AK/Types.h>\n\n",
    );
    for namespace in ["DOM", "HTML", "SVG", "MathML"] {
        writeln!(cpp, "namespace Web::{namespace} {{")?;
        for class in classes.iter().filter(|class| class.namespace == namespace) {
            writeln!(cpp, "class {};", class.name)?;
        }
        cpp.push_str("}\n\n");
    }
    cpp.push_str("namespace Web::DOM {\n\nenum class NodeClassId : u16 {\n    NotANode = 0,\n");
    for (index, class) in classes.iter().enumerate() {
        writeln!(cpp, "    {} = {},", class.name, id(index))?;
    }
    cpp.push_str("};\n\n");
    writeln!(cpp, "inline constexpr size_t node_class_id_count = {count};\n")?;
    cpp.push_str("template<typename T>\nstruct NodeClassTraits;\n\n");
    for class in &classes {
        let parent = class.parent.map_or("NotANode", |parent| classes[parent].name.as_str());
        writeln!(
            cpp,
            "template<>\nstruct NodeClassTraits<Web::{}::{}> {{\n    \
             static constexpr NodeClassId id = NodeClassId::{};\n    \
             static constexpr NodeClassId parent = NodeClassId::{parent};\n    \
             static constexpr NodeClassId last_descendant = NodeClassId::{};\n}};\n",
            class.namespace, class.name, class.name, classes[class.last_descendant].name
        )?;
    }
    cpp.push_str("// Calls X with each class, in the order of the ids.\n#define ENUMERATE_NODE_CLASSES(X)");
    for class in &classes {
        write!(cpp, " \\\n    X(Web::{}::{})", class.namespace, class.name)?;
    }
    cpp.push_str(
        "\n\n// Calls X with each class of elements whose objects libweb_rust defines, in the order of the ids, which is that of\n\
         // RUST_OWNED_ELEMENT_CLASSES in libweb_rust.\n#define ENUMERATE_RUST_OWNED_ELEMENT_CLASSES(X)",
    );
    for class in classes.iter().filter(|class| class.rust_owned) {
        write!(cpp, " \\\n    X(Web::{}::{})", class.namespace, class.name)?;
    }
    cpp.push_str("\n\n}\n");
    std::fs::create_dir_all(out_dir.join("DOM"))?;
    std::fs::write(out_dir.join("DOM/NodeClassesGenerated.h"), cpp)?;

    let mut headers = String::from(
        "// Generated by Rust/build.rs from DOM/NodeClasses.json. See LibWeb/DOM/NodeClassSteps.cpp.\n\n\
         #pragma once\n\n",
    );
    for class in &classes {
        writeln!(headers, "#include <LibWeb/{}/{}.h>", class.namespace, class.name)?;
    }
    std::fs::write(out_dir.join("DOM/NodeClassHeadersGenerated.h"), headers)?;
    generate_element_shells(&classes, out_dir)
}

// Writes the C++ class of each class of elements that DOM/NodeClasses.json lists as a shell: a header-only class that
// adds nothing to the class it derives from. The class keeps the C++ type identity of the elements, for is<>, as<> and
// the bindings, and the interface name its vtable answers with, and overrides the C++ virtual functions of the steps
// that Rust has for the class, to forward to them (see ForwardedStep). CMakeLists.txt copies the headers to where
// <LibWeb/Namespace/Class.h> finds them.
//
// A shell that derives from a layout class, or from a class that adds no member to one, is one libweb_rust makes the
// elements of whole, with the vtable pointers DOM/ElementObjects.cpp takes from a probe of the class. One that derives
// from another class of elements has the payload of that class, which C++ constructs over the prefix libweb_rust made,
// see DOM::RustMadePrefix. DOM/ElementObjects.cpp checks that each is one or the other.
fn generate_element_shells(classes: &[NodeClass], out_dir: &Path) -> Result<(), Box<dyn Error>> {
    for class in classes {
        let Some(interface) = class.shell else {
            continue;
        };
        let base = &classes[class.parent.expect("a shell is an element")];
        if !class.rust_owned {
            return Err(format!(
                "the shell {} is no class of elements whose objects libweb_rust defines",
                class.name
            )
            .into());
        }
        let wrappable = match interface {
            ShellInterface::Idl => "WEB_WRAPPABLE",
            ShellInterface::NonIdl => "WEB_NON_IDL_WRAPPABLE",
        };
        let base_has_no_payload = ELEMENT_LAYOUT_CLASSES
            .iter()
            .chain(&MEMBERLESS_BASE_CLASSES)
            .any(|name| *name == base.name);
        let constructor_argument = if base_has_no_payload {
            "DOM::VtableProbe probe"
        } else {
            "DOM::RustMadePrefix prefix"
        };
        let constructor_argument_name = constructor_argument.rsplit(' ').next().unwrap();
        let (name, base_name) = (&class.name, &base.name);
        let header = format!(
            "// Generated by Rust/build.rs from DOM/NodeClasses.json, which lists {name} as a shell.\n\n\
             #pragma once\n\n\
             {document_include}#include <LibWeb/{base_namespace}/{base_name}.h>\n\n\
             namespace Web::{namespace} {{\n\n\
             class {name} final : public {base_name} {{\n    \
             {wrappable}({name}, {base_name});\n    \
             friend struct DOM::RustElementObjectHooks;\n\n\
             private:\n    \
             explicit {name}({constructor_argument})\n        \
             : {base_name}({constructor_argument_name})\n    \
             {{\n    \
             }}\n    \
             virtual ~{name}() override = default;\n\
             {forwarders}\
             }};\n\n\
             }}\n{inlines}",
            // NB: The forwarder to the adopting steps passes the old document as a node.
            document_include = if class
                .forwarded_steps
                .iter()
                .any(|step| matches!(step, ForwardedStep::Adopting))
            {
                "#include <LibWeb/DOM/Document.h>\n"
            } else {
                ""
            },
            base_namespace = base.namespace,
            namespace = class.namespace,
            forwarders = class
                .forwarded_steps
                .iter()
                .map(|step| format!("\n{}", step.forwarder()))
                .chain(
                    class
                        .has_named_properties
                        .then(|| format!("\n{NAMED_PROPERTY_FORWARDERS}"))
                )
                .collect::<String>(),
            inlines = if class.has_inlines {
                format!("\n#include <LibWeb/{}/{name}Inlines.h>\n", class.namespace)
            } else {
                String::new()
            },
        );
        std::fs::create_dir_all(out_dir.join(&class.namespace))?;
        std::fs::write(out_dir.join(&class.namespace).join(format!("{name}.h")), header)?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    println!("cargo:rerun-if-changed=build.rs");
    generate_rust_sources(&manifest_dir, &out_dir)
}

fn generate_rust_sources(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    generate_selector_pseudo_types(manifest_dir, out_dir)?;
    generate_property_metadata(manifest_dir, out_dir)?;
    generate_descriptor_metadata(manifest_dir, out_dir)?;
    generate_math_functions(manifest_dir, out_dir)?;
    generate_media_features(manifest_dir, out_dir)?;
    generate_named_colors(manifest_dir, out_dir)?;
    generate_length_units(manifest_dir, out_dir)?;
    generate_environment_variables(manifest_dir, out_dir)?;
    generate_keywords(manifest_dir, out_dir)?;
    generate_css_enums(manifest_dir, out_dir)?;
    generate_transform_functions(manifest_dir, out_dir)?;
    generate_node_classes(manifest_dir, out_dir)
}

/// Generates the headers that C++ includes to call the crate.
#[allow(dead_code, reason = "only the build script of ffi_headers generates the headers")]
pub fn generate_ffi_headers(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    for input in ["build.rs", "cbindgen.toml", "src"] {
        rerun_if_changed_recursively(&manifest_dir.join(input));
    }

    // cbindgen reads some of the generated sources too.
    generate_rust_sources(manifest_dir, out_dir)?;

    let base_config = cbindgen::Config::from_file(manifest_dir.join("cbindgen.toml"))?;

    let mut web_audio_config = base_config.clone();
    web_audio_config.namespaces = Some(vec!["Web".into(), "WebAudio".into(), "RustFFI".into()]);
    for name in ["NodeHandle", "ControlMessageQueue"] {
        web_audio_config.export.rename.insert(name.into(), "void".into());
        web_audio_config.export.exclude.push(name.into());
    }
    web_audio_config.export.include.push("AutomationRate".into());
    // A transport handle is the structure of LibIPC/TransportHandleFFI.h.
    web_audio_config
        .export
        .rename
        .insert("FfiTransportHandle".into(), "LadybirdIPCTransportHandle".into());
    web_audio_config.export.exclude.push("FfiTransportHandle".into());
    web_audio_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nstruct LadybirdIPCTransportHandle;");
    web_audio_config.export.item_types = vec![
        cbindgen::ItemType::Enums,
        cbindgen::ItemType::Structs,
        cbindgen::ItemType::Typedefs,
        cbindgen::ItemType::OpaqueItems,
        cbindgen::ItemType::Functions,
    ];
    generate_ffi_header(
        web_audio_config,
        &[
            manifest_dir.join("src/web_audio/rendering/render_node.rs"),
            manifest_dir.join("src/web_audio/rendering/audio_frame_ring.rs"),
            manifest_dir.join("src/web_audio/rendering/media_stream_destination_render_node.rs"),
            manifest_dir.join("src/web_audio/rendering/pipe_callbacks.rs"),
            manifest_dir.join("src/web_audio/audio_server_connection.rs"),
            manifest_dir.join("src/web_audio/control_message.rs"),
            manifest_dir.join("src/web_audio/control_thread.rs"),
        ],
        out_dir,
        Path::new("WebAudio/RustFFI.h"),
    );

    // CSS tokenizer header — namespace Web::CSS::Parser::FFI, CSS types only.
    let mut css_config = base_config.clone();
    css_config.namespaces = Some(vec![
        "Web".to_string(),
        "CSS".to_string(),
        "Parser".to_string(),
        "FFI".to_string(),
    ]);
    css_config.export.include = vec![
        "CssNumberType".to_string(),
        "CssSyntaxToken".to_string(),
        "CssTokenType".to_string(),
        "FfiUtf16View".to_string(),
    ];

    generate_ffi_header(
        css_config,
        &[
            manifest_dir.join("src/css/css_tokenizer.rs"),
            manifest_dir.join("src/css/ffi_support.rs"),
        ],
        out_dir,
        Path::new("RustFFI.h"),
    );

    // SVG parser header - namespace Web::SVG::RustFFI.
    let mut svg_config = base_config.clone();
    svg_config.namespaces = Some(vec!["Web".to_string(), "SVG".to_string(), "RustFFI".to_string()]);
    svg_config.export.include = vec!["FfiUtf16View".to_string(), "FfiSvgTransformMatrix".to_string()];

    generate_ffi_header_strict(
        svg_config,
        &[
            manifest_dir.join("src/css/ffi_support.rs"),
            manifest_dir.join("src/svg/attribute_parser.rs"),
            manifest_dir.join("src/svg/path_parser.rs"),
        ],
        out_dir,
        Path::new("SVG/ParserRustFFI.h"),
    );

    // The node, element and document state that DOM::Node, DOM::Element and DOM::Document embed, and the DOM algorithms that run on it - namespace
    // Web::DOM::RustFFI. Its node fields are GC::Members to C++, which stores, compares and visits them as it does every
    // other member, and its other fields are the AK and DOM types that C++ constructs, assigns and destroys.
    let mut dom_config = base_config.clone();
    dom_config.namespaces = Some(vec!["Web".to_string(), "DOM".to_string(), "RustFFI".to_string()]);
    dom_config.includes = vec![
        "AK/Utf16FlyString.h".to_string(),
        "AK/Utf16String.h".to_string(),
        "LibCompositing/RustFFI.h".to_string(),
        "LibGC/CAPI.h".to_string(),
        "LibGC/Member.h".to_string(),
        "LibGC/Ptr.h".to_string(),
        "LibWeb/CSS/StyleEngineIdentifiers.h".to_string(),
        "LibWeb/DOM/ElementData.h".to_string(),
        "LibWeb/DOM/ClassNames.h".to_string(),
        "LibWeb/DOM/CppNodeFlags.h".to_string(),
        "LibWeb/DOM/NodeClassId.h".to_string(),
        "LibWeb/DOM/OpaqueCxx.h".to_string(),
        "LibWeb/DOM/QualifiedName.h".to_string(),
        "LibWeb/MediaClient/PlaybackManagerField.h".to_string(),
        "LibWebCommon/DOM/NodeType.h".to_string(),
    ];
    dom_config.export.include = vec![
        "NodeCore".to_string(),
        "SheetEngineState".to_string(),
        "ImageProviderCore".to_string(),
        "TreeVersions".to_string(),
        "CharacterDataCore".to_string(),
        "TextCore".to_string(),
        "ProcessingInstructionCore".to_string(),
        "DocumentTypeCore".to_string(),
        "DocumentFragmentCore".to_string(),
        "DocumentCore".to_string(),
        "DocumentLifecycleFlag".to_string(),
        "DocumentLoadingFlag".to_string(),
        "ElementCore".to_string(),
        "AttrCore".to_string(),
        "EventTargetCore".to_string(),
        "WrappablePrefix".to_string(),
        "EventTargetPrefix".to_string(),
        "NodePrefix".to_string(),
        "ParentNodePrefix".to_string(),
        "CharacterDataPrefix".to_string(),
        "TextPrefix".to_string(),
        "AttrPrefix".to_string(),
        "DocumentFragmentPrefix".to_string(),
        "ShadowRootPrefix".to_string(),
        "DocumentPrefix".to_string(),
        "ElementPrefix".to_string(),
        "HTMLElementPrefix".to_string(),
        "MathMLElementPrefix".to_string(),
        "TextObject".to_string(),
        "CDATASectionObject".to_string(),
        "CommentObject".to_string(),
        "ProcessingInstructionObject".to_string(),
        "DocumentTypeObject".to_string(),
        "AttrObject".to_string(),
        "DocumentFragmentObject".to_string(),
        "ShadowRootObject".to_string(),
        "DocumentObject".to_string(),
        "NodeObjectHooks".to_string(),
        "ElementObject".to_string(),
        "HTMLElementObject".to_string(),
        "MathMLElementObject".to_string(),
        "ElementClassVtables".to_string(),
        "NodeClassFacts".to_string(),
        "ElementObjectHooks".to_string(),
        "EventCore".to_string(),
        "EventHooks".to_string(),
        "InsertionKind".to_string(),
        "RangeCore".to_string(),
        "RootedNodeListCore".to_string(),
        "SlotCore".to_string(),
        "OptionCore".to_string(),
        "SelectCore".to_string(),
        "TextAreaCore".to_string(),
        "TextInputParts".to_string(),
        "InputShadowParts".to_string(),
        "TextControlCore".to_string(),
        "MediaCore".to_string(),
        "LinkCore".to_string(),
        "RadioButtonGroupMembership".to_string(),
        "ShadowRootCore".to_string(),
        "ToggleAttributeForce".to_string(),
        "LocatedNamespace".to_string(),
        "LocatedNamespaceKind".to_string(),
        "DecodedImageKind".to_string(),
        "DecodedImageDataFacts".to_string(),
        "VectorSizing".to_string(),
        "VectorNaturalSize".to_string(),
        "VectorImagePaint".to_string(),
        "DocumentStateChange".to_string(),
        "AnimatedImageFactsForTesting".to_string(),
    ];
    for (rust_name, cpp_name) in [
        ("NodeCell", "Web::DOM::Node"),
        ("NodeRef", "GC::Ref<Web::DOM::Node>"),
        ("NullableNodeRef", "GC::Ptr<Web::DOM::Node>"),
        // NB: A function that crosses to C++ takes and returns a cell as a raw pointer, never as a GC::Ref or GC::Ptr,
        //     which MSVC returns through a hidden pointer where Rust expects a pointer back.
        ("RawNodeRef", "Web::DOM::Node*"),
        ("RawNullableNodeRef", "Web::DOM::Node*"),
        ("RawEventRef", "Web::DOM::Event*"),
        ("RawEventTargetRef", "Web::DOM::EventTarget*"),
        ("RawNullableEventTargetRef", "Web::DOM::EventTarget*"),
        ("RawEventListenerRef", "Web::DOM::DOMEventListener*"),
        ("NodeMember", "GC::Member<Web::DOM::Node>"),
        ("DocumentMember", "GC::Member<Web::DOM::Document>"),
        ("ElementMember", "GC::Member<Web::DOM::Element>"),
        ("ShadowRootMember", "GC::Member<Web::DOM::ShadowRoot>"),
        ("EventTargetMember", "GC::Member<Web::DOM::EventTarget>"),
        ("WindowMember", "GC::Member<Web::HTML::Window>"),
        ("SelectionMember", "GC::Member<Web::Selection::Selection>"),
        (
            "CustomElementRegistryMember",
            "GC::Member<Web::HTML::CustomElementRegistry>",
        ),
        ("HtmlParserMember", "GC::Member<Web::HTML::HTMLParser>"),
        ("NavigableMember", "GC::Member<Web::HTML::Navigable>"),
        ("EventCell", "Web::DOM::Event"),
        ("EventRef", "GC::Ref<Web::DOM::Event>"),
        ("EventTargetCell", "Web::DOM::EventTarget"),
        ("EventTargetRef", "GC::Ref<Web::DOM::EventTarget>"),
        ("EventListenerCell", "Web::DOM::DOMEventListener"),
        ("EventListenerRef", "GC::Ref<Web::DOM::DOMEventListener>"),
        ("EventListenerMember", "GC::Member<Web::DOM::DOMEventListener>"),
        ("MutationObserverCell", "Web::DOM::MutationObserver"),
        ("MutationObserverMember", "GC::Member<Web::DOM::MutationObserver>"),
        ("NullableEventTargetRef", "GC::Ptr<Web::DOM::EventTarget>"),
        ("NodeType", "Web::DOM::NodeType"),
        ("NodeClassId", "Web::DOM::NodeClassId"),
        ("OpaqueCxx", "Web::DOM::OpaqueCxx"),
        // NB: C++ keeps the field as an OwnPtr of its EventTarget::Data, which only it names.
        ("EventTargetDataField", "void*"),
        // NB: C++ keeps the field as an OwnPtr of its Node::RareData, which only it names.
        ("RareDataField", "void*"),
        // NB: C++ only checks whether the field is null.
        ("EndStateField", "void const*"),
        ("StyleNodeField", "Web::CSS::StyleNodeID"),
        ("TreeScopeField", "Web::CSS::TreeScopeID"),
        ("StyleEngineHostField", "Web::Layout::RustFFI::DocumentHost*"),
        // NB: The document host and the begun read of a document's layout, which text directives search.
        ("DocumentHost", "Web::Layout::RustFFI::DocumentHost"),
        ("BegunRead", "Web::Layout::RustFFI::BegunRead"),
        // NB: The row of an image, onto which the areas of its image map are published.
        ("NodeSlotId", "Compositing::RustFFI::NodeSlotId"),
        // NB: The snap areas a scroll container is snapped to, as the layout header declares them.
        ("FfiSnapAreaIdentity", "Web::Layout::RustFFI::FfiSnapAreaIdentity"),
        // NB: The natural size of the document an embed or object element shows, as the layout header declares it.
        ("FfiNaturalSize", "Web::Layout::RustFFI::FfiNaturalSize"),
        ("CppNodeFlags", "Web::DOM::CppNodeFlags"),
        ("QualifiedNameField", "Web::DOM::QualifiedName"),
        ("QualifiedNameImpl", "Web::DOM::QualifiedName::Impl"),
        ("OptionalFlyStringField", "AK::Optional<AK::Utf16FlyString>"),
        ("OptionalStringField", "AK::Optional<AK::Utf16String>"),
        ("ClassNamesField", "Web::DOM::ClassNames"),
        ("ElementDataField", "Web::DOM::ElementData"),
        ("StringField", "AK::Utf16String"),
        ("FlyStringField", "AK::Utf16FlyString"),
        ("PlaybackManagerField", "MediaClient::PlaybackManagerField"),
        ("MoveScope", "Web::DOM::MoveScope"),
        // NB: Rust hands the registry back to C++, which alone names it.
        ("RawCustomElementDefinition", "Web::HTML::CustomElementDefinition*"),
        ("RawCustomElementRegistry", "Web::HTML::CustomElementRegistry*"),
        // NB: Rust hands the event handler of a navigable back to C++, which alone names it.
        ("EventHandlerRef", "Web::EventHandler*"),
        ("RangeCell", "Web::DOM::AbstractRange"),
        ("RangeRef", "GC::Ref<Web::DOM::Range>"),
        ("RangeMember", "GC::Member<Web::DOM::Range>"),
        ("AbstractRangeRef", "GC::Ref<Web::DOM::AbstractRange>"),
        // NB: HTMLCollection and NodeList share this base, whose start is theirs.
        ("CollectionCell", "Web::Bindings::RustInterfaceCell"),
        // NB: The visitor LibGC hands visit_edges(), which C++ passes as the GCVisitor of LibGC/CAPI.h.
        ("GCVisitor", "::GCVisitor"),
        // NB: The declarations of an element's style attribute, which its data keeps, as the value parser header
        //     declares them.
        ("DeclarationBlock", "Web::CSS::Parser::ValueParserFFI::DeclarationBlock"),
        ("RustSelector", "Web::CSS::SelectorFFI::RustSelector"),
        // NB: What a sheet's rules define, which its engine state keeps, as the style engine header declares it.
        ("StyleRuleCache", "Web::CSS::StyleEngineFFI::StyleRuleCache"),
        // NB: The style sheets of a document or shadow root, which only Rust reads.
        ("StyleScopeField", "void*"),
    ] {
        dom_config.export.exclude.push(rust_name.to_string());
        dom_config
            .export
            .rename
            .insert(rust_name.to_string(), cpp_name.to_string());
    }
    // NB: C++ declares the table of the categories of HTML elements itself, whose length names the count of classes
    //     that cbindgen does not see.
    dom_config
        .export
        .exclude
        .push("ladybird_html_element_categories".to_string());
    // NB: C++ declares the table of what applies to the type attribute states of an input element itself, as it does
    //     the table above.
    dom_config.export.exclude.push("ladybird_input_type_facts".to_string());
    for (rust_name, cxx_name) in [
        ("ScrollIntoViewAlignment", "Web::Bindings::ScrollLogicalPosition"),
        ("ScrollIntoViewBehavior", "Web::Bindings::ScrollBehavior"),
        ("ScrollIntoViewMode", "Web::DOM::ScrollIntoViewMode"),
    ] {
        dom_config.export.exclude.push(rust_name.to_string());
        dom_config
            .export
            .rename
            .insert(rust_name.to_string(), cxx_name.to_string());
    }
    expose_css_pixel_types_as_web_types(&mut dom_config);
    dom_config.after_includes.get_or_insert_with(String::new).push_str(
        "\nnamespace Web { class EventHandler; }\nnamespace Web::DOM { class AbstractRange; class DOMEventListener; class Document; class Element; class Event; class EventTarget; class MutationObserver; class Node; class ShadowRoot; struct MoveScope; enum class ScrollIntoViewMode : uint8_t; }\nnamespace Web::Bindings { class RustInterfaceCell; enum class ScrollBehavior : uint8_t; enum class ScrollLogicalPosition : uint8_t; }\nnamespace Web::HTML { class CustomElementDefinition; class CustomElementRegistry; class Window; }\nnamespace Web::Layout::RustFFI { struct DocumentHost; struct BegunRead; struct FfiNaturalSize; struct FfiSnapAreaIdentity; }\nnamespace Web::CSS::Parser::ValueParserFFI { struct DeclarationBlock; }\nnamespace Web::CSS::StyleEngineFFI { struct StyleRuleCache; }\nnamespace Web::CSS::SelectorFFI { struct RustSelector; }",
    );
    generate_ffi_header_strict(
        dom_config,
        &[
            manifest_dir.join("src/dom/document.rs"),
            manifest_dir.join("src/dom/element.rs"),
            manifest_dir.join("src/dom/element_core.rs"),
            manifest_dir.join("src/dom/element_factory.rs"),
            manifest_dir.join("src/dom/element_objects.rs"),
            manifest_dir.join("src/dom/element_interface.rs"),
            manifest_dir.join("src/dom/html_serialization.rs"),
            manifest_dir.join("src/dom/element_kind_facts.rs"),
            manifest_dir.join("src/dom/element_steps.rs"),
            manifest_dir.join("src/dom/attr.rs"),
            manifest_dir.join("src/dom/attributes.rs"),
            manifest_dir.join("src/dom/character_data.rs"),
            manifest_dir.join("src/dom/cssom_view.rs"),
            manifest_dir.join("src/css/scroll_state.rs"),
            manifest_dir.join("src/dom/queries.rs"),
            manifest_dir.join("src/dom/qualified_name.rs"),
            manifest_dir.join("src/dom/dispatch.rs"),
            manifest_dir.join("src/dom/event.rs"),
            manifest_dir.join("src/dom/event_handlers.rs"),
            manifest_dir.join("src/dom/event_listeners.rs"),
            manifest_dir.join("src/dom/event_target.rs"),
            manifest_dir.join("src/dom/fullscreen.rs"),
            manifest_dir.join("src/dom/hooks.rs"),
            manifest_dir.join("src/dom/insert.rs"),
            manifest_dir.join("src/dom/steps.rs"),
            manifest_dir.join("src/dom/links.rs"),
            manifest_dir.join("src/dom/move_node.rs"),
            manifest_dir.join("src/dom/mutation_observers.rs"),
            manifest_dir.join("src/dom/node_class.rs"),
            manifest_dir.join("src/dom/node_core.rs"),
            manifest_dir.join("src/dom/node_directory.rs"),
            manifest_dir.join("src/dom/node_interface.rs"),
            manifest_dir.join("src/dom/node_mixins.rs"),
            manifest_dir.join("src/dom/shadow_root.rs"),
            manifest_dir.join("src/dom/node_objects.rs"),
            manifest_dir.join("src/dom/node_ref.rs"),
            manifest_dir.join("src/dom/pre_insert.rs"),
            manifest_dir.join("src/dom/prefix.rs"),
            manifest_dir.join("src/dom/range.rs"),
            manifest_dir.join("src/dom/range_contents.rs"),
            manifest_dir.join("src/dom/raw_buffer.rs"),
            manifest_dir.join("src/dom/xml_serialization.rs"),
            manifest_dir.join("src/dom/rare_extras.rs"),
            manifest_dir.join("src/dom/remove.rs"),
            manifest_dir.join("src/dom/replace.rs"),
            manifest_dir.join("src/dom/clone.rs"),
            manifest_dir.join("src/dom/rooted_nodes.rs"),
            manifest_dir.join("src/dom/slots.rs"),
            manifest_dir.join("src/css/style/sheet_owners.rs"),
            manifest_dir.join("src/dom/top_layer.rs"),
            manifest_dir.join("src/dom/id_map.rs"),
            manifest_dir.join("src/dom/selector_query.rs"),
            manifest_dir.join("src/dom/language.rs"),
            manifest_dir.join("src/dom/element_tree_positions.rs"),
            manifest_dir.join("src/dom/adopt.rs"),
            manifest_dir.join("src/dom/collection.rs"),
            manifest_dir.join("src/dom/trace.rs"),
            manifest_dir.join("src/dom/tree_version.rs"),
            manifest_dir.join("src/dom/user_select.rs"),
            manifest_dir.join("src/dom/highlight_states.rs"),
            manifest_dir.join("src/dom/box_description.rs"),
            manifest_dir.join("src/dom/weak_cells.rs"),
            manifest_dir.join("src/dom/xpath.rs"),
            manifest_dir.join("src/html/accessibility_tree.rs"),
            manifest_dir.join("src/html/accessible_name.rs"),
            manifest_dir.join("src/html/named_properties.rs"),
            manifest_dir.join("src/dom/document_load_event_delayer.rs"),
            manifest_dir.join("src/html/navigable.rs"),
            manifest_dir.join("src/html/navigable_container.rs"),
            manifest_dir.join("src/html/embed.rs"),
            manifest_dir.join("src/html/event_loop/task.rs"),
            manifest_dir.join("src/html/object.rs"),
            manifest_dir.join("src/html/iframe.rs"),
            manifest_dir.join("src/html/lazy_loading_element.rs"),
            manifest_dir.join("src/html/aria_role.rs"),
            manifest_dir.join("src/html/directionality.rs"),
            manifest_dir.join("src/html/tokenized_features.rs"),
            manifest_dir.join("src/html/button.rs"),
            manifest_dir.join("src/html/close_watcher.rs"),
            manifest_dir.join("src/html/constraint_validation.rs"),
            manifest_dir.join("src/html/html_element.rs"),
            manifest_dir.join("src/html/drag_and_drop.rs"),
            manifest_dir.join("src/html/press_targets.rs"),
            manifest_dir.join("src/html/mouse_selection.rs"),
            manifest_dir.join("src/html/key_input.rs"),
            manifest_dir.join("src/html/available_images.rs"),
            manifest_dir.join("src/html/bitmap_image.rs"),
            manifest_dir.join("src/html/decoded_image.rs"),
            manifest_dir.join("src/html/inner_text.rs"),
            manifest_dir.join("src/html/microsyntaxes.rs"),
            manifest_dir.join("src/html/text_directive.rs"),
            manifest_dir.join("src/html/custom_element_reactions.rs"),
            manifest_dir.join("src/html/custom_element_registry.rs"),
            manifest_dir.join("src/html/color_well.rs"),
            manifest_dir.join("src/html/data_list.rs"),
            manifest_dir.join("src/html/details.rs"),
            manifest_dir.join("src/html/dialog.rs"),
            manifest_dir.join("src/html/focus.rs"),
            manifest_dir.join("src/html/form_controls.rs"),
            manifest_dir.join("src/svg/focus.rs"),
            manifest_dir.join("src/svg/svg_fe_image_element.rs"),
            manifest_dir.join("src/svg/svg_image_element.rs"),
            manifest_dir.join("src/svg/use_element.rs"),
            manifest_dir.join("src/svg/referrers.rs"),
            manifest_dir.join("src/html/form.rs"),
            manifest_dir.join("src/html/form_owner.rs"),
            manifest_dir.join("src/html/frameset.rs"),
            manifest_dir.join("src/html/gauges.rs"),
            manifest_dir.join("src/html/input.rs"),
            manifest_dir.join("src/html/input_activation.rs"),
            manifest_dir.join("src/html/input_interaction.rs"),
            manifest_dir.join("src/html/input_shadow_tree.rs"),
            manifest_dir.join("src/html/input_state.rs"),
            manifest_dir.join("src/html/hyperlink.rs"),
            manifest_dir.join("src/html/inertness.rs"),
            manifest_dir.join("src/html/label.rs"),
            manifest_dir.join("src/html/marquee.rs"),
            manifest_dir.join("src/html/media.rs"),
            manifest_dir.join("src/html/media_data.rs"),
            manifest_dir.join("src/html/media_statistics.rs"),
            manifest_dir.join("src/html/script.rs"),
            manifest_dir.join("src/html/option.rs"),
            manifest_dir.join("src/html/options_collection.rs"),
            manifest_dir.join("src/html/popover.rs"),
            manifest_dir.join("src/html/canvas.rs"),
            manifest_dir.join("src/html/image.rs"),
            manifest_dir.join("src/html/image_provider.rs"),
            manifest_dir.join("src/html/link.rs"),
            manifest_dir.join("src/html/radio_button_group.rs"),
            manifest_dir.join("src/html/select.rs"),
            manifest_dir.join("src/html/select_rendering.rs"),
            manifest_dir.join("src/html/selected_content.rs"),
            manifest_dir.join("src/html/source_set.rs"),
            manifest_dir.join("src/html/style_element.rs"),
            manifest_dir.join("src/html/summary.rs"),
            manifest_dir.join("src/html/table.rs"),
            manifest_dir.join("src/html/template.rs"),
            manifest_dir.join("src/html/text_area.rs"),
            manifest_dir.join("src/html/text_control.rs"),
            manifest_dir.join("src/html/text_control_editing.rs"),
            manifest_dir.join("src/html/date_time_fields.rs"),
            manifest_dir.join("src/html/title.rs"),
            manifest_dir.join("src/translation.rs"),
            manifest_dir.join("src/mathml/mod.rs"),
            manifest_dir.join("src/selection/caret_navigation.rs"),
            manifest_dir.join("src/selection/modifier.rs"),
            manifest_dir.join("src/selection/user_selection.rs"),
            manifest_dir.join("src/editing/algorithms.rs"),
            manifest_dir.join("src/editing/command_table.rs"),
            manifest_dir.join("src/editing/commands.rs"),
            manifest_dir.join("src/editing/deletion.rs"),
            manifest_dir.join("src/editing/exec_command.rs"),
            manifest_dir.join("src/editing/formatting.rs"),
            manifest_dir.join("src/editing/history.rs"),
            manifest_dir.join("src/editing/clipboard.rs"),
            manifest_dir.join("src/editing/document_editing.rs"),
            manifest_dir.join("src/editing/spelling.rs"),
            manifest_dir.join("src/editing/writing_suggestions.rs"),
        ],
        out_dir,
        Path::new("DOM/RustFFI.h"),
    );

    // Selector matching header - namespace Web::CSS::SelectorFFI. Generate both sides of this
    // ABI from the Rust declarations so changes to layouts or signatures cannot drift silently.
    let mut selector_config = base_config.clone();
    selector_config.namespaces = Some(vec!["Web".to_string(), "CSS".to_string(), "SelectorFFI".to_string()]);
    for (rust_name, cxx_name) in [
        ("FfiStringView", "StringView"),
        ("FfiElement", "Element"),
        ("FfiElementQualifiedName", "ElementQualifiedName"),
        ("FfiInternedStringList", "InternedStringList"),
        ("FfiDomStringView", "DomStringView"),
        ("FfiDomAttribute", "DomAttribute"),
        ("FfiResolvedNamespaceType", "ResolvedNamespaceType"),
        ("FfiResolvedNamespace", "ResolvedNamespace"),
        ("FfiElementAndShadowHost", "ElementAndShadowHost"),
    ] {
        selector_config
            .export
            .rename
            .insert(rust_name.to_string(), cxx_name.to_string());
    }
    // A selector parses against a namespace context as the value parser header declares it.
    selector_config.export.rename.insert(
        "NativeNamespaceContext".to_string(),
        "Web::CSS::Parser::ValueParserFFI::NativeNamespaceContext".to_string(),
    );
    // The DOM's queries take and return nodes as the cells C++ allocates them, and hold them opaque.
    for (rust_name, cxx_name) in [("NodeCell", "Web::DOM::Node"), ("FfiQueryNode", "const void*")] {
        selector_config.export.exclude.push(rust_name.to_string());
        selector_config
            .export
            .rename
            .insert(rust_name.to_string(), cxx_name.to_string());
    }
    selector_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::Parser::ValueParserFFI { struct NativeNamespaceContext; }\nnamespace Web::DOM { class Node; }");

    generate_ffi_header(
        selector_config,
        &[
            manifest_dir.join("src/css/selector.rs"),
            manifest_dir.join("src/css/selector_parser.rs"),
            manifest_dir.join("src/css/selector_operations.rs"),
            manifest_dir.join("src/css/selector_serialization.rs"),
            manifest_dir.join("src/css/ffi_support.rs"),
        ],
        out_dir,
        Path::new("SelectorRustFFI.h"),
    );

    // Style value header - namespace Web::CSS::StyleValueFFI. The StyleValueData layout is
    // exposed so converted C++ StyleValue subclasses can read variant payloads inline without
    // an FFI call.
    let mut style_value_config = base_config.clone();
    style_value_config.namespaces = Some(vec!["Web".to_string(), "CSS".to_string(), "StyleValueFFI".to_string()]);
    // A transition step's inputs and decisions cross through the style engine's header, which names them here, and
    // the style a color resolves against crosses the layout header behind an opaque pointer.
    style_value_config.export.include = [
        "StyleValueData",
        "RetainedGridTrackEntry",
        "FfiTransitionInput",
        "FfiExistingTransition",
        "FfiTransitionAction",
        "FfiColorResolutionStyle",
        "FfiLaneTransition",
        "FfiCompositeOperation",
    ]
    .map(String::from)
    .to_vec();
    expose_compositing_types_as_cpp_types(&mut style_value_config);
    // A calculation's Typed OM reification is opaque to C++, which holds it by pointer.
    style_value_config
        .export
        .rename
        .insert("CalcReificationStorage".to_string(), "void".to_string());
    style_value_config
        .export
        .exclude
        .push("CalcReificationStorage".to_string());
    // A style value list keeps its element count in the word before its first element.
    style_value_config.export.body.insert(
        "RetainedStyleValueDataList".to_string(),
        "    size_t length() const { return pointer ? reinterpret_cast<size_t const*>(pointer)[-1] : 0; }".to_string(),
    );
    // C++ reads a boxed variant payload through the box as through a pointer.
    style_value_config.export.body.insert(
        "StyleValueBox".to_string(),
        "    T const* operator->() const { return pointer; }\n    T const& operator*() const { return *pointer; }"
            .to_string(),
    );
    // A compositor keyframe value is substituted by the document's style engine, which the document host reaches.
    declare_document_host_of_layout_header(&mut style_value_config);

    style_value_config.export.exclude.push("StringHeader".to_string());
    style_value_config.export.exclude.push("StaticCssString".to_string());
    style_value_config
        .export
        .exclude
        .push("StaticRetainedStyleValueDataList".to_string());
    style_value_config
        .export
        .exclude
        .push("StaticUnresolvedLatin1".to_string());
    style_value_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { struct StringHeader; }");

    // The effects whose descriptions and samples cross here are named by their identities.
    declare_animation_effect_id_of_animations_header(&mut style_value_config);
    generate_ffi_header(
        style_value_config,
        &[
            manifest_dir.join("src/css/style_value.rs"),
            manifest_dir.join("src/css/ffi_support.rs"),
            manifest_dir.join("src/css/css_string.rs"),
            manifest_dir.join("src/css/css_path.rs"),
            manifest_dir.join("src/css/retained_fly_string.rs"),
            manifest_dir.join("src/css/color_interpolation.rs"),
            manifest_dir.join("src/css/animation.rs"),
            manifest_dir.join("src/css/transition.rs"),
            manifest_dir.join("src/css/calc.rs"),
            manifest_dir.join("src/css/serialize.rs"),
            manifest_dir.join("src/css/color_resolution.rs"),
            manifest_dir.join("src/css/resolved_value.rs"),
            manifest_dir.join("src/css/absolutize.rs"),
            manifest_dir.join("src/css/ffi_stats.rs"),
        ],
        out_dir,
        Path::new("StyleValueRustFFI.h"),
    );

    // CSS value parser header - namespace Web::CSS::Parser::ValueParserFFI.
    let mut value_parser_config = base_config.clone();
    value_parser_config.namespaces = Some(vec![
        "Web".to_string(),
        "CSS".to_string(),
        "Parser".to_string(),
        "ValueParserFFI".to_string(),
    ]);
    value_parser_config.export.include = vec![
        "NativeCompilationPurpose".to_string(),
        "FfiParseStatus".to_string(),
        "FontFeatureValuesRuleKind".to_string(),
        "FfiValueParsingContext".to_string(),
        "FfiValueParsingContextKind".to_string(),
        "FfiUtf16View".to_string(),
        "FfiQueryHandle".to_string(),
        "FfiMediaEnvironment".to_string(),
        "MediaFeatureEnvironment".to_string(),
        "FfiViewportSize".to_string(),
        "FfiSteadyViewport".to_string(),
        "ParseContext".to_string(),
    ];
    // A tree scope's counter styles are queued on the document host, which the layout header declares.
    declare_document_host_of_layout_header(&mut value_parser_config);
    // A parse context's random function counter is the `size_t` C++ lends.
    value_parser_config
        .export
        .rename
        .insert("RandomFunctionIndex".to_string(), "size_t".to_string());
    value_parser_config
        .export
        .exclude
        .push("RandomFunctionIndex".to_string());
    // A counter style's system is read as the style value header declares it.
    value_parser_config.export.rename.insert(
        "StyleValueData".to_string(),
        "Web::CSS::StyleValueFFI::StyleValueData".to_string(),
    );
    value_parser_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { union StyleValueData; }");
    // C++ reads only the engine state that starts a native sheet, through the DOM header.
    value_parser_config.export.exclude.push("NativeStyleSheet".to_string());
    value_parser_config
        .export
        .exclude
        .push("DeclarationBlockHeader".to_string());
    value_parser_config
        .export
        .include
        .push("NativeStyleSheetMediaEvaluation".to_string());
    value_parser_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str(
            "\nnamespace Web::CSS::Parser::ValueParserFFI { struct NativeStyleSheet; struct DeclarationBlockHeader; }",
        );

    generate_ffi_header(
        value_parser_config,
        &[
            manifest_dir.join("src/css/parser/value_parser.rs"),
            manifest_dir.join("src/css/parser/syntax.rs"),
            manifest_dir.join("src/css/parser/syntax_parser.rs"),
            manifest_dir.join("src/css/parser/descriptor_parser.rs"),
            manifest_dir.join("src/css/parser/query_parser.rs"),
            manifest_dir.join("src/css/declaration_block.rs"),
            manifest_dir.join("src/css/descriptor_block.rs"),
            manifest_dir.join("src/css/layer_names.rs"),
            manifest_dir.join("src/css/container_conditions.rs"),
            manifest_dir.join("src/css/font_feature_values.rs"),
            manifest_dir.join("src/css/keyframes.rs"),
            manifest_dir.join("src/css/style_rule.rs"),
            manifest_dir.join("src/css/scope_selectors.rs"),
            manifest_dir.join("src/css/media_list.rs"),
            manifest_dir.join("src/css/media_features.rs"),
            manifest_dir.join("src/css/inline_style_blocks.rs"),
            manifest_dir.join("src/css/counter_representation.rs"),
            manifest_dir.join("src/css/counter_style.rs"),
            manifest_dir.join("src/css/namespace_rule.rs"),
            manifest_dir.join("src/css/property_rule.rs"),
            manifest_dir.join("src/css/function_signature.rs"),
            manifest_dir.join("src/css/import_rule.rs"),
            manifest_dir.join("src/css/rule.rs"),
            manifest_dir.join("src/css/rule/read.rs"),
            manifest_dir.join("src/css/rule/function.rs"),
            manifest_dir.join("src/css/rule/compilation.rs"),
            manifest_dir.join("src/css/rule/compilation/publication.rs"),
            manifest_dir.join("src/css/style_sheet.rs"),
            manifest_dir.join("src/css/style/shared_sheets.rs"),
            manifest_dir.join("src/css/static_data.rs"),
            manifest_dir.join("src/css/ffi_support.rs"),
        ],
        out_dir,
        Path::new("ValueParserRustFFI.h"),
    );

    // StyleEngine header - namespace Web::CSS::StyleEngineFFI. The flat input transaction and the
    // engine lifecycle entry points; no string or owning pointer appears in this ABI.
    let mut style_engine_config = base_config.clone();
    style_engine_config.namespaces = Some(vec!["Web".to_string(), "CSS".to_string(), "StyleEngineFFI".to_string()]);
    style_engine_config.export.include = vec![
        // Taken only by an entry of the boundary table, which cbindgen does not see.
        // Named by no exported signature: a replaced content input crosses as its raw values.
        "FfiReplacedContentInputKind".to_string(),
        "FfiReplacedContentInputPresent".to_string(),
        "FfiStyleInvalidationField".to_string(),
        "FfiNodeRecordReads".to_string(),
        "FfiStyleSheetResourceContextEntry".to_string(),
        "FfiCustomFunctionEntry".to_string(),
        // Record demands cross as their raw values, as rustc assumes a narrower parameter arrives zero-extended.
        "FfiRecordDemand".to_string(),
        "FfiPseudoElementRecordDemand".to_string(),
        "FfiDemandedPseudoElement".to_string(),
    ];
    // A published effect's composite operation is the one the animation sampler composes with.
    style_engine_config.export.rename.insert(
        "FfiCompositeOperation".to_string(),
        "Web::CSS::StyleValueFFI::FfiCompositeOperation".to_string(),
    );
    // A published effect's default easing is described as the compositing header describes one.
    style_engine_config
        .export
        .exclude
        .push("FfiEasingDescriptor".to_string());
    style_engine_config.export.rename.insert(
        "FfiEasingDescriptor".to_string(),
        "Compositing::RustFFI::FfiEasingDescriptor".to_string(),
    );
    // A transition step's decision is asked of the engine in the style value header's terms.
    for name in ["FfiTransitionInput", "FfiTransitionAction", "FfiLaneTransition"] {
        style_engine_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::StyleValueFFI::{name}"));
    }
    style_engine_config.after_includes = Some(
        "namespace Web::CSS::StyleValueFFI { enum class FfiCompositeOperation : uint8_t; enum class FfiTransitionActionKind : uint8_t; struct FfiTransitionInput; struct FfiTransitionAction; struct FfiLaneTransition; }"
            .to_string(),
    );
    // The host queues the engine's changes on the document host, which the layout header declares.
    declare_document_host_of_layout_header(&mut style_engine_config);
    // A style update flies only where nothing blocks it, which the layout header names as it does for a recording.
    style_engine_config.export.rename.insert(
        "FfiFlightBlocker".to_string(),
        "Web::Layout::RustFFI::FfiFlightBlocker".to_string(),
    );
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Layout::RustFFI { enum class FfiFlightBlocker : uint8_t; }");

    // The host's objects a style reaction is applied through cross as the host's own types, except an element a struct
    // holds, which crosses opaque. A box kind crosses as the byte of the host's own enum.
    for (name, cpp_name) in [
        ("ElementBoxKind", "uint8_t"),
        // A node whose state an entry reads in place crosses as the cell C++ allocates it, except in a struct, where it
        // crosses opaque, and a string the host lends as itself.
        ("NodeCell", "Web::DOM::Node"),
        ("NodeRef", "GC::Ref<Web::DOM::Node>"),
        ("RawNullableNodeRef", "Web::DOM::Node*"),
        ("FlyStringField", "AK::Utf16FlyString"),
        ("Utf16FlyString", "AK::Utf16FlyString"),
        ("StringField", "AK::Utf16String"),
        ("HostElement", "Web::DOM::Element"),
        ("HostElementPtr", "void*"),
        ("HostStyleReactionApplication", "Web::CSS::StyleReactionApplication"),
    ] {
        style_engine_config.export.exclude.push(name.to_string());
        style_engine_config
            .export
            .rename
            .insert(name.to_string(), cpp_name.to_string());
    }
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace GC { template<class T> class Ref; }\nnamespace Web::DOM { class Element; class Node; }\nnamespace Web::CSS { struct StyleReactionApplication; }");
    // The native sheets, rules and declaration blocks the host publishes are named as the value parser header declares
    // them.
    for name in [
        "DeclarationBlock",
        "NativeRule",
        "NativeStyleSheet",
        "NativeStyleSheetMediaEvaluation",
        "FfiMediaEnvironment",
    ] {
        style_engine_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::Parser::ValueParserFFI::{name}"));
    }
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str(
            "\nnamespace Web::CSS::Parser::ValueParserFFI { struct DeclarationBlock; struct NativeRule; struct NativeStyleSheet; struct NativeStyleSheetMediaEvaluation; struct FfiMediaEnvironment; }",
        );

    // An element's style record and the sizer of a memory report are opaque to C++, which holds each by pointer, and so
    // is an element's animation overlay, which crosses as the computed values header declares it.
    // So is the working set an overlay is sampled in, which publishes against the document's color scheme input.
    for name in ["AnimatedOverlay", "AnimationWorkingSet", "FfiEffectiveColorSchemeInput"] {
        style_engine_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::ComputedValuesFFI::{name}"));
    }
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str(
            "\nnamespace Web::CSS::StyleEngineFFI { struct Record; struct HeapSizer; }\nnamespace Web::CSS::ComputedValuesFFI { struct AnimatedOverlay; struct AnimationWorkingSet; struct FfiEffectiveColorSchemeInput; }",
        );
    // A list style type is read as the style value header declares it.
    style_engine_config.export.rename.insert(
        "StyleValueData".to_string(),
        "Web::CSS::StyleValueFFI::StyleValueData".to_string(),
    );
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { union StyleValueData; }");
    // So are the groups of a record, which a view of one names.
    declare_style_record_groups_of_computed_values_header(&mut style_engine_config);

    // The effects whose descriptions and samples cross here are named by their identities.
    declare_animation_effect_id_of_animations_header(&mut style_engine_config);
    generate_ffi_header(
        style_engine_config,
        &[
            manifest_dir.join("src/css/style/bridge.rs"),
            manifest_dir.join("src/css/style/bridge/animations.rs"),
            manifest_dir.join("src/css/style/bridge/container_effects.rs"),
            manifest_dir.join("src/css/style/bridge/native_rules.rs"),
            manifest_dir.join("src/css/style/bridge/records.rs"),
            manifest_dir.join("src/css/style/identities.rs"),
            manifest_dir.join("src/css/style/engine_calls.rs"),
            manifest_dir.join("src/css/style/font_computer.rs"),
            manifest_dir.join("src/css/style/dom_inputs.rs"),
            manifest_dir.join("src/css/style/style_nodes.rs"),
            manifest_dir.join("src/css/style/arrivals.rs"),
            manifest_dir.join("src/css/style/arrival_walk.rs"),
            manifest_dir.join("src/css/style/departure_walk.rs"),
            manifest_dir.join("src/css/style/element_facts.rs"),
            manifest_dir.join("src/css/style/element_parts.rs"),
            manifest_dir.join("src/css/style/language_inputs.rs"),
            manifest_dir.join("src/css/style/host_atoms.rs"),
            manifest_dir.join("src/css/style/reaction_application.rs"),
            manifest_dir.join("src/css/style/pipeline/install.rs"),
            manifest_dir.join("src/css/style/pipeline/main_effects.rs"),
            manifest_dir.join("src/css/style/pipeline/matched_rules.rs"),
            manifest_dir.join("src/css/style/rule_cache.rs"),
            manifest_dir.join("src/css/style/rule_writes.rs"),
            manifest_dir.join("src/css/style/non_author_sheets.rs"),
            manifest_dir.join("src/css/style/scope_sheets.rs"),
            manifest_dir.join("src/css/style/sheet_input.rs"),
            manifest_dir.join("src/css/style/computed_style_read.rs"),
            manifest_dir.join("src/css/style/style_job.rs"),
            manifest_dir.join("src/css/ffi_support.rs"),
            manifest_dir.join("src/css/style/hover_lane.rs"),
            manifest_dir.join("src/css/element_states.rs"),
            manifest_dir.join("src/css/state_invalidation.rs"),
            manifest_dir.join("src/platform/font_plugin.rs"),
            out_dir.join("ffi_state_fact_generated.rs"),
        ],
        out_dir,
        Path::new("StyleEngineRustFFI.h"),
    );

    // Computed values header - namespace Web::CSS::ComputedValuesFFI. Exposes the style group
    // vtable and lifecycle functions; the reference count header layout is documented in
    // computed_values.rs and mirrored by StyleStructRef.
    let mut computed_values_config = base_config.clone();
    computed_values_config.namespaces = Some(vec![
        "Web".to_string(),
        "CSS".to_string(),
        "ComputedValuesFFI".to_string(),
    ]);
    computed_values_config.export.include = vec![
        "BoxValues".to_string(),
        "ComputedVerticalAlign".to_string(),
        "GridValues".to_string(),
        "GENERATED_CONTENT_DEFINES_LIST_ITEM_COUNTER".to_string(),
        "GENERATED_CONTENT_SHOWS_LIST_ITEM_COUNTER".to_string(),
        "GRID_NO_INDEX".to_string(),
        "ComputedGridTrackEntryKind".to_string(),
        "ComputedGridPlacementKind".to_string(),
        "CascadeOrigin".to_string(),
        "TransformValues".to_string(),
        "EffectsValues".to_string(),
        "ComputedColorOrAuto".to_string(),
        "ComputedCursor".to_string(),
        "RetainedComputedCursorList".to_string(),
        "ComputedScrollbarColor".to_string(),
        "InheritedUIValues".to_string(),
        "ComputedSvgPaint".to_string(),
        "ComputedSvgDash".to_string(),
        "RetainedComputedSvgDashList".to_string(),
        "InheritedSVGValues".to_string(),
        "ComputedTextIndent".to_string(),
        "ComputedTextUnderlinePosition".to_string(),
        "ComputedTextUnderlineOffset".to_string(),
        "InheritedTextValues".to_string(),
        "InheritedListTableValues".to_string(),
        "InheritedBits".to_string(),
        "ResetBits".to_string(),
        "InheritedSetValues".to_string(),
        "SizingValues".to_string(),
        "AlignmentValues".to_string(),
        "SVGResetValues".to_string(),
        "SurroundValues".to_string(),
        "BorderLayoutFacts".to_string(),
        "AnimationValues".to_string(),
        "MaskValues".to_string(),
        "BackgroundValues".to_string(),
        "BorderValues".to_string(),
        "ContentValues".to_string(),
        "ComputedOverflowClipMarginSide".to_string(),
        "ComputedOverflowClipMargin".to_string(),
        "MiscLayoutValues".to_string(),
        "MiscInteractionValues".to_string(),
        "FontValues".to_string(),
        "FrozenFontListRef".to_string(),
        "FfiFontGroupBuildInputs".to_string(),
        "TextResetValues".to_string(),
        "AnchorValues".to_string(),
        "FfiEffectiveLonghandValue".to_string(),
        "FfiUtf16View".to_string(),
        "EFFECTIVE_LONGHAND_SOURCE_TABLE".to_string(),
        "EFFECTIVE_LONGHAND_SOURCE_OVERLAY".to_string(),
        "EFFECTIVE_LONGHAND_SOURCE_SPECIFIED".to_string(),
    ];
    expose_css_pixel_types_as_web_types(&mut computed_values_config);
    // An effect the host samples carries its easing as the compositing crate describes one.
    expose_compositing_types_as_cpp_types(&mut computed_values_config);
    // The custom property registry and stores and a sample's animated custom properties are opaque to C++, which holds
    // each by pointer.
    for name in ["CustomPropertyRegistry", "CustomPropertyStore"] {
        computed_values_config
            .export
            .rename
            .insert(name.to_string(), "void".to_string());
        computed_values_config.export.exclude.push(name.to_string());
    }
    // The style record a computed value is read from, and the view of one a working set is created over, are the style
    // engine header's.
    for name in ["Record", "FfiStyleRecordView"] {
        computed_values_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::StyleEngineFFI::{name}"));
    }
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleEngineFFI { struct Record; struct FfiStyleRecordView; }");
    computed_values_config.export.rename.insert(
        "DeclarationBlockHeader".to_string(),
        "Web::CSS::Parser::ValueParserFFI::DeclarationBlockHeader".to_string(),
    );
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::Parser::ValueParserFFI { struct DeclarationBlockHeader; }");
    // The computations C++ hands a style value take the value as the style value header declares it.
    computed_values_config.export.rename.insert(
        "StyleValueData".to_string(),
        "Web::CSS::StyleValueFFI::StyleValueData".to_string(),
    );
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { union StyleValueData; }");
    // So do the names it hands out as CSS strings.
    computed_values_config.export.rename.insert(
        "CssString".to_string(),
        "Web::CSS::StyleValueFFI::CssString".to_string(),
    );
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { struct CssString; }");
    // An animation sample and plan read the document's style engine, which the document host reaches.
    declare_document_host_of_layout_header(&mut computed_values_config);
    // The effects the host samples, and the animations of the element they belong to, are as the animations header
    // describes them.
    for name in ["FfiSampledEffect", "ElementAnimations"] {
        computed_values_config.export.exclude.push(name.to_string());
        computed_values_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::Animations::RustFFI::{name}"));
    }
    computed_values_config
        .includes
        .push("LibWeb/Animations/RustFFI.h".to_string());

    computed_values_config.export.rename.insert(
        "FfiAnimationEffectDescriptions".to_string(),
        "Web::CSS::StyleEngineFFI::FfiAnimationEffectDescriptions".to_string(),
    );
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleEngineFFI { struct FfiAnimationEffectDescriptions; }");

    // LibGfx describes the font cascade that a style holds.
    computed_values_config.export.rename.insert(
        "FrozenFontListRef".to_string(),
        "Gfx::FFI::FrozenFontListRef".to_string(),
    );
    computed_values_config.includes.push("LibGfx/RustFFI.h".to_string());

    // The effects whose descriptions and samples cross here are named by their identities.
    declare_animation_effect_id_of_animations_header(&mut computed_values_config);
    generate_ffi_header(
        computed_values_config,
        &[
            manifest_dir.join("src/css/computed_values.rs"),
            manifest_dir.join("src/css/property_metadata.rs"),
            manifest_dir.join("src/css/style_compute.rs"),
            manifest_dir.join("src/css/style_compute/adjustments.rs"),
            manifest_dir.join("src/css/style_compute/working_set.rs"),
            manifest_dir.join("src/css/display.rs"),
            manifest_dir.join("src/css/computed_value_types.rs"),
            manifest_dir.join("src/css/retained_fly_string.rs"),
            manifest_dir.join("src/css/animated_overlay.rs"),
            manifest_dir.join("src/css/cascaded_properties.rs"),
            manifest_dir.join("src/css/computed_longhand_table.rs"),
            manifest_dir.join("src/css/custom_properties.rs"),
            manifest_dir.join("src/css/ffi_support.rs"),
            manifest_dir.join("src/css/table_group_builder.rs"),
        ],
        out_dir,
        Path::new("ComputedValuesRustFFI.h"),
    );

    // Encoding-detection header - namespace Web::HTML::Parser.
    let mut html_config = base_config.clone();
    html_config.namespaces = Some(vec!["Web".to_string(), "HTML".to_string(), "Parser".to_string()]);
    html_config.export.include = ["rust_html_run_prescan_byte_stream_algorithm"]
        .map(String::from)
        .to_vec();

    generate_ffi_header(
        html_config,
        &[manifest_dir.join("src/encoding_detection.rs")],
        out_dir,
        Path::new("HTML/Parser/RustFFI.h"),
    );

    // Layout tree-builder header - namespace Web::Layout::RustFFI. The C++ layout tree
    // wrappers drive the node arena through slot ids.
    let mut tree_builder_config = base_config.clone();
    tree_builder_config.namespaces = Some(vec!["Web".to_string(), "Layout".to_string(), "RustFFI".to_string()]);
    tree_builder_config.export.include = vec![
        "DomPaintFact".to_string(),
        "FfiGeneratedImage".to_string(),
        "FfiNodeIdentity".to_string(),
        "FfiPseudoElement".to_string(),
        "FfiStylePayloads".to_string(),
        "FfiUtf16View".to_string(),
        // Lent and handed back through the layout header, which builds on this one.
        "ArcRef".to_string(),
        "OwnedArc".to_string(),
        "OwnedBox".to_string(),
        "NodeFlag".to_string(),
        "NodeKind".to_string(),
    ];
    tree_builder_config.export.exclude = vec!["ladybird_layout_node_shell_destroy".to_string()];
    // The groups of a style record are opaque to C++, which holds them by pointer.
    declare_style_record_groups_of_computed_values_header(&mut tree_builder_config);
    expose_css_pixel_types_as_web_types(&mut tree_builder_config);
    expose_compositing_types_as_cpp_types(&mut tree_builder_config);
    generate_ffi_header(
        tree_builder_config,
        &[
            manifest_dir.join("src/layout/layout_node_arena.rs"),
            manifest_dir.join("src/layout/layout_node_arena/main_thread_entries.rs"),
            manifest_dir.join("src/layout/shell_reads.rs"),
            manifest_dir.join("src/layout/trace.rs"),
            manifest_dir.join("src/layout/memory_report.rs"),
            manifest_dir.join("src/layout/rendered_text.rs"),
            manifest_dir.join("src/layout/text_queries.rs"),
            manifest_dir.join("src/css/ffi_support.rs"),
            manifest_dir.join("src/layout/node_data.rs"),
            manifest_dir.join("src/layout/partial_relayout.rs"),
            manifest_dir.join("src/layout/tree_builder.rs"),
            manifest_dir.join("src/layout/tree_update_marks.rs"),
            manifest_dir.join("src/render_state.rs"),
            manifest_dir.join("src/render_state/devtools.rs"),
            manifest_dir.join("src/render_state/document_host.rs"),
            manifest_dir.join("src/render_state/wait.rs"),
            manifest_dir.join("src/stage_thread.rs"),
        ],
        out_dir,
        Path::new("Layout/TreeBuilderRustFFI.h"),
    );

    // The Web Animations timing model - namespace Web::Animations::RustFFI. An easing descriptor is the compositing
    // header's.
    let mut animations_config = base_config.clone();
    animations_config.namespaces = Some(vec!["Web".to_string(), "Animations".to_string(), "RustFFI".to_string()]);
    animations_config.export.exclude.push("FfiEasingDescriptor".to_string());
    animations_config.export.rename.insert(
        "FfiEasingDescriptor".to_string(),
        "Compositing::RustFFI::FfiEasingDescriptor".to_string(),
    );
    animations_config.includes.push("LibCompositing/RustFFI.h".to_string());
    // A keyframe set notes the attributes its values read through the document's host, and a scroll timeline measures
    // the boxes it follows there.
    declare_document_host_of_layout_header(&mut animations_config);
    // A compositor animation update maps paint through the viewport the layout header describes.
    expose_css_pixel_types_as_web_types(&mut animations_config);
    animations_config.export.exclude.push("FfiViewportMapping".to_string());
    animations_config.export.rename.insert(
        "FfiViewportMapping".to_string(),
        "Web::Layout::RustFFI::FfiViewportMapping".to_string(),
    );
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Layout::RustFFI { struct FfiViewportMapping; }");
    animations_config.export.exclude.push("NodeSlotId".to_string());
    animations_config
        .export
        .rename
        .insert("NodeSlotId".to_string(), "Compositing::RustFFI::NodeSlotId".to_string());
    // An effect's composite operation is the style value header's.
    animations_config
        .export
        .exclude
        .push("FfiCompositeOperation".to_string());
    animations_config.export.rename.insert(
        "FfiCompositeOperation".to_string(),
        "Web::CSS::StyleValueFFI::FfiCompositeOperation".to_string(),
    );
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { enum class FfiCompositeOperation : uint8_t; }");
    // The definition a style computation applies to a CSS animation is the computed values header's.
    animations_config
        .export
        .exclude
        .push("FfiComputedAnimation".to_string());
    animations_config.export.rename.insert(
        "FfiComputedAnimation".to_string(),
        "Web::CSS::ComputedValuesFFI::FfiComputedAnimation".to_string(),
    );
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::ComputedValuesFFI { struct FfiComputedAnimation; }");
    // A transition the hover of a clock lane leaves running, and one a style change event reads, are the style value
    // header's.
    for name in ["FfiLaneTransition", "FfiExistingTransition"] {
        animations_config.export.exclude.push(name.to_string());
        animations_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::StyleValueFFI::{name}"));
        animations_config
            .after_includes
            .get_or_insert_with(String::new)
            .push_str(&format!("\nnamespace Web::CSS::StyleValueFFI {{ struct {name}; }}"));
    }
    // What an effect built for the compositor is opaque to C++, which hands it to the layout header's functions.
    animations_config
        .export
        .exclude
        .push("CompositorAnimationEffectState".to_string());
    animations_config
        .export
        .rename
        .insert("CompositorAnimationEffectState".to_string(), "void".to_string());
    // The view of a `@keyframes` rule a keyframe set is made from is the value parser header's.
    animations_config.export.rename.insert(
        "NativeRuleView".to_string(),
        "Web::CSS::Parser::ValueParserFFI::NativeRuleView".to_string(),
    );
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::Parser::ValueParserFFI { struct NativeRuleView; }");
    // The host defines what the timeline records ask of documents, which the tests stub.
    animations_config
        .export
        .exclude
        .push("ladybird_animations_document_is_active".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_target_facts".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_note_rendering_trace_event".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_compute_css_keyframe_values".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_effective_zoom_of_target".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_set_needs_animated_style_update".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_perform_host_effect".to_string());
    // The host defines what the timelines associated with a document ask of it.
    for name in [
        "web_animation_document_animations",
        "web_animation_document_clock",
        "web_animation_find_scroll_timeline_boxes",
        "web_animation_scroll_timeline_source",
    ] {
        animations_config.export.exclude.push(name.to_string());
    }
    // The timing the host publishes of an effect it samples, an effect it samples, and the source of a scroll timeline
    // the host is asked about, which no function here takes.
    animations_config.export.include.extend(
        [
            "EffectTimingSnapshot",
            "FfiSampledEffect",
            "FfiTargetFacts",
            "FfiScrollTimelineSource",
            "FfiDocumentClock",
            "FfiScrollTimelineBoxes",
        ]
        .map(String::from),
    );
    let animation_timing_dir = manifest_dir.join("../../LibCompositing/Rust/src/animation_timing");
    rerun_if_changed_recursively(&animation_timing_dir);
    generate_ffi_header(
        animations_config,
        &[
            animation_timing_dir.join("time_value.rs"),
            animation_timing_dir.join("effect_timing.rs"),
            animation_timing_dir.join("playback.rs"),
            manifest_dir.join("src/animations/animation.rs"),
            manifest_dir.join("src/animations/effect.rs"),
            manifest_dir.join("src/animations/compositor_update.rs"),
            manifest_dir.join("src/animations/document_animations.rs"),
            manifest_dir.join("src/animations/element_animations.rs"),
            manifest_dir.join("src/animations/ffi.rs"),
            manifest_dir.join("src/animations/host_effects.rs"),
            manifest_dir.join("src/animations/host_timing.rs"),
            manifest_dir.join("src/animations/css_events.rs"),
            manifest_dir.join("src/animations/keyframes.rs"),
            manifest_dir.join("src/animations/pending_animation_events.rs"),
            manifest_dir.join("src/animations/rendering_update.rs"),
            manifest_dir.join("src/animations/snapshot.rs"),
            manifest_dir.join("src/animations/throttling.rs"),
            manifest_dir.join("src/animations/timeline.rs"),
            manifest_dir.join("src/animations/timeline_host.rs"),
            manifest_dir.join("src/animations/transitions.rs"),
            manifest_dir.join("src/css/ffi_support.rs"),
        ],
        out_dir,
        Path::new("Animations/RustFFI.h"),
    );

    // The lanes of the render clock - namespace Web::Compositor::RustFFI, layered on the layout header for the ticks
    // the lanes hand on.
    let mut render_clock_config = base_config.clone();
    render_clock_config.namespaces = Some(vec!["Web".to_string(), "Compositor".to_string(), "RustFFI".to_string()]);
    for (rust_name, cpp_name) in [
        ("ArcRef", "Web::Layout::RustFFI::ArcRef"),
        ("ClockTicks", "Web::Layout::RustFFI::ClockTicks"),
        ("FfiThreadSafeMessagePoster", "IPC::FfiThreadSafeMessagePoster"),
        ("RawMessage", "IPC::FfiRawMessage"),
    ] {
        render_clock_config
            .export
            .rename
            .insert(rust_name.to_string(), cpp_name.to_string());
    }
    render_clock_config.includes.extend(
        [
            "LibIPC/RawMessage.h",
            "LibIPC/ThreadSafeMessagePoster.h",
            "LibWeb/Layout/LayoutRustFFI.h",
        ]
        .map(String::from),
    );
    generate_ffi_header(
        render_clock_config,
        &[manifest_dir.join("src/render_state/clock/render_clock.rs")],
        out_dir,
        Path::new("Compositor/RenderClockRustFFI.h"),
    );

    // Layout engine header - namespace Web::Layout::RustFFI, layered on the tree-builder
    // header.
    let mut layout_config = base_config;
    layout_config.namespaces = Some(vec!["Web".to_string(), "Layout".to_string(), "RustFFI".to_string()]);
    layout_config.export.exclude = vec![
        "rust_calc_root_from_calculated".to_string(),
        "rust_calc_external_resolutions".to_string(),
        "rust_calc_external_resolutions_release".to_string(),
    ];
    expose_css_pixel_types_as_web_types(&mut layout_config);
    expose_shared_abi_types_as_cpp_types(&mut layout_config);
    expose_compositing_types_as_cpp_types(&mut layout_config);
    layout_config
        .includes
        .push("LibWeb/Layout/TreeBuilderRustFFI.h".to_string());
    // Rust posts to the compositor through a poster C++ made.
    layout_config
        .export
        .exclude
        .push("FfiThreadSafeMessagePoster".to_string());
    layout_config.export.rename.insert(
        "FfiThreadSafeMessagePoster".to_string(),
        "IPC::FfiThreadSafeMessagePoster".to_string(),
    );
    layout_config
        .includes
        .push("LibIPC/ThreadSafeMessagePoster.h".to_string());
    // Rust sends synchronous requests to the compositor through the connection C++ made.
    layout_config.export.exclude.push("FfiConnection".to_string());
    layout_config
        .export
        .rename
        .insert("FfiConnection".to_string(), "IPC::FfiConnection".to_string());
    layout_config.includes.push("LibIPC/FfiConnection.h".to_string());
    // A compositor animation carries its effect's timing as the animations header describes it.
    layout_config.export.exclude.push("AnimationEffectTiming".to_string());
    layout_config.export.rename.insert(
        "AnimationEffectTiming".to_string(),
        "Web::Animations::RustFFI::AnimationEffectTiming".to_string(),
    );
    layout_config.includes.push("LibWeb/Animations/RustFFI.h".to_string());
    // The render clock's plan takes the scroll timelines it follows as the animations header declares them.
    layout_config.export.exclude.push("TimelineCell".to_string());
    layout_config.export.rename.insert(
        "TimelineCell".to_string(),
        "Web::Animations::RustFFI::TimelineCell".to_string(),
    );
    // A compositor animation effect state is opaque to C++, which holds it by pointer, and so is the paint server an
    // SVG paint resource callback fills.
    for name in ["CompositorAnimationEffectState", "PublishedSvgPaintServer"] {
        layout_config.export.rename.insert(name.to_string(), "void".to_string());
        layout_config.export.exclude.push(name.to_string());
    }
    // The host fills in a compositor animation request, and the host its keyframes resolve with, as the animation
    // records ask it to, which no function here takes.
    layout_config
        .export
        .include
        .extend(["FfiCompositorAnimationRequest", "FfiCompositorAnimationHost"].map(String::from));
    // Resnap selection reads the focused node and the targeted element, which C++ hands over as the cells it
    // allocates.
    layout_config.export.exclude.push("NodeCell".to_string());
    layout_config
        .export
        .rename
        .insert("NodeCell".to_string(), "Web::DOM::Node".to_string());
    // A recording reads the ranges of the document's text fragment directives, which C++ hands over as their cells.
    layout_config.export.exclude.push("RangeCell".to_string());
    layout_config
        .export
        .rename
        .insert("RangeCell".to_string(), "Web::DOM::AbstractRange".to_string());
    layout_config.export.exclude.push("RangeRef".to_string());
    layout_config
        .export
        .rename
        .insert("RangeRef".to_string(), "GC::Ref<Web::DOM::Range>".to_string());
    // A shape element whose geometry the DOM measures crosses as the cell C++ allocates it.
    layout_config.includes.push("LibGC/Ptr.h".to_string());
    layout_config.export.exclude.push("NodeRef".to_string());
    layout_config
        .export
        .rename
        .insert("NodeRef".to_string(), "GC::Ref<Web::DOM::Node>".to_string());
    layout_config.export.exclude.push("RawNodeRef".to_string());
    layout_config
        .export
        .rename
        .insert("RawNodeRef".to_string(), "Web::DOM::Node*".to_string());
    layout_config.export.exclude.push("NullableNodeRef".to_string());
    layout_config
        .export
        .rename
        .insert("NullableNodeRef".to_string(), "GC::Ptr<Web::DOM::Node>".to_string());
    // The line content of a text geometry source is opaque to C++, which holds it by pointer.
    layout_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Layout::RustFFI { struct InlineContent; }");
    // The effects whose descriptions and samples cross here are named by their identities.
    declare_animation_effect_id_of_animations_header(&mut layout_config);
    // The style an SVG element held before its references are published is named by its groups.
    declare_style_record_groups_of_computed_values_header(&mut layout_config);
    generate_ffi_header(
        layout_config,
        &[
            manifest_dir.join("src/layout/used_values.rs"),
            manifest_dir.join("src/layout/commit.rs"),
            manifest_dir.join("src/layout/geometry.rs"),
            manifest_dir.join("src/layout/style_values.rs"),
            manifest_dir.join("src/layout/node_facts.rs"),
            manifest_dir.join("src/css/computed_value_types.rs"),
            manifest_dir.join("src/css/display.rs"),
            manifest_dir.join("src/layout/formatting_context.rs"),
            manifest_dir.join("src/layout/layout_changes.rs"),
            manifest_dir.join("src/layout/generated_image.rs"),
            manifest_dir.join("src/layout/style_images.rs"),
            manifest_dir.join("src/layout/paint_timing.rs"),
            manifest_dir.join("src/layout/viewport_propagation.rs"),
            manifest_dir.join("src/layout/update_layout.rs"),
            manifest_dir.join("src/layout/update_layout/main_thread_entries.rs"),
            manifest_dir.join("src/layout/flex_formatting_context.rs"),
            manifest_dir.join("src/layout/grid_formatting_context.rs"),
            manifest_dir.join("src/layout/svg_formatting_context.rs"),
            manifest_dir.join("src/layout/math_formatting_context.rs"),
            manifest_dir.join("src/layout/table_formatting_context.rs"),
            manifest_dir.join("src/layout/inline_formatting_context.rs"),
            manifest_dir.join("src/layout/inline_level_iterator.rs"),
            manifest_dir.join("src/layout/line_builder.rs"),
            manifest_dir.join("src/layout/line_box.rs"),
            manifest_dir.join("src/layout/line_box_fragment.rs"),
            manifest_dir.join("src/painting/paintable_data.rs"),
            manifest_dir.join("src/painting/host/mod.rs"),
            manifest_dir.join("src/painting/host/visual_context.rs"),
            manifest_dir.join("src/painting/host/hit_test.rs"),
            manifest_dir.join("src/painting/host/paint.rs"),
            manifest_dir.join("src/painting/display_list/dump.rs"),
            manifest_dir.join("src/painting/stacking_context/dump.rs"),
            manifest_dir.join("src/painting/layout_tree_dump.rs"),
            manifest_dir.join("src/painting/ffi.rs"),
            manifest_dir.join("src/painting/viewport_mapping.rs"),
            manifest_dir.join("src/render_state/clock.rs"),
            manifest_dir.join("src/render_state/clock/hover.rs"),
            manifest_dir.join("src/layout/script_entries.rs"),
            manifest_dir.join("src/layout/query/inline_cursor.rs"),
            manifest_dir.join("src/painting/paint_changes.rs"),
            manifest_dir.join("src/painting/ffi/main_thread_entries.rs"),
            manifest_dir.join("src/painting/paint_passes.rs"),
            manifest_dir.join("src/painting/presentation.rs"),
            manifest_dir.join("src/painting/vector_image_cache.rs"),
            manifest_dir.join("src/painting/recorded_scrolling.rs"),
            manifest_dir.join("src/painting/rasterize.rs"),
            manifest_dir.join("src/svg/filter.rs"),
            manifest_dir.join("src/svg/geometry.rs"),
            manifest_dir.join("src/svg/animation.rs"),
            manifest_dir.join("src/dom/svg_geometry_element.rs"),
            manifest_dir.join("src/dom/svg_graphics_element.rs"),
            manifest_dir.join("src/svg/paint_servers.rs"),
            manifest_dir.join("src/svg/resources.rs"),
            manifest_dir.join("src/svg/style_references.rs"),
            manifest_dir.join("src/svg/view_box.rs"),
            manifest_dir.join("src/svg/svg_svg_element.rs"),
        ],
        out_dir,
        Path::new("Layout/LayoutRustFFI.h"),
    );

    Ok(())
}
