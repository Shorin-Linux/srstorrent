//! Symbols made of lines, all on the same 16 by 16 square, so that they're there with any font and have one size.

use crate::ffi::Context;
use crate::theme::Rgba;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Add,
    Play,
    Pause,
    Folder,
    Copy,
    Select,
    Trash,
    Close,
    Search,
    Menu,
    Info,
    Settings,
    Keyboard,
    Speed,
    Quit,
    Down,
    Up,
    Tick,
    ChevronRight,
    ChevronDown,
}

/// How wide the lines are, on that square.
const LINE: f64 = 1.9;

/// Around this point, `size` points wide and high.
pub fn draw(cr: &Context, icon: Icon, cx: f64, cy: f64, size: f64, color: Rgba) {
    let k = size / 16.0;
    let at = |x: f64, y: f64| (cx + (x - 8.0) * k, cy + (y - 8.0) * k);
    let trace = |points: &[(f64, f64)]| {
        for (i, &(x, y)) in points.iter().enumerate() {
            let (x, y) = at(x, y);
            if i == 0 { cr.move_to(x, y) } else { cr.line_to(x, y) }
        }
    };
    // The same with its corners rounded.
    let bend = |points: &[(f64, f64)], r: f64, closed: bool| {
        let n = points.len();
        let mut begun = false;
        let mut to = |x: f64, y: f64| {
            let (x, y) = at(x, y);
            if begun { cr.line_to(x, y) } else { cr.move_to(x, y) }
            begun = true;
        };
        for i in 0..n {
            let here = points[i];
            if !closed && (i == 0 || i + 1 == n) {
                to(here.0, here.1);
                continue;
            }
            // Never past the middle of a side, which the next corner needs as well.
            let near = |other: (f64, f64)| {
                let (dx, dy) = (other.0 - here.0, other.1 - here.1);
                let long = dx.hypot(dy).max(1e-6);
                let t = r.min(long / 2.0) / long;
                (here.0 + dx * t, here.1 + dy * t)
            };
            let (a, b) = (near(points[(i + n - 1) % n]), near(points[(i + 1) % n]));
            for s in 0..=5 {
                let t = s as f64 / 5.0;
                let mix = |a: f64, h: f64, b: f64| a * (1.0 - t) * (1.0 - t) + h * 2.0 * t * (1.0 - t) + b * t * t;
                to(mix(a.0, here.0, b.0), mix(a.1, here.1, b.1));
            }
        }
        if closed {
            cr.close_path();
        }
    };
    let ring = |x: f64, y: f64, r: f64, from: f64, to: f64| {
        let ((x, y), r) = (at(x, y), r * k);
        cr.move_to(x + r * from.cos(), y + r * from.sin());
        cr.arc(x, y, r, from, to);
    };
    let tau = std::f64::consts::TAU;
    cr.save();
    cr.set_color(color);
    cr.set_line_width(LINE * k);
    cr.set_round_caps();
    cr.new_path();
    match icon {
        Icon::Add => {
            trace(&[(8.0, 2.2), (8.0, 13.8)]);
            trace(&[(2.2, 8.0), (13.8, 8.0)]);
        }
        Icon::Play => {
            let shape = [(4.2, 2.6), (13.2, 8.0), (4.2, 13.4)];
            bend(&shape, 0.5, true);
            cr.fill();
            // The line around it rounds the corners.
            cr.new_path();
            bend(&shape, 0.5, true);
        }
        Icon::Pause => {
            for x in [3.0, 9.4] {
                let (x, y) = at(x, 2.0);
                cr.fill_rounded_rect(x, y, 3.6 * k, 12.0 * k, 1.2 * k, color);
            }
        }
        Icon::Folder => bend(&[(1.6, 13.2), (1.6, 2.8), (6.0, 2.8), (7.8, 4.8), (14.4, 4.8), (14.4, 13.2)], 1.4, true),
        Icon::Copy => {
            bend(&[(5.6, 5.6), (14.4, 5.6), (14.4, 14.4), (5.6, 14.4)], 2.2, true);
            bend(&[(3.6, 10.4), (1.6, 10.4), (1.6, 1.6), (10.4, 1.6), (10.4, 3.4)], 2.2, false);
        }
        Icon::Select => {
            bend(&[(13.8, 8.6), (13.8, 14.0), (2.0, 14.0), (2.0, 2.2), (9.6, 2.2)], 2.2, false);
            trace(&[(5.4, 7.4), (8.2, 10.2), (14.2, 3.2)]);
        }
        Icon::Trash => {
            trace(&[(1.6, 4.4), (14.4, 4.4)]);
            bend(&[(5.6, 4.4), (5.6, 1.7), (10.4, 1.7), (10.4, 4.4)], 1.2, false);
            bend(&[(3.1, 4.4), (3.6, 14.4), (12.4, 14.4), (12.9, 4.4)], 2.0, false);
            trace(&[(6.5, 7.6), (6.5, 11.2)]);
            trace(&[(9.5, 7.6), (9.5, 11.2)]);
        }
        Icon::Close => {
            trace(&[(3.6, 3.6), (12.4, 12.4)]);
            trace(&[(12.4, 3.6), (3.6, 12.4)]);
        }
        Icon::Search => {
            ring(6.6, 6.6, 5.0, 0.0, tau);
            trace(&[(10.4, 10.4), (14.4, 14.4)]);
        }
        Icon::Menu => {
            for y in [3.4, 8.0, 12.6] {
                trace(&[(2.0, y), (14.0, y)]);
            }
        }
        Icon::Info => {
            ring(8.0, 8.0, 6.6, 0.0, tau);
            trace(&[(8.0, 7.7), (8.0, 11.2)]);
            trace(&[(8.0, 4.8), (8.0, 4.85)]);
        }
        Icon::Settings => {
            // Two sliders.
            trace(&[(1.6, 4.6), (7.0, 4.6)]);
            trace(&[(13.0, 4.6), (14.4, 4.6)]);
            ring(10.0, 4.6, 2.4, 0.0, tau);
            trace(&[(1.6, 11.4), (3.0, 11.4)]);
            trace(&[(9.0, 11.4), (14.4, 11.4)]);
            ring(6.0, 11.4, 2.4, 0.0, tau);
        }
        Icon::Keyboard => {
            bend(&[(1.4, 3.2), (14.6, 3.2), (14.6, 12.8), (1.4, 12.8)], 2.0, true);
            for x in [4.6, 8.0, 11.4] {
                trace(&[(x, 6.4), (x + 0.05, 6.4)]);
            }
            trace(&[(5.4, 9.7), (10.6, 9.7)]);
        }
        Icon::Speed => {
            ring(8.0, 9.4, 6.6, std::f64::consts::PI * 0.88, std::f64::consts::PI * 2.12);
            trace(&[(8.0, 9.6), (11.0, 6.0)]);
        }
        Icon::Quit => {
            ring(8.0, 8.8, 5.8, tau * -0.14, tau * 0.64);
            trace(&[(8.0, 1.6), (8.0, 7.6)]);
        }
        Icon::Down => {
            trace(&[(8.0, 2.4), (8.0, 13.6)]);
            trace(&[(3.4, 9.0), (8.0, 13.6), (12.6, 9.0)]);
        }
        Icon::Up => {
            trace(&[(8.0, 13.6), (8.0, 2.4)]);
            trace(&[(3.4, 7.0), (8.0, 2.4), (12.6, 7.0)]);
        }
        Icon::Tick => trace(&[(2.6, 8.4), (6.4, 12.2), (13.4, 4.2)]),
        Icon::ChevronRight => trace(&[(6.0, 3.6), (10.4, 8.0), (6.0, 12.4)]),
        Icon::ChevronDown => trace(&[(3.6, 6.0), (8.0, 10.4), (12.4, 6.0)]),
    }
    cr.stroke();
    cr.restore();
}
