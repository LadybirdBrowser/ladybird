/*
 * Copyright (c) 2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Parsing Link header fields, https://www.rfc-editor.org/rfc/rfc8288#appendix-B

use std::collections::HashSet;
use std::rc::Rc;

use ak::GenericLexer;
use liburl_rust::Url;
use liburl_rust::url::{BasicParseOptions, basic_parse};

use crate::http::is_http_tab_or_space;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkParameter {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug)]
pub struct Link {
    pub target_uri: Option<Rc<Url>>,
    pub relation_type: String,
    pub context_uri: Option<Rc<Url>>,
    pub target_attributes: Rc<[LinkParameter]>,
}

impl Link {
    pub fn target_attribute(&self, name: &str) -> Option<&str> {
        self.target_attributes
            .iter()
            .find(|attribute| attribute.name == name)
            .map(|attribute| attribute.value.as_str())
    }
}

// https://www.rfc-editor.org/rfc/rfc8288#appendix-B.4
fn parse_a_quoted_string(input: &mut GenericLexer<'_, char>) -> String {
    // 1. Let output be an empty string.
    let mut output = String::new();

    // 2. If the first character of input is not DQUOTE, return output.
    // 3. Discard the first character.
    if !input.consume_specific('"') {
        return output;
    }

    // 4. While input has content:
    while let Some(character) = input.consume() {
        match character {
            // 1. If the first character is a backslash ("\"):
            //    1. Discard the first character.
            '\\' => {
                // 2. If there is no more input, return output.
                // 3. Else, consume the first character and append it to output.
                let Some(character) = input.consume() else {
                    break;
                };
                output.push(character);
            }
            // 2. Else, if the first character is DQUOTE, discard it and return output.
            '"' => break,
            // 3. Else, consume the first character and append it to output.
            _ => output.push(character),
        }
    }

    // 5. Return output.
    output
}

// https://www.rfc-editor.org/rfc/rfc8288#appendix-B.3
fn parse_parameters(input: &mut GenericLexer<'_, char>) -> Vec<LinkParameter> {
    // 1. Let parameters be an empty list.
    let mut parameters = Vec::new();

    // 2. While input has content:
    while !input.is_eof() {
        // 1. Consume any leading OWS.
        input.ignore_while(is_http_tab_or_space);

        // 2. If the first character is not ";", return parameters.
        // 3. Discard the leading ";" character.
        if !input.consume_specific(';') {
            return parameters;
        }

        // 4. Consume any leading OWS.
        input.ignore_while(is_http_tab_or_space);

        // 5. Consume up to but not including the first BWS, "=", ";", or "," character, or up to the end of input,
        //    and let the result be parameter_name.
        let parameter_name = input.consume_while(|character| !matches!(character, '\t' | ' ' | '=' | ';' | ','));

        // 6. Consume any leading BWS.
        input.ignore_while(is_http_tab_or_space);

        // 7. If the next character is "=":
        //    1. Discard the leading "=" character.
        let parameter_value = if input.consume_specific('=') {
            // 2. Consume any leading BWS.
            input.ignore_while(is_http_tab_or_space);

            // 3. If the next character is DQUOTE, let parameter_value be the result of Parsing a Quoted String
            //    (Appendix B.4) from input (consuming zero or more characters of it).
            if input.peek() == Some('"') {
                parse_a_quoted_string(input)
            }
            // 4. Else, consume the contents up to but not including the first ";" or "," character, or up to the end
            //    of input, and let the results be parameter_value.
            // AD-HOC: Drop the OWS before that character, which the ABNF does not allow in a token.
            else {
                let contents = input.consume_while(|character| !matches!(character, ';' | ','));
                let contents: String = contents.iter().collect();
                contents.trim_end_matches(is_http_tab_or_space).to_owned()
            }

            // 5. If the last character of parameter_name is an asterisk ("*"), decode parameter_value according to
            //    [RFC8187]. Continue processing input if an unrecoverable error is encountered.
            // NB: Step 16 of Parsing a Link Field Value removes these parameters.
        }
        // 8. Else:
        //    1. Let parameter_value be an empty string.
        else {
            String::new()
        };

        // 9. Case-normalise parameter_name to lowercase.
        // 10. Append (parameter_name, parameter_value) to parameters.
        parameters.push(LinkParameter {
            name: parameter_name.iter().map(char::to_ascii_lowercase).collect(),
            value: parameter_value,
        });

        // 11. Consume any leading OWS.
        input.ignore_while(is_http_tab_or_space);

        // 12. If the next character is "," or the end of input, stop processing input and return parameters.
        if matches!(input.peek(), None | Some(',')) {
            return parameters;
        }
    }

    parameters
}

// https://www.rfc-editor.org/rfc/rfc8288#appendix-B.2
pub fn parse_link_field_value(field_value: &str, representation_url: &Url) -> Vec<Link> {
    let field_value: Vec<char> = field_value.chars().collect();
    let mut field_value = GenericLexer::new(&field_value);
    let relatively_resolve =
        |uri: &str| basic_parse(uri, BasicParseOptions::new().base_url(representation_url)).map(Rc::new);

    // 1. Let links be an empty list.
    let mut links = Vec::new();

    // 2. While field_value has content:
    while !field_value.is_eof() {
        // 1. Consume any leading OWS.
        field_value.ignore_while(is_http_tab_or_space);

        // 2. If the first character is not "<", return links.
        // 3. Discard the first character ("<").
        if !field_value.consume_specific('<') {
            return links;
        }

        // 4. Consume up to but not including the first ">" character or end of field_value and let the result be
        //    target_string.
        let target_string: String = field_value.consume_while(|character| character != '>').iter().collect();

        // 5. If the next character is not ">", return links.
        // 6. Discard the leading ">" character.
        if !field_value.consume_specific('>') {
            return links;
        }

        // 7. Let link_parameters be the result of Parsing Parameters (Appendix B.3) from field_value (consuming zero or
        //    more characters of it).
        let link_parameters = parse_parameters(&mut field_value);
        let link_parameter = |name: &str| link_parameters.iter().find(|parameter| parameter.name == name);

        // 8. Let target_uri be the result of relatively resolving (as per [RFC3986], Section 5.2) target_string. Note
        //    that any base URI carried in the payload body is NOT used.
        // NB: The base URI is the URL of the representation. A target that fails to parse has no target_uri.
        let target_uri = relatively_resolve(&target_string);

        // 9. Let relations_string be the second item of the first tuple of link_parameters whose first item matches
        //    the string "rel" or the empty string ("") if it is not present.
        let relations_string = link_parameter("rel").map_or("", |relation| relation.value.as_str());

        // 10. Split relations_string on RWS (removing it in the process) into a list of string relation_types.
        let relation_types = relations_string
            .split(is_http_tab_or_space)
            .filter(|relation_type| !relation_type.is_empty());

        // 11. Let context_string be the second item of the first tuple of link_parameters whose first item matches the
        //     string "anchor". If it is not present, context_string is the URL of the representation carrying the
        //     Link header [RFC7231], Section 3.1.4.1, serialised as a URI. Where the URL is anonymous,
        //     context_string is null.
        // 12. Let context_uri be the result of relatively resolving (as per [RFC3986], Section 5.2) context_string,
        //     unless context_string is null, in which case context is null. Note that any base URI carried in the
        //     payload body is NOT used.
        let context_uri = match link_parameter("anchor") {
            Some(anchor) => relatively_resolve(&anchor.value),
            None => Some(Rc::new(representation_url.clone())),
        };

        // 13. Let target_attributes be an empty list.
        let mut target_attributes: Vec<LinkParameter> = Vec::new();

        // 14. For each tuple (param_name, param_value) of link_parameters:
        for parameter in &link_parameters {
            // 1. If param_name matches "rel" or "anchor", skip this tuple.
            if matches!(parameter.name.as_str(), "rel" | "anchor") {
                continue;
            }

            // 2. If param_name matches "media", "title", "title*", or "type" and target_attributes already contains a
            //    tuple whose first element matches the value of param_name, skip this tuple.
            if matches!(parameter.name.as_str(), "media" | "title" | "title*" | "type")
                && target_attributes
                    .iter()
                    .any(|attribute| attribute.name == parameter.name)
            {
                continue;
            }

            // 3. Append (param_name, param_value) to target_attributes.
            target_attributes.push(parameter.clone());
        }

        // NB: Steps 15 and 16 are as corrected by https://www.rfc-editor.org/errata/eid5878.
        // 15. Let star_param_names be the set of param_names in the (param_name, param_value) tuples of
        //     target_attributes where the last character of param_name is an asterisk ("*").
        // 16. For each star_param_name in star_param_names:
        //     1. Let base_param_name be star_param_name with the last character removed.
        //     2. If the implementation does not choose to support an internationalised form of a parameter named
        //        base_param_name for any reason (including, but not limited to, it being prohibited by the
        //        parameter's specification), remove all tuples from target_attributes whose first member is
        //        star_param_name, and skip to the next star_param_name.
        //     3. Remove all tuples from target_attributes whose first member is base_param_name.
        //     4. Change the first member of all tuples in target_attributes whose first member is star_param_name to
        //        base_param_name.
        // NB: No internationalised form of a parameter is supported.
        target_attributes.retain(|attribute| !attribute.name.ends_with('*'));

        let target_attributes: Rc<[LinkParameter]> = target_attributes.into();
        let mut appended_relation_types = HashSet::new();

        // 17. For each relation_type in relation_types:
        for relation_type in relation_types {
            // 1. Case-normalise relation_type to lowercase.
            let relation_type = relation_type.to_ascii_lowercase();

            // AD-HOC: Skip a relation type that repeats an earlier one, which would only repeat the same link, matching
            //         other engines.
            if !appended_relation_types.insert(relation_type.clone()) {
                continue;
            }

            // 2. Append a link object to links with the target target_uri, relation type of relation_type, context of
            //    context_uri, and target attributes target_attributes.
            links.push(Link {
                target_uri: target_uri.clone(),
                relation_type,
                context_uri: context_uri.clone(),
                target_attributes: Rc::clone(&target_attributes),
            });
        }
    }

    // 3. Return links.
    links
}
