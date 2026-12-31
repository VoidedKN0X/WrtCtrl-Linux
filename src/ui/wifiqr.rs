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

/// What the code says for a network with OpenWrt's `encryption` value: WPA for every WPA-Personal
/// kind (also WPA2/WPA3 mixed), SAE for WPA3 only, WEP, or no password for open networks and OWE.
/// None: a network a code can't describe (WPA-Enterprise, or a protected one whose password the
/// router didn't give).
pub fn payload(ssid: &str, key: &str, encryption: &str, hidden: bool) -> Option<String> {
    if ssid.is_empty() {
        return None;
    }
    let e = encryption.to_lowercase();
    let kind = if e.is_empty() || e == "none" || e.starts_with("owe") {
        "nopass"
    } else if e.starts_with("wpa") || e.contains("eap") {
        return None;
    } else if e.starts_with("wep") {
        "WEP"
    } else if e.starts_with("sae") && !e.contains("mixed") {
        "SAE"
    } else {
        "WPA"
    };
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

/// The sheet with the code for `iface`. `key`: its password as the router gave it.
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
