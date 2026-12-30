//! Menus and dialogs on surfaces of their own above the window, so that the compositor can blur what's behind them: it
//! can't do that for a part of a window. They only show something. The pointer and the keyboard stay with the window, which
//! knows where everything is.

use std::sync::atomic::Ordering;

use wayland_client::protocol::{wl_region, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::{Anchor, Gravity, XdgPositioner},
    xdg_surface::{self, XdgSurface},
};

use crate::ffi::{Context, Surface};
use crate::wayland::{Region, ShmSlot, WaylandWindow, WlEvent, WlState};

/// A compositor that closes so many of them won't have them.
const REFUSED: u8 = 3;

/// What's to be seen above the window, in points from its corner.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// All of it, with its shadow: x, y, width and height.
    pub place: (i32, i32, i32, i32),
    /// Where what's behind shines through.
    pub behind: Vec<(i32, i32, i32, i32)>,
}

impl Area {
    /// The part of it that isn't shadow.
    fn body(&self) -> (i32, i32, i32, i32) {
        let b = || self.behind.iter();
        let (Some(x), Some(y)) = (b().map(|r| r.0).min(), b().map(|r| r.1).min()) else {
            return self.place;
        };
        let (right, bottom) = b().fold((x, y), |m, r| (m.0.max(r.0 + r.2), m.1.max(r.1 + r.3)));
        (x, y, (right - x).max(1), (bottom - y).max(1))
    }
}

/// Whether there's blur, and what became of the surfaces that were asked for.
#[derive(Default)]
pub struct Floats {
    pub manager: Option<ExtBackgroundEffectManagerV1>,
    blurs: bool,
    refused: u8,
    next: u64,
    ready: Vec<u64>,
    closed: Vec<u64>,
}

/// Which surface something is about.
pub struct Key(u64);

pub struct Sheet {
    key: u64,
    /// Where it was last asked to be, and whether the answer is still to come.
    place: (i32, i32, i32, i32),
    waiting: bool,
    behind: Vec<(i32, i32, i32, i32)>,
    surface: wl_surface::WlSurface,
    view: WpViewport,
    blur: ExtBackgroundEffectSurfaceV1,
    xdg: XdgSurface,
    popup: XdgPopup,
    slots: [Option<ShmSlot>; 2],
    drawn: bool,
}

impl Drop for Sheet {
    fn drop(&mut self) {
        self.blur.destroy();
        self.popup.destroy();
        self.xdg.destroy();
        self.view.destroy();
        self.surface.destroy();
    }
}

impl WaylandWindow {
    /// Whether what floats gets surfaces of its own.
    pub fn floats(&self) -> bool {
        let f = &self.state.floats;
        f.blurs && f.refused < REFUSED && self.state.viewporter.is_some()
    }

    /// Shows this in place `at` of those that float, or nothing. False if it couldn't be drawn yet.
    pub fn show_float(&mut self, at: usize, area: Option<Area>, draw: impl FnOnce(&Context)) -> bool {
        let closed = std::mem::take(&mut self.state.floats.closed);
        for f in &mut self.floats {
            f.take_if(|s| closed.contains(&s.key));
        }
        let Some(area) = area.filter(|_| self.floats()) else {
            self.floats[at] = None;
            return true;
        };
        let old = self.floats[at].take();
        let Some(mut s) = old.or_else(|| self.sheet(&area)) else {
            return self.give_up();
        };
        let ready = &mut self.state.floats.ready;
        let answered = ready.contains(&s.key);
        ready.retain(|k| *k != s.key);
        s.waiting &= !answered;
        if s.place != area.place && !s.waiting {
            let Some(how) = self.positioner(&area) else {
                return self.give_up();
            };
            if s.popup.version() >= 3 {
                s.popup.reposition(&how, 0);
                (s.place, s.waiting) = (area.place, true);
            } else if let Some(new) = self.sheet(&area) {
                s = new;
            }
            how.destroy();
        }
        // While it waits it stays as it is. The answer brings another frame, which moves and changes it at once.
        let done = if s.waiting && !(answered && s.drawn) { true } else { self.paint(&mut s, &area, answered, draw).unwrap_or_else(|| self.give_up()) };
        self.floats[at] = Some(s);
        let _ = self.conn.flush();
        done
    }

    /// Back into the window, with the next frame.
    fn give_up(&mut self) -> bool {
        self.state.floats.refused = REFUSED;
        false
    }

    fn positioner(&self, area: &Area) -> Option<XdgPositioner> {
        let how = self.state.wm_base.as_ref()?.create_positioner(&self.qh, ());
        let (x, y, w, h) = area.body();
        how.set_size(w, h);
        how.set_anchor_rect(0, 0, 1, 1);
        how.set_anchor(Anchor::TopLeft);
        how.set_gravity(Gravity::BottomRight);
        how.set_offset(x, y);
        Some(how)
    }

    fn sheet(&mut self, area: &Area) -> Option<Sheet> {
        let how = self.positioner(area)?;
        let (s, qh) = (&mut self.state, &self.qh);
        let (comp, base) = (s.compositor.as_ref()?, s.wm_base.as_ref()?);
        let (views, blurs) = (s.viewporter.as_ref()?, s.floats.manager.as_ref()?);
        let key = s.floats.next;
        s.floats.next += 1;
        let surface = comp.create_surface(qh, ());
        let view = views.get_viewport(&surface, qh, ());
        let blur = blurs.get_background_effect(&surface, qh, ());
        let xdg = base.get_xdg_surface(&surface, qh, Key(key));
        let popup = xdg.get_popup(s.xdg_surface.as_ref(), &how, qh, Key(key));
        how.destroy();
        // Everything that's pressed goes to the window below.
        let nothing = comp.create_region(qh, ());
        surface.set_input_region(Some(&nothing));
        nothing.destroy();
        surface.commit();
        Some(Sheet {
            key,
            place: area.place,
            waiting: true,
            behind: vec![],
            surface,
            view,
            blur,
            xdg,
            popup,
            slots: [None, None],
            drawn: false,
        })
    }

    fn paint(&self, s: &mut Sheet, area: &Area, answered: bool, draw: impl FnOnce(&Context)) -> Option<bool> {
        let scale = self.state.scale;
        let px = |v: i32| (v as f64 * scale).round() as i32;
        let (x, y, w, h) = area.place;
        let (wide, high) = (px(w).max(1) as u32, px(h).max(1) as u32);
        let Some(slot) = s.slots.iter_mut().find(|b| b.as_ref().is_none_or(|b| !b.busy.load(Ordering::Acquire))) else {
            return Some(false);
        };
        if slot.as_ref().is_none_or(|b| (b.width, b.height) != (wide, high)) {
            *slot = Some(ShmSlot::see_through(self.state.shm.as_ref()?, &self.qh, wide, high).ok()?);
        }
        let slot = slot.as_mut()?;
        // SAFETY: the compositor is done with it, and it's as large as it says.
        let pixels = unsafe {
            std::ptr::write_bytes(slot.ptr, 0, (slot.stride * high) as usize);
            Surface::for_data(slot.ptr, wide, high, slot.stride)
        }?;
        let cr = pixels.context_at((px(x), px(y)));
        cr.scale(scale, scale);
        draw(&cr);

        if s.behind != area.behind || !s.drawn {
            let region = self.state.compositor.as_ref()?.create_region(&self.qh, ());
            for (bx, by, bw, bh) in &area.behind {
                region.add(bx - x, by - y, *bw, *bh);
            }
            s.blur.set_blur_region(Some(&region));
            region.destroy();
            s.behind.clone_from(&area.behind);
        }
        if answered {
            // Its shadow is no part of it.
            let (bx, by, bw, bh) = area.body();
            s.xdg.set_window_geometry(bx - x, by - y, bw, bh);
        }
        s.view.set_destination(w, h);
        slot.busy.store(true, Ordering::Release);
        s.surface.attach(Some(&slot.buffer), 0, 0);
        let (dx, dy, dw, dh) = Region::FULL.to_buffer(1.0, wide, high);
        s.surface.damage_buffer(dx, dy, dw, dh);
        s.surface.commit();
        s.drawn = true;
        Some(true)
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for WlState {
    fn event(
        state: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            state.floats.blurs = matches!(flags, WEnum::Value(c) if c.contains(Capability::Blur));
            state.events.push(WlEvent::Redraw);
        }
    }
}

impl Dispatch<XdgSurface, Key> for WlState {
    fn event(
        state: &mut Self,
        xdg: &XdgSurface,
        event: xdg_surface::Event,
        key: &Key,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.floats.ready.push(key.0);
            state.events.push(WlEvent::Redraw);
        }
    }
}

impl Dispatch<XdgPopup, Key> for WlState {
    fn event(
        state: &mut Self,
        _: &XdgPopup,
        event: xdg_popup::Event,
        key: &Key,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Back into the window after a few of these.
        if let xdg_popup::Event::PopupDone = event {
            state.floats.refused += 1;
            state.floats.closed.push(key.0);
            state.events.push(WlEvent::Redraw);
        }
    }
}

delegate_noop!(WlState: ignore ExtBackgroundEffectSurfaceV1);
delegate_noop!(WlState: ignore wl_region::WlRegion);
delegate_noop!(WlState: ignore XdgPositioner);
