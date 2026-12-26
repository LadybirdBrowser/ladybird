/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::net::Ipv6Addr;

use ak::parse_ascii_digits;

use ak::time::{Duration, UnixDateTime, days_in_month};

/// The most seconds a cookie may live for: 400 days.
pub const MAXIMUM_COOKIE_AGE_IN_SECONDS: i64 = 400 * 24 * 60 * 60;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSiteStatus {
    CrossSite = 0,
    SameSite = 1,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SameSite {
    #[default]
    Default,
    None,
    Strict,
    Lax,
}

impl SameSite {
    pub fn from_string(same_site_mode: &str) -> Self {
        if same_site_mode.eq_ignore_ascii_case("None") {
            Self::None
        } else if same_site_mode.eq_ignore_ascii_case("Strict") {
            Self::Strict
        } else if same_site_mode.eq_ignore_ascii_case("Lax") {
            Self::Lax
        } else {
            Self::Default
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::None => "None",
            Self::Strict => "Strict",
            Self::Lax => "Lax",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedCookie {
    pub name: String,
    pub value: String,
    pub same_site_attribute: SameSite,
    pub expiry_time_from_expires_attribute: Option<UnixDateTime>,
    pub expiry_time_from_max_age_attribute: Option<UnixDateTime>,
    pub domain: Option<String>,
    pub path: Option<String>,
    pub secure_attribute_present: bool,
    pub http_only_attribute_present: bool,
}

/// The fields of a stored cookie that say whether it may be set.
#[derive(Clone, Copy, Debug)]
pub struct CookieToValidate<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub same_site: SameSite,
    pub expiry_time: UnixDateTime,
    pub domain: &'a str,
    pub path: &'a str,
    pub secure: bool,
    pub http_only: bool,
    pub host_only: bool,
    pub persistent: bool,
}

pub fn cookie_contains_invalid_control_character(cookie_string: &str) -> bool {
    cookie_string
        .bytes()
        .any(|byte| matches!(byte, 0x00..=0x08 | 0x0A..=0x1F | 0x7F))
}

fn trim_wsp(string: &str) -> &str {
    string.trim_matches([' ', '\t'])
}

/// Splits the string at the first `separator`, which neither part has.
fn split_at_first(string: &str, separator: char) -> Option<(&str, &str)> {
    let position = string.find(separator)?;
    Some((&string[..position], &string[position + separator.len_utf8()..]))
}

fn starts_with_ignoring_ascii_case(string: &str, prefix: &str) -> bool {
    string
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix.as_bytes()))
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6-6
/// Parses a set-cookie-string received for a request whose URL has the path `uri_path`.
pub fn parse_cookie(uri_path: &str, cookie_string: &str) -> Option<ParsedCookie> {
    parse_cookie_at(uri_path, cookie_string, UnixDateTime::now())
}

fn parse_cookie_at(uri_path: &str, cookie_string: &str, now: UnixDateTime) -> Option<ParsedCookie> {
    // 1. If the set-cookie-string contains a %x00-08 / %x0A-1F / %x7F character (CTL characters excluding HTAB):
    //    Abort this algorithm and ignore the set-cookie-string entirely.
    if cookie_contains_invalid_control_character(cookie_string) {
        return None;
    }

    // 2. If the set-cookie-string contains a %x3B (";") character:
    //     1. The name-value-pair string consists of the characters up to, but not including, the first %x3B (";"), and
    //        the unparsed-attributes consist of the remainder of the set-cookie-string (including the %x3B (";") in
    //        question).
    //    Otherwise:
    //     1. The name-value-pair string consists of all the characters contained in the set-cookie-string, and the
    //        unparsed-attributes is the empty string.
    let (name_value_pair, unparsed_attributes) = match cookie_string.find(';') {
        Some(position) => cookie_string.split_at(position),
        None => (cookie_string, ""),
    };

    // 3. If the name-value-pair string lacks a %x3D ("=") character, then the name string is empty, and the value
    //    string is the value of name-value-pair.
    //    Otherwise, the (possibly empty) name string consists of the characters up to, but not including, the first
    //    %x3D ("=") character, and the (possibly empty) value string consists of the characters after the first
    //    %x3D ("=") character.
    let (name, value) = split_at_first(name_value_pair, '=').unwrap_or(("", name_value_pair));

    // 4. Remove any leading or trailing WSP characters from the name string and the value string.
    let name = trim_wsp(name);
    let value = trim_wsp(value);

    // 5. If the sum of the lengths of the name string and the value string is more than 4096 octets, abort this
    //    algorithm and ignore the set-cookie-string entirely.
    if name.len() + value.len() > 4096 {
        return None;
    }

    // 6. The cookie-name is the name string, and the cookie-value is the value string.
    let mut parsed_cookie = ParsedCookie {
        name: name.to_owned(),
        value: value.to_owned(),
        ..ParsedCookie::default()
    };

    parse_attributes(uri_path, &mut parsed_cookie, unparsed_attributes, now).ok()?;
    Some(parsed_cookie)
}

impl ParsedCookie {
    /// The cookie as parsing a set-cookie-string for it would give it, unless the cookie may not be set.
    pub fn from_cookie(cookie: &CookieToValidate<'_>) -> Result<ParsedCookie, &'static str> {
        if cookie.name.is_empty() && cookie.value.is_empty() {
            return Err("Cookie name and value cannot both be empty");
        }

        if cookie_contains_invalid_control_character(cookie.name) {
            return Err("Cookie name contains an invalid control character");
        }
        if cookie_contains_invalid_control_character(cookie.value) {
            return Err("Cookie value contains an invalid control character");
        }

        if cookie.name.len() + cookie.value.len() > 4096 {
            return Err("Cookie name and value exceed the maximum size");
        }

        if !cookie.path.starts_with('/') {
            return Err("Cookie path must start with /");
        }
        if cookie.path.len() > 1024 {
            return Err("Cookie path exceeds the maximum size");
        }

        if cookie.same_site == SameSite::None && !cookie.secure {
            return Err("SameSite=None cookies must be secure");
        }

        if starts_with_ignoring_ascii_case(cookie.name, "__Secure-") && !cookie.secure {
            return Err("__Secure- cookies must be secure");
        }

        if starts_with_ignoring_ascii_case(cookie.name, "__Http-") {
            if !cookie.secure {
                return Err("__Http- cookies must be secure");
            }
            if !cookie.http_only {
                return Err("__Http- cookies must be HTTP-only");
            }
        }

        if starts_with_ignoring_ascii_case(cookie.name, "__Host-Http-") && !cookie.http_only {
            return Err("__Host-Http- cookies must be HTTP-only");
        }

        if starts_with_ignoring_ascii_case(cookie.name, "__Host-") {
            if !cookie.secure {
                return Err("__Host- cookies must be secure");
            }
            if !cookie.host_only {
                return Err("__Host- cookies must be host-only");
            }
            if cookie.path != "/" {
                return Err("__Host- cookies must use path /");
            }
        }

        if cookie.name.is_empty() {
            if starts_with_ignoring_ascii_case(cookie.value, "__Secure-") {
                return Err("__Secure- cookies must have a name");
            }
            if starts_with_ignoring_ascii_case(cookie.value, "__Http-") {
                return Err("__Http- cookies must have a name");
            }
            if starts_with_ignoring_ascii_case(cookie.value, "__Host-") {
                return Err("__Host- cookies must have a name");
            }
        }

        let mut parsed_cookie = ParsedCookie {
            name: cookie.name.to_owned(),
            value: cookie.value.to_owned(),
            same_site_attribute: cookie.same_site,
            path: Some(cookie.path.to_owned()),
            secure_attribute_present: cookie.secure,
            http_only_attribute_present: cookie.http_only,
            ..ParsedCookie::default()
        };

        if !cookie.host_only {
            if cookie.domain.len() > 1024 {
                return Err("Cookie host exceeds the maximum size");
            }
            on_domain_attribute(&mut parsed_cookie, cookie.domain)?;
        }

        if cookie.persistent {
            parsed_cookie.expiry_time_from_expires_attribute = Some(cookie.expiry_time);
        }

        Ok(parsed_cookie)
    }
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6-8
fn parse_attributes(
    uri_path: &str,
    parsed_cookie: &mut ParsedCookie,
    mut unparsed_attributes: &str,
    now: UnixDateTime,
) -> Result<(), &'static str> {
    loop {
        // 1. If the unparsed-attributes string is empty, skip the rest of these steps.
        if unparsed_attributes.is_empty() {
            return Ok(());
        }

        // 2. Discard the first character of the unparsed-attributes (which will be a %x3B (";") character).
        unparsed_attributes = &unparsed_attributes[1..];

        // 3. If the remaining unparsed-attributes contains a %x3B (";") character:
        //     1. Consume the characters of the unparsed-attributes up to, but not including, the first %x3B (";")
        //        character.
        //    Otherwise:
        //     1. Consume the remainder of the unparsed-attributes.
        //    Let the cookie-av string be the characters consumed in this step; unparsed-attributes now contains any
        //    remaining characters.
        let cookie_av;
        (cookie_av, unparsed_attributes) = match unparsed_attributes.find(';') {
            Some(position) => unparsed_attributes.split_at(position),
            None => (unparsed_attributes, ""),
        };

        // 4. If the cookie-av string contains a %x3D ("=") character:
        //     1. The (possibly empty) attribute-name string consists of the characters up to, but not including, the
        //        first %x3D ("=") character, and the (possibly empty) attribute-value string consists of the characters
        //        after the first %x3D ("=") character.
        //    Otherwise:
        //     1. The attribute-name string consists of the entire cookie-av string, and the attribute-value string is
        //        empty.
        let (attribute_name, attribute_value) = split_at_first(cookie_av, '=').unwrap_or((cookie_av, ""));

        // 5. Remove any leading or trailing WSP characters from the attribute-name string and the attribute-value
        //    string.
        let attribute_name = trim_wsp(attribute_name);
        let attribute_value = trim_wsp(attribute_value);

        // 6. If the attribute-value is longer than 1024 octets, ignore the cookie-av string and return to Step 1 of
        //    this algorithm.
        if attribute_value.len() > 1024 {
            continue;
        }

        // 7. Process the attribute-name and attribute-value according to the requirements in the following subsections.
        //    (Notice that attributes with unrecognized attribute-names are ignored.)
        process_attribute(uri_path, parsed_cookie, attribute_name, attribute_value, now)?;

        // 8. Return to Step 1 of this algorithm.
    }
}

fn process_attribute(
    uri_path: &str,
    parsed_cookie: &mut ParsedCookie,
    attribute_name: &str,
    attribute_value: &str,
    now: UnixDateTime,
) -> Result<(), &'static str> {
    if attribute_name.eq_ignore_ascii_case("Expires") {
        on_expires_attribute(parsed_cookie, attribute_value, now);
    } else if attribute_name.eq_ignore_ascii_case("Max-Age") {
        if let Some(expiry_time) = expiry_time_from_max_age_attribute_at(attribute_value, now) {
            parsed_cookie.expiry_time_from_max_age_attribute = Some(expiry_time);
        }
    } else if attribute_name.eq_ignore_ascii_case("Domain") {
        on_domain_attribute(parsed_cookie, attribute_value)?;
    } else if attribute_name.eq_ignore_ascii_case("Path") {
        on_path_attribute(uri_path, parsed_cookie, attribute_value);
    } else if attribute_name.eq_ignore_ascii_case("Secure") {
        // https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.5
        parsed_cookie.secure_attribute_present = true;
    } else if attribute_name.eq_ignore_ascii_case("HttpOnly") {
        // https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.6
        parsed_cookie.http_only_attribute_present = true;
    } else if attribute_name.eq_ignore_ascii_case("SameSite") {
        // https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.7
        // 1. Let enforcement be "Default".
        // 2. If cookie-av's attribute-value is a case-insensitive match for "None", set enforcement to "None".
        // 3. If cookie-av's attribute-value is a case-insensitive match for "Strict", set enforcement to "Strict".
        // 4. If cookie-av's attribute-value is a case-insensitive match for "Lax", set enforcement to "Lax".
        // 5. Append an attribute to the cookie-attribute-list with an attribute-name of "SameSite" and an
        //    attribute-value of enforcement.
        parsed_cookie.same_site_attribute = SameSite::from_string(attribute_value);
    }

    Ok(())
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.1
fn on_expires_attribute(parsed_cookie: &mut ParsedCookie, attribute_value: &str, now: UnixDateTime) {
    // 1. Let the expiry-time be the result of parsing the attribute-value as cookie-date (see Section 5.1.1).
    // 2. If the attribute-value failed to parse as a cookie date, ignore the cookie-av.
    let Some(mut expiry_time) = parse_cookie_date(attribute_value) else {
        return;
    };

    // 3. Let cookie-age-limit be the maximum age of the cookie (which SHOULD be 400 days in the future or sooner, see
    //    Section 5.5).
    let cookie_age_limit = now + Duration::from_seconds(MAXIMUM_COOKIE_AGE_IN_SECONDS);

    // 4. If the expiry-time is more than cookie-age-limit, the user agent MUST set the expiry time to cookie-age-limit
    //    in seconds.
    if expiry_time.seconds_since_epoch() > cookie_age_limit.seconds_since_epoch() {
        expiry_time = cookie_age_limit;
    }

    // 5. If the expiry-time is earlier than the earliest date the user agent can represent, the user agent MAY replace
    //    the expiry-time with the earliest representable date.
    // NB: No time is earlier than the earliest one.

    // 6. Append an attribute to the cookie-attribute-list with an attribute-name of Expires and an attribute-value of
    //    expiry-time.
    parsed_cookie.expiry_time_from_expires_attribute = Some(expiry_time);
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.2
/// The expiry time that a Max-Age attribute with the value gives a cookie, unless the attribute is to be ignored.
pub fn expiry_time_from_max_age_attribute(attribute_value: &str) -> Option<UnixDateTime> {
    expiry_time_from_max_age_attribute_at(attribute_value, UnixDateTime::now())
}

fn expiry_time_from_max_age_attribute_at(attribute_value: &str, now: UnixDateTime) -> Option<UnixDateTime> {
    // 1. If the attribute-value is empty, ignore the cookie-av.
    // 2. If the first character of the attribute-value is neither a DIGIT, nor a "-" character followed by a DIGIT,
    //    ignore the cookie-av.
    // 3. If the remainder of attribute-value contains a non-DIGIT character, ignore the cookie-av.
    let (is_negative, digits) = match attribute_value.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, attribute_value),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    // 4. Let delta-seconds be the attribute-value converted to a base 10 integer.
    // NB: The attribute value only has digits, so if it does not parse, the result did not fit. Step 6 caps a number
    //     that is too large, and step 7 expires the cookie of a negative one.
    let delta_seconds = match parse_ascii_digits::<u64>(digits.as_bytes(), 10) {
        _ if is_negative => 0,
        Some(delta_seconds) => i64::try_from(delta_seconds).unwrap_or(i64::MAX),
        None => i64::MAX,
    };

    // 5. Let cookie-age-limit be the maximum age of the cookie (which SHOULD be 400 days or less, see Section 5.5).
    // 6. Set delta-seconds to the smaller of its present value and cookie-age-limit.
    let delta_seconds = delta_seconds.min(MAXIMUM_COOKIE_AGE_IN_SECONDS);

    // 7. If delta-seconds is less than or equal to zero (0), let expiry-time be the earliest representable date and
    //    time. Otherwise, let the expiry-time be the current date and time plus delta-seconds seconds.
    // 8. Append an attribute to the cookie-attribute-list with an attribute-name of Max-Age and an attribute-value of
    //    expiry-time.
    Some(if delta_seconds <= 0 {
        UnixDateTime::earliest()
    } else {
        now + Duration::from_seconds(delta_seconds)
    })
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.3
fn on_domain_attribute(parsed_cookie: &mut ParsedCookie, attribute_value: &str) -> Result<(), &'static str> {
    // https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-4.1.1-9
    // The domain-value is a subdomain as defined by Section 3.5 of [RFC1034], and as enhanced by Section 2.1 of
    // [RFC1123]. Thus, domain-value is a string of [USASCII] characters, such as an "A-label" as defined in Section
    // 2.3.2.1 of [RFC5890].
    if !attribute_value.is_ascii() {
        return Err("Domain must be a string of ASCII characters");
    }

    // 4. Append an attribute to the cookie-attribute-list with an attribute-name of Domain and an attribute-value of
    //    cookie-domain.
    parsed_cookie.domain = Some(cookie_domain_of_attribute(attribute_value));
    Ok(())
}

/// Steps 1 to 3 of the Domain attribute: the cookie-domain of an attribute-value.
pub fn cookie_domain_of_attribute(attribute_value: &str) -> String {
    // 1. Let cookie-domain be the attribute-value.
    // 2. If cookie-domain starts with %x2E ("."), let cookie-domain be cookie-domain without its leading %x2E (".").
    // NB: We deliberately keep a lone "." rather than reducing it to "". By the letter of the spec this would become an
    //     empty domain and be stored as a host cookie, but the spec intent and WPT treat `Domain=.` as an invalid
    //     domain. See: https://github.com/httpwg/http-extensions/issues/1939
    let cookie_domain = match attribute_value.strip_prefix('.') {
        Some(cookie_domain) if !cookie_domain.is_empty() => cookie_domain,
        _ => attribute_value,
    };

    // 3. Convert the cookie-domain to lower case.
    cookie_domain.to_ascii_lowercase()
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.6.4
fn on_path_attribute(uri_path: &str, parsed_cookie: &mut ParsedCookie, attribute_value: &str) {
    // 1. If the attribute-value is empty or if the first character of the attribute-value is not %x2F ("/"):
    //     1. Let cookie-path be the default-path.
    //    Otherwise:
    //     1. Let cookie-path be the attribute-value.
    let cookie_path = if attribute_value.starts_with('/') {
        attribute_value
    } else {
        default_path(uri_path)
    };

    // 2. Append an attribute to the cookie-attribute-list with an attribute-name of Path and an attribute-value of
    //    cookie-path.
    parsed_cookie.path = Some(cookie_path.to_owned());
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.1
pub fn parse_cookie_date(date_string: &str) -> Option<UnixDateTime> {
    // The number that a token starts with, which has between `minimum` and `maximum` digits, and what follows it. That
    // is what the productions below are made of: a few digits, and then anything that does not start with a digit.
    fn leading_number(token: &str, minimum: usize, maximum: usize) -> Option<(u32, &str)> {
        let digit_count = token.bytes().take_while(u8::is_ascii_digit).count();
        if !(minimum..=maximum).contains(&digit_count) {
            return None;
        }
        let (digits, rest) = token.split_at(digit_count);
        Some((parse_ascii_digits::<u32>(digits.as_bytes(), 10)?, rest))
    }

    // time       = hms-time [ non-digit *OCTET ]
    // hms-time   = time-field ":" time-field ":" time-field
    // time-field = 1*2DIGIT
    fn parse_time(token: &str) -> Option<(u32, u32, u32)> {
        let (hour, rest) = leading_number(token, 1, 2)?;
        let (minute, rest) = leading_number(rest.strip_prefix(':')?, 1, 2)?;
        let (second, _) = leading_number(rest.strip_prefix(':')?, 1, 2)?;
        Some((hour, minute, second))
    }

    // day-of-month = 1*2DIGIT [ non-digit *OCTET ]
    fn parse_day_of_month(token: &str) -> Option<u32> {
        leading_number(token, 1, 2).map(|(day_of_month, _)| day_of_month)
    }

    // month = ( "jan" / "feb" / "mar" / "apr" / "may" / "jun" / "jul" / "aug" / "sep" / "oct" / "nov" / "dec" ) *OCTET
    fn parse_month(token: &str) -> Option<u32> {
        const SHORT_MONTH_NAMES: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let abbreviation = token.as_bytes().get(..3)?;
        (1..)
            .zip(SHORT_MONTH_NAMES)
            .find_map(|(month, name)| abbreviation.eq_ignore_ascii_case(name.as_bytes()).then_some(month))
    }

    // year = 2*4DIGIT [ non-digit *OCTET ]
    fn parse_year(token: &str) -> Option<u32> {
        leading_number(token, 2, 4).map(|(year, _)| year)
    }

    let is_delimiter =
        |ch: char| matches!(ch, '\x09' | '\x20'..='\x2f' | '\x3b'..='\x40' | '\x5b'..='\x60' | '\x7b'..='\x7e');

    let mut time = None;
    let mut day_of_month = None;
    let mut month = None;
    let mut year = None;

    // 1. Using the grammar below, divide the cookie-date into date-tokens.
    // 2. Process each date-token sequentially in the order the date-tokens appear in the cookie-date:
    for date_token in date_string.split(is_delimiter).filter(|token| !token.is_empty()) {
        // 1. If the found-time flag is not set and the token matches the time production, set the found-time flag and
        //    set the hour-value, minute-value, and second-value to the numbers denoted by the digits in the date-token,
        //    respectively. Skip the remaining sub-steps and continue to the next date-token.
        if time.is_none()
            && let Some(parsed_time) = parse_time(date_token)
        {
            time = Some(parsed_time);
        }
        // 2. If the found-day-of-month flag is not set and the date-token matches the day-of-month production, set the
        //    found-day-of-month flag and set the day-of-month-value to the number denoted by the date-token. Skip the
        //    remaining sub-steps and continue to the next date-token.
        else if day_of_month.is_none()
            && let Some(parsed_day_of_month) = parse_day_of_month(date_token)
        {
            day_of_month = Some(parsed_day_of_month);
        }
        // 3. If the found-month flag is not set and the date-token matches the month production, set the found-month
        //    flag and set the month-value to the month denoted by the date-token. Skip the remaining sub-steps and
        //    continue to the next date-token.
        else if month.is_none()
            && let Some(parsed_month) = parse_month(date_token)
        {
            month = Some(parsed_month);
        }
        // 4. If the found-year flag is not set and the date-token matches the year production, set the found-year flag
        //    and set the year-value to the number denoted by the date-token. Skip the remaining sub-steps and continue
        //    to the next date-token.
        else if year.is_none()
            && let Some(parsed_year) = parse_year(date_token)
        {
            year = Some(parsed_year);
        }
    }

    // 5. Abort this algorithm and fail to parse the cookie-date if:
    // * at least one of the found-day-of-month, found-month, found-year, or found-time flags is not set,
    let ((hour, minute, second), day_of_month, month, year) = (time?, day_of_month?, month?, year?);

    let year = match year {
        // 3. If the year-value is greater than or equal to 70 and less than or equal to 99, increment the year-value by
        //    1900.
        70..=99 => year + 1900,
        // 4. If the year-value is greater than or equal to 0 and less than or equal to 69, increment the year-value by
        //    2000.
        0..=69 => year + 2000,
        _ => year,
    };

    // * the day-of-month-value is less than 1 or greater than 31,
    // * the year-value is less than 1601,
    // * the hour-value is greater than 23,
    // * the minute-value is greater than 59, or
    // * the second-value is greater than 59.
    if !(1..=31).contains(&day_of_month) || year < 1601 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    // 6. Let the parsed-cookie-date be the date whose day-of-month, month, year, hour, minute, and second (in UTC) are
    //    the day-of-month-value, the month-value, the year-value, the hour-value, the minute-value, and the
    //    second-value, respectively. If no such date exists, abort this algorithm and fail to parse the cookie-date.
    let year = i64::from(year);
    if day_of_month > u32::from(days_in_month(year, month)) {
        return None;
    }

    // 7. Return the parsed-cookie-date as the result of this algorithm.
    // FIXME: This currently uses UNIX time, which is not equivalent to UTC due to leap seconds.
    Some(UnixDateTime::from_unix_time_parts(
        year,
        month as u8,
        day_of_month as u8,
        hour as u8,
        minute as u8,
        second as u8,
        0,
    ))
}

/// Whether the string is an IPv4 address of one to four decimal numbers.
fn is_ipv4_address(string: &str) -> bool {
    let mut part_count = 0;
    for part in string.split('.').filter(|part| !part.is_empty()) {
        part_count += 1;
        if !parse_ascii_digits::<u32>(part.as_bytes(), 10).is_some_and(|part| part <= 255) {
            return false;
        }
    }
    (1..=4).contains(&part_count)
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.3
pub fn domain_matches(string: &str, domain_string: &str) -> bool {
    // A string domain-matches a given domain string if at least one of the following conditions hold:

    // * The domain string and the string are identical. (Note that both the domain string and the string will have been
    //   canonicalized to lower case at this point.)
    if string == domain_string {
        return true;
    }

    // * All of the following conditions hold:
    //   - The domain string is a suffix of the string.
    //   - The last character of the string that is not included in the domain string is a %x2E (".") character.
    if !string
        .strip_suffix(domain_string)
        .is_some_and(|rest| rest.ends_with('.'))
    {
        return false;
    }

    //   - The string is a host name (i.e., not an IP address).
    !is_ipv4_address(string) && string.parse::<Ipv6Addr>().is_err()
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.4-3
pub fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    // A request-path path-matches a given cookie-path if at least one of the following conditions holds:

    // * The cookie-path and the request-path are identical.
    if request_path == cookie_path {
        return true;
    }

    let Some(rest) = request_path.strip_prefix(cookie_path) else {
        return false;
    };

    // * The cookie-path is a prefix of the request-path, and the last character of the cookie-path is %x2F ("/").
    // * The cookie-path is a prefix of the request-path, and the first character of the request-path that is not
    //   included in the cookie-path is a %x2F ("/") character.
    cookie_path.ends_with('/') || rest.starts_with('/')
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.1.4-1
pub fn default_path(uri_path: &str) -> &str {
    // 1. Let uri-path be the path portion of the request-uri if such a portion exists (and empty otherwise).

    // 2. If the uri-path is empty or if the first character of the uri-path is not a %x2F ("/") character, output
    //    %x2F ("/") and skip the remaining steps.
    if !uri_path.starts_with('/') {
        return "/";
    }

    // 3. If the uri-path contains no more than one %x2F ("/") character, output %x2F ("/") and skip the remaining step.
    // 4. Output the characters of the uri-path from the first character up to, but not including, the right-most
    //    %x2F ("/").
    match uri_path.rfind('/') {
        None | Some(0) => "/",
        Some(last_separator) => &uri_path[..last_separator],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: UnixDateTime = UnixDateTime::from_nanoseconds_since_epoch(1_796_259_723_000_000_500);

    fn parse(cookie_string: &str) -> Option<ParsedCookie> {
        parse_cookie_at("/a/b/c", cookie_string, NOW)
    }

    #[test]
    fn parses_names_and_values() {
        let cookie = parse("a=b").unwrap();
        assert_eq!((cookie.name.as_str(), cookie.value.as_str()), ("a", "b"));
        assert_eq!(
            cookie,
            ParsedCookie {
                name: "a".into(),
                value: "b".into(),
                ..ParsedCookie::default()
            }
        );

        let cookie = parse(" a\t= b=c ; Secure").unwrap();
        assert_eq!((cookie.name.as_str(), cookie.value.as_str()), ("a", "b=c"));
        assert!(cookie.secure_attribute_present);

        let cookie = parse("lonely").unwrap();
        assert_eq!((cookie.name.as_str(), cookie.value.as_str()), ("", "lonely"));

        let cookie = parse("a=").unwrap();
        assert_eq!((cookie.name.as_str(), cookie.value.as_str()), ("a", ""));

        let cookie = parse("=b").unwrap();
        assert_eq!((cookie.name.as_str(), cookie.value.as_str()), ("", "b"));

        let cookie = parse("é=ü").unwrap();
        assert_eq!((cookie.name.as_str(), cookie.value.as_str()), ("é", "ü"));

        assert_eq!(parse("a=b\x01"), None);
        assert_eq!(parse("a=b\n"), None);
        assert_eq!(parse("a=b\x7f"), None);
        assert!(parse("a=\tb").is_some());

        assert!(parse(&format!("a={}", "b".repeat(4095))).is_some());
        assert_eq!(parse(&format!("a={}", "b".repeat(4096))), None);
    }

    #[test]
    fn parses_attributes() {
        let cookie = parse("a=b; HTTPONLY; secure=ignored; SameSite=lax; Unknown=1; ;").unwrap();
        assert!(cookie.http_only_attribute_present);
        assert!(cookie.secure_attribute_present);
        assert_eq!(cookie.same_site_attribute, SameSite::Lax);
        assert_eq!(
            parse("a=b; SameSite=bogus").unwrap().same_site_attribute,
            SameSite::Default
        );
        assert_eq!(parse("a=b; SameSite=NONE").unwrap().same_site_attribute, SameSite::None);
        assert_eq!(
            parse("a=b; SameSite=Strict").unwrap().same_site_attribute,
            SameSite::Strict
        );

        // An attribute value that is too long is ignored.
        let cookie = parse(&format!("a=b; Path=/{}; Secure", "p".repeat(1024))).unwrap();
        assert_eq!(cookie.path, None);
        assert!(cookie.secure_attribute_present);
    }

    #[test]
    fn domain_attribute() {
        let domain = |cookie_string: &str| parse(cookie_string).unwrap().domain;
        assert_eq!(domain("a=b"), None);
        assert_eq!(domain("a=b; Domain=Example.COM"), Some("example.com".into()));
        assert_eq!(domain("a=b; Domain=.Example.com"), Some("example.com".into()));
        assert_eq!(domain("a=b; Domain=..example.com"), Some(".example.com".into()));
        assert_eq!(domain("a=b; Domain=."), Some(".".into()));
        assert_eq!(domain("a=b; Domain="), Some(String::new()));
        assert_eq!(parse("a=b; Domain=exämple.com"), None);
    }

    #[test]
    fn path_attribute() {
        let path = |cookie_string: &str| parse(cookie_string).unwrap().path;
        assert_eq!(path("a=b"), None);
        assert_eq!(path("a=b; Path=/x/y"), Some("/x/y".into()));
        assert_eq!(path("a=b; Path=x"), Some("/a/b".into()));
        assert_eq!(path("a=b; Path"), Some("/a/b".into()));
        assert_eq!(default_path(""), "/");
        assert_eq!(default_path("a/b"), "/");
        assert_eq!(default_path("/a"), "/");
        assert_eq!(default_path("/a/"), "/a");
        assert_eq!(default_path("/a/b/c"), "/a/b");
    }

    #[test]
    fn max_age_attribute() {
        let max_age = |value: &str| expiry_time_from_max_age_attribute_at(value, NOW);
        assert_eq!(max_age(""), None);
        assert_eq!(max_age("-"), None);
        assert_eq!(max_age("+1"), None);
        assert_eq!(max_age("1a"), None);
        assert_eq!(max_age("1.5"), None);
        assert_eq!(
            max_age("60"),
            Some(UnixDateTime::from_nanoseconds_since_epoch(1_796_259_783_000_000_500))
        );
        assert_eq!(max_age("0"), Some(UnixDateTime::earliest()));
        assert_eq!(max_age("-0"), Some(UnixDateTime::earliest()));
        assert_eq!(max_age("-60"), Some(UnixDateTime::earliest()));
        assert_eq!(max_age("-99999999999999999999999"), Some(UnixDateTime::earliest()));
        let limit = Some(NOW + Duration::from_seconds(MAXIMUM_COOKIE_AGE_IN_SECONDS));
        assert_eq!(max_age("34560000"), limit);
        assert_eq!(max_age("34560001"), limit);
        assert_eq!(max_age("99999999999999999999999"), limit);

        let cookie = parse("a=b; Max-Age=60; max-age=bogus").unwrap();
        assert_eq!(
            cookie.expiry_time_from_max_age_attribute,
            Some(UnixDateTime::from_nanoseconds_since_epoch(1_796_259_783_000_000_500))
        );
        assert_eq!(cookie.expiry_time_from_expires_attribute, None);
    }

    #[test]
    fn expires_attribute() {
        let expires = |value: &str| {
            parse(&format!("a=b; Expires={value}"))
                .unwrap()
                .expiry_time_from_expires_attribute
        };
        assert_eq!(
            expires("Thu, 03 Dec 2026 01:03:03 GMT"),
            Some(UnixDateTime::from_seconds_since_epoch(1_796_259_783))
        );
        assert_eq!(
            expires("Thu, 01 Jan 1970 00:00:00 GMT"),
            Some(UnixDateTime::from_seconds_since_epoch(0))
        );
        // A time too far ahead becomes the latest time allowed.
        assert_eq!(
            expires("Fri, 31 Dec 9999 23:59:59 GMT"),
            Some(NOW + Duration::from_seconds(MAXIMUM_COOKIE_AGE_IN_SECONDS))
        );
        assert_eq!(expires("bogus"), None);
    }

    #[test]
    fn cookie_dates() {
        let seconds = |date: &str| parse_cookie_date(date).map(UnixDateTime::seconds_since_epoch);
        assert_eq!(seconds("Thu, 03 Dec 2026 01:02:03 GMT"), Some(1_796_259_723));
        assert_eq!(seconds("Thursday, 03-Dec-26 01:02:03 GMT"), Some(1_796_259_723));
        assert_eq!(seconds("Thu Dec  3 01:02:03 2026"), Some(1_796_259_723));
        assert_eq!(seconds("1:2:3 3 dec 2026"), Some(1_796_259_723));
        assert_eq!(seconds("01:02:03 03 Dec 70"), Some(29_034_123));
        assert_eq!(seconds("00:00:00 29 Feb 2000"), Some(951_782_400));
        assert_eq!(seconds("00:00:00 29 Feb 2001"), None);
        assert_eq!(seconds("00:00:00 31 Apr 2026"), None);
        assert_eq!(seconds("00:00:00 00 Jan 2026"), None);
        assert_eq!(seconds("24:00:00 01 Jan 2026"), None);
        assert_eq!(seconds("00:60:00 01 Jan 2026"), None);
        assert_eq!(seconds("00:00:60 01 Jan 2026"), None);
        assert_eq!(seconds("00:00:00 01 Jan 1600"), None);
        assert_eq!(seconds("00:00:00 01 Jan"), None);
        assert_eq!(seconds("00:00 01 Jan 2026"), None);
        assert_eq!(seconds("001:00:00 01 Jan 2026"), None);
        assert_eq!(seconds("01::02:03 03 Dec 2026"), None);
        assert_eq!(seconds("01:02:03 3rd December 2026"), Some(1_796_259_723));
        assert_eq!(seconds("01:02:03GMT 03 Dec 2026AD"), Some(1_796_259_723));
        assert_eq!(seconds("01:02:03 03 Dec 20260"), None);
        assert_eq!(seconds("01 Jan 2026"), None);
        assert_eq!(seconds(""), None);
    }

    #[test]
    fn domain_matching() {
        assert!(domain_matches("example.com", "example.com"));
        assert!(domain_matches("www.example.com", "example.com"));
        assert!(!domain_matches("wwwexample.com", "example.com"));
        assert!(!domain_matches("example.com", "www.example.com"));
        assert!(!domain_matches("example.com", ""));
        assert!(domain_matches("example.com.", ""));
        assert!(domain_matches("127.0.0.1", "127.0.0.1"));
        assert!(!domain_matches("127.0.0.1", "0.1"));
        assert!(!domain_matches("1.2.3", "2.3"));
        assert!(domain_matches("a.2.3", "2.3"));
    }

    #[test]
    fn path_matching() {
        assert!(path_matches("/a/b", "/a/b"));
        assert!(path_matches("/a/b", "/a/"));
        assert!(path_matches("/a/b", "/a"));
        assert!(path_matches("/a/b", "/"));
        assert!(!path_matches("/ab", "/a"));
        assert!(!path_matches("/a", "/a/b"));
    }

    #[test]
    fn validates_cookies() {
        let cookie = CookieToValidate {
            name: "a",
            value: "b",
            same_site: SameSite::Lax,
            expiry_time: UnixDateTime::from_seconds_since_epoch(42),
            domain: ".Example.com",
            path: "/",
            secure: true,
            http_only: true,
            host_only: true,
            persistent: false,
        };
        assert_eq!(
            ParsedCookie::from_cookie(&cookie),
            Ok(ParsedCookie {
                name: "a".into(),
                value: "b".into(),
                same_site_attribute: SameSite::Lax,
                path: Some("/".into()),
                secure_attribute_present: true,
                http_only_attribute_present: true,
                ..ParsedCookie::default()
            })
        );

        let parsed = ParsedCookie::from_cookie(&CookieToValidate {
            host_only: false,
            persistent: true,
            ..cookie
        });
        let parsed = parsed.unwrap();
        assert_eq!(parsed.domain, Some("example.com".into()));
        assert_eq!(
            parsed.expiry_time_from_expires_attribute,
            Some(UnixDateTime::from_seconds_since_epoch(42))
        );

        let error = |cookie: CookieToValidate<'_>| ParsedCookie::from_cookie(&cookie).unwrap_err();
        assert_eq!(
            error(CookieToValidate {
                name: "",
                value: "",
                ..cookie
            }),
            "Cookie name and value cannot both be empty"
        );
        assert_eq!(
            error(CookieToValidate { name: "a\n", ..cookie }),
            "Cookie name contains an invalid control character"
        );
        assert_eq!(
            error(CookieToValidate { path: "x", ..cookie }),
            "Cookie path must start with /"
        );
        assert_eq!(
            error(CookieToValidate {
                same_site: SameSite::None,
                secure: false,
                ..cookie
            }),
            "SameSite=None cookies must be secure"
        );
        assert_eq!(
            error(CookieToValidate {
                name: "__secure-a",
                secure: false,
                ..cookie
            }),
            "__Secure- cookies must be secure"
        );
        assert_eq!(
            error(CookieToValidate {
                name: "__Http-a",
                http_only: false,
                ..cookie
            }),
            "__Http- cookies must be HTTP-only"
        );
        assert_eq!(
            error(CookieToValidate {
                name: "__Host-Http-a",
                http_only: false,
                ..cookie
            }),
            "__Host-Http- cookies must be HTTP-only"
        );
        assert_eq!(
            error(CookieToValidate {
                name: "__Host-a",
                host_only: false,
                ..cookie
            }),
            "__Host- cookies must be host-only"
        );
        assert_eq!(
            error(CookieToValidate {
                name: "__Host-a",
                path: "/x",
                ..cookie
            }),
            "__Host- cookies must use path /"
        );
        assert_eq!(
            error(CookieToValidate {
                name: "",
                value: "__HOST-a",
                ..cookie
            }),
            "__Host- cookies must have a name"
        );
        assert_eq!(
            error(CookieToValidate {
                host_only: false,
                domain: "exämple.com",
                ..cookie
            }),
            "Domain must be a string of ASCII characters"
        );
    }
}
