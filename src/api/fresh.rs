// SPDX-License-Identifier: GPL-3.0-only
//! Changes start from what the router has at that moment, not from the page (Uci.kt, StaticLeases.kt,
//! PortForwards.kt): a page may have been open for a while. Only what was changed is written; an entry
//! that is gone, was changed meanwhile or can't be read means nothing is written.

use serde_json::{json, Value};

use super::calls::{norm_mac, parse_uci, vals, UciSection, UciValue, UciValues, WifiIface};
use super::clients::{BlockRules, UciOp};
use super::{RouterError, Ubus};

type R<T> = Result<T, RouterError>;

/// How what's on the router isn't what a change was made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The entry isn't there any more, or it was changed meanwhile.
    Gone,
    /// The router answered, but not with settings WrtCtrl can read.
    Unreadable,
    /// The device has a static lease already.
    HasLease,
    /// The device is blocked already.
    IsBlocked,
}

fn no<T>(w: Why) -> R<T> {
    Err(RouterError::NotAsExpected(w))
}

/// The sections of `kind` in uci's own answer; anything that doesn't look like one is an error, never "no sections".
fn read(answer: &Value, kind: &str) -> R<Vec<UciSection>> {
    let one = |v: &Value| v.is_string() || v.is_number() || v.is_boolean();
    let value = |v: &Value| one(v) || v.as_array().is_some_and(|a| a.iter().all(one));
    let ok = |v: &Value| v.as_object().is_some_and(|o| o.get(".type").and_then(|t| t.as_str()) == Some(kind) && o.iter().all(|(k, x)| k.starts_with('.') || value(x)));
    match answer.get("values").and_then(|v| v.as_object()) {
        Some(m) if m.values().all(ok) => Ok(parse_uci(&answer["values"])),
        _ => no(Why::Unreadable),
    }
}

/// `shown`, a section on the page, as it is on the router now. One without a name of its own (cfg0a92bd) is
/// named by the router after its place: when an entry above it is deleted, the same name belongs to another
/// one. So its content has to be the same still, apart from `option`, the one that is about to be set.
fn now<'a>(list: &'a [UciSection], shown: &UciSection, option: &str) -> R<&'a UciSection> {
    let rest = |s: &UciSection| {
        let mut o = s.options.clone();
        if let Some(m) = o.as_object_mut() {
            m.remove(option);
        }
        o
    };
    list.iter().find(|s| s.name == shown.name && s.kind == shown.kind && (!shown.anonymous || rest(s) == rest(shown))).map_or(no(Why::Gone), Ok)
}

impl Ubus {
    /// The sections of `kind` as the router has them now, for the moment just before a change. The PIN is
    /// asked before that, not between reading and writing, and in read-only mode nothing is asked at all.
    pub async fn uci_fresh(&self, config: &str, kind: &str) -> R<Vec<UciSection>> {
        self.before_change().await?;
        read(&self.call("uci", "get", json!({ "config": config, "type": kind }), false).await?, kind)
    }

    /// `shown` as it is now.
    pub async fn uci_now(&self, config: &str, shown: &UciSection) -> R<UciSection> {
        now(&self.uci_fresh(config, &shown.kind).await?, shown, "").cloned()
    }

    /// Stages switching `shown` on or off with its "enabled" option.
    pub async fn uci_enable(&self, config: &str, shown: &UciSection, on: bool) -> R<()> {
        let list = self.uci_fresh(config, &shown.kind).await?;
        self.uci_set(config, &now(&list, shown, "enabled")?.name, &vals(&[("enabled", if on { "1" } else { "0" }.into())])).await
    }

    /// Stages deleting `shown`.
    pub async fn uci_remove(&self, config: &str, shown: &UciSection) -> R<()> {
        let s = self.uci_now(config, shown).await?;
        self.uci_delete(config, &s.name, &[]).await
    }

    /// Stages what `values` has other than `shown`.
    pub async fn uci_change(&self, config: &str, shown: &UciSection, values: UciValues) -> R<()> {
        let s = self.uci_now(config, shown).await?;
        if values.is_empty() { Ok(()) } else { self.uci_set(config, &s.name, &values).await }
    }

    /// Stages switching these Wi-Fi networks on or off; none of them when one isn't that network any more.
    pub async fn wifi_enable(&self, shown: &[WifiIface], on: bool) -> R<()> {
        for s in wifi(&self.uci_fresh("wireless", "wifi-iface").await?, shown)? {
            self.uci_set("wireless", &s, &vals(&[("disabled", if on { "0" } else { "1" }.into())])).await?;
        }
        Ok(())
    }

    /// The section of a Wi-Fi network, when it still is that network.
    pub async fn wifi_now(&self, shown: &WifiIface) -> R<String> {
        Ok(wifi(&self.uci_fresh("wireless", "wifi-iface").await?, std::slice::from_ref(shown))?.remove(0))
    }

    /// Stages switching a WireGuard peer on or off, when the section still has its public key.
    pub async fn peer_enable(&self, iface: &str, section: &str, public_key: &str, on: bool) -> R<()> {
        let s = peer(&self.uci_fresh("network", &format!("wireguard_{iface}")).await?, section, public_key)?;
        self.uci_set("network", &s, &vals(&[("disabled", if on { "0" } else { "1" }.into())])).await
    }

    /// Makes the lease of `mac` static; with `shown` changes that one, with the old address in it.
    pub async fn stage_static_lease(&self, mac: &str, ip: &str, name: &str, shown: Option<(&UciSection, &str)>) -> R<()> {
        let hosts = self.uci_fresh("dhcp", "host").await?;
        self.stage(&match shown {
            None => leases::add_ops(&hosts, mac, ip, name)?,
            Some((s, old)) => leases::edit_ops(&hosts, s, old, mac, ip, name)?,
        })
        .await
    }

    /// Removes the static lease of `mac` from `shown`, or all of `shown` without a `mac`.
    pub async fn stage_remove_lease(&self, shown: &UciSection, mac: Option<&str>) -> R<()> {
        self.stage(&leases::remove_ops(&self.uci_fresh("dhcp", "host").await?, shown, mac)?).await
    }

    /// Refuses when one of `macs` is blocked already (the page may not have been able to read that).
    pub async fn not_blocked_yet(&self, macs: &[String]) -> R<()> {
        let rules = self.uci_fresh("firewall", "rule").await?;
        let blocked = |m: &String| rules.iter().any(|r| BlockRules::is_ours(r) && r.words("src_mac").iter().any(|x| norm_mac(x) == norm_mac(m)));
        if macs.iter().any(blocked) { no(Why::IsBlocked) } else { Ok(()) }
    }
}

fn wifi(list: &[UciSection], shown: &[WifiIface]) -> R<Vec<String>> {
    // (Newer versions can put one network on several radios.)
    shown.iter().map(|w| list.iter().find(|s| s.name == w.section && s.opt("ssid") == w.ssid && s.words("device").contains(&w.radio)).map_or(no(Why::Gone), |s| Ok(s.name.clone()))).collect()
}

fn peer(list: &[UciSection], section: &str, public_key: &str) -> R<String> {
    list.iter().find(|s| s.name == section && s.opt("public_key") == public_key).map_or(no(Why::Gone), |s| Ok(s.name.clone()))
}

/// Static leases (uci dhcp host sections). One can hold several MAC addresses (a laptop's Wi-Fi and its
/// dock): only the one it's about changes.
pub mod leases {
    use super::*;

    pub fn macs(host: &UciSection) -> Vec<String> {
        host.words("mac")
    }

    fn same(a: &str, b: &str) -> bool {
        a.eq_ignore_ascii_case(b) || (!norm_mac(a).is_empty() && norm_mac(a) == norm_mac(b))
    }

    pub fn has(host: &UciSection, mac: &str) -> bool {
        macs(host).iter().any(|m| same(m, mac))
    }

    /// A name as the form offers it: only what a host name may have.
    pub fn form_name(raw: &str) -> String {
        raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect::<String>().trim_matches('-').to_string()
    }

    /// One option with spaces stays one option, a list stays a list.
    fn as_written(host: &UciSection, macs: Vec<String>) -> UciValue {
        if host.options.get("mac").is_some_and(|m| m.is_array()) { UciValue::L(macs) } else { UciValue::S(macs.join(" ")) }
    }

    fn set(host: &UciSection, values: UciValues) -> UciOp {
        UciOp::Set { config: "dhcp".into(), section: host.name.clone(), values }
    }

    fn delete(host: &UciSection) -> Vec<UciOp> {
        vec![UciOp::Delete { config: "dhcp".into(), section: host.name.clone(), options: vec![] }]
    }

    pub fn add_ops(hosts: &[UciSection], mac: &str, ip: &str, name: &str) -> R<Vec<UciOp>> {
        if hosts.iter().any(|h| has(h, mac)) {
            return no(Why::HasLease);
        }
        Ok(vec![UciOp::Add { config: "dhcp".into(), kind: "host".into(), values: vals(&[("name", name.into()), ("mac", mac.into()), ("ip", ip.into()), ("dns", "1".into())]) }])
    }

    /// `shown` is the lease as the form got it, with `old` in it (blank: it has no address yet); only what the
    /// form changed is written.
    pub fn edit_ops(hosts: &[UciSection], shown: &UciSection, old: &str, mac: &str, ip: &str, name: &str) -> R<Vec<UciOp>> {
        let host = now(hosts, shown, "")?;
        if !old.is_empty() && !has(host, old) {
            return no(Why::Gone);
        }
        let mut v: UciValues = vec![];
        if name != form_name(&shown.opt("name")) {
            v.push(("name".into(), name.into()));
        }
        if ip != shown.opt("ip") {
            v.push(("ip".into(), ip.into()));
        }
        if !same(mac, old) {
            if hosts.iter().any(|h| has(h, mac)) {
                return no(Why::HasLease);
            }
            let mut list = macs(host);
            match list.iter_mut().find(|m| !old.is_empty() && same(m, old)) {
                Some(m) => *m = mac.into(),
                None => list.push(mac.into()),
            }
            v.push(("mac".into(), as_written(host, list)));
        }
        Ok(if v.is_empty() { vec![] } else { vec![set(host, v)] })
    }

    /// Removes the lease of `mac`; the other addresses of its section keep theirs. Without a `mac`, the whole section.
    pub fn remove_ops(hosts: &[UciSection], shown: &UciSection, mac: Option<&str>) -> R<Vec<UciOp>> {
        let host = now(hosts, shown, "")?;
        let Some(mac) = mac else { return Ok(delete(host)) };
        if !has(host, mac) {
            return no(Why::Gone);
        }
        let left: Vec<String> = macs(host).into_iter().filter(|m| !same(m, mac)).collect();
        Ok(if left.is_empty() { delete(host) } else { vec![set(host, vec![("mac".into(), as_written(host, left))])] })
    }
}

fn set_options(pool: &UciSection, l: Vec<String>) -> UciOp {
    UciOp::Set { config: "dhcp".into(), section: pool.name.clone(), values: vec![("dhcp_option".into(), UciValue::L(l))] }
}

/// The DHCP options of `pool` (as the router has it now) with one more; the others stay.
pub fn option_added(pool: &UciSection, option: &str) -> Vec<UciOp> {
    let mut l = pool.list("dhcp_option");
    if l.iter().any(|x| x == option) {
        return vec![];
    }
    l.push(option.into());
    vec![set_options(pool, l)]
}

/// The same with one less.
pub fn option_removed(pool: &UciSection, option: &str) -> R<Vec<UciOp>> {
    let mut l = pool.list("dhcp_option");
    let Some(i) = l.iter().position(|x| x == option) else { return no(Why::Gone) };
    l.remove(i);
    Ok(vec![if l.is_empty() { UciOp::Delete { config: "dhcp".into(), section: pool.name.clone(), options: vec!["dhcp_option".into()] } } else { set_options(pool, l) }])
}

/// A port forward (firewall redirect) as the form edits it.
#[derive(Clone, Debug, PartialEq)]
pub struct Forward {
    pub name: String,
    pub proto: String,
    pub external_port: String,
    pub internal_ip: String,
    /// Empty: the same as the external one.
    pub internal_port: String,
}

impl Forward {
    pub fn of(r: &UciSection) -> Forward {
        Forward { name: r.opt("name"), proto: super::rules::normal_proto(&r.list("proto")), external_port: r.opt("src_dport"), internal_ip: r.opt("dest_ip"), internal_port: r.opt("dest_port") }
    }

    fn port(&self) -> UciValue {
        if self.internal_port.is_empty() { self.external_port.as_str().into() } else { self.internal_port.as_str().into() }
    }

    /// A new forward, from the internet to the home network.
    pub fn values(&self) -> UciValues {
        vals(&[("name", self.name.as_str().into()), ("src", "wan".into()), ("src_dport", self.external_port.as_str().into()), ("dest", "lan".into()), ("dest_ip", self.internal_ip.as_str().into()), ("dest_port", self.port()), ("proto", self.proto.as_str().into()), ("target", "DNAT".into()), ("enabled", "1".into())])
    }

    /// The options that this one has other than `shown`, the forward the form was opened with: its zones, its
    /// target and the rest stay as they are.
    pub fn changes(&self, shown: &UciSection) -> UciValues {
        let was = Forward::of(shown);
        let mut v: UciValues = vec![];
        for (key, new, old) in [("name", &self.name, &was.name), ("proto", &self.proto, &was.proto), ("src_dport", &self.external_port, &was.external_port), ("dest_ip", &self.internal_ip, &was.internal_ip)] {
            if new != old {
                v.push((key.into(), new.as_str().into()));
            }
        }
        if self.internal_port != was.internal_port {
            v.push(("dest_port".into(), self.port()));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "AA:BB:CC:00:00:01";
    const B: &str = "AA:BB:CC:00:00:02";
    const C: &str = "AA:BB:CC:00:00:03";
    const D: &str = "AA:BB:CC:00:00:04";

    fn section(name: &str, kind: &str, options: Value) -> UciSection {
        UciSection { name: name.into(), kind: kind.into(), options, ..Default::default() }
    }
    fn why<T: std::fmt::Debug>(r: R<T>) -> Why {
        match r {
            Err(RouterError::NotAsExpected(w)) => w,
            r => panic!("{r:?}"),
        }
    }
    fn set(values: UciValues) -> Vec<UciOp> {
        vec![UciOp::Set { config: "dhcp".into(), section: "laptop".into(), values }]
    }

    #[test]
    fn an_odd_answer_is_never_no_entries() {
        assert_eq!(read(&json!({"values": {}}), "host").unwrap(), vec![]);
        let good = json!({"values": {"cfg1": {".name": "cfg1", ".type": "host", ".anonymous": true, ".index": 3, "mac": [A], "ip": "192.168.0.9"}}});
        let l = read(&good, "host").unwrap();
        assert!(l[0].anonymous && l[0].name == "cfg1" && l[0].options.get(".type").is_none());
        for bad in [json!({}), json!({"values": null}), json!({"values": []}), json!({"values": {"a": "x"}}), json!({"values": {"a": {".type": "domain"}}}), json!({"values": {"a": {".type": "host", "mac": null}}}), json!({"values": {"a": {".type": "host", "mac": {"x": 1}}}}), json!({"values": {"a": {".type": "host", "mac": [null]}}})] {
            assert_eq!(why(read(&bad, "host")), Why::Unreadable, "{bad}");
        }
    }

    #[test]
    fn another_entry_in_the_same_place_isnt_the_one_shown() {
        let unnamed = |o: Value| UciSection { anonymous: true, ..section("cfg0123ab", "host", o) };
        let shown = unnamed(json!({"mac": A, "ip": "192.168.0.10"}));
        assert_eq!(now(std::slice::from_ref(&shown), &shown, "").unwrap(), &shown);
        assert_eq!(why(now(&[unnamed(json!({"mac": B, "ip": "192.168.0.11"}))], &shown, "")), Why::Gone);
        assert_eq!(why(leases::remove_ops(&[unnamed(json!({"mac": B}))], &shown, None)), Why::Gone);
        assert_eq!(why(now(&[UciSection { kind: "domain".into(), ..shown.clone() }], &shown, "")), Why::Gone);
        assert_eq!(why(now(&[], &shown, "")), Why::Gone);
        // Switched meanwhile: that is what is about to be set anyway.
        let off = [unnamed(json!({"mac": A, "ip": "192.168.0.10", "enabled": "0"}))];
        assert!(now(&off, &shown, "enabled").is_ok() && now(&off, &shown, "").is_err());
        // With a name of its own it's the same entry, whatever was changed in it.
        assert!(now(&[section("laptop", "host", json!({"mac": A, "leasetime": "2h"}))], &section("laptop", "host", json!({"mac": A})), "").is_ok());
    }

    #[test]
    fn a_lease_keeps_its_other_devices() {
        let laptop = section("laptop", "host", json!({"name": "laptop", "mac": [A, B], "ip": "192.168.0.10", "leasetime": "2h"}));
        let hosts = [laptop.clone(), section("tv", "host", json!({"mac": C, "ip": "192.168.0.20"}))];
        // Only what the form changed.
        assert_eq!(leases::edit_ops(&hosts, &laptop, A, A, "192.168.0.11", "laptop").unwrap(), set(vals(&[("ip", "192.168.0.11".into())])));
        assert_eq!(leases::edit_ops(&hosts, &laptop, A, "aa-bb-cc-00-00-01", "192.168.0.10", "laptop").unwrap(), vec![]);
        assert_eq!(leases::edit_ops(&hosts, &laptop, B, D, "192.168.0.10", "laptop").unwrap(), set(vec![("mac".into(), UciValue::L(vec![A.into(), D.into()]))]));
        assert_eq!(why(leases::edit_ops(&hosts, &laptop, A, C, "192.168.0.10", "laptop")), Why::HasLease);
        assert_eq!(why(leases::edit_ops(&hosts, &laptop, C, C, "192.168.0.10", "laptop")), Why::Gone);
        // One option with spaces stays one.
        let words = section("laptop", "host", json!({"mac": format!("{A} {B}")}));
        assert_eq!(leases::remove_ops(std::slice::from_ref(&words), &words, Some(A)).unwrap(), set(vals(&[("mac", B.into())])));
        assert_eq!(leases::remove_ops(&hosts, &laptop, Some(A)).unwrap(), set(vec![("mac".into(), UciValue::L(vec![B.into()]))]));
        assert!(matches!(&leases::remove_ops(&hosts, &hosts[1], Some(C)).unwrap()[0], UciOp::Delete { section, options, .. } if section == "tv" && options.is_empty()));
        assert!(matches!(&leases::remove_ops(&hosts, &laptop, None).unwrap()[0], UciOp::Delete { section, .. } if section == "laptop"));
        assert_eq!(why(leases::remove_ops(&hosts, &laptop, Some(C))), Why::Gone);
        // A device that has one gets no second.
        assert_eq!(why(leases::add_ops(&hosts, B, "192.168.0.30", "x")), Why::HasLease);
        assert_eq!(leases::add_ops(&hosts, D, "192.168.0.30", "x").unwrap().len(), 1);
    }

    #[test]
    fn dhcp_options_added_elsewhere_stay() {
        let pool = section("lan", "dhcp", json!({"dhcp_option": ["3,192.168.0.1", "6,192.168.0.2"]}));
        let list = |ops: &[UciOp]| match &ops[0] {
            UciOp::Set { values, .. } => values[0].1.clone(),
            o => panic!("{o:?}"),
        };
        assert_eq!(list(&option_added(&pool, "42,192.168.0.3")), UciValue::L(vec!["3,192.168.0.1".into(), "6,192.168.0.2".into(), "42,192.168.0.3".into()]));
        assert!(option_added(&pool, "6,192.168.0.2").is_empty());
        assert_eq!(list(&option_removed(&pool, "6,192.168.0.2").unwrap()), UciValue::L(vec!["3,192.168.0.1".into()]));
        assert_eq!(why(option_removed(&pool, "15,x")), Why::Gone);
        let one = section("lan", "dhcp", json!({"dhcp_option": "3,192.168.0.1"}));
        assert!(matches!(&option_removed(&one, "3,192.168.0.1").unwrap()[0], UciOp::Delete { options, .. } if options == &["dhcp_option"]));
    }

    #[test]
    fn a_forward_keeps_what_the_form_doesnt_show() {
        let r = section("cfg1", "redirect", json!({"name": "Game", "src": "guest", "dest": "dmz", "proto": ["udp"], "src_dport": "3000", "dest_ip": "192.168.0.5", "target": "DNAT", "reflection": "0"}));
        let f = Forward::of(&r);
        assert_eq!(f.proto, "udp");
        assert!(f.changes(&r).is_empty());
        assert_eq!(Forward { external_port: "3001".into(), ..f.clone() }.changes(&r), vals(&[("src_dport", "3001".into())]));
        assert_eq!(Forward { internal_port: "80".into(), proto: "tcp udp".into(), ..f.clone() }.changes(&r), vals(&[("proto", "tcp udp".into()), ("dest_port", "80".into())]));
        let odd = section("cfg1", "redirect", json!({"proto": ["tcp", "igmp"]}));
        assert!(Forward::of(&odd).changes(&odd).is_empty());
        let new = f.values();
        assert!(new.contains(&("src".into(), "wan".into())) && new.contains(&("dest_port".into(), "3000".into())));
    }

    #[test]
    fn wifi_networks_and_peers_too() {
        let w = |ssid: &str, radio: &str| WifiIface { section: "cfg0533".into(), ssid: ssid.into(), radio: radio.into(), ..Default::default() };
        let two = [section("cfg0533", "wifi-iface", json!({"ssid": "Guests", "device": ["radio0", "radio1"]}))];
        assert_eq!(wifi(&two, &[w("Guests", "radio0")]).unwrap(), vec!["cfg0533".to_string()]);
        assert_eq!(why(wifi(&two, &[w("Home", "radio0")])), Why::Gone);
        assert_eq!(why(wifi(&two, &[w("Guests", "radio0"), w("Guests", "radio2")])), Why::Gone);
        let p = [section("cfg0796fc", "wireguard_wg0", json!({"public_key": "KEY1="}))];
        assert!(peer(&p, "cfg0796fc", "KEY1=").is_ok());
        assert_eq!(why(peer(&p, "cfg0796fc", "KEY2=")), Why::Gone);
    }
}
