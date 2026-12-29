/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::fmt::Write;
use std::path::{Path, PathBuf};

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
    let math_functions_path = manifest_dir.join("../../MathFunctions.json");
    println!("cargo:rerun-if-changed={}", math_functions_path.display());

    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&math_functions_path)?)?;
    let functions = value
        .as_object()
        .ok_or("MathFunctions.json does not contain a JSON object")?;
    let mut output = String::from(
        "// This file is generated from CSS/MathFunctions.json.\n\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n\
         pub enum MathFunction {\n\
             Calc,\n",
    );
    for name in functions.keys() {
        writeln!(output, "    {},", title_casify(name))?;
    }
    output.push_str("}\n\npub fn math_function_from_name(name: &[u16]) -> Option<MathFunction> {\n");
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
    let media_features_path = manifest_dir.join("../../MediaFeatures.json");
    println!("cargo:rerun-if-changed={}", media_features_path.display());

    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&media_features_path)?)?;
    let features = value
        .as_object()
        .ok_or("MediaFeatures.json does not contain a JSON object")?;
    let mut output = String::from(
        "// This file is generated from CSS/MediaFeatures.json.\n\n\
         pub const MEDIA_FEATURE_VALUE_BOOLEAN: u8 = 1 << 0;\n\
         pub const MEDIA_FEATURE_VALUE_INTEGER: u8 = 1 << 1;\n\
         pub const MEDIA_FEATURE_VALUE_LENGTH: u8 = 1 << 2;\n\
         pub const MEDIA_FEATURE_VALUE_RATIO: u8 = 1 << 3;\n\
         pub const MEDIA_FEATURE_VALUE_RESOLUTION: u8 = 1 << 4;\n\
         pub const MEDIA_FEATURE_VALUE_NUMBER: u8 = 1 << 5;\n\n\
         pub struct MediaFeatureMetadata {\n\
             pub name: &'static str,\n\
             pub allows_range: bool,\n\
             pub accepted_value_types: u8,\n\
             pub accepted_keywords: &'static [u16],\n\
             pub false_keywords: &'static [u16],\n\
             pub implied_keywords: &'static [(u16, u16)],\n\
         }\n\n\
         pub const MEDIA_FEATURES: &[MediaFeatureMetadata] = &[\n",
    );
    let mut ids = String::from(
        "\n/// The ID of each media feature, the index of its metadata in MEDIA_FEATURES.\n\
         #[allow(dead_code, reason = \"a media feature may have no value in Rust yet\")]\n\
         pub mod media_feature_id {\n",
    );
    for (id, (name, feature)) in features.iter().enumerate() {
        writeln!(
            ids,
            "    pub const {}: usize = {id};",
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
    let colors_path = manifest_dir.join("../../../../LibGfx/Color.cpp");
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
         pub fn named_color_from_name(name: crate::css::css_tokenizer::TokenizerInput<'_>) -> Option<[u8; 4]> {\n\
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
    let descriptors_path = manifest_dir.join("../../Descriptors.json");
    let properties_path = manifest_dir.join("../../Properties.json");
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
         pub enum DescriptorSyntax { Keyword(&'static str), Property(u16), ValueType(DescriptorValueType) }\n\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n\
         pub enum DescriptorValueType { CounterStyleSystem, CounterStyleAdditiveSymbols, CounterStyleName, CounterStyleNegative, CounterStylePad, CounterStyleRange, CropOrCross, FamilyName, FamilyNames, FontSrcList, FontWeightAbsolutePair, FontWidthPair, Length, NonNegativeInteger, OptionalDeclarationValue, OverrideColors, PageSize, PositivePercentage, String, Symbol, Symbols, UnicodeRangeTokens }\n\n\
         pub struct DescriptorMetadata { pub id: u8, pub name: &'static str, pub syntax: &'static [DescriptorSyntax], pub allow_arbitrary_substitution_functions: bool, pub allow_css_wide_keywords: bool }\n\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n\
         pub struct DescriptorLonghand { pub descriptor_id: u8, pub property_id: u16, pub name: &'static str }\n\n\
         pub struct DescriptorShorthand { pub descriptor_id: u8, pub property_id: u16, pub name: &'static str, pub longhands: &'static [DescriptorLonghand] }\n\n\
         fn equals(value: &[u16], expected: &[u8]) -> bool { value.len() == expected.len() && value.iter().zip(expected).all(|(&left, &right)| u8::try_from(left).is_ok_and(|left| left.eq_ignore_ascii_case(&right))) }\n\n\
         pub fn descriptor_metadata(at_rule: u8, name: &[u16]) -> Option<DescriptorMetadata> {\n    match at_rule {\n",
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
        "\npub const CUSTOM_DESCRIPTOR_ID: u8 = {};",
        descriptor_names.len()
    )?;
    output.push_str(
        "\npub fn descriptor_shorthands(at_rule: u8) -> &'static [DescriptorShorthand] {\n    match at_rule {\n",
    );
    for (at_rule_index, (_, at_rule)) in at_rules.iter().enumerate() {
        let descriptors = at_rule["descriptors"].as_object().unwrap();
        let mut has_shorthand = false;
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
            if !has_shorthand {
                write!(output, "        {at_rule_index} => &[")?;
                has_shorthand = true;
            }
            let property = property_name.replace('-', "_").to_ascii_uppercase();
            write!(
                output,
                "DescriptorShorthand {{ descriptor_id: {}, property_id: property_id::{property}, name: \"{name}\", longhands: &[",
                descriptor_id(name)?
            )?;
            for (longhand_id, property_constant, longhand_name) in generated_longhands {
                write!(
                    output,
                    "DescriptorLonghand {{ descriptor_id: {longhand_id}, property_id: property_id::{property_constant}, name: \"{longhand_name}\" }},"
                )?;
            }
            output.push_str("] },");
        }
        if has_shorthand {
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
    writeln!(output, "#[inline]").unwrap();
    writeln!(output, "pub fn {function_name}(value: u8) -> {enum_name} {{").unwrap();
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
pub fn generate_selector_pseudo_types(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let css_dir = manifest_dir.join("../..");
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
    writeln!(output, "    pub fn from_name(name: &[u16]) -> Option<Self> {{")?;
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
    writeln!(output, "    pub fn name(self) -> &'static str {{")?;
    writeln!(output, "        match self {{")?;
    for (name, value) in &pseudo_classes {
        if value.as_object().unwrap().contains_key("legacy-alias-for") {
            continue;
        }
        writeln!(output, "            Self::{} => \"{name}\",", title_casify(name))?;
    }
    writeln!(output, "        }}")?;
    writeln!(output, "    }}")?;
    writeln!(output, "    pub fn metadata(self) -> PseudoClassMetadata {{")?;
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
        "    pub fn from_name(name: &[u16]) -> Option<(Self, Option<&'static str>)> {{"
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
    writeln!(output, "    pub fn name(self) -> &'static str {{")?;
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
    writeln!(output, "    pub fn metadata(self) -> PseudoElementMetadata {{")?;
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
         #[inline]\n\
         pub fn state_fact_for(pseudo_class: PseudoClassType) -> Option<StateFact> {\n\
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
         pub enum FfiStateFact {\n",
    );
    for (index, name) in state_fact_names.iter().enumerate() {
        writeln!(ffi_state_facts, "    {name} = {index},")?;
    }
    ffi_state_facts.push_str(
        "}\n\n\
         pub fn decode_state_fact(fact: FfiStateFact) -> StateFact {\n\
         \x20   StateFact::ALL[fact as usize]\n\
         }\n",
    );
    std::fs::write(out_dir.join("ffi_state_fact_generated.rs"), ffi_state_facts)?;

    Ok(())
}

// Generates the property metadata tables for the Rust style computation core from
// Properties.json, replicating the C++ generator's identifier assignment exactly:
// Custom is 0, then shorthands, inherited longhands and non-inherited longhands in
// JSON order, skipping legacy aliases. C++ passes these identifiers, so both
// generators have to assign the same ones.
fn generate_property_metadata(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let properties_path = manifest_dir.join("../../Properties.json");
    println!("cargo:rerun-if-changed={}", properties_path.display());

    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&properties_path)?)?;
    let serde_json::Value::Object(properties) = value else {
        return Err("Properties.json does not contain a JSON object".into());
    };

    let enums_path = manifest_dir.join("../../Enums.json");
    let keywords_path = manifest_dir.join("../../Keywords.json");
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
    let groups_path = manifest_dir.join("../../LogicalPropertyGroups.json");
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
        // https://drafts.csswg.org/css-values-4/#deprecated-quirky-length
        // https://drafts.csswg.org/css-color-4/#quirky-color
        // NB: Both quirks apply only to explicitly listed properties. Logical properties don't
        //     inherit them from their physical counterparts.
        if field == "quirks" {
            return None;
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

    let pseudo_elements_path = manifest_dir.join("../../PseudoElements.json");
    let property_groups_path = manifest_dir.join("../../PseudoElementPropertyGroups.txt");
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
        "pub static SHORTHAND_EXPANSIONS: [&[u16]; {}] = [\n{}\n];\n\n",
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
                // https://drafts.csswg.org/css-writing-modes-4/#logical-to-physical
                // FIXME: Note: The used direction depends on the computed writing-mode and text-orientation: in vertical
                //              writing modes, a text-orientation value of upright forces the used direction to ltr.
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
                    "PropertyNumericRange {{ value_type: {value_type}, min: {}, max: {} }}",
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
        "pub static PROPERTY_NAMES: [&str; {}] = {:?};\n",
        property_names.len(),
        property_names
    ));
    output.push_str(&format!(
        "pub static PROPERTY_NAME_LOOKUP: [(&str, u16); {}] = {:?};\n",
        property_name_lookup.len(),
        property_name_lookup
    ));
    output.push_str(&format!(
        "pub static PROPERTY_IDL_NAMES: [&str; {}] = {:?};\n",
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
        "pub static PROPERTY_CAMEL_CASE_LOOKUP: [(&str, u16); {}] = {:?};\n",
        camel_case_lookup.len(),
        camel_case_lookup
    ));
    output.push_str(&format!(
        "pub const PROPERTY_IS_LOGICAL_ALIAS: [bool; {}] = {:?};\n\n",
        logical_aliases.len(),
        logical_aliases
    ));
    output.push_str(&format!(
        "pub static PROPERTY_LOGICAL_GROUPS: [u8; {}] = {:?};\n\n",
        logical_groups.len(),
        logical_groups
    ));
    output.push_str(&format!(
        "pub const LOGICAL_ALIAS_TO_PHYSICAL: [u16; {}] = {:?};\n\n",
        logical_alias_to_physical.len(),
        logical_alias_to_physical
    ));
    output.push_str(&format!(
        "pub static PHYSICAL_TO_LOGICAL_ALIAS: [u16; {}] = {:?};\n\n",
        physical_to_logical_alias.len(),
        physical_to_logical_alias
    ));
    output.push_str(&format!(
        "pub static EXPANDED_LONGHANDS_FOR_SHORTHAND: [&[u16]; {}] = [\n{}\n];\n\n",
        expanded_longhand_rows.len(),
        expanded_longhand_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub static SHORTHANDS_FOR_LONGHAND: [&[u16]; {}] = [\n{}\n];\n\n",
        shorthands_for_longhand_rows.len(),
        shorthands_for_longhand_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub static LEGACY_SHORTHANDS: &[u16] = &{legacy_shorthands:?};\n\n"
    ));
    output.push_str(&format!(
        "pub static SHORTHAND_EXPANDED_LONGHAND_COUNTS: [usize; {}] = {:?};\n\n",
        expanded_longhand_counts.len(),
        expanded_longhand_counts
    ));
    output.push_str(&format!(
        "pub static PROPERTY_ACCEPTED_KEYWORDS: [&[u16]; {}] = [\n{}\n];\n\n",
        accepted_keyword_rows.len(),
        accepted_keyword_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub static PROPERTY_ACCEPTED_VALUE_TYPES: [&[u8]; {}] = [\n{}\n];\n\n",
        accepted_value_type_rows.len(),
        accepted_value_type_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub static PROPERTY_CUSTOM_IDENT_BLACKLISTS: [&[&str]; {}] = [\n{}\n];\n\n",
        custom_ident_blacklist_rows.len(),
        custom_ident_blacklist_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub static PROPERTY_KEYWORD_ALIASES: [&[(u16, u16)]; {}] = [\n{}\n];\n\n",
        keyword_alias_rows.len(),
        keyword_alias_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub static PROPERTY_ACCEPTS_ONLY_KEYWORDS: [bool; {}] = {:?};\n",
        keyword_only_rows.len(),
        keyword_only_rows
    ));
    output.push_str(&format!(
        "pub static PROPERTY_HAS_COORDINATING_LIST_MULTIPLICITY: [bool; {}] = {:?};\n\n",
        coordinating_list_rows.len(),
        coordinating_list_rows
    ));
    output.push_str(&format!(
        "pub(crate) static PROPERTY_IS_LIST_VALUED: [bool; {}] = {:?};\n\n",
        list_valued_rows.len(),
        list_valued_rows
    ));
    output.push_str(&format!(
        "pub static PROPERTY_MAXIMUM_VALUE_COUNTS: [u64; {}] = {:?};\n\n",
        maximum_value_count_rows.len(),
        maximum_value_count_rows
    ));
    output.push_str(&format!(
        "pub static PROPERTY_PERCENTAGES_RESOLVE_TO: [Option<u8>; {}] = [\n{}\n];\n",
        percentages_resolve_to_rows.len(),
        percentages_resolve_to_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub static PROPERTY_HAS_UNITLESS_LENGTH_QUIRK: [bool; {}] = {:?};\n\n",
        unitless_length_quirk_rows.len(),
        unitless_length_quirk_rows
    ));
    output.push_str(&format!(
        "pub static PROPERTY_HAS_HASHLESS_HEX_COLOR_QUIRK: [bool; {}] = {:?};\n\n",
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
        "pub static PROPERTY_COMPUTATION_ORDER: [u16; {}] = {:?};\n\n",
        order.len(),
        order
    ));
    output.push_str(&format!(
        "pub static REQUIRES_COMPUTATION_LEVELS: [u8; {}] = {:?};\n",
        levels.len(),
        levels
    ));
    output.push_str(&format!(
        "pub static PROPERTY_ANIMATION_TYPES: [u8; {}] = {:?};\n",
        animation_types.len(),
        animation_types
    ));
    output.push_str(&format!(
        "pub static PROPERTY_MAY_AFFECT_LAYOUT_GEOMETRY: [bool; {}] = {:?};\n",
        layout_geometry_effects.len(),
        layout_geometry_effects
    ));
    output.push_str(&format!(
        "pub static PROPERTY_AFFECTS_LAYOUT: [bool; {}] = {:?};\n",
        affects_layout.len(),
        affects_layout
    ));
    output.push_str(&format!(
        "pub static PROPERTY_AFFECTS_STACKING_CONTEXT: [bool; {}] = {:?};\n",
        affects_stacking_context.len(),
        affects_stacking_context
    ));
    output.push_str(&format!(
        "pub static PROPERTY_AFFECTS_SCROLLABLE_OVERFLOW: [bool; {}] = {:?};\n",
        affects_scrollable_overflow.len(),
        affects_scrollable_overflow
    ));
    output.push_str(&format!(
        "pub static PROPERTY_AFFECTS_ACCUMULATED_VISUAL_CONTEXTS: [bool; {}] = {:?};\n",
        affects_accumulated_visual_contexts.len(),
        affects_accumulated_visual_contexts
    ));
    output.push_str(&format!(
        "pub static PROPERTY_AFFECTS_HIT_TESTING: [bool; {}] = {:?};\n",
        affects_hit_testing.len(),
        affects_hit_testing
    ));
    output.push_str(&format!(
        "pub const PROPERTY_STYLE_GROUP_INDICES: [u8; {}] = {:?};\n",
        style_group_indices.len(),
        style_group_indices
    ));
    output.push_str(&format!(
        "pub static PROPERTY_INITIAL_VALUES: [&str; {}] = {:?};\n",
        initial_values.len(),
        initial_values
    ));
    output.push_str(&format!(
        "pub static PROPERTY_NUMERIC_RANGES: [&[PropertyNumericRange]; {}] = [\n{}\n];\n",
        numeric_range_rows.len(),
        numeric_range_rows
            .iter()
            .map(|ranges| format!("    &[{ranges}],"))
            .collect::<Vec<_>>()
            .join("\n")
    ));
    output.push_str(&format!(
        "\npub static PSEUDO_ELEMENT_TRANSITION_AND_ANIMATION_PROPERTIES: &[u16] = &{transition_and_animation_pseudo_properties:?};\n"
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
        "\npub static POSITIONAL_VALUE_LIST_SHORTHANDS: &[u16] = &{positional_shorthands:?};\n"
    ));
    output.push_str(&format!(
        "pub static PSEUDO_ELEMENT_PROPERTY_WHITELISTS: [Option<&[u16]>; {}] = [\n{}\n];\n",
        pseudo_property_whitelist_rows.len(),
        pseudo_property_whitelist_rows.join("\n")
    ));
    output.push_str(&format!(
        "pub static PSEUDO_ELEMENT_ACCEPTS_ANIMATIONS: [bool; {}] = {pseudo_accepts_animations_rows:?};\n",
        pseudo_accepts_animations_rows.len(),
    ));
    std::fs::write(out_dir.join("property_metadata_generated.rs"), output)?;
    Ok(())
}

// Generates the length unit table for the Rust style computation core from Units.json.
// Unit codes are the alphabetical index within the "length" object, matching the C++
// LengthUnit enum; absolute units carry their canonical px ratio.
fn generate_length_units(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let units_path = manifest_dir.join("../../Units.json");
    println!("cargo:rerun-if-changed={}", units_path.display());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&units_path)?)?;
    let lengths = value["length"].as_object().ok_or("Units.json has no length object")?;

    let mut names = Vec::new();
    let mut ratios = Vec::new();
    for (name, unit) in lengths {
        // NB: Units.json also names the CSS.Q() factory. CSS and SVG serialize the unit as q.
        names.push(name.to_ascii_lowercase());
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
        "pub static LENGTH_UNIT_NAMES: [&str; {}] = {:?};\n\n",
        names.len(),
        names
    ));
    output.push_str(&format!(
        "pub static LENGTH_UNIT_CANONICAL_PX_RATIOS: [f64; {}] = [{}];\n",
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
            "\npub static {}_UNIT_CANONICAL_RATIOS: [f64; {}] = [{}];\n",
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
            "\npub static {}_UNIT_NAMES: [&str; {}] = {:?};\n",
            dimension.to_uppercase(),
            names.len(),
            names
        ));
    }
    std::fs::write(out_dir.join("dimension_units_generated.rs"), output)?;
    Ok(())
}

fn generate_environment_variables(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let path = manifest_dir.join("../../EnvironmentVariables.json");
    println!("cargo:rerun-if-changed={}", path.display());
    let source = std::fs::read_to_string(path)?;
    let value: serde_json::Value = serde_json::from_str(&source)?;
    let variables = value.as_object().ok_or("EnvironmentVariables.json is not an object")?;
    let mut output = String::from("// Generated by build.rs from EnvironmentVariables.json. Do not edit.\n\n");
    output.push_str("pub static ENVIRONMENT_VARIABLES: &[(&str, usize, &str)] = &[\n");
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
    let path = manifest_dir.join("../../TransformFunctions.json");
    println!("cargo:rerun-if-changed={}", path.display());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    let functions = value.as_object().ok_or("TransformFunctions.json is not an object")?;

    let mut output = String::new();
    output.push_str("// Generated by build.rs from TransformFunctions.json. Do not edit.\n\n");
    output.push_str(&format!(
        "pub static TRANSFORM_FUNCTION_NAMES: [&str; {}] = [\n",
        functions.len()
    ));
    for name in functions.keys() {
        output.push_str(&format!("    \"{name}\",\n"));
    }
    output.push_str("];\n\n");

    // Function index constants mirroring the C++ TransformFunction enum, which
    // the generator emits in the JSON object's order.
    output.push_str("pub mod transform_function {\n");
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
        "pub static TRANSFORM_FUNCTION_PARAMETER_TYPES: [&[u8]; {}] = [\n",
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
        "pub static TRANSFORM_FUNCTION_PARAMETER_REQUIRED: [&[bool]; {}] = [\n",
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
    let keywords_path = manifest_dir.join("../../Keywords.json");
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
        "    pub fn from_ascii_case_insensitive(identifier: &[u16]) -> Option<u16> {\n\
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
    let enums_path = manifest_dir.join("../../Enums.json");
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
    Ok(())
}
