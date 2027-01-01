// SPDX-License-Identifier: GPL-3.0-only
//! A Wi-Fi network as a QR code a visitor's phone can scan to join ("WIFI:T:WPA;S:name;P:password;;",
//! the format every phone camera reads). Made on this phone from what the router already told the
//! app; nothing is sent anywhere. The code holds the password in the clear, so it only shows when
//! asked for.

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::api::calls::WifiIface;
use crate::i18n::{f, t};
use crate::ui::window::Window;

/// `\`, `;`, `,`, `:` and `"` are written with a backslash in front.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if matches!(c, '\\' | ';' | ',' | ':' | '"') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The password a visitor needs, from the network's own options (`opt`). With WEP "key" can be the number of the key in
/// use, 1 to 4 (1 when it is missing), and the key is then in key1 to key4; "s:" in front of one isn't part of it
/// (OpenWrt: hostapd_append_wep_key in hostapd.sh, prepare_key_wep in netifd-wireless.sh).
pub fn password(encryption: &str, opt: impl Fn(&str) -> String) -> String {
    let key = opt("key");
    if kind(encryption) != Some("WEP") {
        return key;
    }
    let key = match key.as_str() {
        "" => opt("key1"),
        "1" | "2" | "3" | "4" => opt(&format!("key{key}")),
        _ => key,
    };
    key.strip_prefix("s:").map(str::to_string).unwrap_or(key)
}

/// The code's word for OpenWrt's `encryption` value: WPA for every WPA-Personal kind (also WPA2/WPA3 mixed), SAE for
/// WPA3 only, WEP, or no password for open networks and OWE. None: everybody has a login of their own (Enterprise), or
/// another way in that a code has no word for.
fn kind(encryption: &str) -> Option<&'static str> {
    let e = encryption.to_lowercase();
    if e.is_empty() || e == "none" || e.starts_with("owe") {
        Some("nopass")
    } else if crate::ui::network::one_password(&e) {
        Some(if (e.starts_with("sae") || e.starts_with("psk3")) && !e.contains("mixed") { "SAE" } else { "WPA" })
    } else if e.contains("wep") {
        Some("WEP")
    } else {
        None
    }
}

/// Why there is no code for a network; None: there is one. `key`: from [password].
pub fn no_code(key: &str, encryption: &str) -> Option<&'static str> {
    match kind(encryption) {
        None => Some(t("No code: this network has no single password for everybody.")),
        Some("nopass") => None,
        Some(_) => key.is_empty().then(|| t("No code: the router doesn’t give the password.")),
    }
}

/// What the code says. None: a network without a name, or one [no_code] says why of.
pub fn payload(ssid: &str, key: &str, encryption: &str, hidden: bool) -> Option<String> {
    if ssid.is_empty() {
        return None;
    }
    let kind = kind(encryption)?;
    if kind != "nopass" && key.is_empty() {
        return None;
    }
    let mut s = format!("WIFI:T:{kind};S:{};", escape(ssid));
    if kind != "nopass" {
        s.push_str(&format!("P:{};", escape(key)));
    }
    if hidden {
        s.push_str("H:true;");
    }
    s.push(';');
    Some(s)
}

/// The code as a picture: dark squares on white with the quiet edge a scanner needs (4 squares).
fn texture(text: &str) -> Option<gdk::Texture> {
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let n = code.size() as usize;
    // Whole pixels per square, large enough to stay sharp at any size it is shown at.
    let scale = (1200 / (n + 8)).max(4);
    let side = (n + 8) * scale;
    let mut px = vec![255u8; side * side * 4];
    for y in 0..n {
        for x in 0..n {
            if code.get_module(x as i32, y as i32) {
                for dy in 0..scale {
                    let row = ((y + 4) * scale + dy) * side;
                    for dx in 0..scale {
                        let i = (row + (x + 4) * scale + dx) * 4;
                        px[i..i + 3].copy_from_slice(&[0, 0, 0]);
                    }
                }
            }
        }
    }
    Some(gdk::MemoryTexture::new(side as i32, side as i32, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(px), side * 4).upcast())
}

/// The sheet with the code for `iface`. `key`: its password, from [password].
pub fn show(win: &Window, iface: &WifiIface, key: &str, hidden: bool) {
    let Some(tex) = payload(&iface.ssid, key, &iface.encryption, hidden).and_then(|p| texture(&p)) else {
        win.toast(t("This network can’t be put in a code."));
        return;
    };
    let d = adw::Dialog::builder().title(&iface.ssid).content_width(360).build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    let b = gtk::Box::new(gtk::Orientation::Vertical, 14);
    b.set_margin_start(24);
    b.set_margin_end(24);
    b.set_margin_bottom(24);
    let pic = gtk::Picture::for_paintable(&tex);
    pic.set_content_fit(gtk::ContentFit::Contain);
    pic.set_size_request(264, 264);
    pic.set_halign(gtk::Align::Center);
    pic.add_css_class("wifi-qr");
    pic.set_overflow(gtk::Overflow::Hidden);
    pic.update_property(&[gtk::accessible::Property::Label(&f("QR code to join {a0}", &[("a0", &iface.ssid)]))]);
    b.append(&pic);
    b.append(&gtk::Label::builder().label(f("Point a phone’s camera at the code to join {a0}.", &[("a0", &iface.ssid)])).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).build());
    let open = payload(&iface.ssid, "", &iface.encryption, hidden).is_some();
    if !open {
        b.append(&gtk::Label::builder().label(t("The code holds the Wi-Fi password: only show it to people who may join.")).wrap(true).justify(gtk::Justification::Center).css_classes(["caption", "dim-label"]).build());
    }
    tv.set_content(Some(&b));
    d.set_child(Some(&tv));
    crate::ui::panel::scrolls(&d, win.widget());
    d.present(Some(win.widget()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_says_what_a_phone_expects() {
        assert_eq!(payload("Home", "correct horse", "psk2", false).as_deref(), Some("WIFI:T:WPA;S:Home;P:correct horse;;"));
        assert_eq!(payload("Home", "pw123456", "sae-mixed", false).as_deref(), Some("WIFI:T:WPA;S:Home;P:pw123456;;"));
        assert_eq!(payload("Home", "pw123456", "sae", false).as_deref(), Some("WIFI:T:SAE;S:Home;P:pw123456;;"));
        assert_eq!(payload("Guests", "", "none", false).as_deref(), Some("WIFI:T:nopass;S:Guests;;"));
        assert_eq!(payload("Guests", "", "owe", true).as_deref(), Some("WIFI:T:nopass;S:Guests;H:true;;"));
        assert_eq!(payload("Old", "abcde", "wep-open", false).as_deref(), Some("WIFI:T:WEP;S:Old;P:abcde;;"));
        assert_eq!(payload("Home", "pw123456", "wpa-psk2/ccmp", false).as_deref(), Some("WIFI:T:WPA;S:Home;P:pw123456;;"));
        assert_eq!(payload("Home", "pw123456", "psk3", false).as_deref(), Some("WIFI:T:SAE;S:Home;P:pw123456;;"));
        assert_eq!(payload("Home", "pw123456", "psk3-mixed", false).as_deref(), Some("WIFI:T:WPA;S:Home;P:pw123456;;"));
    }

    #[test]
    fn a_wep_key_comes_from_its_slot() {
        let of = |o: &'static [(&str, &str)], enc: &str| password(enc, |k| o.iter().find(|x| x.0 == k).map(|x| x.1.to_string()).unwrap_or_default());
        let slots = [("key", "2"), ("key1", "first"), ("key2", "s:other"), ("key4", "0123456789")];
        let slots: &'static [_] = Box::leak(Box::new(slots));
        assert_eq!(of(slots, "wep-open"), "other");
        assert_eq!(of(&[("key", "4"), ("key4", "0123456789")], "wep-shared"), "0123456789");
        assert_eq!(of(&[("key1", "first")], "wep"), "first");
        // The key itself, also when it begins with a digit.
        assert_eq!(of(&[("key", "1abcd"), ("key1", "first")], "wep"), "1abcd");
        // An empty slot: no code, and not one with the slot's number.
        assert_eq!(of(&[("key", "3"), ("key1", "first")], "wep-open"), "");
        assert!(no_code("", "wep-open").is_some() && payload("Old", "", "wep-open", false).is_none());
        // Only WEP has slots.
        assert_eq!(of(&[("key", "s:secret1"), ("key1", "first")], "psk2"), "s:secret1");
    }

    #[test]
    fn why_there_is_no_code() {
        assert!(["none", "", "owe"].iter().all(|e| no_code("", e).is_none()));
        assert!(["psk2", "sae-mixed", "wep"].iter().all(|e| no_code("", e).is_some() && no_code("pw123456", e).is_none()));
        // (With these "key" is something else: the secret of the RADIUS server.)
        assert!(["wpa", "wpa2+ccmp", "wpa3", "wpa3-mixed", "wpa3-192", "8021x", "dpp"].iter().all(|e| no_code("secret", e).is_some() && payload("Office", "secret", e, false).is_none()));
    }

    #[test]
    fn special_characters_are_escaped() {
        assert_eq!(payload("Café; \"5G\"", "a:b,c\\d;e", "psk2+ccmp", false).as_deref(), Some(r#"WIFI:T:WPA;S:Café\; \"5G\";P:a\:b\,c\\d\;e;;"#));
    }

    #[test]
    fn no_code_without_what_it_needs() {
        // No name, an enterprise network, or a protected network whose password isn't known.
        assert_eq!(payload("", "x", "psk2", false), None);
        assert_eq!(payload("Office", "x", "wpa2", false), None);
        assert_eq!(payload("Office", "x", "wpa3-mixed", false), None);
        assert_eq!(payload("Home", "", "psk2", false), None);
    }

    #[test]
    fn the_picture_is_a_square_with_a_quiet_edge() {
        let code = qrcodegen::QrCode::encode_text("WIFI:T:WPA;S:Home;P:correct horse;;", qrcodegen::QrCodeEcc::Medium).unwrap();
        assert!(code.size() >= 21);
        // The three finder patterns are there (their corner squares are dark).
        let n = code.size();
        assert!(code.get_module(0, 0) && code.get_module(n - 1, 0) && code.get_module(0, n - 1));
    }
}
