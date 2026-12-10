/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RFC 9462 Discovery of Designated Resolvers: what a resolver says of the encrypted transports it can be asked over.

use crate::message::{RecordData, ResourceType};
use crate::resolver::LookupResult;

/// RFC 9462, 4. Discovery Using Resolver IP Addresses.
/// the client issues a query to that Unencrypted DNS Resolver for the domain name using the SVCB service form with
/// the "dns" scheme
pub const DISCOVERY_NAME: &str = "_dns.resolver.arpa";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// RFC 7858 DNS over TLS.
    Tls,
    /// RFC 8484 DNS over HTTPS.
    Https,
}

/// One way to ask a designated resolver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Designation {
    pub transport: Transport,
    /// The resolver's name, which its certificate is for.
    pub host: String,
    pub port: u16,
    /// Where HTTPS takes queries, such as "/dns-query". Empty for any other transport.
    pub path: String,
}

// RFC 9460, 14.3.2. Initial Contents (of the Service Parameter Keys registry).
const KEY_MANDATORY: u16 = 0;
const KEY_ALPN: u16 = 1;
const KEY_NO_DEFAULT_ALPN: u16 = 2;
const KEY_PORT: u16 = 3;
const KEY_IPV4HINT: u16 = 4;
const KEY_IPV6HINT: u16 = 6;
// RFC 9461, 5. New SvcParamKey "dohpath".
const KEY_DOHPATH: u16 = 7;

struct ServiceBinding {
    priority: u16,
    target: String,
    alpn_ids: Vec<Vec<u8>>,
    port: Option<u16>,
    dohpath: Option<String>,
}

/// RFC 9460, 2.2. RDATA Wire Format.
/// If any RRs are malformed, the client MUST reject the entire RRset and fall back to non-SVCB connection
/// establishment.
struct Malformed;

/// Returns designated resolvers from a `DISCOVERY_NAME` lookup, most preferred first, at most one per transport.
pub fn designations(result: &LookupResult) -> Vec<Designation> {
    let mut bindings = Vec::new();
    for record in &result.records {
        if record.rtype != ResourceType::SVCB {
            continue;
        }
        let RecordData::Unknown(rdata) = &record.data else {
            continue;
        };
        match parse_service_binding(rdata) {
            Ok(Some(binding)) => bindings.push(binding),
            Ok(None) => {}
            Err(Malformed) => return Vec::new(),
        }
    }
    bindings.sort_by_key(|binding| binding.priority);

    let mut designations: Vec<Designation> = Vec::new();
    for binding in bindings {
        let mut transports = Vec::new();
        for alpn_id in &binding.alpn_ids {
            // RFC 9461, 4.1. alpn: "dot" is DNS over TLS, and the HTTP versions are DNS over HTTPS.
            // NB: "h3" and "doq" are left out, as nothing here speaks QUIC to a resolver.
            let transport = match alpn_id.as_slice() {
                b"dot" => Transport::Tls,
                b"h2" | b"http/1.1" => Transport::Https,
                _ => continue,
            };
            if !transports.contains(&transport) {
                transports.push(transport);
            }
        }
        for transport in transports {
            if designations
                .iter()
                .any(|designation| designation.transport == transport)
            {
                continue;
            }
            let (default_port, path) = match transport {
                Transport::Tls => (853, String::new()),
                Transport::Https => {
                    // RFC 9461, 5. New SvcParamKey "dohpath".
                    // If the "alpn" SvcParam indicates support for HTTP, "dohpath" MUST be present.
                    let Some(path) = binding.dohpath.as_deref().and_then(path_of_template) else {
                        continue;
                    };
                    (443, path)
                }
            };
            designations.push(Designation {
                transport,
                host: binding.target.clone(),
                port: binding.port.unwrap_or(default_port),
                path,
            });
        }
    }
    designations
}

// RFC 9461, 5. New SvcParamKey "dohpath".
// The URI Template MUST contain a "dns" variable, and MUST be chosen such that the result after DoH URI Template
// expansion is always a valid and functional ":path" value.
// POST requests omit the dns variable. Only templates with a plain path and a trailing {?dns} are supported.
fn path_of_template(template: &str) -> Option<String> {
    let path = template.strip_suffix("{?dns}")?;
    let is_plain_path = path.starts_with('/')
        && path
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'{' | b'}' | b'?' | b'#'));
    is_plain_path.then(|| path.to_owned())
}

// RFC 9460, 2.2. RDATA Wire Format.
// - a 2-octet field for SvcPriority as an integer in network byte order.
// - the uncompressed, fully qualified TargetName, represented as a sequence of length-prefixed labels per Section
//   3.1 of [RFC1035].
// - the SvcParams, consuming the remainder of the record
// Returns nothing for a record that is well-formed but designates nothing we can use.
fn parse_service_binding(rdata: &[u8]) -> Result<Option<ServiceBinding>, Malformed> {
    let (priority, mut rest) = rdata.split_first_chunk::<2>().ok_or(Malformed)?;
    let priority = u16::from_be_bytes(*priority);

    let mut labels = Vec::new();
    let mut is_host = true;
    loop {
        let (&length, after_length) = rest.split_first().ok_or(Malformed)?;
        let length = usize::from(length);
        // A length this large would be a compression pointer, which the name must not have.
        if length > 63 {
            return Err(Malformed);
        }
        let (label, after_label) = after_length.split_at_checked(length).ok_or(Malformed)?;
        rest = after_label;
        if length == 0 {
            break;
        }
        // The name ends up as the host of a URL and the name that a certificate is checked against.
        is_host &= label
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        labels.push(String::from_utf8_lossy(label).into_owned());
    }

    // "When SvcPriority is 0, the SVCB record is in AliasMode", which designates nothing by itself.
    // "TargetName [of] '.'": in ServiceMode, the owner name, which names no host for the discovery name.
    let mut is_usable = priority != 0 && is_host && !labels.is_empty();

    let mut binding = ServiceBinding {
        priority,
        target: labels.join("."),
        alpn_ids: Vec::new(),
        port: None,
        dohpath: None,
    };

    // - a 2-octet field containing the SvcParamKey as an integer in network byte order.
    // - a 2-octet field containing the length of the SvcParamValue as an integer between 0 and 65535 in network
    //   byte order.
    // - an octet string of this length whose contents are the SvcParamValue in a format determined by the
    //   SvcParamKey.
    // Clients MUST consider an RR malformed if:
    // - the end of the RDATA occurs within a SvcParam.
    // - SvcParamKeys are not in strictly increasing numeric order.
    // - the SvcParamValue for a SvcParamKey does not have the expected format.
    let mut keys = Vec::new();
    let mut mandatory_keys: &[[u8; 2]] = &[];
    while !rest.is_empty() {
        let (key, after_key) = rest.split_first_chunk::<2>().ok_or(Malformed)?;
        let (length, after_length) = after_key.split_first_chunk::<2>().ok_or(Malformed)?;
        let (mut value, after_value) = after_length
            .split_at_checked(usize::from(u16::from_be_bytes(*length)))
            .ok_or(Malformed)?;
        rest = after_value;
        let key = u16::from_be_bytes(*key);
        if keys.last().is_some_and(|&previous_key| key <= previous_key) {
            return Err(Malformed);
        }
        keys.push(key);
        match key {
            // RFC 9460, 7.1.1. Representation.
            // The wire-format value for "alpn" consists of at least one alpn-id prefixed by its length as a single
            // octet [...]. These pairs MUST exactly fill the SvcParamValue; otherwise, the SvcParamValue is malformed.
            // alpn-id = 1*255OCTET
            KEY_ALPN => {
                if value.is_empty() {
                    return Err(Malformed);
                }
                while let Some((&length, after_length)) = value.split_first() {
                    let (alpn_id, after_id) = after_length.split_at_checked(usize::from(length)).ok_or(Malformed)?;
                    if alpn_id.is_empty() {
                        return Err(Malformed);
                    }
                    binding.alpn_ids.push(alpn_id.to_vec());
                    value = after_id;
                }
            }
            // For "no-default-alpn", the presentation and wire-format values MUST be empty.
            KEY_NO_DEFAULT_ALPN if !value.is_empty() => return Err(Malformed),
            // RFC 9460, 7.3. "ipv4hint" and "ipv6hint".
            // The wire format for each parameter is a sequence of IP addresses in network byte order [...]. An empty
            // list of addresses is invalid.
            KEY_IPV4HINT if value.is_empty() || value.len() % 4 != 0 => return Err(Malformed),
            KEY_IPV6HINT if value.is_empty() || value.len() % 16 != 0 => return Err(Malformed),
            KEY_MANDATORY => {
                let (chunks, remainder) = value.as_chunks::<2>();
                if chunks.is_empty() || !remainder.is_empty() {
                    return Err(Malformed);
                }
                mandatory_keys = chunks;
            }
            KEY_PORT => binding.port = Some(u16::from_be_bytes(<[u8; 2]>::try_from(value).map_err(|_| Malformed)?)),
            KEY_DOHPATH => binding.dohpath = Some(std::str::from_utf8(value).map_err(|_| Malformed)?.to_owned()),
            _ => {}
        }
    }

    // RFC 9460, 8. ServiceMode RR Compatibility and Mandatory Keys.
    // If the SVCB RRSet contains [...] keys that the client does not implement, the client MUST ignore the RR.
    // NB: The hints and the default ALPN change nothing here, so they count as implemented.
    // For self-consistency (Section 2.4.3), listed keys MUST also appear in the SvcParams.
    // RFC 9460, 2.4.3. ServiceMode.
    // Clients MUST reject any RR whose recognized SvcParams are not self-consistent.
    is_usable &= mandatory_keys.iter().all(|key| {
        let key = u16::from_be_bytes(*key);
        keys.contains(&key)
            && matches!(
                key,
                KEY_ALPN | KEY_NO_DEFAULT_ALPN | KEY_PORT | KEY_IPV4HINT | KEY_IPV6HINT | KEY_DOHPATH
            )
    });
    Ok(is_usable.then_some(binding))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Class, DomainName, ResourceRecord};

    fn rdata(priority: u16, target: &str, parameters: &[(u16, &[u8])]) -> Vec<u8> {
        let mut rdata = priority.to_be_bytes().to_vec();
        for label in target.split('.').filter(|label| !label.is_empty()) {
            rdata.push(u8::try_from(label.len()).unwrap());
            rdata.extend_from_slice(label.as_bytes());
        }
        rdata.push(0);
        for (key, value) in parameters {
            rdata.extend_from_slice(&key.to_be_bytes());
            rdata.extend_from_slice(&u16::try_from(value.len()).unwrap().to_be_bytes());
            rdata.extend_from_slice(value);
        }
        rdata
    }

    fn result(records: Vec<Vec<u8>>) -> LookupResult {
        LookupResult {
            name: DomainName::from_string(DISCOVERY_NAME),
            records: records
                .into_iter()
                .map(|rdata| ResourceRecord {
                    name: DomainName::from_string(DISCOVERY_NAME),
                    rtype: ResourceType::SVCB,
                    class: Class::IN,
                    ttl: 300,
                    data: RecordData::Unknown(rdata),
                    raw: None,
                })
                .collect(),
            security_status: None,
        }
    }

    fn designation(transport: Transport, host: &str, port: u16, path: &str) -> Designation {
        Designation {
            transport,
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        }
    }

    // What 1.1.1.1 answers with.
    #[test]
    fn each_transport_is_designated_once_in_order_of_priority() {
        let result = result(vec![
            rdata(2, "one.one.one.one", &[(KEY_ALPN, b"\x03dot"), (KEY_PORT, &[3, 85])]),
            rdata(
                1,
                "one.one.one.one",
                &[
                    (KEY_ALPN, b"\x02h2\x02h3"),
                    (KEY_PORT, &[1, 187]),
                    (KEY_DOHPATH, b"/dns-query{?dns}"),
                ],
            ),
        ]);
        assert_eq!(
            designations(&result),
            [
                designation(Transport::Https, "one.one.one.one", 443, "/dns-query"),
                designation(Transport::Tls, "one.one.one.one", 853, ""),
            ]
        );
    }

    #[test]
    fn a_port_left_out_is_the_default_one_of_the_transport() {
        let result = result(vec![
            rdata(1, "dns.google", &[(KEY_ALPN, b"\x03dot")]),
            rdata(
                2,
                "dns.google",
                &[(KEY_ALPN, b"\x02h2\x02h3"), (KEY_DOHPATH, b"/dns-query{?dns}")],
            ),
        ]);
        assert_eq!(
            designations(&result),
            [
                designation(Transport::Tls, "dns.google", 853, ""),
                designation(Transport::Https, "dns.google", 443, "/dns-query"),
            ]
        );
    }

    #[test]
    fn parameters_that_repeat_or_are_out_of_order_make_the_whole_answer_malformed() {
        let repeated: &[(u16, &[u8])] = &[
            (KEY_ALPN, b"\x02h2"),
            (KEY_DOHPATH, b"/dns-query{?dns}"),
            (KEY_DOHPATH, b"/elsewhere{?dns}"),
        ];
        let out_of_order: &[(u16, &[u8])] = &[(KEY_DOHPATH, b"/elsewhere{?dns}"), (KEY_ALPN, b"\x02h2")];
        for malformed in [repeated, out_of_order] {
            let result = result(vec![
                rdata(1, "dns.example", malformed),
                rdata(
                    2,
                    "dns.example",
                    &[(KEY_ALPN, b"\x02h2"), (KEY_DOHPATH, b"/dns-query{?dns}")],
                ),
            ]);
            assert_eq!(designations(&result), []);
        }
    }

    #[test]
    fn transports_we_cannot_speak_are_left_out() {
        let result = result(vec![
            rdata(1, "dns.example", &[(KEY_ALPN, b"\x03doq")]),
            rdata(2, "dns.example", &[(KEY_ALPN, b"\x02h3"), (KEY_DOHPATH, b"/q{?dns}")]),
        ]);
        assert_eq!(designations(&result), []);
    }

    #[test]
    fn https_without_a_usable_path_is_left_out() {
        for dohpath in [
            None,
            Some(&b"/dns-query"[..]),
            Some(b"/{profile}/q{?dns}"),
            Some(b"q{?dns}"),
        ] {
            let mut parameters: Vec<(u16, &[u8])> = vec![(KEY_ALPN, b"\x02h2")];
            if let Some(dohpath) = dohpath {
                parameters.push((KEY_DOHPATH, dohpath));
            }
            let result = result(vec![rdata(1, "dns.example", &parameters)]);
            assert_eq!(designations(&result), [], "{dohpath:?}");
        }
    }

    #[test]
    fn records_that_name_no_host_are_left_out() {
        let result = result(vec![
            // AliasMode.
            rdata(0, "dns.example", &[]),
            // The owner name.
            rdata(1, "", &[(KEY_ALPN, b"\x03dot")]),
            rdata(1, "dns.exa mple", &[(KEY_ALPN, b"\x03dot")]),
            rdata(1, "dns.example:1", &[(KEY_ALPN, b"\x03dot")]),
        ]);
        assert_eq!(designations(&result), []);
    }

    #[test]
    fn a_malformed_port_makes_the_whole_answer_malformed() {
        for port in [&[1][..], &[1, 187, 0]] {
            let result = result(vec![
                rdata(1, "bad.example", &[(KEY_ALPN, b"\x03dot"), (KEY_PORT, port)]),
                rdata(2, "dns.example", &[(KEY_ALPN, b"\x03dot")]),
            ]);
            assert_eq!(designations(&result), [], "{port:?}");
        }
    }

    #[test]
    fn malformed_parameter_values_make_the_whole_answer_malformed() {
        let malformed: [(u16, &[u8]); 7] = [
            (KEY_ALPN, b""),
            (KEY_ALPN, b"\x00\x02h2"),
            (KEY_NO_DEFAULT_ALPN, b"x"),
            (KEY_IPV4HINT, b""),
            (KEY_IPV4HINT, &[127, 0, 0]),
            (KEY_IPV6HINT, &[0; 4]),
            (KEY_MANDATORY, b""),
        ];
        for (key, value) in malformed {
            let mut parameters: Vec<(u16, &[u8])> = vec![(key, value)];
            if key != KEY_ALPN {
                parameters.insert(usize::from(key < KEY_ALPN), (KEY_ALPN, b"\x03dot"));
            }
            let result = result(vec![
                rdata(1, "bad.example", &parameters),
                rdata(2, "dns.example", &[(KEY_ALPN, b"\x03dot")]),
            ]);
            assert_eq!(designations(&result), [], "{key} {value:?}");
        }

        let hinted = rdata(
            1,
            "dns.example",
            &[
                (KEY_ALPN, b"\x03dot"),
                (KEY_NO_DEFAULT_ALPN, b""),
                (KEY_IPV4HINT, &[127, 0, 0, 1]),
                (KEY_IPV6HINT, &[0; 16]),
            ],
        );
        assert_eq!(
            designations(&result(vec![hinted])),
            [designation(Transport::Tls, "dns.example", 853, "")]
        );
    }

    #[test]
    fn records_missing_a_mandatory_key_are_left_out() {
        let result = result(vec![
            rdata(1, "bad.example", &[(KEY_MANDATORY, &[0, 3]), (KEY_ALPN, b"\x03dot")]),
            rdata(2, "dns.example", &[(KEY_ALPN, b"\x03dot")]),
        ]);
        assert_eq!(
            designations(&result),
            [designation(Transport::Tls, "dns.example", 853, "")]
        );
    }

    #[test]
    fn records_with_mandatory_keys_we_do_not_implement_are_left_out() {
        // ech (5), which nothing here does.
        let needs_ech = rdata(
            1,
            "ech.example",
            &[(KEY_MANDATORY, &[0, 5]), (KEY_ALPN, b"\x03dot"), (5, b"ech")],
        );
        let needs_port = rdata(
            2,
            "dns.example",
            &[(KEY_MANDATORY, &[0, 3]), (KEY_ALPN, b"\x03dot"), (KEY_PORT, &[3, 85])],
        );
        assert_eq!(
            designations(&result(vec![needs_ech, needs_port])),
            [designation(Transport::Tls, "dns.example", 853, "")]
        );

        let malformed = rdata(1, "dns.example", &[(KEY_MANDATORY, &[0]), (KEY_ALPN, b"\x03dot")]);
        assert_eq!(designations(&result(vec![malformed])), []);
    }

    #[test]
    fn truncated_records_never_panic() {
        let whole = rdata(
            1,
            "dns.example",
            &[
                (KEY_ALPN, b"\x02h2\x03dot"),
                (KEY_PORT, &[1, 187]),
                (KEY_DOHPATH, b"/dns-query{?dns}"),
            ],
        );
        for length in 0..whole.len() {
            let _ = designations(&result(vec![whole[..length].to_vec()]));
        }
        assert_eq!(designations(&result(vec![whole])).len(), 2);
    }
}
