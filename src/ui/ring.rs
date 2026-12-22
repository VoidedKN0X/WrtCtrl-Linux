// SPDX-License-Identifier: GPL-3.0-only
//! CtrlHeroRing drawn by the graphics processor alone: a track, the lit arc with its colour
//! running round the ring (a conic gradient clipped to the arc's stroke) and the glow under it.
//!
//! The glow of the FULL ring is blurred once and kept as a texture (again only when the size or
//! the colours change); every picture shows the part of it that belongs to the lit arc through a
//! conic mask with soft ends. So a picture of the ring is a handful of render nodes: nothing is
//! drawn on the processor, nothing is uploaded and nothing is blurred while the ring moves. (The
//! version before this one drew the ring with cairo, made a texture of it and blurred the glow for
//! every picture: about 15 ms of processor time each on a Fairphone 6.)

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::theme::Rgb;

pub const SIZE: i32 = 236;
const STROKE: f32 = 18.0;
/// The glow's blur, as Compose's blur(14.dp).
const GLOW: f32 = 14.0;
/// The glow is blurred at half size (it has no detail to lose).
const DOWNSCALE: f32 = 2.0;

/// What the kept glow was made for.
#[derive(Clone, Copy, PartialEq)]
pub struct Key(i32, i32, Rgb, bool);

fn rgba(c: Rgb, a: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.0, c.1, c.2, a)
}

/// The arc from the top, clockwise, over `fraction` of the circle (pieces of a quarter turn at most).
fn arc(cx: f32, cy: f32, r: f32, fraction: f32) -> gsk::Path {
    let b = gsk::PathBuilder::new();
    b.move_to(cx, cy - r);
    let pieces = (fraction * 4.0).ceil().max(1.0) as i32;
    for i in 1..=pieces {
        let a = std::f32::consts::TAU * fraction * i as f32 / pieces as f32;
        b.svg_arc_to(r, r, 0.0, false, true, cx + r * a.sin(), cy - r * a.cos());
    }
    b.to_path()
}

/// The stops of the glow's mask for an arc over `fraction` of the circle, and the rotation (in
/// degrees) the gradient starts at: see-through before the arc, solid along it, see-through after,
/// with ramps as wide as the blur spreads round the arc's round ends. None: the whole glow shows.
pub fn mask_stops(fraction: f32, r: f32) -> Option<(f32, Vec<(f32, f32)>)> {
    // In turns: the round end reaches half a stroke past the arc; a blur of sigma s fades from full
    // to nothing over about three s, centred on the edge of what it blurs.
    let turn = std::f32::consts::TAU * r;
    let cap = STROKE / 2.0 / turn;
    let half = 1.5 * (crate::ui::blurbar::gsk_radius(GLOW) / 2.0) / turn;
    let end = fraction + 2.0 * cap + 2.0 * half;
    if fraction <= 0.0 || end >= 1.0 {
        return None;
    }
    let (mut up, mut down, mut peak) = (2.0 * half, fraction + 2.0 * cap, 1.0);
    if down < up {
        // A sliver of an arc, shorter than the ramps: they meet halfway, below full strength.
        let mid = (up + down) / 2.0;
        peak = mid / up;
        up = mid;
        down = mid;
    }
    Some((-(cap + half) * 360.0, vec![(0.0, 0.0), (up, peak), (down, peak), (end, 0.0), (1.0, 0.0)]))
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Ring {
        pub fraction: Cell<f64>,
        pub glow: RefCell<Option<(Key, graphene::Rect, gdk::Texture)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Ring {
        const NAME: &'static str = "CtrlRing";
        type Type = super::Ring;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Ring {}

    impl WidgetImpl for Ring {
        fn measure(&self, _o: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (SIZE, SIZE, -1, -1)
        }

        fn unrealize(&self) {
            // The texture belongs to this renderer.
            self.glow.replace(None);
            self.parent_unrealize();
        }

        fn snapshot(&self, s: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width(), obj.height());
            if w <= 0 || h <= 0 {
                return;
            }
            let pal = crate::theme::palette();
            let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
            let r = w.min(h) as f32 / 2.0 - (STROKE / 2.0 + 8.0);
            let fraction = self.fraction.get().clamp(0.0, 1.0) as f32;
            let centre = graphene::Point::new(cx, cy);
            if fraction > 0.0 {
                if let Some((region, tex)) = obj.glow(Key(w, h, pal.accent, pal.dark), cx, cy, r) {
                    match mask_stops(fraction, r) {
                        Some((rotation, stops)) => {
                            let stops: Vec<gsk::ColorStop> = stops.iter().map(|(at, a)| gsk::ColorStop::new(*at, gdk::RGBA::new(1.0, 1.0, 1.0, *a))).collect();
                            s.push_mask(gsk::MaskMode::Alpha);
                            s.append_conic_gradient(&region, &centre, rotation, &stops);
                            s.pop();
                            s.append_scaled_texture(&tex, gsk::ScalingFilter::Linear, &region);
                            s.pop();
                        }
                        None => s.append_scaled_texture(&tex, gsk::ScalingFilter::Linear, &region),
                    }
                }
            }
            let bounds = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
            let track = gsk::PathBuilder::new();
            track.add_circle(&centre, r);
            s.push_stroke(&track.to_path(), &gsk::Stroke::new(STROKE));
            s.append_color(&rgba(pal.ring_track, 1.0), &bounds);
            s.pop();
            if fraction <= 0.0 {
                return;
            }
            // The colour runs along the ring: accent, lighter halfway round, accent.
            let light = pal.accent.lerp(Rgb(1.0, 1.0, 1.0), 0.45);
            let stroke = gsk::Stroke::new(STROKE);
            stroke.set_line_cap(gsk::LineCap::Round);
            s.push_stroke(&arc(cx, cy, r, fraction), &stroke);
            s.append_conic_gradient(&bounds, &centre, 0.0, &[gsk::ColorStop::new(0.0, rgba(pal.accent, 1.0)), gsk::ColorStop::new(0.5, rgba(light, 1.0)), gsk::ColorStop::new(1.0, rgba(pal.accent, 1.0))]);
            s.pop();
        }
    }
}

glib::wrapper! {
    pub struct Ring(ObjectSubclass<imp::Ring>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

impl Ring {
    pub fn new() -> Self {
        let r: Self = glib::Object::new();
        r.set_halign(gtk::Align::Center);
        r
    }

    pub fn fraction(&self) -> f64 {
        self.imp().fraction.get()
    }

    /// Shows `fraction` of the ring lit (no animation here: the caller moves it).
    pub fn set_fraction(&self, fraction: f64) {
        self.imp().fraction.set(fraction.clamp(0.0, 1.0));
        self.queue_draw();
    }

    /// The glow of the whole ring: the full circle in the accent at 55 % (35 % in light mode),
    /// blurred. Made once for a size and a set of colours.
    fn glow(&self, key: Key, cx: f32, cy: f32, r: f32) -> Option<(graphene::Rect, gdk::Texture)> {
        if let Some((k, region, tex)) = self.imp().glow.borrow().as_ref() {
            if *k == key {
                return Some((*region, tex.clone()));
            }
        }
        let renderer = self.native().and_then(|n| n.renderer())?;
        let rad = crate::ui::blurbar::gsk_radius(GLOW);
        let d = DOWNSCALE;
        let m = (rad + d).ceil();
        let (w, h) = (key.0 as f32, key.1 as f32);
        let region = graphene::Rect::new(-m, -m, w + 2.0 * m, h + 2.0 * m);
        let (sw, sh) = ((region.width() / d).ceil(), (region.height() / d).ceil());
        let ss = gtk::Snapshot::new();
        ss.push_blur((rad / d) as f64);
        ss.scale(1.0 / d, 1.0 / d);
        ss.translate(&graphene::Point::new(m, m));
        let circle = gsk::PathBuilder::new();
        circle.add_circle(&graphene::Point::new(cx, cy), r);
        ss.push_stroke(&circle.to_path(), &gsk::Stroke::new(STROKE));
        ss.append_color(&rgba(key.2, if key.3 { 0.55 } else { 0.35 }), &graphene::Rect::new(0.0, 0.0, w, h));
        ss.pop();
        ss.pop();
        let node = ss.to_node()?;
        let tex = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, sw, sh)));
        let region = graphene::Rect::new(region.x(), region.y(), sw * d, sh * d);
        self.imp().glow.replace(Some((key, region, tex.clone())));
        Some((region, tex))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glow_mask_follows_the_arc() {
        let r = 101.0;
        // Nothing lit: no glow at all (the caller draws none); nearly full: the whole glow.
        assert!(mask_stops(0.0, r).is_none());
        assert!(mask_stops(0.97, r).is_none());
        assert!(mask_stops(1.0, r).is_none());
        for f in [0.01f32, 0.2, 0.5, 0.9] {
            let (rotation, stops) = mask_stops(f, r).unwrap();
            // Starts before the top (the round end and the blur reach back), by less than a tenth of a turn.
            assert!(rotation < 0.0 && rotation > -36.0);
            // In order, inside 0..1, see-through at both ends and solid over the whole arc.
            assert!(stops.windows(2).all(|p| p[0].0 <= p[1].0));
            assert!(stops.iter().all(|s| (0.0..=1.0).contains(&s.0)));
            assert_eq!((stops[0].1, stops[stops.len() - 1].1), (0.0, 0.0));
            // The ramps are centred on the tips of the arc's round ends: half a stroke before its
            // start and half a stroke past its end.
            let (start, cap) = (-rotation / 360.0, STROKE / 2.0 / (std::f32::consts::TAU * r));
            if f >= 0.02 {
                assert!(((stops[0].0 + stops[1].0) / 2.0 - (start - cap)).abs() < 1e-4);
                assert!(((stops[2].0 + stops[3].0) / 2.0 - (start + f + cap)).abs() < 1e-4);
                assert_eq!(stops[1].1, 1.0);
            } else {
                assert!(stops[1].1 > 0.5 && stops[1].1 < 1.0);
            }
        }
    }

    #[test]
    fn the_arc_ends_where_the_fraction_says() {
        let p = arc(118.0, 118.0, 101.0, 0.25);
        let b = p.bounds().unwrap();
        // A quarter turn from the top: from (118, 17) to (219, 118).
        assert!((b.x() - 118.0).abs() < 0.5 && (b.y() - 17.0).abs() < 0.5);
        assert!((b.x() + b.width() - 219.0).abs() < 0.5 && (b.y() + b.height() - 118.0).abs() < 0.5);
        let full = arc(118.0, 118.0, 101.0, 1.0).bounds().unwrap();
        assert!((full.width() - 202.0).abs() < 0.5 && (full.height() - 202.0).abs() < 0.5);
    }
}
