// SPDX-License-Identifier: GPL-3.0-only
//! Firewall traffic rules as WrtCtrl's editor sees them (TrafficRules.kt): reading, checking and
//! writing. Options the editor doesn't know (ICMP types, limits, times…) are left alone.

use std::collections::BTreeSet;

use super::calls::{UciSection, UciValue, UciValues};
use super::clients::{UciOp, BLOCK_RULE_PREFIX};
use super::extras::{is_ipv4, is_ipv6};

/// Blank `src` is "from this router", blank `dest` is "to this router", "*" is any zone.
/// `src_ip`, `dest_ip` and `dest_port` may hold several entries separated by spaces.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TrafficRule {
    pub name: String,
    pub src: String,
    pub dest: String,
    pub proto: String,
    pub src_ip: String,
    pub dest_ip: String,
    pub dest_port: String,
    pub target: String,
}

pub const TARGETS: [&str; 3] = ["ACCEPT", "REJECT", "DROP"];
pub const PROTOS: [&str; 5] = ["tcp udp", "tcp", "udp", "icmp", "all"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Problem {
    Name,
    Zones,
    SrcIp,
    DestIp,
    Port,
}

/// A new rule's starting point: nothing from the LAN to the internet is refused until the rest is filled in.
pub fn blank(src: &str, dest: &str) -> TrafficRule {
    TrafficRule { src: src.into(), dest: dest.into(), proto: "tcp udp".into(), target: "REJECT".into(), ..TrafficRule::default() }
}

/// fw4 knows "tcp udp", "tcpudp", a list, and nothing at all (which means TCP + UDP).
pub fn normal_proto(raw: &[String]) -> String {
    let p: Vec<String> = raw.iter().flat_map(|r| r.split([' ', ',']).map(|x| x.trim().to_lowercase()).collect::<Vec<_>>()).filter(|x| !x.is_empty()).collect();
    let set: BTreeSet<&str> = p.iter().map(String::as_str).collect();
    if p.is_empty() || p == ["tcpudp"] || set == BTreeSet::from(["tcp", "udp"]) {
        "tcp udp".into()
    } else if p.iter().any(|x| x == "all" || x == "any") {
        "all".into()
    } else {
        p.join(" ")
    }
}

pub fn of(s: &UciSection) -> TrafficRule {
    TrafficRule {
        name: s.opt("name"),
        src: s.opt("src"),
        dest: s.opt("dest"),
        proto: normal_proto(&s.list("proto")),
        src_ip: s.list("src_ip").join(" "),
        dest_ip: s.list("dest_ip").join(" "),
        dest_port: s.list("dest_port").join(" "),
        target: s.opt_or("target", "DROP").to_uppercase(),
    }
}

/// Ports only mean something for TCP and UDP; the firewall refuses a rule that names one for anything else.
pub fn has_ports(proto: &str) -> bool {
    proto.split(' ').any(|p| p == "tcp" || p == "udp")
}

fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_string).collect()
}

/// An address or a network: 192.168.0.50, 192.168.0.0/24, fd00::1, fd00::/64; "!" in front means "everything but".
pub fn is_address(spec: &str) -> bool {
    let s = spec.strip_prefix('!').unwrap_or(spec);
    let (address, bits) = match s.split_once('/') {
        Some((a, b)) => {
            if b.is_empty() || b.len() > 3 || !b.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
            (a, b.parse::<u32>().ok())
        }
        None => (s, None),
    };
    if is_ipv4(address) {
        bits.is_none_or(|b| b <= 32)
    } else if is_ipv6(address) {
        bits.is_none_or(|b| b <= 128)
    } else {
        false
    }
}

/// A port (443) or a range (8000-8010).
pub fn is_port(spec: &str) -> bool {
    let nums: Option<Vec<u32>> = spec.split('-').map(|n| if n.chars().all(|c| c.is_ascii_digit()) { n.parse::<u32>().ok() } else { None }).collect();
    nums.is_some_and(|n| (1..=2).contains(&n.len()) && n.iter().all(|x| (1..=65535).contains(x)) && (n.len() == 1 || n[0] <= n[1]))
}

/// What still has to be put right before `r` can be saved; empty when it can.
pub fn problems(r: &TrafficRule) -> BTreeSet<Problem> {
    let mut out = BTreeSet::new();
    let name = r.name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) || name.starts_with(BLOCK_RULE_PREFIX) {
        out.insert(Problem::Name);
    }
    // From the router to the router isn't a rule.
    if r.src.trim().is_empty() && r.dest.trim().is_empty() {
        out.insert(Problem::Zones);
    }
    if !words(&r.src_ip).iter().all(|w| is_address(w)) {
        out.insert(Problem::SrcIp);
    }
    if !words(&r.dest_ip).iter().all(|w| is_address(w)) {
        out.insert(Problem::DestIp);
    }
    if has_ports(&r.proto) && !words(&r.dest_port).iter().all(|w| is_port(w)) {
        out.insert(Problem::Port);
    }
    out
}

/// True when `r` lets traffic in from a zone that faces the internet (`outside`: the zones that
/// masquerade, or any zone): worth a warning before saving.
pub fn lets_the_internet_in(r: &TrafficRule, outside: &[String]) -> bool {
    r.target == "ACCEPT" && (r.src == "*" || outside.contains(&r.src))
}

fn one_or_list(s: &str) -> UciValue {
    let mut w = words(s);
    if w.len() == 1 { UciValue::S(w.remove(0)) } else { UciValue::L(w) }
}

/// The options to set for `r`. Blank ones aren't in here: see [cleared].
pub fn values(r: &TrafficRule) -> UciValues {
    let mut v: UciValues = vec![("name".into(), r.name.trim().into())];
    if !r.src.trim().is_empty() {
        v.push(("src".into(), r.src.as_str().into()));
    }
    if !r.dest.trim().is_empty() {
        v.push(("dest".into(), r.dest.as_str().into()));
    }
    v.push(("proto".into(), r.proto.as_str().into()));
    if !words(&r.src_ip).is_empty() {
        v.push(("src_ip".into(), one_or_list(&r.src_ip)));
    }
    if !words(&r.dest_ip).is_empty() {
        v.push(("dest_ip".into(), one_or_list(&r.dest_ip)));
    }
    if has_ports(&r.proto) && !words(&r.dest_port).is_empty() {
        v.push(("dest_port".into(), one_or_list(&r.dest_port)));
    }
    v.push(("target".into(), r.target.as_str().into()));
    v
}

/// What an edit sends: only what `r` has other than `shown`, the rule the form was opened with. `now` is the rule on the router.
pub fn edit_ops(r: &TrafficRule, shown: &UciSection, now: &UciSection) -> Vec<UciOp> {
    let was = of(shown);
    let ports = |x: &TrafficRule| if has_ports(&x.proto) { words(&x.dest_port) } else { vec![] };
    let changed = |k: &str| match k {
        "name" => r.name.trim() != was.name,
        "src" => r.src != was.src,
        "dest" => r.dest != was.dest,
        "proto" | "icmp_type" => r.proto != was.proto,
        "src_ip" => words(&r.src_ip) != words(&was.src_ip),
        "dest_ip" => words(&r.dest_ip) != words(&was.dest_ip),
        "dest_port" => ports(r) != ports(&was),
        _ => r.target != was.target,
    };
    let set: UciValues = values(r).into_iter().filter(|(k, _)| changed(k)).collect();
    let gone: Vec<String> = cleared(r, now).into_iter().filter(|k| changed(k)).collect();
    let mut ops = vec![];
    if !set.is_empty() {
        ops.push(UciOp::Set { config: "firewall".into(), section: now.name.clone(), values: set });
    }
    if !gone.is_empty() {
        ops.push(UciOp::Delete { config: "firewall".into(), section: now.name.clone(), options: gone });
    }
    ops
}

/// The options an edited rule must lose because `r` leaves them empty.
pub fn cleared(r: &TrafficRule, old: &UciSection) -> Vec<String> {
    let kept: Vec<String> = values(r).into_iter().map(|(k, _)| k).collect();
    let has = |k: &str| old.options.get(k).is_some();
    let mut gone: Vec<String> = ["src", "dest", "src_ip", "dest_ip", "dest_port"].iter().filter(|k| !kept.iter().any(|x| x == *k) && has(k)).map(|k| k.to_string()).collect();
    // ICMP types only go with ICMP: a rule moved to another protocol must not keep them.
    if !r.proto.split(' ').any(|p| p.contains("icmp")) && has("icmp_type") {
        gone.push("icmp_type".into());
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn section(o: serde_json::Value) -> UciSection {
        UciSection { name: "cfg1".into(), kind: "rule".into(), index: 1, options: o, ..Default::default() }
    }

    #[test]
    fn protocols() {
        let p = |l: &[&str]| normal_proto(&l.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&[]), "tcp udp");
        assert_eq!(p(&["tcpudp"]), "tcp udp");
        assert_eq!(p(&["udp", "tcp"]), "tcp udp");
        assert_eq!(p(&["TCP UDP"]), "tcp udp");
        assert_eq!(p(&["any"]), "all");
        assert_eq!(p(&["icmp"]), "icmp");
        assert_eq!(p(&["tcp", "icmp"]), "tcp icmp");
        assert!(has_ports("tcp udp") && has_ports("udp") && !has_ports("icmp") && !has_ports("all"));
    }

    #[test]
    fn addresses_and_ports() {
        for ok in ["192.168.0.50", "192.168.0.0/24", "fd00::1", "fd00::/64", "!10.0.0.0/8", "0.0.0.0/0"] {
            assert!(is_address(ok), "{ok}");
        }
        for bad in ["", "192.168.0", "192.168.0.0/33", "192.168.0.0/", "fd00::/129", "host.lan", "1.2.3.4/x", "1.2.3.4/1234"] {
            assert!(!is_address(bad), "{bad}");
        }
        for ok in ["443", "8000-8010", "1", "65535"] {
            assert!(is_port(ok), "{ok}");
        }
        for bad in ["", "0", "65536", "9-8", "1-2-3", "a", "-5", "5-", "+5"] {
            assert!(!is_port(bad), "{bad}");
        }
    }

    #[test]
    fn what_is_wrong() {
        let good = TrafficRule { name: "Block cameras".into(), src_ip: "192.168.0.50 192.168.0.51".into(), dest_port: "80 443".into(), ..blank("lan", "wan") };
        assert!(problems(&good).is_empty());
        assert_eq!(problems(&blank("lan", "wan")), BTreeSet::from([Problem::Name]));
        assert!(problems(&TrafficRule { name: "WrtCtrl block x".into(), ..good.clone() }).contains(&Problem::Name));
        assert!(problems(&TrafficRule { name: "x".repeat(65), ..good.clone() }).contains(&Problem::Name));
        assert_eq!(problems(&TrafficRule { src: "".into(), dest: " ".into(), ..good.clone() }), BTreeSet::from([Problem::Zones]));
        assert_eq!(problems(&TrafficRule { src_ip: "lan".into(), dest_ip: "1.2.3".into(), dest_port: "http".into(), ..good.clone() }), BTreeSet::from([Problem::SrcIp, Problem::DestIp, Problem::Port]));
        // A port left in the field doesn't count once the protocol has no ports.
        assert!(problems(&TrafficRule { proto: "icmp".into(), dest_port: "http".into(), ..good.clone() }).is_empty());
        assert!(lets_the_internet_in(&TrafficRule { target: "ACCEPT".into(), src: "wan".into(), ..good.clone() }, &["wan".to_string()]));
        assert!(lets_the_internet_in(&TrafficRule { target: "ACCEPT".into(), src: "*".into(), ..good.clone() }, &[]));
        assert!(!lets_the_internet_in(&TrafficRule { target: "ACCEPT".into(), ..good.clone() }, &["wan".to_string()]));
        assert!(!lets_the_internet_in(&TrafficRule { src: "wan".into(), ..good }, &["wan".to_string()]));
    }

    #[test]
    fn read_and_write() {
        let s = section(json!({"name": "Allow-Ping", "src": "wan", "proto": "icmp", "icmp_type": "echo-request", "family": "ipv4", "target": "accept", "dest_port": ["80", "443"], "src_ip": "10.0.0.1"}));
        let r = of(&s);
        assert_eq!(r, TrafficRule { name: "Allow-Ping".into(), src: "wan".into(), dest: "".into(), proto: "icmp".into(), src_ip: "10.0.0.1".into(), dest_ip: "".into(), dest_port: "80 443".into(), target: "ACCEPT".into() });
        // Unchanged: the ports aren't written for ICMP and must go; the ICMP type stays.
        assert_eq!(values(&r), vec![("name".to_string(), UciValue::S("Allow-Ping".into())), ("src".into(), UciValue::S("wan".into())), ("proto".into(), UciValue::S("icmp".into())), ("src_ip".into(), UciValue::S("10.0.0.1".into())), ("target".into(), UciValue::S("ACCEPT".into()))]);
        assert_eq!(cleared(&r, &s), vec!["dest_port".to_string()]);
        // Moved to TCP with two ports, source address emptied: lists are written as lists, and what was emptied goes, with the ICMP type.
        let edited = TrafficRule { proto: "tcp".into(), src_ip: " ".into(), dest: "lan".into(), ..r };
        let v = values(&edited);
        assert!(v.contains(&("dest_port".to_string(), UciValue::L(vec!["80".into(), "443".into()]))));
        assert!(v.contains(&("dest".to_string(), UciValue::S("lan".into()))));
        assert!(!v.iter().any(|(k, _)| k == "src_ip"));
        assert_eq!(cleared(&edited, &s), vec!["src_ip".to_string(), "icmp_type".to_string()]);
        // An edit writes only what was changed, over what is there now.
        let now = section(json!({"name": "Allow-Ping", "src": "wan", "proto": "icmp", "icmp_type": "echo-request", "limit": "5/sec", "target": "ACCEPT", "src_ip": "10.0.0.9"}));
        assert!(edit_ops(&of(&s), &s, &now).is_empty());
        assert_eq!(edit_ops(&TrafficRule { target: "DROP".into(), ..of(&s) }, &s, &now), vec![UciOp::Set { config: "firewall".into(), section: "cfg1".into(), values: vec![("target".into(), "DROP".into())] }]);
        let ops = edit_ops(&edited, &s, &now);
        assert!(matches!(&ops[0], UciOp::Set { values, .. } if values.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>() == ["dest", "proto", "dest_port"]), "{ops:?}");
        assert!(matches!(&ops[1], UciOp::Delete { options, .. } if options == &["src_ip", "icmp_type"]), "{ops:?}");
        // A rule without a target drops, as fw4 does.
        assert_eq!(of(&section(json!({"name": "x"}))).target, "DROP");
    }
}
