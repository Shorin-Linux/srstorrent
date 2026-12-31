use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use wayland_backend::client::WaylandError;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
    wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, Shape as WpShape},
    wp_cursor_shape_manager_v1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3, zwp_text_input_v3,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::xdg::foreign::zv2::client::{zxdg_exported_v2, zxdg_exporter_v2};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::ffi::{Context, Mods, Surface, Xkb};
use crate::float::{Floats, Sheet};
use crate::{tr, uri};

pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;

const RESIZE_SETTLED: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Default,
    Pointer,
    Text,
}

impl CursorShape {
    fn to_wp(self) -> WpShape {
        match self {
            CursorShape::Default => WpShape::Default,
            CursorShape::Pointer => WpShape::Pointer,
            CursorShape::Text => WpShape::Text,
        }
    }
}

#[derive(Clone, Debug)]
pub enum WlEvent {
    Configure { width: u32, height: u32 },
    ScaleChanged,
    Close,
    /// Something that floats can be drawn now, or not any more.
    Redraw,
    /// Another window has the keyboard.
    FocusLost,
    PointerEnter { x: f64, y: f64 },
    PointerLeave,
    PointerMotion { x: f64, y: f64 },
    PointerButton { button: u32, pressed: bool, mods: Mods },
    PointerAxis { dy: f64 },
    Key {
        sym: u32,
        utf8: String,
        pressed: bool,
        mods: Mods,
    },
    ImePreedit(String),
    ImeCommit(String),
    Drop(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Region {
    pub const FULL: Region = Region {
        x0: 0.0,
        y0: 0.0,
        x1: f64::INFINITY,
        y1: f64::INFINITY,
    };

    pub fn union(self, o: Region) -> Region {
        Region {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }

    pub fn to_buffer(self, scale: f64, w: u32, h: u32) -> (i32, i32, i32, i32) {
        let lo = |v: f64, max: u32| (v * scale).floor().clamp(0.0, max as f64) as i32;
        let hi = |v: f64, max: u32| (v * scale).ceil().clamp(0.0, max as f64) as i32;
        let (x, y) = (lo(self.x0, w), lo(self.y0, h));
        (x, y, (hi(self.x1, w) - x).max(0), (hi(self.y1, h) - y).max(0))
    }
}

pub struct ShmSlot {
    stale: Option<Region>,
    fd: OwnedFd,
    pool: wl_shm_pool::WlShmPool,
    pub ptr: *mut u8,
    size: usize,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub buffer: wl_buffer::WlBuffer,
    pub busy: Arc<AtomicBool>,
}

impl ShmSlot {
    fn layout(width: u32, height: u32) -> Result<(u32, usize), String> {
        let stride = width.checked_mul(4).ok_or(tr::shm_stride_overflow())?;
        let size = stride
            .checked_mul(height)
            .filter(|&n| n <= i32::MAX as u32)
            .ok_or(tr::shm_too_large())? as usize;
        Ok((stride, size))
    }

    fn new(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<WlState>,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        Self::with(shm, qh, width, height, wl_shm::Format::Xrgb8888)
    }

    /// One whose pixels say themselves how much of them there is.
    pub fn see_through(shm: &wl_shm::WlShm, qh: &QueueHandle<WlState>, width: u32, height: u32) -> Result<Self, String> {
        Self::with(shm, qh, width, height, wl_shm::Format::Argb8888)
    }

    fn with(shm: &wl_shm::WlShm, qh: &QueueHandle<WlState>, width: u32, height: u32, format: wl_shm::Format) -> Result<Self, String> {
        let (stride, size) = Self::layout(width, height)?;
        let fd = unsafe {
            let raw = libc::memfd_create(c"srstorrent-shm".as_ptr(), libc::MFD_CLOEXEC);
            if raw < 0 {
                return Err(tr::call_failed("memfd_create"));
            }
            if libc::ftruncate(raw, size as libc::off_t) != 0 {
                libc::close(raw);
                return Err(tr::call_failed("ftruncate"));
            }
            OwnedFd::from_raw_fd(raw)
        };
        let ptr = unsafe {
            libc::mmap(
                null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(tr::shm_map_failed().into());
        }
        let pool = shm.create_pool(fd.as_fd(), size as i32, qh, ());
        let busy = Arc::new(AtomicBool::new(false));
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            format,
            qh,
            busy.clone(),
        );
        Ok(Self {
            stale: Some(Region::FULL),
            fd,
            pool,
            ptr: ptr.cast(),
            size,
            width,
            height,
            stride,
            buffer,
            busy,
        })
    }

    fn resize(&mut self, qh: &QueueHandle<WlState>, width: u32, height: u32) -> Result<(), String> {
        let (stride, size) = Self::layout(width, height)?;
        if size > self.size {
            let ptr = unsafe {
                if libc::ftruncate(self.fd.as_raw_fd(), size as libc::off_t) != 0 {
                    return Err(tr::call_failed("ftruncate"));
                }
                libc::mremap(self.ptr.cast(), self.size, size, libc::MREMAP_MAYMOVE)
            };
            if ptr == libc::MAP_FAILED {
                return Err(tr::shm_remap_failed().into());
            }
            self.ptr = ptr.cast();
            self.size = size;
            self.pool.resize(size as i32);
        }
        self.buffer.destroy();
        self.buffer = self.pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            wl_shm::Format::Xrgb8888,
            qh,
            self.busy.clone(),
        );
        (self.width, self.height, self.stride) = (width, height, stride);
        self.stale = Some(Region::FULL);
        Ok(())
    }
}

impl Drop for ShmSlot {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
        unsafe {
            libc::munmap(self.ptr.cast(), self.size);
        }
    }
}

struct DataOfferEntry {
    offer: wl_data_offer::WlDataOffer,
    mimes: Vec<String>,
}

struct SeatEntry {
    seat: wl_seat::WlSeat,
    pointer: Option<wl_pointer::WlPointer>,
    cursor_shape_dev: Option<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    text_input: Option<zwp_text_input_v3::ZwpTextInputV3>,
    data_device: Option<wl_data_device::WlDataDevice>,
    xkb: Xkb,
    enter_serial: u32,
    /// The button that's held down: what a move of the window has to name.
    press_serial: Option<u32>,
    pointer_inside: bool,
    current_cursor: Option<CursorShape>,
    ime_enabled: bool,
    ime_rect: Option<(i32, i32, i32, i32)>,
    repeat: Option<(u32, Instant)>,
    rate: (u64, u64),
    pending_offers: Vec<DataOfferEntry>,
    clip_offer: Option<DataOfferEntry>,
    dnd_offer: Option<DataOfferEntry>,
    dnd_serial: u32,
}

impl SeatEntry {
    fn new(seat: wl_seat::WlSeat) -> Self {
        Self {
            seat,
            pointer: None,
            cursor_shape_dev: None,
            keyboard: None,
            text_input: None,
            data_device: None,
            xkb: Xkb::new(),
            enter_serial: 0,
            press_serial: None,
            pointer_inside: false,
            current_cursor: None,
            ime_enabled: false,
            ime_rect: None,
            repeat: None,
            rate: (25, 600),
            pending_offers: Vec::new(),
            clip_offer: None,
            dnd_offer: None,
            dnd_serial: 0,
        }
    }

    fn key_event(&self, key: u32, pressed: bool) -> WlEvent {
        WlEvent::Key {
            sym: self.xkb.key_sym(key),
            utf8: if pressed { self.xkb.key_utf8(key) } else { String::new() },
            pressed,
            mods: self.xkb.mods(),
        }
    }
}

pub struct WlState {
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub shm: Option<wl_shm::WlShm>,
    pub wm_base: Option<xdg_wm_base::XdgWmBase>,
    decoration_mgr: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    cursor_shape_mgr: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    text_input_mgr: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
    fractional_mgr: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    pub viewporter: Option<wp_viewporter::WpViewporter>,
    data_device_mgr: Option<wl_data_device_manager::WlDataDeviceManager>,
    exporter: Option<zxdg_exporter_v2::ZxdgExporterV2>,
    foreign_handle: Option<String>,
    viewport: Option<wp_viewport::WpViewport>,
    seats: Vec<SeatEntry>,
    pub floats: Floats,

    surface: Option<wl_surface::WlSurface>,
    pub xdg_surface: Option<xdg_surface::XdgSurface>,
    xdg_toplevel: Option<xdg_toplevel::XdgToplevel>,
    decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,

    pending_axis: (f64, f64),
    pending_width: u32,
    pending_height: u32,
    configured: bool,
    ack_pending: bool,
    resized_at: Instant,

    ime_pending_preedit: Option<String>,
    ime_pending_commit: Option<String>,

    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub frame_pending: bool,
    pub events: Vec<WlEvent>,
}

impl WlState {
    fn new(init_w: u32, init_h: u32) -> Self {
        Self {
            compositor: None,
            shm: None,
            wm_base: None,
            decoration_mgr: None,
            cursor_shape_mgr: None,
            text_input_mgr: None,
            fractional_mgr: None,
            viewporter: None,
            data_device_mgr: None,
            exporter: None,
            foreign_handle: None,
            viewport: None,
            seats: Vec::new(),
            floats: Floats::default(),
            surface: None,
            xdg_surface: None,
            xdg_toplevel: None,
            decoration: None,
            pending_axis: (0.0, 0.0),
            pending_width: init_w,
            pending_height: init_h,
            configured: false,
            ack_pending: false,
            resized_at: Instant::now(),
            ime_pending_preedit: None,
            ime_pending_commit: None,
            width: init_w,
            height: init_h,
            scale: 1.0,
            frame_pending: false,
            events: Vec::with_capacity(16),
        }
    }

    fn set_scale(&mut self, scale: f64) {
        let scale = scale.max(1.0);
        if scale != self.scale {
            self.scale = scale;
            self.events.push(WlEvent::ScaleChanged);
        }
    }
}

pub struct WaylandWindow {
    /// Gone before the window they're above: a menu, and a dialog.
    pub floats: [Option<Sheet>; 2],
    pub conn: Connection,
    queue: EventQueue<WlState>,
    pub qh: QueueHandle<WlState>,
    pub state: WlState,
    slots: [Option<ShmSlot>; 3],
    ready: Option<(usize, Region)>,
    shown: (u32, u32),
}

impl WaylandWindow {
    pub fn connect(title: &str, app_id: &str, init_w: u32, init_h: u32) -> Result<Self, String> {
        let conn = Connection::connect_to_env()
            .map_err(tr::wayland_connect_failed)?;
        let display = conn.display();
        let mut queue = conn.new_event_queue::<WlState>();
        let qh = queue.handle();
        let mut state = WlState::new(init_w, init_h);

        let _registry = display.get_registry(&qh, ());
        queue
            .roundtrip(&mut state)
            .map_err(tr::wayland_init_failed)?;

        let compositor = state
            .compositor
            .clone()
            .ok_or_else(|| tr::compositor_lacks("wl_compositor"))?;
        if state.shm.is_none() {
            return Err(tr::compositor_lacks("wl_shm"));
        }
        let wm_base = state.wm_base.clone().ok_or_else(|| tr::compositor_lacks("xdg_wm_base"))?;

        let surface = compositor.create_surface(&qh, ());
        if let (Some(mgr), Some(vp)) = (&state.fractional_mgr, &state.viewporter) {
            mgr.get_fractional_scale(&surface, &qh, ());
            state.viewport = Some(vp.get_viewport(&surface, &qh, ()));
        }
        let xdg_surf = wm_base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg_surf.get_toplevel(&qh, ());
        toplevel.set_title(title.to_string());
        toplevel.set_app_id(app_id.to_string());
        toplevel.set_min_size(640, 400);

        if let Some(mgr) = state.decoration_mgr.as_ref() {
            let dec = mgr.get_toplevel_decoration(&toplevel, &qh, ());
            dec.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            state.decoration = Some(dec);
        }

        if let Some(ti_mgr) = state.text_input_mgr.clone() {
            for entry in &mut state.seats {
                entry.text_input = Some(ti_mgr.get_text_input(&entry.seat, &qh, ()));
            }
        }
        if let Some(cs_mgr) = state.cursor_shape_mgr.clone() {
            for entry in &mut state.seats {
                if entry.cursor_shape_dev.is_none()
                    && let Some(ptr) = entry.pointer.as_ref()
                {
                    entry.cursor_shape_dev = Some(cs_mgr.get_pointer(ptr, &qh, ()));
                }
            }
        }
        if let Some(ddm) = state.data_device_mgr.clone() {
            for (idx, entry) in state.seats.iter_mut().enumerate() {
                entry.data_device = Some(ddm.get_data_device(&entry.seat, &qh, idx));
            }
        }

        state.surface = Some(surface.clone());
        state.xdg_surface = Some(xdg_surf);
        state.xdg_toplevel = Some(toplevel);

        surface.commit();

        while !state.configured {
            queue
                .blocking_dispatch(&mut state)
                .map_err(tr::wayland_configure_failed)?;
        }

        Ok(Self {
            floats: Default::default(),
            conn,
            queue,
            qh,
            state,
            slots: [None, None, None],
            ready: None,
            shown: (0, 0),
        })
    }

    pub fn width(&self) -> u32 {
        self.state.width
    }

    pub fn height(&self) -> u32 {
        self.state.height
    }

    fn available_slot(&self) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.as_ref().is_none_or(|s| !s.busy.load(Ordering::Acquire)))
    }

    pub fn can_present(&self) -> bool {
        (!self.state.frame_pending || self.ready.is_none() && self.buffer_size() != Ok(self.shown))
            && self.available_slot().is_some()
    }

    fn buffer_size(&self) -> Result<(u32, u32), String> {
        let physical = |n: u32| {
            let px = (n.max(1) as f64 * self.state.scale).round();
            if px <= i32::MAX as f64 {
                Ok(px as u32)
            } else {
                Err(tr::window_size_overflow())
            }
        };
        Ok((physical(self.width())?, physical(self.height())?))
    }

    pub fn set_title(&self, title: &str) {
        if let Some(tl) = self.state.xdg_toplevel.as_ref() {
            tl.set_title(title.to_string());
        }
    }

    pub fn read_clipboard(&self) -> Option<String> {
        for entry in &self.state.seats {
            let Some(clip) = entry.clip_offer.as_ref() else {
                continue;
            };
            let Some(mime) = pick_text_mime(&clip.mimes) else {
                continue;
            };
            if let Some(text) = read_offer_text(&clip.offer, mime, &self.conn) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    }

    /// A name for this window that other programs can make their dialogs a child of.
    pub fn foreign_handle(&mut self) -> Option<String> {
        if self.state.foreign_handle.is_none() {
            // Exported on first use, and for as long as the window lives
            self.state.exporter.as_ref()?.export_toplevel(self.state.surface.as_ref()?, &self.qh, ());
            self.queue.roundtrip(&mut self.state).ok()?;
        }
        self.state.foreign_handle.clone()
    }

    /// The window goes with the pointer until the button is let go. The compositor does the moving.
    pub fn start_move(&mut self) {
        let Some(toplevel) = self.state.xdg_toplevel.as_ref() else { return };
        let Some((seat, serial)) = self.state.seats.iter().find_map(|s| Some((&s.seat, s.press_serial?))) else { return };
        toplevel._move(seat, serial);
        let _ = self.conn.flush();
    }

    pub fn set_cursor(&mut self, shape: CursorShape) {
        let mut changed = false;
        for entry in &mut self.state.seats {
            if !entry.pointer_inside || entry.current_cursor == Some(shape) {
                continue;
            }
            if let Some(dev) = entry.cursor_shape_dev.as_ref() {
                dev.set_shape(entry.enter_serial, shape.to_wp());
                entry.current_cursor = Some(shape);
                changed = true;
            }
        }
        if changed {
            let _ = self.conn.flush();
        }
    }

    pub fn set_ime(&mut self, enabled: bool, cursor_rect: Option<(i32, i32, i32, i32)>) {
        let mut touched = false;
        for entry in &mut self.state.seats {
            let Some(ti) = entry.text_input.as_ref() else {
                continue;
            };
            if enabled {
                if entry.ime_enabled && entry.ime_rect == cursor_rect {
                    continue;
                }
                entry.ime_rect = cursor_rect;
                if !entry.ime_enabled {
                    ti.enable();
                    ti.set_content_type(
                        zwp_text_input_v3::ContentHint::None,
                        zwp_text_input_v3::ContentPurpose::Normal,
                    );
                    entry.ime_enabled = true;
                }
                if let Some((x, y, w, h)) = cursor_rect {
                    ti.set_cursor_rectangle(x, y, w.max(1), h.max(1));
                }
                ti.commit();
                touched = true;
            } else if entry.ime_enabled {
                ti.disable();
                ti.commit();
                entry.ime_enabled = false;
                touched = true;
            }
        }
        if touched {
            let _ = self.conn.flush();
        }
    }

    pub fn present<F>(&mut self, damage: Region, draw: F) -> Result<(), String>
    where
        F: FnOnce(&Context, f64, f64),
    {
        let logical_w = self.state.width.max(1);
        let logical_h = self.state.height.max(1);
        let scale = self.state.scale;
        let (phys_w, phys_h) = self.buffer_size()?;

        let shm = self.state.shm.as_ref().ok_or_else(|| tr::missing("wl_shm"))?;
        let idx = self.available_slot().ok_or(tr::no_free_buffer())?;

        match &mut self.slots[idx] {
            Some(s) if (s.width, s.height) == (phys_w, phys_h) => {}
            Some(s) => s.resize(&self.qh, phys_w, phys_h)?,
            empty => *empty = Some(ShmSlot::new(shm, &self.qh, phys_w, phys_h)?),
        }

        for slot in self.slots.iter_mut().flatten() {
            slot.stale = Some(slot.stale.map_or(damage, |r| r.union(damage)));
        }
        let slot = self.slots[idx].as_mut().unwrap();
        let (cx, cy, cw, ch) = slot
            .stale
            .take()
            .unwrap_or(damage)
            .to_buffer(scale, phys_w, phys_h);
        {
            let surf = unsafe { Surface::for_data(slot.ptr, phys_w, phys_h, slot.stride) }
                .ok_or(tr::surface_failed())?;
            let cr = surf.context();
            cr.clip_rect(cx as f64, cy as f64, cw as f64, ch as f64);
            cr.scale(scale, scale);
            draw(&cr, logical_w as f64, logical_h as f64);
            drop(cr);
            surf.flush();
        }

        self.ready = Some((idx, damage));
        self.commit_ready()
    }

    fn commit_ready(&mut self) -> Result<(), String> {
        if self.state.frame_pending {
            return Ok(());
        }
        let Some((idx, damage)) = self.ready.take() else {
            return Ok(());
        };
        let (phys_w, phys_h) = self.buffer_size()?;
        let Some(slot) = &mut self.slots[idx] else {
            return Ok(());
        };
        if (slot.width, slot.height) != (phys_w, phys_h) {
            slot.stale = Some(Region::FULL);
            return Ok(());
        }
        let logical_w = self.state.width.max(1);
        let logical_h = self.state.height.max(1);
        let scale = self.state.scale;
        let surface = self.state.surface.as_ref().ok_or_else(|| tr::missing("wl_surface"))?;
        if let Some(vp) = &self.state.viewport {
            vp.set_destination(logical_w as i32, logical_h as i32);
        } else if surface.version() >= 3 {
            surface.set_buffer_scale(scale as i32);
        }
        slot.busy.store(true, Ordering::Release);
        surface.attach(Some(&slot.buffer), 0, 0);
        if surface.version() >= 4 {
            let (x, y, w, h) = damage.to_buffer(scale, phys_w, phys_h);
            surface.damage_buffer(x, y, w, h);
        } else {
            surface.damage(0, 0, logical_w as i32, logical_h as i32);
        }
        let _cb = surface.frame(&self.qh, ());
        self.state.frame_pending = true;
        surface.commit();
        self.state.ack_pending = false;
        self.shown = (phys_w, phys_h);
        let _ = self.conn.flush();
        Ok(())
    }

    pub fn commit_ack(&mut self) {
        if self.ready.is_none()
            && std::mem::take(&mut self.state.ack_pending)
            && let Some(surface) = &self.state.surface
        {
            surface.commit();
            let _ = self.conn.flush();
        }
    }

    pub fn poll_events(&mut self, timeout_ms: i32, wake_fd: i32) -> Result<Vec<WlEvent>, String> {
        let next = self.state.seats.iter().filter_map(|s| s.repeat).map(|r| r.1).min();
        let timeout_ms = next.map_or(timeout_ms, |at| {
            let ms = at.saturating_duration_since(Instant::now()).as_micros().div_ceil(1000) as i32;
            if timeout_ms < 0 { ms } else { ms.min(timeout_ms) }
        });
        let dispatched = self
            .queue
            .dispatch_pending(&mut self.state)
            .map_err(tr::wayland_dispatch_failed)?;
        let mut interest = libc::POLLIN;
        match self.conn.flush() {
            Ok(()) => {}
            Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {
                interest |= libc::POLLOUT
            }
            Err(e) => return Err(tr::wayland_write_failed(e)),
        }

        if dispatched == 0 && self.state.events.is_empty() && timeout_ms != 0 {
            if let Some(guard) = self.queue.prepare_read() {
                let mut fds = [
                    libc::pollfd {
                        fd: guard.connection_fd().as_raw_fd(),
                        events: interest,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                let ret = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout_ms) };
                let pfd = fds[0];
                if ret < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() != ErrorKind::Interrupted {
                        return Err(tr::wayland_poll_failed(err));
                    }
                } else if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return Err(tr::wayland_disconnected().into());
                } else if pfd.revents & libc::POLLIN != 0 {
                    match guard.read() {
                        Ok(_) => {}
                        Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                        Err(e) => return Err(tr::wayland_read_failed(e)),
                    }
                }
            }
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(tr::wayland_dispatch_failed)?;
        }

        let now = Instant::now();
        for i in 0..self.state.seats.len() {
            let seat = &mut self.state.seats[i];
            if let Some((key, at)) = seat.repeat
                && at <= now
            {
                seat.repeat = Some((key, now + Duration::from_millis(1000 / seat.rate.0.max(1))));
                let ev = seat.key_event(key, true);
                self.state.events.push(ev);
            }
        }

        self.commit_ready()?;

        if self.ready.is_none() && self.state.resized_at.elapsed() >= RESIZE_SETTLED {
            let (w, h) = self.buffer_size()?;
            let need = ShmSlot::layout(w, h)?.1;
            for slot in &mut self.slots {
                if let Some(s) = slot
                    && ((s.width, s.height) != (w, h) || s.size > need)
                    && !s.busy.load(Ordering::Acquire)
                {
                    *slot = None;
                }
            }
        }
        Ok(std::mem::take(&mut self.state.events))
    }
}

// ---------- Dispatch ----------

impl Dispatch<wl_registry::WlRegistry, ()> for WlState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, 1, qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(5), qh, ()));
                }
                "zxdg_decoration_manager_v1" => {
                    state.decoration_mgr = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_seat" => {
                    let idx = state.seats.len();
                    let seat = registry.bind(name, version.min(8), qh, idx);
                    state.seats.push(SeatEntry::new(seat));
                }
                "wp_cursor_shape_manager_v1" => {
                    state.cursor_shape_mgr = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_text_input_manager_v3" => {
                    state.text_input_mgr = Some(registry.bind(name, 1, qh, ()));
                }
                "wp_fractional_scale_manager_v1" => {
                    state.fractional_mgr = Some(registry.bind(name, 1, qh, ()));
                }
                "wp_viewporter" => {
                    state.viewporter = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_data_device_manager" => {
                    state.data_device_mgr = Some(registry.bind(name, version.min(3), qh, ()));
                }
                "ext_background_effect_manager_v1" => {
                    state.floats.manager = Some(registry.bind(name, 1, qh, ()));
                }
                "zxdg_exporter_v2" => {
                    state.exporter = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<zxdg_exporter_v2::ZxdgExporterV2, ()> for WlState {
    fn event(
        _: &mut Self,
        _: &zxdg_exporter_v2::ZxdgExporterV2,
        _: zxdg_exporter_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zxdg_exported_v2::ZxdgExportedV2, ()> for WlState {
    fn event(
        state: &mut Self,
        _: &zxdg_exported_v2::ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            state.foreign_handle = Some(handle);
        }
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),* $(,)?) => {$(
        impl Dispatch<$proxy, ()> for WlState {
            fn event(
                _: &mut Self,
                _: &$proxy,
                _: <$proxy as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {}
        }
    )*};
}

ignore_events!(
    wl_compositor::WlCompositor,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_data_device_manager::WlDataDeviceManager,
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_viewporter::WpViewporter,
    wp_viewport::WpViewport,
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
);

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for WlState {
    fn event(
        state: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.set_scale(scale as f64 / 120.0);
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, Arc<AtomicBool>> for WlState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for WlState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_pending = false;
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for WlState {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = event
            && state.viewport.is_none()
        {
            state.set_scale(factor as f64);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for WlState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for WlState {
    fn event(
        state: &mut Self,
        xdg_surf: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surf.ack_configure(serial);
            state.configured = true;
            state.ack_pending = true;
            let w = state.pending_width.max(1);
            let h = state.pending_height.max(1);
            if (w, h) != (state.width, state.height) {
                state.resized_at = Instant::now();
            }
            state.width = w;
            state.height = h;
            state.events.push(WlEvent::Configure { width: w, height: h });
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for WlState {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 {
                    state.pending_width = width as u32;
                }
                if height > 0 {
                    state.pending_height = height as u32;
                }
            }
            xdg_toplevel::Event::Close => {
                state.events.push(WlEvent::Close);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, usize> for WlState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        &idx: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            let Some(entry) = state.seats.get_mut(idx) else {
                return;
            };
            if caps.contains(wl_seat::Capability::Pointer) && entry.pointer.is_none() {
                let ptr = seat.get_pointer(qh, idx);
                if let Some(cs_mgr) = state.cursor_shape_mgr.as_ref() {
                    entry.cursor_shape_dev = Some(cs_mgr.get_pointer(&ptr, qh, ()));
                }
                entry.pointer = Some(ptr);
            }
            if caps.contains(wl_seat::Capability::Keyboard) && entry.keyboard.is_none() {
                entry.keyboard = Some(seat.get_keyboard(qh, idx));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, usize> for WlState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        &idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(entry) = state.seats.get_mut(idx) {
                    entry.enter_serial = serial;
                    entry.pointer_inside = true;
                    entry.current_cursor = None;
                }
                state.events.push(WlEvent::PointerEnter {
                    x: surface_x,
                    y: surface_y,
                });
            }
            wl_pointer::Event::Leave { .. } => {
                if let Some(entry) = state.seats.get_mut(idx) {
                    entry.pointer_inside = false;
                    entry.current_cursor = None;
                }
                state.events.push(WlEvent::PointerLeave);
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.events.push(WlEvent::PointerMotion {
                    x: surface_x,
                    y: surface_y,
                });
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state: WEnum::Value(btn_state),
                ..
            } => {
                if let Some(entry) = state.seats.get_mut(idx) {
                    entry.press_serial = (btn_state == wl_pointer::ButtonState::Pressed).then_some(serial);
                }
                let mods = state.seats.get(idx).map(|s| s.xkb.mods()).unwrap_or_default();
                state.events.push(WlEvent::PointerButton {
                    mods,
                    button,
                    pressed: btn_state == wl_pointer::ButtonState::Pressed,
                });
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                state.pending_axis.1 += value;
            }
            wl_pointer::Event::Frame => {
                if state.pending_axis.1 != 0.0 {
                    let dy = std::mem::take(&mut state.pending_axis.1);
                    state.events.push(WlEvent::PointerAxis { dy });
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, usize> for WlState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        &idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.seats.get_mut(idx) else {
            return;
        };
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                entry.xkb.load_keymap_fd(fd.as_raw_fd(), size);
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                entry
                    .xkb
                    .update_mods(mods_depressed, mods_latched, mods_locked, group);
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                entry.rate = (rate.max(0) as u64, delay.max(0) as u64);
            }
            wl_keyboard::Event::Leave { .. } => {
                entry.repeat = None;
                // They're sent again with the next focus.
                entry.xkb.update_mods(0, 0, 0, 0);
                state.events.push(WlEvent::FocusLost);
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => {
                let pressed = key_state == wl_keyboard::KeyState::Pressed;
                if pressed {
                    if entry.rate.0 > 0 && entry.xkb.repeats(key) {
                        entry.repeat = Some((key, Instant::now() + Duration::from_millis(entry.rate.1)));
                    }
                } else if entry.repeat.is_some_and(|(k, _)| k == key) {
                    entry.repeat = None;
                }
                let ev = entry.key_event(key, pressed);
                state.events.push(ev);
            }
            _ => {}
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for WlState {
    fn event(
        state: &mut Self,
        _: &zwp_text_input_v3::ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::PreeditString { text, .. } => {
                state.ime_pending_preedit = Some(text.unwrap_or_default());
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                state.ime_pending_commit = text;
            }
            zwp_text_input_v3::Event::Done { .. } => {
                if let Some(p) = state.ime_pending_preedit.take() {
                    state.events.push(WlEvent::ImePreedit(p));
                }
                if let Some(c) = state.ime_pending_commit.take() {
                    state.events.push(WlEvent::ImeCommit(c));
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for WlState {
    fn event(
        state: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            for entry in &mut state.seats {
                if let Some(p) = entry.pending_offers.iter_mut().find(|o| o.offer == *offer) {
                    p.mimes.push(mime_type);
                    break;
                }
                if let Some(clip) = entry.clip_offer.as_mut()
                    && clip.offer == *offer
                {
                    clip.mimes.push(mime_type);
                    break;
                }
                if let Some(dnd) = entry.dnd_offer.as_mut()
                    && dnd.offer == *offer
                {
                    dnd.mimes.push(mime_type);
                    break;
                }
            }
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, usize> for WlState {
    wayland_client::event_created_child!(WlState, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);

    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        &idx: &usize,
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.seats.get_mut(idx) else {
            return;
        };
        match event {
            wl_data_device::Event::DataOffer { id } => {
                entry.pending_offers.push(DataOfferEntry {
                    offer: id,
                    mimes: Vec::new(),
                });
            }
            wl_data_device::Event::Selection { id } => {
                if let Some(old) = entry.clip_offer.take() {
                    old.offer.destroy();
                }
                if let Some(sel) = id {
                    let offer_entry = entry
                        .pending_offers
                        .iter()
                        .position(|o| o.offer == sel)
                        .map(|i| entry.pending_offers.remove(i))
                        .unwrap_or(DataOfferEntry {
                            offer: sel,
                            mimes: Vec::new(),
                        });
                    entry.clip_offer = Some(offer_entry);
                }
            }
            wl_data_device::Event::Enter { serial, id, .. } => {
                entry.dnd_serial = serial;
                if let Some(old) = entry.dnd_offer.take() {
                    old.offer.destroy();
                }
                if let Some(offer) = id {
                    let offer_entry = entry
                        .pending_offers
                        .iter()
                        .position(|o| o.offer == offer)
                        .map(|i| entry.pending_offers.remove(i))
                        .unwrap_or(DataOfferEntry {
                            offer,
                            mimes: Vec::new(),
                        });
                    let chosen = pick_dnd_mime(&offer_entry.mimes);
                    offer_entry.offer.accept(serial, chosen.map(str::to_string));
                    offer_entry.offer.set_actions(
                        wl_data_device_manager::DndAction::Copy,
                        wl_data_device_manager::DndAction::Copy,
                    );
                    entry.dnd_offer = Some(offer_entry);
                }
            }
            wl_data_device::Event::Leave => {
                if let Some(d) = entry.dnd_offer.take() {
                    d.offer.destroy();
                }
            }
            wl_data_device::Event::Drop => {
                if let Some(d) = entry.dnd_offer.take() {
                    if let Some(mime) = pick_dnd_mime(&d.mimes) {
                        if let Some(items) = read_dnd_offer(&d.offer, mime, conn)
                            && !items.is_empty()
                        {
                            state.events.push(WlEvent::Drop(items));
                        }
                    }
                    d.offer.finish();
                    d.offer.destroy();
                }
            }
            _ => {}
        }
    }
}

fn pick_text_mime(mimes: &[String]) -> Option<&str> {
    for preferred in [
        "text/plain;charset=utf-8",
        "text/plain",
        "UTF8_STRING",
        "STRING",
    ] {
        if let Some(m) = mimes.iter().find(|m| m.as_str() == preferred) {
            return Some(m.as_str());
        }
    }
    mimes
        .iter()
        .find(|m| m.starts_with("text/plain"))
        .map(String::as_str)
}

fn read_offer_text(
    offer: &wl_data_offer::WlDataOffer,
    mime: &str,
    conn: &Connection,
) -> Option<String> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return None;
    }
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    offer.receive(mime.to_string(), write_fd.as_fd());
    drop(write_fd);
    let _ = conn.flush();

    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_millis(500);
    const MAX_CLIP_BYTES: usize = 1024 * 1024;
    loop {
        let now = Instant::now();
        if now >= deadline || bytes.len() >= MAX_CLIP_BYTES {
            break;
        }
        let remaining_ms = (deadline - now).as_millis().min(500) as i32;
        let mut pfd = libc::pollfd {
            fd: read_fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
        if rc <= 0 {
            break;
        }
        let n = unsafe {
            libc::read(
                read_fd.as_raw_fd(),
                chunk.as_mut_ptr().cast(),
                chunk.len().min(MAX_CLIP_BYTES - bytes.len()),
            )
        };
        if n > 0 {
            bytes.extend_from_slice(&chunk[..n as usize]);
        } else if n == 0 {
            break;
        } else {
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::WouldBlock
                && err.kind() != std::io::ErrorKind::Interrupted
            {
                break;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

fn pick_dnd_mime(mimes: &[String]) -> Option<&'static str> {
    if mimes.iter().any(|m| m == "text/uri-list") {
        Some("text/uri-list")
    } else if mimes.iter().any(|m| m == "text/plain;charset=utf-8") {
        Some("text/plain;charset=utf-8")
    } else if mimes.iter().any(|m| m == "text/plain") {
        Some("text/plain")
    } else {
        None
    }
}

fn read_dnd_offer(offer: &wl_data_offer::WlDataOffer, mime: &str, conn: &Connection) -> Option<Vec<String>> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    offer.receive(mime.to_string(), write_fd.as_fd());
    drop(write_fd);
    let _ = conn.flush();

    let mut file = std::fs::File::from(read_fd);
    let mut buf = String::new();
    let _ = file.read_to_string(&mut buf);

    let mut out = Vec::new();
    for line in buf.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("file://") {
            out.extend(uri::file_path(line));
        } else if line.starts_with("magnet:?") || line.ends_with(".torrent") {
            out.push(line.to_string());
        }
    }
    Some(out)
}
