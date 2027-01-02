//! The signs in the window, drawn as lines of one width so that they are sharp at any size and need no font.

use egui::{Color32, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Glyph {
    Screen,
    Browser,
    Server,
    Sliders,
    Tools,
    Lock,
    Person,
    Bin,
    Close,
    Done,
    Alert,
    /// Look again.
    Again,
}

/// In a square around the middle, `size` wide. The drawings are in units of 24.
pub fn draw(p: &Painter, what: Glyph, mid: Pos2, size: f32, color: Color32) {
    let u = size / 24.0;
    let at = |x: f32, y: f32| mid + vec2(x - 12.0, y - 12.0) * u;
    let stroke = Stroke::new((1.9 * u).max(1.2), color);
    let line = |points: &[(f32, f32)]| {
        p.line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke);
        // Round ends and corners.
        for &(x, y) in points {
            p.circle_filled(at(x, y), stroke.width / 2.0, color);
        }
    };
    let frame = |x0: f32, y0: f32, x1: f32, y1: f32, round: f32| {
        p.rect_stroke(Rect::from_min_max(at(x0, y0), at(x1, y1)), round * u, stroke, StrokeKind::Middle);
    };
    let ring = |x: f32, y: f32, r: f32| {
        p.circle_stroke(at(x, y), r * u, stroke);
    };
    let dot = |x: f32, y: f32| {
        p.circle_filled(at(x, y), 1.3 * u, color);
    };
    match what {
        Glyph::Screen => {
            frame(3.0, 4.0, 21.0, 16.5, 2.5);
            line(&[(12.0, 16.5), (12.0, 20.0)]);
            line(&[(8.0, 20.0), (16.0, 20.0)]);
        }
        Glyph::Browser => {
            frame(3.0, 4.0, 21.0, 20.0, 2.5);
            line(&[(3.0, 9.0), (21.0, 9.0)]);
            dot(6.2, 6.6);
            dot(9.4, 6.6);
        }
        Glyph::Server => {
            frame(3.0, 4.0, 21.0, 11.0, 2.0);
            frame(3.0, 13.0, 21.0, 20.0, 2.0);
            dot(7.0, 7.5);
            dot(7.0, 16.5);
        }
        Glyph::Sliders => {
            for (y, x) in [(6.0, 15.5), (12.0, 8.5), (18.0, 13.5)] {
                line(&[(4.0, y), (x - 2.4, y)]);
                line(&[(x + 2.4, y), (20.0, y)]);
                ring(x, y, 2.4);
            }
        }
        Glyph::Tools => {
            frame(3.0, 8.0, 21.0, 20.0, 2.5);
            line(&[(8.5, 8.0), (8.5, 4.5), (15.5, 4.5), (15.5, 8.0)]);
            line(&[(3.0, 13.5), (21.0, 13.5)]);
            line(&[(12.0, 12.0), (12.0, 15.0)]);
        }
        Glyph::Lock => {
            frame(5.0, 11.0, 19.0, 20.0, 2.0);
            let arc: Vec<(f32, f32)> = (0..=12).map(|i| std::f32::consts::PI * (1.0 + i as f32 / 12.0)).map(|a| (12.0 + 4.0 * a.cos(), 8.0 + 4.0 * a.sin())).collect();
            line(&arc);
            line(&[(8.0, 8.0), (8.0, 11.0)]);
            line(&[(16.0, 8.0), (16.0, 11.0)]);
        }
        Glyph::Person => {
            ring(12.0, 8.0, 3.8);
            let arc: Vec<(f32, f32)> = (0..=12).map(|i| std::f32::consts::PI * (1.0 + i as f32 / 12.0)).map(|a| (12.0 + 7.0 * a.cos(), 20.0 + 5.5 * a.sin())).collect();
            line(&arc);
        }
        Glyph::Bin => {
            line(&[(4.0, 6.5), (20.0, 6.5)]);
            line(&[(9.0, 6.5), (9.0, 3.8), (15.0, 3.8), (15.0, 6.5)]);
            line(&[(6.0, 6.5), (7.0, 20.2), (17.0, 20.2), (18.0, 6.5)]);
            line(&[(10.2, 10.5), (10.2, 16.2)]);
            line(&[(13.8, 10.5), (13.8, 16.2)]);
        }
        Glyph::Close => {
            line(&[(6.0, 6.0), (18.0, 18.0)]);
            line(&[(18.0, 6.0), (6.0, 18.0)]);
        }
        Glyph::Done => {
            ring(12.0, 12.0, 9.0);
            line(&[(8.0, 12.4), (10.8, 15.2), (16.0, 9.4)]);
        }
        Glyph::Alert => {
            ring(12.0, 12.0, 9.0);
            line(&[(12.0, 7.5), (12.0, 12.8)]);
            dot(12.0, 16.4);
        }
        Glyph::Again => {
            let arc: Vec<(f32, f32)> = (0..=18).map(|i| std::f32::consts::PI * (-0.25 + i as f32 / 18.0 * 1.6)).map(|a| (12.0 + 7.5 * a.cos(), 12.0 + 7.5 * a.sin())).collect();
            line(&arc);
            line(&[(17.5, 2.8), (17.5, 7.0), (13.3, 7.0)]);
        }
    }
}

/// The screen of this computer, lit while it is shared. `lit` goes from 0 to 1.
pub fn screen(p: &Painter, rect: Rect, lit: f32, watched: bool) {
    let dark = Color32::from_rgb(0x2a, 0x32, 0x35);
    let shell = Color32::from_rgb(0x6d, 0x79, 0x7c);
    let u = rect.width() / 96.0;
    let mid = rect.center().x;
    let glass = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - 12.0 * u));
    p.rect_filled(Rect::from_min_max(pos2(mid - 7.0 * u, glass.bottom()), pos2(mid + 7.0 * u, rect.bottom() - 2.0 * u)), 0.0, shell.gamma_multiply(0.7));
    p.rect_filled(Rect::from_min_max(pos2(mid - 18.0 * u, rect.bottom() - 3.5 * u), rect.max - vec2(rect.width() / 2.0 - 18.0 * u, 0.0)), 2.0 * u, shell);
    p.rect_filled(glass, 7.0 * u, shell);
    let inner = glass.shrink(2.5 * u);
    p.rect_filled(inner, 5.0 * u, dark.lerp_to_gamma(Color32::from_rgb(0x0f, 0x7a, 0x69), lit));
    let play = Color32::from_rgb(0x8a, 0x97, 0x9a).lerp_to_gamma(Color32::WHITE, lit);
    let c = inner.center();
    p.add(egui::Shape::convex_polygon(vec![c + vec2(-6.0, -9.0) * u, c + vec2(9.0, 0.0) * u, c + vec2(-6.0, 9.0) * u], play, Stroke::NONE));
    if watched {
        p.circle_filled(inner.right_top() + vec2(-8.0, 8.0) * u, 4.0 * u, crate::theme::LIVE);
    }
}
