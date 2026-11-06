//! Which destinations a rule may name, and which the decider lets through.
//!
//! A sandbox shares the `control` network with `postgres`, `control-api` and
//! `egress-proxy`, and it has a loopback and a link-local address of its own.
//! A rule that names one of those does not open a website, it opens the inside
//! of the platform; the same is true of a wildcard that covers a whole
//! top-level domain. This module is the one place that says what "internal"
//! means, so the two rule writers (a quick allow and a stored rule) and the
//! egress decider cannot drift apart (ADR 0074).
//!
//! Two questions are kept apart on purpose:
//!
//! - [`refuse_pattern`] answers whether a *rule* may name a destination. A
//!   compose service name, `localhost`, loopback, link-local and a wildcard
//!   over a whole top-level domain are refused for every role; a private
//!   address (RFC 1918, CGNAT, ULA) is refused for everyone except an
//!   administrator, because a LAN model endpoint such as `10.90.92.30` is a
//!   real destination an operator has to be able to release.
//! - [`is_internal`] answers whether a *request* is aimed inside, and
//!   [`explicit_allow`] is the one exception the decider grants: a rule that
//!   names exactly this host and covers this request. Wildcards, suffix
//!   matchers, CIDR prefixes, temporary windows and "allow everything" never
//!   cross the floor.
//!
//! The floor is a classification, not a lookup: it needs no DNS, so it cannot
//! be reordered by a resolver.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::policy::{MatchSubject, MatcherKind, NetworkRule, RuleAction};

/// Name suffixes that only the platform's own networks resolve.
///
/// `.internal` is the name reserved for a private network, `.local` is mDNS,
/// and `.lan`, `.home`, `.home.arpa`, `.corp` and `.intranet` are what a home
/// or office router hands out. A name under one of them is not a public
/// destination, whatever a resolver answers today.
const LOCAL_SUFFIXES: [&str; 7] = [
    ".internal",
    ".local",
    ".lan",
    ".home",
    ".home.arpa",
    ".corp",
    ".intranet",
];

/// What a host name or address points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// A destination on the public internet.
    Public,
    /// A private or reserved address: RFC 1918, CGNAT, ULA, multicast,
    /// documentation ranges. An administrator may allow one.
    Private,
    /// The loopback or unspecified address, and `localhost`.
    Loopback,
    /// `169.254.0.0/16` or `fe80::/10`. The metadata service lives there.
    LinkLocal,
    /// A name only the platform resolves: a compose service name, or a name
    /// under one of [`LOCAL_SUFFIXES`].
    Local,
    /// A pattern wider than one site: `*`, `*.com`, `*.example`.
    TooBroad,
}

/// Classify one destination the way a rule or a request writes it.
///
/// Uppercase, a trailing dot and the same name with a leading `*.` are all read
/// as the same thing, because the stored rule is compared verbatim elsewhere
/// and two spellings of one destination must not be two classes.
pub fn classify(host: &str) -> Destination {
    let normalised = normalise(host);
    if normalised.is_empty() {
        return Destination::Local;
    }
    let (wildcard, name) = match normalised.strip_prefix("*.") {
        Some(rest) => (true, rest.to_string()),
        None => (false, normalised.clone()),
    };
    if name == "*" {
        return Destination::TooBroad;
    }
    // A wildcard over a single label is a whole top-level domain: `*.com` is
    // every `.com` in existence, and no single decision was ever about that.
    if wildcard && !name.contains('.') {
        return Destination::TooBroad;
    }
    // A CIDR prefix is classified by the network address it starts at. A prefix
    // does not get wider than its own base: `10.0.0.0/7` stays private.
    if let Some((base, _length)) = name.split_once('/')
        && let Some(address) = parse_address(base)
    {
        return classify_address(address);
    }
    if let Some(address) = parse_address(&name) {
        return classify_address(address);
    }
    if name == "localhost" || name.ends_with(".localhost") {
        return Destination::Loopback;
    }
    if !name.contains('.') {
        // A compose service name (`postgres`, `control-api`, `egress-proxy`)
        // and every other name without a dot: the public internet has none.
        return Destination::Local;
    }
    if LOCAL_SUFFIXES.iter().any(|suffix| name.ends_with(suffix)) {
        return Destination::Local;
    }
    Destination::Public
}

/// Whether a request to this host points inside the platform.
///
/// A request carries a single host, so [`Destination::TooBroad`] cannot occur;
/// every other class that is not public counts as internal.
pub fn is_internal(host: &str) -> bool {
    !matches!(classify(host), Destination::Public)
}

/// Why a rule may not name this host, or `None` when it may.
///
/// `admin` is the caller's role. A private address is the one class an
/// administrator may allow: a LAN model endpoint is a real destination, and the
/// person who runs the network is the one who decides about it. Everything else
/// is refused for every role, because a compose service name, `localhost`,
/// loopback and link-local are not destinations at all — they are the platform
/// looking at itself.
pub fn refuse_pattern(host: &str, admin: bool) -> Option<String> {
    let host = host.trim();
    match classify(host) {
        Destination::Public => None,
        Destination::Private if admin => None,
        Destination::Private => Some(format!(
            "{host} is a private address. Only an administrator can allow one; ask an administrator to add it to a policy."
        )),
        Destination::Loopback => Some(format!(
            "{host} is a loopback destination. No rule may name it: a sandbox reaches the platform's own services only through the platform."
        )),
        Destination::LinkLocal => Some(format!(
            "{host} is a link-local address, where the metadata service lives. No rule may name it."
        )),
        Destination::Local => Some(format!(
            "{host} is a name only the platform resolves. No rule may name it, and a sandbox shares that network with the control plane and its database."
        )),
        Destination::TooBroad => Some(format!(
            "{host} is wider than one decision. Name a site such as example.com, not a whole top-level domain."
        )),
    }
}

/// The sentence the decider gives for a request that hit the floor.
pub fn refusal_explanation(host: &str) -> String {
    format!(
        "{host} is an internal destination. Only an allow rule that names this exact host reaches it; a wildcard, a CIDR prefix, a temporary window and \"allow everything\" do not."
    )
}

/// Whether an enabled allow rule names exactly this host and covers the request.
///
/// "Exactly" means the rule carries no `*` for the host: a wildcard release
/// (`*.example.com`), a suffix matcher, a CIDR prefix and an `any` rule are all
/// decisions about a neighbourhood, and none of them is the deliberate
/// per-destination decision the floor asks for. The rule also has to match the
/// port and protocol of the request, so a rule written for `:443` does not
/// carry `:22`.
pub fn explicit_allow(subject: &MatchSubject<'_>, rules: &[NetworkRule]) -> bool {
    rules
        .iter()
        .filter(|rule| rule.enabled && rule.action == RuleAction::Allow)
        .filter(|rule| names_exactly(rule, subject.host))
        .any(|rule| {
            if rule.matchers.is_empty() {
                // A legacy row keeps meaning what its flat columns say.
                rule.port.is_none() || rule.port == Some(subject.port)
            } else {
                rule.matchers.iter().all(|matcher| matcher.matches(subject))
            }
        })
}

/// Whether one rule names this host without any wildcard.
fn names_exactly(rule: &NetworkRule, host: &str) -> bool {
    let wanted = normalise(host);
    let values: Vec<&str> = if rule.matchers.is_empty() {
        vec![rule.host.as_str()]
    } else {
        rule.matchers
            .iter()
            .filter(|matcher| matcher.kind == MatcherKind::Host)
            .filter_map(|matcher| matcher.value.as_deref())
            .collect()
    };
    values
        .iter()
        .any(|value| !value.contains('*') && normalise(value) == wanted)
}

/// One spelling for every comparison: lowercase, no surrounding space, no
/// trailing dot. A host name is case-insensitive, and `.` at the end is the
/// same name in absolute form.
fn normalise(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// An IP literal, including the bracketed IPv6 form a proxy target uses.
fn parse_address(name: &str) -> Option<IpAddr> {
    if let Ok(address) = name.parse::<IpAddr>() {
        return Some(address);
    }
    let inner = name.strip_prefix('[').and_then(|rest| rest.strip_suffix(']'))?;
    inner.parse().ok()
}

/// Classify one address.
fn classify_address(address: IpAddr) -> Destination {
    match address {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => classify_v6(v6),
    }
}

/// Classify one IPv4 address.
fn classify_v4(address: Ipv4Addr) -> Destination {
    let octets = address.octets();
    if address.is_loopback() || address.is_unspecified() {
        Destination::Loopback
    } else if address.is_link_local() {
        Destination::LinkLocal
    } else if address.is_private()
        || address.is_multicast()
        || address.is_broadcast()
        || address.is_documentation()
        // Carrier-grade NAT, 100.64.0.0/10.
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        // "This network", 0.0.0.0/8.
        || octets[0] == 0
    {
        Destination::Private
    } else {
        Destination::Public
    }
}

/// Classify one IPv6 address, reading an IPv4-mapped address as the IPv4 one.
fn classify_v6(address: Ipv6Addr) -> Destination {
    if let Some(mapped) = address.to_ipv4_mapped() {
        return classify_v4(mapped);
    }
    if address.is_loopback() || address.is_unspecified() {
        Destination::Loopback
    } else if address.is_unicast_link_local() {
        Destination::LinkLocal
    } else if address.is_unique_local() || address.is_multicast() {
        Destination::Private
    } else {
        Destination::Public
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_public_site_is_public() {
        for host in ["example.com", "api.example.com", "*.example.com", "speedtest.net"] {
            assert_eq!(classify(host), Destination::Public, "{host}");
        }
    }

    #[test]
    fn compose_service_names_and_localhost_are_local() {
        for host in ["postgres", "control-api", "egress-proxy", "host.openshell.internal"] {
            assert_eq!(classify(host), Destination::Local, "{host}");
        }
        assert_eq!(classify("localhost"), Destination::Loopback);
        assert_eq!(classify("LOCALHOST."), Destination::Loopback);
        assert_eq!(classify("api.localhost"), Destination::Loopback);
    }

    #[test]
    fn loopback_and_link_local_addresses_are_recognised() {
        for host in ["127.0.0.1", "127.1.2.3", "0.0.0.0", "::1", "[::1]"] {
            assert_eq!(classify(host), Destination::Loopback, "{host}");
        }
        for host in ["169.254.169.254", "fe80::1", "[fe80::1]"] {
            assert_eq!(classify(host), Destination::LinkLocal, "{host}");
        }
    }

    #[test]
    fn private_addresses_are_private() {
        for host in [
            "10.0.0.5",
            "10.90.92.30",
            "172.16.4.2",
            "192.168.55.50",
            "100.64.1.1",
            "fd00::1",
        ] {
            assert_eq!(classify(host), Destination::Private, "{host}");
        }
    }

    #[test]
    fn a_mapped_address_is_read_as_its_ipv4_form() {
        assert_eq!(classify("::ffff:127.0.0.1"), Destination::Loopback);
        assert_eq!(classify("::ffff:10.0.0.5"), Destination::Private);
        assert_eq!(classify("::ffff:93.184.216.34"), Destination::Public);
    }

    #[test]
    fn a_wildcard_over_a_top_level_domain_is_too_broad() {
        for host in ["*.com", "*.example", "*", "*.postgres"] {
            assert_eq!(classify(host), Destination::TooBroad, "{host}");
        }
    }

    #[test]
    fn a_cidr_prefix_is_classified_by_its_base_address() {
        assert_eq!(classify("10.0.0.0/8"), Destination::Private);
        assert_eq!(classify("192.168.0.0/16"), Destination::Private);
        assert_eq!(classify("169.254.0.0/16"), Destination::LinkLocal);
        assert_eq!(classify("8.8.8.0/24"), Destination::Public);
    }

    #[test]
    fn a_member_may_not_name_an_internal_destination() {
        for host in [
            "postgres",
            "control-api",
            "localhost",
            "127.0.0.1",
            "169.254.169.254",
            "8.8.8.8",
            "*.com",
        ] {
            let accepted = host == "8.8.8.8";
            assert!(
                refuse_pattern(host, false).is_none() == accepted,
                "{host} for a member"
            );
        }
    }

    #[test]
    fn an_administrator_may_allow_a_private_address_but_nothing_else_internal() {
        assert!(refuse_pattern("10.90.92.30", true).is_none());
        assert!(refuse_pattern("192.168.55.50", true).is_none());
        for host in ["postgres", "localhost", "127.0.0.1", "169.254.169.254", "*.com"] {
            assert!(
                refuse_pattern(host, true).is_some(),
                "{host} must stay refused for an administrator too"
            );
        }
    }

    fn allow_rule(host: &str, matchers: Vec<crate::domain::policy::Matcher>) -> NetworkRule {
        NetworkRule {
            id: uuid::Uuid::nil(),
            environment_id: uuid::Uuid::nil(),
            policy_id: None,
            sandbox_id: None,
            name: format!("allow {host}"),
            action: RuleAction::Allow,
            host: host.to_string(),
            port: None,
            protocol: crate::domain::policy::RuleProtocol::Tcp,
            methods: vec![],
            binaries: vec![],
            matchers,
            enforcement: crate::domain::policy::Enforcement::Enforced,
            priority: 100,
            enabled: true,
            version: 1,
        }
    }

    fn subject<'a>(host: &'a str, port: i32) -> MatchSubject<'a> {
        MatchSubject {
            host,
            port,
            protocol: Some("https"),
            method: None,
            binary: None,
        }
    }

    #[test]
    fn only_an_exact_host_rule_names_an_internal_destination() {
        let wildcard = allow_rule(
            "*.internal.example",
            vec![crate::domain::policy::Matcher {
                kind: MatcherKind::Host,
                value: Some("*.internal.example".into()),
            }],
        );
        assert!(!explicit_allow(&subject("db.internal.example", 443), &[wildcard]));

        let exact = allow_rule(
            "10.0.0.5",
            vec![crate::domain::policy::Matcher {
                kind: MatcherKind::Host,
                value: Some("10.0.0.5".into()),
            }],
        );
        assert!(explicit_allow(&subject("10.0.0.5", 443), &[exact]));

        let any = allow_rule(
            "*",
            vec![crate::domain::policy::Matcher {
                kind: MatcherKind::Any,
                value: None,
            }],
        );
        assert!(!explicit_allow(&subject("10.0.0.5", 443), &[any]));
    }

    #[test]
    fn an_exact_rule_pinned_to_another_port_does_not_count() {
        let rule = allow_rule(
            "10.0.0.5",
            vec![
                crate::domain::policy::Matcher {
                    kind: MatcherKind::Host,
                    value: Some("10.0.0.5".into()),
                },
                crate::domain::policy::Matcher {
                    kind: MatcherKind::Port,
                    value: Some("443".into()),
                },
            ],
        );
        assert!(explicit_allow(&subject("10.0.0.5", 443), std::slice::from_ref(&rule)));
        assert!(!explicit_allow(&subject("10.0.0.5", 22), &[rule]));
    }

    #[test]
    fn a_legacy_rule_without_matchers_still_names_its_host() {
        let rule = allow_rule("10.0.0.5", vec![]);
        assert!(explicit_allow(&subject("10.0.0.5", 443), &[rule]));
    }
}
