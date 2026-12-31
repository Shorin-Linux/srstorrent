use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::{AppConfig, CloseAction, format_bytes, format_eta, format_speed};
use crate::engine::{EngineSnapshot, PreviewFile, TorrentPhase, TorrentPreview, TorrentView};
use crate::ffi::{Context, Layer, rounded_rows, set_smoothing};
use crate::float::Area;
use crate::icons::{self, Icon};
use crate::selection::Selection;
use crate::theme::{Rgba, Theme};
use crate::tr;
use crate::wayland::CursorShape;

// Animation timing aligned with bowu (crates/app/src/fade.rs)
const ANIM_IN: f32 = 0.18;
const ANIM_OUT: f32 = 0.15;
const ANIM_STEP: f32 = 0.025;
const SCROLLBAR_REST: Duration = Duration::from_secs(1);

#[inline]
fn ease_in_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

#[inline]
fn ease_out_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    fn grown(&self, by: f64) -> Rect {
        Rect::new(self.x - by, self.y - by, self.w + by * 2.0, self.h + by * 2.0)
    }

    /// As much as it takes for both.
    fn with(&self, o: Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, (self.x + self.w).max(o.x + o.w) - x, (self.y + self.h).max(o.y + o.h) - y)
    }

    /// The part of it that's in another one.
    fn within(&self, o: Rect) -> Option<Rect> {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (w, h) = ((self.x + self.w).min(o.x + o.w) - x, (self.y + self.h).min(o.y + o.h) - y);
        (w > 0.0 && h > 0.0).then_some(Rect { x, y, w, h })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterTab {
    All,
    Downloading,
    Seeding,
    Paused,
}

impl FilterTab {
    pub fn label(self) -> &'static str {
        match self {
            FilterTab::All => tr::filter_all(),
            FilterTab::Downloading => tr::filter_downloading(),
            FilterTab::Seeding => tr::filter_seeding(),
            FilterTab::Paused => tr::filter_paused(),
        }
    }

    pub fn matches(self, t: &TorrentView) -> bool {
        match self {
            FilterTab::All => true,
            FilterTab::Downloading => {
                matches!(t.phase, TorrentPhase::Downloading | TorrentPhase::Initializing)
            }
            FilterTab::Seeding => t.phase == TorrentPhase::Seeding,
            FilterTab::Paused => matches!(t.phase, TorrentPhase::Paused | TorrentPhase::Error),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectorTab {
    Overview,
    Files,
    Trackers,
}

#[derive(Clone, Debug)]
pub struct TextField {
    pub value: String,
    pub preedit: String,
    pub selected_all: bool,
}

impl TextField {
    pub fn set(&mut self, value: String) {
        *self = Self::new(value);
    }

    pub fn new(v: impl Into<String>) -> Self {
        Self {
            value: v.into(),
            preedit: String::new(),
            selected_all: false,
        }
    }

    pub fn display_text(&self) -> String {
        if self.preedit.is_empty() {
            self.value.clone()
        } else {
            format!("{}{}", self.value, self.preedit)
        }
    }

    pub fn select_all(&mut self) {
        if !self.value.is_empty() {
            self.selected_all = true;
        }
    }

    pub fn deselect(&mut self) {
        self.selected_all = false;
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.preedit.clear();
        self.selected_all = false;
    }

    pub fn backspace(&mut self) {
        if self.selected_all {
            self.value.clear();
            self.selected_all = false;
        } else {
            self.value.pop();
        }
    }

    pub fn push_str(&mut self, s: &str) {
        if self.selected_all {
            self.value.clear();
            self.selected_all = false;
        }
        self.value.push_str(s);
    }
}

#[derive(Clone, Debug)]
pub enum Modal {
    Add {
        target: TextField,
        save_dir: TextField,
        focus: usize, // 0 = target, 1 = save_dir
        preview_seq: u64,
        preview_loading: bool,
        preview_name: Option<String>,
        preview_error: Option<String>,
        files: Vec<PreviewFile>,
        file_scroll: f64,
        collapsed_dirs: HashSet<String>,
        tree_rows: Vec<FileTreeRow>,
        total_dir_count: usize,
    },
    Delete {
        ids: Vec<usize>,
        name: String,
        delete_files: bool,
    },
    CloseConfirm {
        remember: bool,
    },
    Settings {
        download_dir: TextField,
        down_limit: TextField,
        up_limit: TextField,
        close_action: CloseAction,
        focus: usize, // 0..=2
    },
    Shortcuts,
    About,
}

#[derive(Clone, Debug, PartialEq)]
/// About what's selected.
pub struct ContextMenu {
    pub x: f64,
    pub y: f64,
}

/// A frame drawn over the list with the pointer. `from` moves with the list.
pub struct Band {
    from: (f64, f64),
    /// Where that was in the window, which scrolling doesn't change.
    pressed: (f64, f64),
    kept: BTreeSet<usize>,
    on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollTarget {
    AddPreview { track_y: f64, track_h: f64, max_s: f64 },
    InspectorFiles { track_y: f64, track_h: f64, max_s: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum HitAction {
    None,
    /// The header, wherever nothing else is.
    MoveWindow,
    OpenAdd,
    ToggleMainMenu,
    OpenSettings,
    OpenShortcuts,
    OpenAbout,
    MainMenuResumeAll,
    MainMenuPauseAll,
    QuitApp,
    SetFilter(FilterTab),
    FocusSearch,
    ClearSearch,
    SelectTorrent(usize),
    ListGround,
    ToggleTorrentPause(usize),
    OpenTorrentFolder(usize),
    PromptDeleteTorrent(usize),
    ToggleInspector,
    SetInspectorTab(InspectorTab),
    ToggleFile { torrent_id: usize, file_index: usize },
    ToggleDirFiles { torrent_id: usize, file_indices: Vec<usize> },
    InspectorToggleDir { torrent_id: usize, dir_key: String },
    SelectAllTorrentFiles(usize),
    ContextAction(usize),
    ModalFocus(usize),
    ModalBrowseFile,
    ModalBrowseDir,
    ModalTogglePreviewFile(usize),
    ModalTogglePreviewDir(Vec<usize>),
    ModalToggleDirCollapse(String),
    ModalPreviewToggleCollapseAll,
    ModalPreviewToggleSelectAll,
    ModalToggleBool,
    ModalSetCloseAction(CloseAction),
    ModalConfirm,
    ModalSecondary,
    ModalCancel,
    StartScrollbarDrag(ScrollTarget),
}

#[derive(Clone, Debug)]
pub struct HitBox {
    pub rect: Rect,
    pub action: HitAction,
    pub cursor: CursorShape,
}

pub struct UiState {
    pub filter: FilterTab,
    pub search: TextField,
    pub search_focused: bool,
    pub selection: Selection,
    band: Option<Band>,
    /// Where the rows are, how far one is from the next, and how far they scroll.
    list: (Rect, f64, f64),
    pub scroll_y: f64,
    pub scroll_target: f64,
    pub inspector_open: bool,
    pub inspector_tab: InspectorTab,
    pub inspector_scroll: f64,
    pub inspector_collapsed_dirs: HashSet<(usize, String)>,
    inspector_tree_dirty: bool,
    inspector_tree_tid: Option<usize>,
    inspector_tree_sig: u64,
    inspector_tree_rows: Arc<Vec<FileTreeRow>>,
    pub scroll_drag: Option<ScrollTarget>,
    pub modal: Option<Modal>,
    /// Changes with every add or settings dialog, to tell one from the next.
    pub modal_id: u64,
    pub context_menu: Option<ContextMenu>,
    pub main_menu_open: bool,
    pub mouse_x: f64,
    pub mouse_y: f64,
    pub toast: Option<(String, Instant)>,
    pub hit_boxes: Vec<HitBox>,
    pub last_click: Option<(usize, Instant)>,
    next_preview_seq: u64,
    // bowu-style animation state (0% CPU when settled)
    last_anim: Option<Instant>,
    animating: bool,
    inspector_t: f32,
    inspector_closing: bool,
    last_inspected_id: Option<usize>,
    modal_t: f32,
    closing_modal: Option<Modal>,
    /// The menu that was drawn last, and the one before it while it's on its way out.
    shown_menu: Option<(OpenMenu, MenuLayout)>,
    leaving: Option<Leaving>,
    main_menu_at: Rect,
    /// Whether menus and dialogs have surfaces of their own, and where the dialog is.
    pub apart: bool,
    dialog_at: Option<Rect>,
    scrollbar_until: Option<Instant>,
    scrollbar_t: f32,
    /// How far each ring is drawn, and how much of it can be seen.
    rings: HashMap<usize, (f64, f32)>,
    /// How much of a ring's room the titles leave. None where every task is done.
    ring_room: Option<f32>,
    /// Animations take this many times as long. None at 0.
    motion: f32,
    /// What's drawn now takes no clicks, or isn't lit by the pointer.
    quiet: bool,
    still: bool,
    /// Where the details are. Empty without them.
    pub inspector_rect: Rect,
    /// How far the files of a torrent to be added can be scrolled.
    add_scroll_max: f64,
}

impl UiState {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            filter: FilterTab::All,
            search: TextField::new(""),
            search_focused: false,
            selection: Selection::default(),
            band: None,
            list: (Rect::new(0.0, 0.0, 0.0, 0.0), 1.0, 0.0),
            scroll_y: 0.0,
            scroll_target: 0.0,
            inspector_open: cfg.show_inspector,
            inspector_tab: InspectorTab::Overview,
            inspector_scroll: 0.0,
            inspector_collapsed_dirs: HashSet::new(),
            inspector_tree_dirty: true,
            inspector_tree_tid: None,
            inspector_tree_sig: 0,
            inspector_tree_rows: Arc::new(Vec::new()),
            scroll_drag: None,
            modal: None,
            modal_id: 0,
            context_menu: None,
            main_menu_open: false,
            mouse_x: -1.0,
            mouse_y: -1.0,
            toast: None,
            hit_boxes: Vec::with_capacity(64),
            last_click: None,
            next_preview_seq: 1,
            last_anim: None,
            animating: false,
            inspector_t: 0.0,
            inspector_closing: false,
            last_inspected_id: None,
            modal_t: 0.0,
            closing_modal: None,
            shown_menu: None,
            leaving: None,
            main_menu_at: Rect::new(0.0, 0.0, 0.0, 0.0),
            apart: false,
            dialog_at: None,
            scrollbar_until: None,
            scrollbar_t: 0.0,
            rings: HashMap::new(),
            ring_room: None,
            motion: 1.0,
            quiet: false,
            still: false,
            inspector_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            add_scroll_max: 0.0,
        }
    }

    pub fn scroll_list_by(&mut self, dy: f64) {
        self.scroll_target = (self.scroll_target + dy).max(0.0);
        self.scrollbar_until = Some(Instant::now() + SCROLLBAR_REST);
    }

    pub fn is_animating(&self) -> bool {
        self.animating
    }

    pub fn tick_animations(&mut self, snap: &EngineSnapshot, motion: f32) -> bool {
        self.motion = motion;
        let now = Instant::now();
        let dt = self
            .last_anim
            .replace(now)
            .map_or(0.008, |l| (now - l).as_secs_f32().min(ANIM_STEP));
        let mut moving = false;
        // How far something gets in this frame that takes this long.
        let part = |all: f32| if motion > 0.0 { dt / (all * motion) } else { 1.0 };

        // Auto-reset empty filter tab so user is never stuck on an empty tab
        if self.filter != FilterTab::All
            && !snap.torrents.iter().any(|t| self.filter.matches(t))
        {
            self.filter = FilterTab::All;
            self.scroll_target = 0.0;
        }

        // 1. Inspector slide + fade (180ms in / 150ms out)
        let single = self.selection.single();
        if self.band.is_some() {
            // The list stays as high as it is while the pointer is down in it.
            if self.inspector_open && single.is_some() && self.inspector_t > 0.0 {
                self.last_inspected_id = single;
            }
        } else if self.inspector_open && single.is_some() {
            self.last_inspected_id = single;
            self.inspector_closing = false;
            if self.inspector_t < 1.0 {
                self.inspector_t = (self.inspector_t + part(ANIM_IN)).min(1.0);
                if self.inspector_t < 1.0 {
                    moving = true;
                }
            }
        } else if self.inspector_t > 0.0 {
            self.inspector_closing = true;
            self.inspector_t = (self.inspector_t - part(ANIM_OUT)).max(0.0);
            if self.inspector_t > 0.0 {
                moving = true;
            } else {
                self.last_inspected_id = None;
            }
        }

        // 2. Modal fade-in / fade-out (with closing snapshot)
        if self.modal.is_some() {
            if !matches!(self.modal, Some(Modal::Add { .. })) {
                self.closing_modal = self.modal.clone();
            } else {
                self.closing_modal = None;
            }
            if self.modal_t < 1.0 {
                self.modal_t = (self.modal_t + part(ANIM_IN)).min(1.0);
                if self.modal_t < 1.0 {
                    moving = true;
                }
            }
        } else if self.modal_t > 0.0 {
            if self.closing_modal.is_none() {
                self.modal_t = 0.0;
            } else {
                self.modal_t = (self.modal_t - part(ANIM_OUT)).max(0.0);
                if self.modal_t > 0.0 {
                    moving = true;
                } else {
                    self.closing_modal = None;
                }
            }
        }

        // 3. A menu on its way out
        if let Some(l) = &mut self.leaving {
            l.t += part(MENU_LEAVES_IN);
            if l.t >= 1.0 {
                self.leaving = None;
            }
            // Once more without it.
            moving = true;
        }

        // 4. A frame held past the end of the list takes it along
        if self.band.as_ref().is_some_and(|b| b.on) {
            let (area, _, most) = self.list;
            let past = (self.mouse_y - area.y).min(0.0) + (self.mouse_y - area.y - area.h).max(0.0);
            let to = (self.scroll_y + past.clamp(-80.0, 80.0) * 12.0 * dt as f64).clamp(0.0, most);
            if past != 0.0 && to != self.scroll_y {
                self.scroll_y = to;
                self.scroll_target = to;
                self.scrollbar_until = Some(now + SCROLLBAR_REST);
                moving = true;
            }
            self.stretch_band(snap);
        }

        // 5. Smooth scrolling + bowu auto-hiding scrollbar
        let diff = self.scroll_target - self.scroll_y;
        if diff.abs() > 0.25 && motion > 0.0 {
            let alpha = 1.0 - (-18.0 * (dt / motion) as f64).exp();
            self.scroll_y += diff * alpha;
            moving = true;
        } else {
            self.scroll_y = self.scroll_target;
        }
        let bar_on = self.scrollbar_until.is_some_and(|t| t > now);
        if !bar_on {
            self.scrollbar_until = None;
        }
        let prev_bar = self.scrollbar_t;
        self.scrollbar_t = if bar_on {
            (self.scrollbar_t + part(ANIM_IN)).min(1.0)
        } else {
            (self.scrollbar_t - part(ANIM_OUT)).max(0.0)
        };
        if self.scrollbar_t != prev_bar || (bar_on && self.scrollbar_t < 1.0) {
            moving = true;
        }

        // 6. Rings follow the progress, and go once they're full
        let p_alpha = 1.0 - (-10.0 * (dt / motion.max(0.001)) as f64).exp();
        for t in &snap.torrents {
            let target = t.progress_ratio();
            let (cur, seen) = self.rings.entry(t.id).or_insert((target, if target < 1.0 { 1.0 } else { 0.0 }));
            let d = target - *cur;
            if d.abs() > 0.0005 && motion > 0.0 {
                *cur += d * p_alpha;
                moving = true;
            } else {
                *cur = target;
            }
            if *cur < 1.0 {
                *seen = 1.0;
            } else if *seen > 0.0 {
                *seen = (*seen - part(ANIM_OUT)).max(0.0);
                moving = true;
            }
        }
        self.rings
            .retain(|id, _| snap.torrents.iter().any(|t| t.id == *id));

        let room = if self.rings.values().any(|(_, seen)| *seen > 0.0) { 1.0 } else { 0.0 };
        let now_room = self.ring_room.filter(|_| !self.rings.is_empty()).unwrap_or(room);
        self.ring_room = Some(if room > now_room { (now_room + part(ANIM_OUT)).min(room) } else { (now_room - part(ANIM_OUT)).max(room) });
        moving |= self.ring_room != Some(room);

        // 7. Toast fade window
        if let Some((_, at)) = &self.toast {
            let el = at.elapsed().as_secs_f32();
            let motion = motion.min(5.0);
            if el < ANIM_IN * motion || (el >= 4.0 - ANIM_OUT * motion && el < 4.0) {
                moving = true;
            }
        }

        self.animating = moving;
        if !moving {
            self.last_anim = None;
        }
        moving
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub fn active_toast(&self) -> Option<&str> {
        let (msg, at) = self.toast.as_ref()?;
        if at.elapsed() < Duration::from_secs(4) {
            Some(msg.as_str())
        } else {
            None
        }
    }

    fn toast_alpha(&self) -> f32 {
        let Some((_, at)) = self.toast.as_ref() else {
            return 0.0;
        };
        // Long ones still leave it some time to be read.
        let motion = self.motion.min(5.0);
        let el = at.elapsed().as_secs_f32();
        if el >= 4.0 {
            0.0
        } else if self.motion <= 0.0 {
            1.0
        } else if el < (ANIM_IN * motion) {
            ease_in_cubic((el + 0.008) / (ANIM_IN * motion))
        } else if el > 4.0 - (ANIM_OUT * motion) {
            ease_out_quad((4.0 - el) / (ANIM_OUT * motion))
        } else {
            1.0
        }
    }

    pub fn filtered_torrents<'a>(&self, snap: &'a EngineSnapshot) -> Vec<&'a TorrentView> {
        let q = self.search.value.trim().to_lowercase();
        snap.torrents
            .iter()
            .filter(|t| self.filter.matches(t))
            .filter(|t| q.is_empty() || t.name.to_lowercase().contains(&q))
            .collect()
    }

    /// The tasks as they're listed.
    pub fn listed(&self, snap: &EngineSnapshot) -> Vec<usize> {
        self.filtered_torrents(snap).iter().map(|t| t.id).collect()
    }

    /// The selected ones, as they're listed.
    pub fn chosen<'a>(&self, snap: &'a EngineSnapshot) -> Vec<&'a TorrentView> {
        let mut v = self.filtered_torrents(snap);
        v.retain(|t| self.selection.contains(t.id));
        v
    }

    /// What a button in a task's row is about: all that's selected, if it's among them.
    pub fn group<'a>(&self, id: usize, snap: &'a EngineSnapshot) -> Vec<&'a TorrentView> {
        if self.selection.contains(id) { self.chosen(snap) } else { snap.torrents.iter().filter(|t| t.id == id).collect() }
    }

    pub fn ask_to_remove(&mut self, what: &[&TorrentView]) {
        if !what.is_empty() {
            self.modal = Some(Modal::Delete {
                ids: what.iter().map(|t| t.id).collect(),
                // As many as could be read in one line.
                name: what.iter().take(8).map(|t| t.name.as_str()).collect::<Vec<_>>().join("、"),
                delete_files: false,
            });
        }
    }

    /// Scrolls just as far as it takes to see a row.
    pub fn reveal(&mut self, row: usize) {
        let (area, each, _) = self.list;
        let top = row as f64 * each;
        self.scroll_target = self.scroll_target.min(top).max(top + each - ROW_GAP - area.h).max(0.0);
    }

    /// The pointer went down in the list. A frame starts here once it moves on.
    pub fn start_band(&mut self, kept: BTreeSet<usize>) {
        self.band = Some(Band { from: (self.mouse_x, self.mouse_y + self.scroll_y), pressed: (self.mouse_x, self.mouse_y), kept, on: false });
    }

    pub fn end_band(&mut self) -> bool {
        self.band.take().is_some()
    }

    /// Back to what was kept.
    pub fn cancel_band(&mut self) -> bool {
        let Some(b) = self.band.take_if(|b| b.on) else { return false };
        self.selection.frame(&b.kept, &[], false);
        true
    }

    /// Takes the frame to where the pointer is, and selects what's in it.
    pub fn stretch_band(&mut self, snap: &EngineSnapshot) {
        let (x, y) = (self.mouse_x, self.mouse_y + self.scroll_y);
        let Some(b) = &mut self.band else { return };
        if !b.on && (x - b.pressed.0).hypot(self.mouse_y - b.pressed.1) < 6.0 {
            return;
        }
        b.on = true;
        self.last_click = None;
        let (area, each, _) = self.list;
        let order = self.listed(snap);
        let Some(b) = &self.band else { return };
        let (top, end) = (b.from.1.min(y) - area.y, b.from.1.max(y) - area.y);
        let first = ((top + ROW_GAP) / each).floor().max(0.0) as usize;
        let after = ((end / each).ceil().max(0.0) as usize).min(order.len());
        self.selection.frame(&b.kept, order.get(first..after).unwrap_or(&[]), y < b.from.1);
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<&HitBox> {
        self.hit_boxes.iter().rev().find(|h| h.rect.contains(x, y))
    }

    pub fn has_text_focus(&self) -> bool {
        self.search_focused || matches!(self.modal, Some(Modal::Add { .. } | Modal::Settings { .. }))
    }

    pub fn open_add_modal(&mut self, default_dir: &PathBuf, initial_target: Option<String>) -> Option<(u64, String)> {
        self.search_focused = false;
        self.context_menu = None;
        self.main_menu_open = false;
        let trimmed = initial_target.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let (seq, loading, req) = if let Some(ref t) = trimmed {
            let s = self.next_preview_seq;
            self.next_preview_seq += 1;
            (s, true, Some((s, t.clone())))
        } else {
            (0, false, None)
        };
        self.modal_id += 1;
        self.modal = Some(Modal::Add {
            target: TextField::new(trimmed.unwrap_or_default()),
            save_dir: TextField::new(default_dir.to_string_lossy().into_owned()),
            focus: 0,
            preview_seq: seq,
            preview_loading: loading,
            preview_name: None,
            preview_error: None,
            files: Vec::new(),
            file_scroll: 0.0,
            collapsed_dirs: HashSet::new(),
            tree_rows: Vec::new(),
            total_dir_count: 0,
        });
        req
    }

    pub fn trigger_add_preview(&mut self) -> Option<(u64, String)> {
        let Some(Modal::Add {
            target,
            preview_seq,
            preview_loading,
            preview_name,
            preview_error,
            files,
            file_scroll,
            collapsed_dirs,
            tree_rows,
            total_dir_count,
            ..
        }) = self.modal.as_mut()
        else {
            return None;
        };
        let trimmed = target.value.trim().to_string();
        if trimmed.is_empty() {
            *preview_loading = false;
            *preview_name = None;
            *preview_error = None;
            files.clear();
            *file_scroll = 0.0;
            collapsed_dirs.clear();
            tree_rows.clear();
            *total_dir_count = 0;
            return None;
        }
        let seq = self.next_preview_seq;
        self.next_preview_seq += 1;
        *preview_seq = seq;
        *preview_loading = true;
        *preview_name = None;
        *preview_error = None;
        files.clear();
        *file_scroll = 0.0;
        collapsed_dirs.clear();
        tree_rows.clear();
        *total_dir_count = 0;
        Some((seq, trimmed))
    }

    pub fn invalidate_add_preview(&mut self) {
        if let Some(Modal::Add {
            preview_loading,
            preview_name,
            preview_error,
            files,
            file_scroll,
            collapsed_dirs,
            tree_rows,
            total_dir_count,
            ..
        }) = self.modal.as_mut()
        {
            *preview_loading = false;
            *preview_name = None;
            *preview_error = None;
            files.clear();
            *file_scroll = 0.0;
            collapsed_dirs.clear();
            tree_rows.clear();
            *total_dir_count = 0;
        }
    }

    pub fn apply_preview(&mut self, preview: &TorrentPreview) -> bool {
        let Some(Modal::Add {
            preview_seq,
            preview_loading,
            preview_name,
            preview_error,
            files,
            file_scroll,
            collapsed_dirs,
            tree_rows,
            total_dir_count,
            ..
        }) = self.modal.as_mut()
        else {
            return false;
        };
        if *preview_seq != preview.seq || !*preview_loading {
            return false;
        }
        *preview_loading = false;
        *preview_name = if preview.name.is_empty() {
            None
        } else {
            Some(preview.name.clone())
        };
        *preview_error = preview.error.clone();
        *files = preview.files.clone();
        *file_scroll = 0.0;
        collapsed_dirs.clear();
        *total_dir_count = collect_all_dir_keys(files.iter().map(|f| f.path.as_str())).len();
        *tree_rows = build_file_tree(
            files.iter().map(|f| (f.index, f.path.as_str(), f.len, 0, f.selected)),
            collapsed_dirs,
        );
        true
    }

    pub fn rebuild_add_tree(&mut self) {
        let Some(Modal::Add {
            files,
            file_scroll,
            collapsed_dirs,
            tree_rows,
            ..
        }) = self.modal.as_mut()
        else {
            return;
        };
        *tree_rows = build_file_tree(
            files.iter().map(|f| (f.index, f.path.as_str(), f.len, 0, f.selected)),
            collapsed_dirs,
        );
        // What's drawn next clamps it to what's left.
        *file_scroll = file_scroll.max(0.0);
    }

    pub fn scroll_add_preview_by(&mut self, dy: f64) -> bool {
        let Some(Modal::Add {
            file_scroll,
            tree_rows,
            ..
        }) = self.modal.as_mut()
        else {
            return false;
        };
        if tree_rows.is_empty() {
            return false;
        }
        *file_scroll = (*file_scroll + dy).clamp(0.0, self.add_scroll_max);
        true
    }

    pub fn toggle_add_collapse_all(&mut self) {
        let Some(Modal::Add {
            files,
            file_scroll,
            collapsed_dirs,
            tree_rows,
            total_dir_count,
            ..
        }) = self.modal.as_mut()
        else {
            return;
        };
        let all_dirs = collect_all_dir_keys(files.iter().map(|f| f.path.as_str()));
        *total_dir_count = all_dirs.len();
        if *total_dir_count == 0 {
            return;
        }
        if collapsed_dirs.len() >= *total_dir_count {
            collapsed_dirs.clear();
        } else {
            for k in all_dirs {
                collapsed_dirs.insert(k);
            }
        }
        *tree_rows = build_file_tree(
            files.iter().map(|f| (f.index, f.path.as_str(), f.len, 0, f.selected)),
            collapsed_dirs,
        );
        *file_scroll = 0.0;
    }

    pub fn invalidate_inspector_tree(&mut self) {
        self.inspector_tree_dirty = true;
    }

    pub fn update_scrollbar_drag(&mut self, mouse_y: f64) {
        let Some(target) = self.scroll_drag else {
            return;
        };
        match target {
            ScrollTarget::AddPreview {
                track_y,
                track_h,
                max_s,
            } => {
                if let Some(Modal::Add { file_scroll, .. }) = self.modal.as_mut() {
                    let ratio = ((mouse_y - track_y) / track_h.max(1.0)).clamp(0.0, 1.0);
                    *file_scroll = ratio * max_s;
                }
            }
            ScrollTarget::InspectorFiles {
                track_y,
                track_h,
                max_s,
            } => {
                let ratio = ((mouse_y - track_y) / track_h.max(1.0)).clamp(0.0, 1.0);
                self.inspector_scroll = ratio * max_s;
            }
        }
    }

    pub fn open_settings_modal(&mut self, cfg: &AppConfig) {
        self.search_focused = false;
        self.context_menu = None;
        self.main_menu_open = false;
        self.modal_id += 1;
        self.modal = Some(Modal::Settings {
            download_dir: TextField::new(cfg.download_dir.to_string_lossy().into_owned()),
            down_limit: TextField::new(cfg.download_limit_kib.to_string()),
            up_limit: TextField::new(cfg.upload_limit_kib.to_string()),
            close_action: cfg.close_action,
            focus: 0,
        });
    }

    pub fn render(
        &mut self,
        cr: &Context,
        w: f64,
        h: f64,
        theme: &Theme,
        snap: &EngineSnapshot,
    ) {
        let m = &theme.m;
        set_smoothing(m.smoothing);
        self.hit_boxes.clear();
        self.quiet = false;
        // Nothing lights up below what's open.
        self.still = self.modal.is_some() || self.context_menu.is_some() || self.main_menu_open;

        cr.fill_rect(0.0, 0.0, w, h, theme.chrome);

        let insp_ease = if self.inspector_closing {
            ease_out_quad(self.inspector_t)
        } else {
            ease_in_cubic(self.inspector_t)
        };
        let top = header_h(theme);
        let show_status = !snap.torrents.is_empty() || self.active_toast().is_some();
        let bottom = if show_status { h - status_h(theme) } else { h - PAD };
        let room = (bottom - top).max(0.0);
        // The details come up from below, with a gap to the list.
        let details = inspector_h(theme).min((room - PAD - 120.0).max(0.0));
        let taken = (details + PAD) * insp_ease as f64;
        let list = Rect::new(PAD, top, (w - PAD * 2.0).max(0.0), (room - taken).max(0.0));

        self.draw_header(cr, w, theme, snap);
        self.draw_list(cr, list, theme, snap);
        self.inspector_rect = Rect::new(0.0, 0.0, 0.0, 0.0);
        if taken > PAD + 2.0 {
            let r = Rect::new(PAD, list.y + list.h + PAD, list.w, taken - PAD);
            self.inspector_rect = r;
            cr.save();
            cr.set_alpha(insp_ease);
            self.draw_inspector(cr, r, details, theme, snap);
            cr.restore();
        }
        if show_status {
            self.draw_status_bar(cr, w, h, theme, snap);
        }

        self.turn_menus(cr, w, h, theme, snap);
        // What's on a surface of its own only leaves here where it can be pressed.
        if self.apart {
            cr.nowhere(|cr| self.draw_menus(cr, theme));
        } else {
            self.draw_menus(cr, theme);
        }

        self.dialog_at = None;
        if self.modal_t > 0.0 {
            let is_active = self.modal.is_some();
            let modal_opt = if is_active { self.modal.take() } else { self.closing_modal.take() };
            if let Some(modal) = modal_opt {
                let alpha = if is_active {
                    ease_in_cubic(self.modal_t)
                } else {
                    ease_out_quad(self.modal_t)
                };
                (self.still, self.quiet) = (!is_active, !is_active);
                cr.save();
                cr.set_alpha(alpha);
                cr.fill_rect(0.0, 0.0, w, h, Rgba(0, 0, 0, 89));
                self.push_hit(Rect::new(0.0, 0.0, w, h), HitAction::ModalCancel, CursorShape::Default);
                if !self.apart {
                    self.draw_modal(cr, w, h, theme, &modal);
                } else if is_active {
                    cr.nowhere(|cr| self.draw_modal(cr, w, h, theme, &modal));
                }
                cr.restore();
                self.quiet = false;
                if is_active {
                    self.modal = Some(modal);
                    if let Some(Modal::Add { file_scroll, .. }) = self.modal.as_mut() {
                        *file_scroll = file_scroll.min(self.add_scroll_max);
                    }
                } else {
                    self.closing_modal = Some(modal);
                }
            }
            self.draw_toast(cr, w, h, theme);
        }
    }

    /// Which menu is open, and what becomes of the last one. That one is only a picture: it takes no clicks, and it's
    /// shrunk as a whole, so that its words don't jitter.
    fn turn_menus(&mut self, cr: &Context, w: f64, h: f64, theme: &Theme, snap: &EngineSnapshot) {
        let open = match &self.context_menu {
            Some(c) => Some(OpenMenu::Context(c.clone())),
            None => self.main_menu_open.then_some(OpenMenu::Main),
        };
        if self.shown_menu.as_ref().map(|s| &s.0) != open.as_ref() {
            self.leaving = None;
            if let Some((_, layout)) = self.shown_menu.take()
                && self.motion > 0.0
            {
                let r = layout.rect.grown(reach_of(MENU_SHADOW));
                (self.quiet, self.still) = (true, false);
                let whole = !self.apart;
                let picture = cr.layer(r.x, r.y, r.w, r.h, |cr| self.draw_menu(cr, theme, &layout, whole));
                self.quiet = false;
                self.leaving = picture.map(|picture| Leaving { picture, rect: layout.rect, at: layout.at, t: 0.0 });
                self.animating |= self.leaving.is_some();
            }
        }
        self.shown_menu = open.and_then(|menu| Some((menu.clone(), self.lay_menu(cr, w, h, theme, snap, &menu)?)));
    }

    fn draw_menus(&mut self, cr: &Context, theme: &Theme) {
        if let Some(l) = &self.leaving {
            let far = l.far();
            if self.apart {
                // The blur behind it can't fade, so its ground doesn't either: they get smaller, and go together.
                let (r, k) = (l.shrunk(), l.size() as f64);
                draw_floating(cr, r, theme.m.outer * k, MENU_SHADOW * k, theme, theme.glass);
            }
            cr.draw_layer(&l.picture, l.at, l.size(), 1.0 - far);
        }
        if let Some((menu, layout)) = self.shown_menu.take() {
            self.still = self.modal.is_some();
            self.draw_menu(cr, theme, &layout, true);
            self.shown_menu = Some((menu, layout));
        }
    }

    /// What has a surface of its own now: a menu, and a dialog.
    pub fn float_areas(&self, theme: &Theme) -> [Option<Area>; 2] {
        if !self.apart {
            return [None, None];
        }
        let area = |parts: &[(Rect, Rect)], shadow: f64| {
            let all = parts.iter().map(|p| p.0.grown(reach_of(shadow))).reduce(|a, b| a.with(b))?;
            let (x, y) = (all.x.floor(), all.y.floor());
            Some(Area {
                place: (x as i32, y as i32, (all.x + all.w - x).ceil() as i32, (all.y + all.h - y).ceil() as i32),
                behind: parts.iter().flat_map(|(_, r)| rounded_rows(r.x, r.y, r.w, r.h, theme.m.outer)).collect(),
            })
        };
        let menus: Vec<_> = self
            .leaving
            .iter()
            .map(|l| (l.rect, l.shrunk()))
            .chain(self.shown_menu.iter().map(|(_, l)| (l.rect, l.rect)))
            .collect();
        let dialog: Vec<_> = self.dialog_at.iter().map(|r| (*r, *r)).collect();
        [area(&menus, MENU_SHADOW), area(&dialog, DIALOG_SHADOW)]
    }

    /// Draws one of those, where it would be in the window.
    pub fn draw_float(&mut self, at: usize, cr: &Context, w: f64, h: f64, theme: &Theme) {
        let still = self.still;
        self.quiet = true;
        if at == 0 {
            self.draw_menus(cr, theme);
        } else if let Some(modal) = self.modal.take() {
            self.still = false;
            self.draw_modal(cr, w, h, theme, &modal);
            self.modal = Some(modal);
            self.draw_toast(cr, w, h, theme);
        }
        (self.quiet, self.still) = (false, still);
    }

    /// Over a dialog, as the bar below is dark then.
    fn draw_toast(&self, cr: &Context, w: f64, h: f64, theme: &Theme) {
        let Some(toast) = self.active_toast() else { return };
        let m = &theme.m;
        let (pad, high) = (12.0, m.line(m.small) + 14.0);
        let wide = (cr.measure_text(toast, m.small, false).0 + pad * 2.0).min(w - 40.0);
        let r = Rect::new((w - wide) * 0.5, h - high - 22.0, wide, high);
        cr.save();
        cr.set_alpha(self.toast_alpha());
        draw_floating(cr, r, m.item, 20.0, theme, theme.menu);
        cr.draw_text_vcentered(toast, r.x + pad, r.y + r.h * 0.5, m.small, theme.text, false, Some(r.w - pad * 2.0));
        cr.restore();
    }

    fn push_hit(&mut self, rect: Rect, action: HitAction, cursor: CursorShape) {
        if !self.quiet {
            self.hit_boxes.push(HitBox { rect, action, cursor });
        }
    }

    /// Whether the pointer lights this up.
    fn hot(&self, r: Rect) -> bool {
        !self.still && r.contains(self.mouse_x, self.mouse_y)
    }

    /// A button that's only a symbol.
    fn icon_button(&mut self, cr: &Context, r: Rect, radius: f64, icon: Icon, color: Rgba, ground: Option<Rgba>, action: HitAction, theme: &Theme) {
        if let Some(c) = ground.or(self.hot(r).then_some(theme.hover)) {
            cr.fill_rounded_rect(r.x, r.y, r.w, r.h, radius, c);
        }
        icons::draw(cr, icon, r.x + r.w * 0.5, r.y + r.h * 0.5, 16.0, color);
        self.push_hit(r, action, CursorShape::Pointer);
    }

    fn draw_header(&mut self, cr: &Context, w: f64, theme: &Theme, snap: &EngineSnapshot) {
        self.push_hit(Rect::new(0.0, 0.0, w, header_h(theme)), HitAction::MoveWindow, CursorShape::Default);
        let m = &theme.m;
        let mid = header_h(theme) * 0.5;
        let (field_h, small_h) = (m.high(38.0), m.high(34.0));

        let label = tr::add();
        let add = Rect::new(PAD, mid - field_h * 0.5, 12.0 + 16.0 + 8.0 + cr.measure_text(label, m.size, false).0 + 14.0, field_h);
        cr.fill_rounded_rect(add.x, add.y, add.w, add.h, m.field, theme.field);
        if self.hot(add) {
            cr.fill_rounded_rect(add.x, add.y, add.w, add.h, m.field, theme.hover);
        }
        icons::draw(cr, Icon::Add, add.x + 20.0, mid, 16.0, theme.text);
        cr.draw_text_vcentered(label, add.x + 36.0, mid, m.size, theme.text, false, None);
        self.push_hit(add, HitAction::OpenAdd, CursorShape::Pointer);

        let button = |right: f64| Rect::new(right - small_h, mid - small_h * 0.5, small_h, small_h);
        let menu = button(w - PAD);
        let lit = self.main_menu_open.then_some(theme.hover);
        self.icon_button(cr, menu, m.item, Icon::Menu, theme.text, lit, HitAction::ToggleMainMenu, theme);
        self.main_menu_at = menu;
        let mut right = menu.x;
        if self.selection.single().is_some() {
            let r = button(right - 2.0);
            let lit = self.inspector_open.then_some(theme.selected);
            self.icon_button(cr, r, m.item, Icon::Info, theme.text, lit, HitAction::ToggleInspector, theme);
            right = r.x;
        }

        // Only where there's something to find.
        if !snap.torrents.is_empty() || self.search_focused || !self.search.value.is_empty() {
            let wide = (w * 0.24).clamp(150.0, 240.0);
            let r = Rect::new(right - 8.0 - wide, mid - field_h * 0.5, wide, field_h);
            right = r.x;
            let filled = !self.search.display_text().is_empty();
            self.push_hit(r, HitAction::FocusSearch, CursorShape::Text);
            draw_field(
                cr,
                r,
                m.field,
                &self.search,
                self.search_focused && self.modal.is_none(),
                &FieldLook { hint: tr::search_hint(), icon: Some(Icon::Search), keep: if filled { 26.0 } else { 0.0 }, after: "" },
                theme,
            );
            if filled {
                let clear = Rect::new(r.x + r.w - 32.0, mid - 13.0, 26.0, 26.0);
                self.icon_button(cr, clear, m.nested(m.field, 6.0), Icon::Close, theme.dim, None, HitAction::ClearSearch, theme);
            }
        }

        // Only when there are tasks of more than one kind.
        let kinds: Vec<FilterTab> = [FilterTab::Downloading, FilterTab::Seeding, FilterTab::Paused]
            .into_iter()
            .filter(|tab| snap.torrents.iter().any(|t| tab.matches(t)))
            .collect();
        if kinds.len() >= 2 {
            let mut x = add.x + add.w + 8.0;
            let tabs: Vec<_> = std::iter::once(FilterTab::All)
                .chain(kinds)
                .map(|tab| (tab, cr.measure_text(tab.label(), m.size, false).0))
                .collect();
            // Closer together before one is left out.
            let all: f64 = tabs.iter().map(|(_, wide)| wide + 28.0).sum();
            let pad = if x + all - 4.0 > right - 8.0 { 14.0 } else { 24.0 };
            for (tab, wide) in tabs {
                let wide = wide + pad;
                if x + wide > right - 8.0 {
                    break;
                }
                let r = Rect::new(x, mid - small_h * 0.5, wide, small_h);
                let here = self.filter == tab;
                if here || self.hot(r) {
                    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, m.item, if here { theme.selected } else { theme.hover });
                }
                cr.draw_text_centered(tab.label(), r.x + r.w * 0.5, mid, m.size, if here { theme.text } else { theme.dim }, false);
                self.push_hit(r, HitAction::SetFilter(tab), CursorShape::Pointer);
                x += wide + 4.0;
            }
        }
    }

    fn draw_list(&mut self, cr: &Context, card: Rect, theme: &Theme, snap: &EngineSnapshot) {
        let m = &theme.m;
        draw_card(cr, card, theme);

        let items = self.filtered_torrents(snap);
        // What's lit in a row keeps its distance from the card's corners, also while it scrolls.
        let area = Rect::new(card.x + LIST_PAD, card.y + LIST_PAD, card.w - LIST_PAD * 2.0, (card.h - LIST_PAD * 2.0).max(0.0));
        let row_h = row_h(theme);
        let content_h = (items.len() as f64 * (row_h + ROW_GAP) - ROW_GAP).max(0.0);
        let max_scroll = (content_h - area.h).max(0.0);
        self.scroll_target = self.scroll_target.clamp(0.0, max_scroll);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
        self.list = (area, row_h + ROW_GAP, max_scroll);
        self.push_hit(card, HitAction::ListGround, CursorShape::Default);
        let many = self.selection.len() > 1;
        let running = many && self.chosen(snap).iter().any(|t| t.phase.runs());

        cr.save();
        cr.clip_rect(area.x, area.y, area.w, area.h);

        if items.is_empty() {
            let (cx, cy) = (card.x + card.w * 0.5, card.y + card.h * 0.46);
            let (title, sub) = if snap.torrents.is_empty() {
                (tr::empty_title(), tr::empty_hint())
            } else {
                (tr::no_match_title(), "")
            };
            icons::draw(cr, if snap.torrents.is_empty() { Icon::Down } else { Icon::Search }, cx, cy - 34.0, 40.0, theme.off);
            cr.draw_text_centered(title, cx, cy + 10.0, m.size, theme.text, false);
            cr.draw_text_centered(sub, cx, cy + 10.0 + m.line(m.size) + 4.0, m.small, theme.dim, false);
            cr.restore();
            return;
        }

        let (line, small_line) = (m.line(m.size), m.line(m.small));
        for (idx, t) in items.iter().enumerate() {
            let y = area.y + idx as f64 * (row_h + ROW_GAP) - self.scroll_y;
            if y + row_h < area.y || y > area.y + area.h {
                continue;
            }
            let row = Rect::new(area.x, y, area.w, row_h);
            let selected = self.selection.contains(t.id);
            let in_sight = area.contains(self.mouse_x, self.mouse_y);
            let hovered = in_sight && self.hot(row);
            if selected || hovered {
                cr.fill_rounded_rect(row.x, row.y, row.w, row.h, m.item, if selected { theme.selected } else { theme.hover });
            }

            let (color, status) = match t.phase {
                TorrentPhase::Downloading => (theme.accent, tr::phase_downloading()),
                TorrentPhase::Initializing => (theme.dim, tr::phase_connecting()),
                TorrentPhase::Seeding => (theme.accent, tr::phase_seeding()),
                TorrentPhase::Paused => (theme.off, tr::phase_paused()),
                TorrentPhase::Error => (theme.danger, tr::phase_error()),
            };

            let button = m.high(34.0);
            // One row of buttons for all of them, where the pointer is.
            let show_actions = (hovered || (selected && !many)) && !self.band.as_ref().is_some_and(|b| b.on);
            let x = row.x + 12.0;
            let mut right = row.x + row.w - 12.0;
            if show_actions {
                right -= button * 3.0 + 4.0 + 8.0;
            }

            let ratio = t.progress_ratio();
            let (shown, seen) = self.rings.get(&t.id).copied().unwrap_or((ratio, 1.0));
            if seen > 0.0 {
                cr.save();
                cr.set_alpha(seen);
                draw_ring(cr, x + RING * 0.5, row.y + row_h * 0.5, shown, color, theme);
                cr.restore();
            }
            // Titles stay in line, with a ring before them or without.
            let left = x + (RING + 14.0) * ease_out_quad(self.ring_room.unwrap_or(1.0)) as f64;

            let title_y = row.y + ROW_PAD + line * 0.5;
            let state = match ratio {
                _ if t.total_bytes == 0 => status.to_string(),
                1.0 => String::new(),
                _ => format!("{:.1}%", ratio * 100.0),
            };
            let state_w = if state.is_empty() { 0.0 } else { cr.measure_text(&state, m.size, false).0 + 12.0 };
            // In line with the ring and the buttons.
            cr.draw_text_vcentered(&state, right + 12.0 - state_w, row.y + row_h * 0.5, m.size, theme.dim, false, None);
            cr.draw_text_vcentered(&t.name, left, title_y, m.size, theme.text, false, Some((right - state_w - left).max(40.0)));

            let size = if t.total_bytes > 0 {
                format!("{} / {}", format_bytes(t.progress_bytes), format_bytes(t.total_bytes))
            } else {
                tr::getting_metadata().to_string()
            };
            let about = match (&t.error, t.phase) {
                (Some(err), _) => format!("{status} · {err}"),
                (_, TorrentPhase::Downloading) => {
                    tr::row_downloading(size, format_speed(t.down_bps), format_eta(t.eta_secs), t.live_peers, tr::s(t.live_peers))
                }
                (_, TorrentPhase::Seeding) => tr::row_seeding(size, format_speed(t.up_bps), t.share_ratio()),
                _ => format!("{status}  ·  {size}"),
            };
            let about_color = if t.phase == TorrentPhase::Error { theme.danger } else { theme.dim };
            let about_y = title_y + line * 0.5 + 4.0 + small_line * 0.5;
            cr.draw_text_vcentered(&about, left, about_y, m.small, about_color, false, Some((right - state_w - left).max(40.0)));

            // Before its buttons, which go first where they are.
            if let Some(r) = row.within(area) {
                self.push_hit(r, HitAction::SelectTorrent(t.id), CursorShape::Pointer);
            }
            if show_actions {
                let mut r = Rect::new(right + 8.0, row.y + (row_h - button) * 0.5, button, button);
                let paused = if many && selected { !running } else { !t.phase.runs() };
                for (icon, action) in [
                    (if paused { Icon::Play } else { Icon::Pause }, HitAction::ToggleTorrentPause(t.id)),
                    (Icon::Folder, HitAction::OpenTorrentFolder(t.id)),
                    (Icon::Trash, HitAction::PromptDeleteTorrent(t.id)),
                ] {
                    let hot = in_sight && self.hot(r);
                    if hot {
                        cr.fill_rounded_rect(r.x, r.y, r.w, r.h, m.item, theme.hover);
                    }
                    let red = hot && icon == Icon::Trash;
                    icons::draw(cr, icon, r.x + r.w * 0.5, r.y + r.h * 0.5, 16.0, if red { theme.danger } else { theme.text });
                    if let Some(r) = r.within(area) {
                        self.push_hit(r, action, CursorShape::Pointer);
                    }
                    r.x += button + 2.0;
                }
            }
        }

        if let Some(b) = self.band.as_ref().filter(|b| b.on) {
            let (x, y) = (self.mouse_x.clamp(area.x, area.x + area.w), self.mouse_y.clamp(area.y, area.y + area.h));
            let (x0, y0) = (b.from.0.clamp(area.x, area.x + area.w), (b.from.1 - self.scroll_y).clamp(area.y - 8.0, area.y + area.h + 8.0));
            let r = Rect::new(x.min(x0), y.min(y0), (x - x0).abs(), (y - y0).abs());
            if r.w > 1.0 && r.h > 1.0 {
                let radius = 4f64.min(r.w * 0.5).min(r.h * 0.5);
                cr.fill_rounded_rect(r.x, r.y, r.w, r.h, radius, theme.accent.with_alpha(51));
                cr.border(r.x, r.y, r.w, r.h, radius, 1.0, theme.accent);
            }
        }
        if self.scrollbar_t > 0.01 {
            draw_scrollbar(cr, area, self.scroll_y, content_h, 0.22 * ease_in_cubic(self.scrollbar_t), theme);
        }
        cr.restore();
    }

    /// `full` is how high it is once it's all there.
    fn draw_inspector(&mut self, cr: &Context, card: Rect, full: f64, theme: &Theme, snap: &EngineSnapshot) {
        let Some(tid) = self.last_inspected_id.or(self.selection.single()) else { return };
        let Some(t) = snap.torrents.iter().find(|x| x.id == tid) else { return };
        let m = &theme.m;
        draw_card(cr, card, theme);
        cr.save();
        cr.clip_rect(card.x, card.y, card.w, card.h);

        let tab_h = m.high(30.0);
        let inside = m.nested(m.card, 6.0);
        let mut x = card.x + 6.0;
        for (tab, label) in [
            (InspectorTab::Overview, tr::tab_overview().to_string()),
            (InspectorTab::Files, tr::tab_files(t.files.len())),
            (InspectorTab::Trackers, tr::tab_trackers(t.trackers.len())),
        ] {
            let r = Rect::new(x, card.y + 6.0, cr.measure_text(&label, m.size, false).0 + 22.0, tab_h);
            let here = self.inspector_tab == tab;
            if here || self.hot(r) {
                cr.fill_rounded_rect(r.x, r.y, r.w, r.h, inside, if here { theme.selected } else { theme.hover });
            }
            cr.draw_text_centered(&label, r.x + r.w * 0.5, r.y + r.h * 0.5, m.size, if here { theme.text } else { theme.dim }, false);
            self.push_hit(r, HitAction::SetInspectorTab(tab), CursorShape::Pointer);
            x += r.w + 4.0;
        }
        let close = Rect::new(card.x + card.w - 6.0 - tab_h, card.y + 6.0, tab_h, tab_h);
        self.icon_button(cr, close, inside, Icon::Close, theme.dim, None, HitAction::ToggleInspector, theme);
        if self.inspector_tab == InspectorTab::Files && t.files.len() > 1 && t.files.iter().any(|f| !f.selected) {
            self.text_button(cr, close.x - 4.0, card.y + 6.0, tab_h, tr::select_all(), HitAction::SelectAllTorrentFiles(t.id), theme);
        }

        let top = card.y + 6.0 + tab_h + 4.0;
        let body = Rect::new(card.x + LIST_PAD, top, card.w - LIST_PAD * 2.0, (card.y + full - LIST_PAD - top).max(0.0));
        cr.clip_rect(body.x, body.y, body.w, body.h);

        match self.inspector_tab {
            InspectorTab::Overview => {
                let x = card.x + 17.0;
                let left_w = (card.w * 0.62).max(260.0);
                let row_h = (m.line(m.size) + 7.0).min(body.h / 4.0);
                let label_w = cr.measure_text(tr::location(), m.size, false).0 + 16.0;
                for (i, (k, v)) in [
                    (tr::location(), t.output_folder.to_string_lossy().into_owned()),
                    (tr::info_hash(), t.info_hash.clone()),
                    (
                        tr::transfer(),
                        tr::transfer_value(format_bytes(t.progress_bytes), format_bytes(t.uploaded_bytes), t.share_ratio()),
                    ),
                    (tr::peers(), tr::peers_value(t.live_peers, t.seen_peers)),
                ]
                .iter()
                .enumerate()
                {
                    let cy = body.y + (i as f64 + 0.5) * row_h;
                    cr.draw_text_vcentered(k, x, cy, m.size, theme.dim, false, None);
                    cr.draw_text_vcentered(v, x + label_w, cy, m.size, theme.text, false, Some((left_w - label_w - 24.0).max(60.0)));
                }

                let g = Rect::new(card.x + left_w, body.y, (card.w - left_w - 10.0).max(80.0), (body.h - 6.0).max(0.0));
                cr.fill_rounded_rect(g.x, g.y, g.w, g.h, inside, theme.field.with_alpha(theme.field.3 / 2));
                cr.draw_text_vcentered(tr::download_speed(), g.x + 10.0, g.y + 8.0 + m.line(m.small) * 0.5, m.small, theme.dim, false, Some(g.w - 20.0));
                let plot_h = g.h - 20.0 - m.line(m.small);
                let n = t.speed_history.len();
                if n >= 2 && plot_h > 4.0 {
                    let most = t.speed_history.iter().copied().max().unwrap_or(1).max(1024) as f64;
                    cr.save();
                    cr.new_path();
                    for (i, &v) in t.speed_history.iter().enumerate() {
                        let x = g.x + 10.0 + i as f64 / (n - 1) as f64 * (g.w - 20.0);
                        let y = g.y + g.h - 8.0 - v as f64 / most * plot_h;
                        if i == 0 { cr.move_to(x, y) } else { cr.line_to(x, y) }
                    }
                    cr.set_color(theme.accent);
                    cr.set_line_width(2.0);
                    cr.set_round_caps();
                    cr.stroke();
                    cr.restore();
                }
            }
            InspectorTab::Files if t.files.is_empty() => {
                cr.draw_text_vcentered(tr::waiting_for_files(), card.x + 17.0, body.y + 14.0, m.size, theme.dim, false, None);
            }
            InspectorTab::Files => {
                let sig = fast_files_sig(&t.files);
                if self.inspector_tree_dirty || self.inspector_tree_tid != Some(t.id) || self.inspector_tree_sig != sig {
                    let collapsed: HashSet<String> =
                        self.inspector_collapsed_dirs.iter().filter(|(tid, _)| *tid == t.id).map(|(_, k)| k.clone()).collect();
                    self.inspector_tree_rows = Arc::new(build_file_tree(
                        t.files.iter().map(|f| (f.index, f.path.as_str(), f.len, f.progress_bytes, f.selected)),
                        &collapsed,
                    ));
                    self.inspector_tree_tid = Some(t.id);
                    self.inspector_tree_sig = sig;
                    self.inspector_tree_dirty = false;
                }
                let rows = Arc::clone(&self.inspector_tree_rows);
                self.inspector_scroll = self.inspector_scroll.clamp(0.0, (rows.len() as f64 * tree_row_h(theme) - body.h).max(0.0));
                self.draw_tree(cr, body, m.nested(m.card, LIST_PAD), &rows, self.inspector_scroll, Some(t.id), theme);
            }
            InspectorTab::Trackers if t.trackers.is_empty() => {
                cr.draw_text_vcentered(tr::no_trackers(), card.x + 17.0, body.y + 14.0, m.size, theme.dim, false, None);
            }
            InspectorTab::Trackers => {
                let row_h = m.line(m.size) + 7.0;
                let total = t.trackers.len() as f64 * row_h;
                self.inspector_scroll = self.inspector_scroll.clamp(0.0, (total - body.h).max(0.0));
                for (i, tr) in t.trackers.iter().enumerate() {
                    let y = body.y + i as f64 * row_h - self.inspector_scroll;
                    if y + row_h >= body.y && y <= body.y + body.h {
                        cr.draw_text_vcentered(tr, card.x + 17.0, y + row_h * 0.5, m.size, theme.text, false, Some(card.w - 40.0));
                    }
                }
                self.draw_bar(cr, body, self.inspector_scroll, total, true, theme);
            }
        }
        cr.restore();
    }

    /// Words that can be pressed, with their right end at `right`. Returns where they begin.
    fn text_button(&mut self, cr: &Context, right: f64, y: f64, h: f64, label: &str, action: HitAction, theme: &Theme) -> f64 {
        let m = &theme.m;
        let wide = cr.measure_text(label, m.size, false).0 + 20.0;
        let r = Rect::new(right - wide, y, wide, h);
        if self.hot(r) {
            cr.fill_rounded_rect(r.x, r.y, r.w, r.h, m.nested(m.card, 6.0), theme.hover);
        }
        cr.draw_text_centered(label, r.x + r.w * 0.5, r.y + r.h * 0.5, m.size, theme.text, false);
        self.push_hit(r, action, CursorShape::Pointer);
        r.x
    }

    /// A scroll bar that can be dragged. `details` tells the one of the details from the one of a torrent to be added.
    fn draw_bar(&mut self, cr: &Context, area: Rect, scroll: f64, total: f64, details: bool, theme: &Theme) {
        let max_s = total - area.h;
        if max_s < 1.0 {
            return;
        }
        let strip = Rect::new(area.x + area.w - 12.0, area.y, 12.0, area.h);
        let held = match self.scroll_drag {
            Some(ScrollTarget::InspectorFiles { .. }) => details,
            Some(ScrollTarget::AddPreview { .. }) => !details,
            None => false,
        };
        draw_scrollbar(cr, area, scroll, total, if held || self.hot(strip) { 0.4 } else { 0.22 }, theme);
        let (track_y, track_h) = (area.y, area.h);
        self.push_hit(
            strip,
            HitAction::StartScrollbarDrag(if details {
                ScrollTarget::InspectorFiles { track_y, track_h, max_s }
            } else {
                ScrollTarget::AddPreview { track_y, track_h, max_s }
            }),
            CursorShape::Pointer,
        );
    }

    /// Files in their folders, of this torrent or of the one that's about to be added.
    fn draw_tree(&mut self, cr: &Context, area: Rect, radius: f64, rows: &[FileTreeRow], scroll: f64, torrent: Option<usize>, theme: &Theme) {
        const BOX: f64 = 18.0;
        let m = &theme.m;
        let row_h = tree_row_h(theme);
        let total = rows.len() as f64 * row_h;
        let wide = area.w - if total > area.h + 1.0 { 12.0 } else { 0.0 };
        let has_dirs = rows.iter().any(|r| matches!(r, FileTreeRow::Dir { .. }));
        let in_sight = area.contains(self.mouse_x, self.mouse_y);
        let first = (scroll / row_h).floor().max(0.0) as usize;
        let last = (((scroll + area.h) / row_h).ceil().max(0.0) as usize).min(rows.len());
        for (i, row) in rows.iter().enumerate().take(last).skip(first) {
            let r = Rect::new(area.x, area.y + i as f64 * row_h - scroll, wide, row_h);
            let cy = r.y + row_h * 0.5;
            if in_sight && self.hot(r) {
                cr.fill_rounded_rect(r.x, r.y, r.w, r.h, radius, theme.hover);
            }
            let share = |done: u64, all: u64| if all == 0 { 100.0 } else { (done as f64 / all as f64 * 100.0).clamp(0.0, 100.0) };
            let (depth, check, name, about) = match row {
                FileTreeRow::Dir { depth, check, name, total_files, selected_files, total_bytes, progress_bytes, .. } => {
                    let count = if selected_files == total_files { tr::items(total_files, tr::s(*total_files)) } else { tr::items_of(selected_files, total_files, tr::s(*total_files)) };
                    let done = if torrent.is_some() { format!(" · {:.0}%", share(*progress_bytes, *total_bytes)) } else { String::new() };
                    (*depth, *check, name, format!("{count} · {}{done}", format_bytes(*total_bytes)))
                }
                FileTreeRow::File { depth, selected, name, len, progress_bytes, .. } => {
                    let done = if torrent.is_some() { format!(" · {:.0}%", share(*progress_bytes, *len)) } else { String::new() };
                    (*depth, if *selected { CheckState::Checked } else { CheckState::Unchecked }, name, format!("{}{done}", format_bytes(*len)))
                }
            };
            let color = if check == CheckState::Unchecked { theme.dim } else { theme.text };
            // Folders in folders in folders still leave room for their names.
            let mut x = r.x + 8.0 + (depth as f64 * 18.0).min(wide * 0.4);
            if let FileTreeRow::Dir { collapsed, .. } = row {
                icons::draw(cr, if *collapsed { Icon::ChevronRight } else { Icon::ChevronDown }, x + 6.0, cy, 14.0, theme.dim);
            }
            if has_dirs {
                x += 18.0;
            }
            let tick = Rect::new(x, cy - BOX * 0.5, BOX, BOX);
            draw_check(cr, tick, check, theme);
            x += BOX + 9.0;
            if let FileTreeRow::Dir { .. } = row {
                icons::draw(cr, Icon::Folder, x + 8.0, cy, 16.0, color);
                x += 24.0;
            }
            let about_w = cr.measure_text(&about, m.small, false).0;
            let about_x = r.x + r.w - 10.0 - about_w;
            cr.draw_text_vcentered(name, x, cy, m.size, color, false, Some((about_x - 12.0 - x).max(40.0)));
            cr.draw_text_vcentered(&about, about_x, cy, m.small, theme.dim, false, None);

            let Some(seen) = r.within(area) else { continue };
            let (all, only) = match (row, torrent) {
                (FileTreeRow::Dir { key, file_indices, .. }, Some(id)) => (
                    HitAction::InspectorToggleDir { torrent_id: id, dir_key: key.clone() },
                    Some(HitAction::ToggleDirFiles { torrent_id: id, file_indices: file_indices.clone() }),
                ),
                (FileTreeRow::Dir { key, file_indices, .. }, None) => {
                    (HitAction::ModalToggleDirCollapse(key.clone()), Some(HitAction::ModalTogglePreviewDir(file_indices.clone())))
                }
                (FileTreeRow::File { index, .. }, Some(id)) => (HitAction::ToggleFile { torrent_id: id, file_index: *index }, None),
                (FileTreeRow::File { index, .. }, None) => (HitAction::ModalTogglePreviewFile(*index), None),
            };
            self.push_hit(seen, all, CursorShape::Pointer);
            if let Some(only) = only {
                self.push_hit(Rect::new(tick.x - 4.0, seen.y, BOX + 8.0, seen.h), only, CursorShape::Pointer);
            }
        }
        self.draw_bar(cr, area, scroll, total, torrent.is_some(), theme);
    }

    fn draw_status_bar(&mut self, cr: &Context, w: f64, h: f64, theme: &Theme, snap: &EngineSnapshot) {
        let m = &theme.m;
        let mid = h - status_h(theme) * 0.5;
        let left = PAD + 12.0;
        if self.modal_t == 0.0
            && let Some(toast) = self.active_toast()
        {
            cr.save();
            cr.set_alpha(self.toast_alpha());
            cr.draw_text_vcentered(toast, left, mid, m.small, theme.text, false, Some((w * 0.55).max(140.0)));
            cr.restore();
        } else if !snap.torrents.is_empty() {
            let (n, all) = (self.selection.len(), snap.torrents.len());
            let count = if n > 1 { tr::selected_count(n, all) } else { tr::task_count(all, tr::s(all)) };
            cr.draw_text_vcentered(&count, left, mid, m.small, theme.dim, false, None);
        }

        if snap.torrents.is_empty() {
            return;
        }
        let speed = format!("↓ {}   ↑ {}", format_speed(snap.total_down_bps), format_speed(snap.total_up_bps));
        let x = w - PAD - 12.0 - cr.measure_text(&speed, m.small, false).0;
        cr.draw_text_vcentered(&speed, x, mid, m.small, theme.dim, false, None);
    }

    /// Where a menu is and what's in it. None once what it was about is gone.
    #[allow(clippy::too_many_arguments)]
    fn lay_menu(&self, cr: &Context, w: f64, h: f64, theme: &Theme, snap: &EngineSnapshot, menu: &OpenMenu) -> Option<MenuLayout> {
        let m = &theme.m;
        let item = |icon, label, hint, action| MenuEntry::Item { icon, label, hint, action, danger: false };
        let entries = match menu {
            OpenMenu::Context(_) => {
                let what = self.chosen(snap);
                if what.is_empty() {
                    return None;
                }
                let act = HitAction::ContextAction;
                let mut v = vec![
                    if !what.iter().any(|t| t.phase.runs()) { item(Icon::Play, tr::menu_resume(), tr::space_key(), act(0)) } else { item(Icon::Pause, tr::menu_pause(), tr::space_key(), act(0)) },
                    item(Icon::Folder, tr::menu_open_folder(), "Enter", act(1)),
                    item(Icon::Copy, tr::menu_copy_magnet(), "", act(2)),
                ];
                if what.len() == 1 {
                    v.push(item(Icon::Select, tr::menu_choose_files(), "", act(3)));
                }
                v.push(MenuEntry::Line);
                v.push(MenuEntry::Item { icon: Icon::Trash, label: tr::menu_remove(), hint: "Delete", action: act(4), danger: true });
                v
            }
            OpenMenu::Main => {
                let mut v = vec![item(Icon::Add, tr::add_task(), "Ctrl+O", HitAction::OpenAdd)];
                if !snap.torrents.is_empty() {
                    v.push(item(Icon::Play, tr::resume_all(), "", HitAction::MainMenuResumeAll));
                    v.push(item(Icon::Pause, tr::pause_all(), "", HitAction::MainMenuPauseAll));
                }
                v.push(MenuEntry::Line);
                v.push(item(Icon::Settings, tr::settings(), "Ctrl+,", HitAction::OpenSettings));
                v.push(item(Icon::Keyboard, tr::shortcuts(), "F1", HitAction::OpenShortcuts));
                v.push(item(Icon::Info, tr::about(), "", HitAction::OpenAbout));
                v.push(MenuEntry::Line);
                v.push(item(Icon::Quit, tr::quit(), "Ctrl+Q", HitAction::QuitApp));
                v
            }
        };
        let item_h = m.high(32.0);
        let wide = entries.iter().fold(0.0_f64, |most, e| match e {
            MenuEntry::Item { label, hint, .. } => {
                let hint = if hint.is_empty() { 0.0 } else { 28.0 + cr.measure_text(hint, m.small, false).0 };
                most.max(cr.measure_text(label, m.size, false).0 + hint)
            }
            MenuEntry::Line => most,
        });
        let mw = (MENU_PAD * 2.0 + 10.0 + 16.0 + 10.0 + wide + 10.0).ceil().max(200.0).min(w - 16.0);
        let mh = MENU_PAD * 2.0 + entries.iter().map(|e| if matches!(e, MenuEntry::Line) { MENU_LINE } else { item_h }).sum::<f64>();
        let (x, y, at) = match menu {
            OpenMenu::Context(c) => {
                // On the other side of the pointer where there's no room on this one.
                let side = |at: f64, long: f64, room: f64| {
                    let start = if at + long > room - 8.0 && at - long >= 8.0 { at - long } else { at };
                    start.min(room - long - 8.0).max(8.0)
                };
                (side(c.x, mw, w), side(c.y, mh, h), (c.x, c.y))
            }
            OpenMenu::Main => {
                let b = self.main_menu_at;
                (b.x + b.w - mw, b.y + b.h + 4.0, (b.x + b.w, b.y + b.h + 4.0))
            }
        };
        // All of it is to be reached in a low window as well.
        let count = entries.iter().filter(|e| matches!(e, MenuEntry::Item { .. })).count().max(1) as f64;
        let over = (y + mh + 8.0 - h).max(0.0);
        let (item_h, mh) = (item_h - over / count, mh - over);
        let rect = Rect::new(x.max(8.0), y, mw, mh);
        Some(MenuLayout {
            rect,
            at: (at.0.clamp(rect.x, rect.x + mw), at.1.clamp(rect.y, rect.y + mh)),
            item_h,
            entries,
        })
    }

    fn draw_menu(&mut self, cr: &Context, theme: &Theme, menu: &MenuLayout, whole: bool) {
        let (m, r) = (&theme.m, menu.rect);
        if whole {
            draw_floating(cr, r, m.outer, MENU_SHADOW, theme, if self.apart { theme.glass } else { theme.menu });
        }
        self.push_hit(r, HitAction::None, CursorShape::Default);
        let radius = m.nested(m.outer, MENU_PAD);
        let mut y = r.y + MENU_PAD;
        for e in &menu.entries {
            let MenuEntry::Item { icon, label, hint, action, danger } = e else {
                cr.fill_rect(r.x + MENU_PAD + 10.0, y + 4.0, r.w - (MENU_PAD + 10.0) * 2.0, 1.0, theme.rule);
                y += MENU_LINE;
                continue;
            };
            let i = Rect::new(r.x + MENU_PAD, y, r.w - MENU_PAD * 2.0, menu.item_h);
            let cy = i.y + i.h * 0.5;
            if self.hot(i) {
                cr.fill_rounded_rect(i.x, i.y, i.w, i.h, radius, theme.hover);
            }
            let color = if *danger { theme.danger } else { theme.text };
            icons::draw(cr, *icon, i.x + 18.0, cy, 16.0, color);
            let mut right = i.x + i.w - 10.0;
            if !hint.is_empty() {
                let hint_w = cr.measure_text(hint, m.small, false).0;
                cr.draw_text_vcentered(hint, right - hint_w, cy, m.small, theme.dim, false, None);
                right -= hint_w + 8.0;
            }
            cr.draw_text_vcentered(label, i.x + 36.0, cy, m.size, color, false, Some(right - i.x - 36.0));
            self.push_hit(i, action.clone(), CursorShape::Pointer);
            y += menu.item_h;
        }
    }

    fn draw_modal(&mut self, cr: &Context, w: f64, h: f64, theme: &Theme, modal: &Modal) {
        let m = &theme.m;
        let (line, field_h) = (m.line(m.size), m.high(38.0));
        match modal {
            Modal::Add {
                target,
                save_dir,
                focus,
                preview_loading,
                preview_name,
                preview_error,
                files,
                file_scroll,
                collapsed_dirs,
                tree_rows,
                total_dir_count,
                ..
            } => {
                let (row_h, head_h) = (tree_row_h(theme), m.high(38.0));
                let fixed = field_h * 2.0 + GAP;
                // As many files as there's room for, up to eight.
                let room = h - 16.0 - dialog_h(theme, fixed) - GAP - head_h - LIST_PAD;
                let rows = (tree_rows.len().min(8) as f64).min((room / row_h).floor()).max(1.0);
                let list_h = if files.is_empty() { 0.0 } else { head_h + rows * row_h + LIST_PAD };
                let says = match preview_error {
                    _ if !files.is_empty() => None,
                    Some(e) => Some((e.as_str(), theme.danger)),
                    None => preview_loading.then_some((tr::reading_torrent(), theme.dim)),
                };
                let more = if list_h > 0.0 { list_h + GAP } else if says.is_some() { line + GAP } else { 0.0 };
                let d = self.dialog(cr, w, h, 580.0, fixed + more, tr::add_task(), theme);
                let mut y = d.y;

                let pick_w = button_w(cr, tr::file(), theme);
                let r = Rect::new(d.x, y, d.w - pick_w - 8.0, field_h);
                self.push_hit(r, HitAction::ModalFocus(0), CursorShape::Text);
                draw_field(cr, r, m.item, target, *focus == 0, &FieldLook { hint: tr::target_label(), ..FieldLook::default() }, theme);
                self.button(cr, Rect::new(r.x + r.w + 8.0, y, pick_w, field_h), tr::file(), Look::Plain, HitAction::ModalBrowseFile, theme);
                y += field_h + GAP;

                if list_h > 0.0 {
                    let r = Rect::new(d.x, y, d.w, list_h);
                    let radius = m.nested(m.outer, 4.0);
                    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, radius, theme.field.with_alpha(theme.field.3 / 2));

                    let chosen = files.iter().filter(|f| f.selected).count();
                    let bytes: u64 = files.iter().filter(|f| f.selected).map(|f| f.len).sum();
                    let b_h = m.high(30.0).min(head_h - 8.0);
                    let mut x = r.x + r.w - LIST_PAD;
                    let all = chosen == files.len();
                    x = self.text_button(cr, x, r.y + 4.0, b_h, if all { tr::select_none() } else { tr::select_all() }, HitAction::ModalPreviewToggleSelectAll, theme);
                    if *total_dir_count > 0 {
                        let label = if collapsed_dirs.len() >= *total_dir_count { tr::expand() } else { tr::collapse() };
                        x = self.text_button(cr, x, r.y + 4.0, b_h, label, HitAction::ModalPreviewToggleCollapseAll, theme);
                    }
                    let mid = r.y + 4.0 + b_h * 0.5;
                    let sum = format!("{chosen}/{} · {}", files.len(), format_bytes(bytes));
                    let sum_w = cr.measure_text(&sum, m.small, false).0;
                    cr.draw_text_vcentered(&sum, x - 8.0 - sum_w, mid, m.small, theme.dim, false, None);
                    let name = preview_name.as_deref().unwrap_or(tr::file());
                    cr.draw_text_vcentered(name, r.x + 12.0, mid, m.size, theme.text, false, Some((x - sum_w - 20.0 - r.x - 12.0).max(40.0)));

                    let area = Rect::new(r.x + LIST_PAD, r.y + head_h, r.w - LIST_PAD * 2.0, rows * row_h);
                    self.add_scroll_max = (tree_rows.len() as f64 * row_h - area.h).max(0.0);
                    cr.save();
                    cr.clip_rect(area.x, area.y, area.w, area.h);
                    self.draw_tree(cr, area, m.nested(radius, LIST_PAD), tree_rows, file_scroll.clamp(0.0, self.add_scroll_max), None, theme);
                    cr.restore();
                    y += list_h + GAP;
                } else if let Some((words, color)) = says {
                    cr.draw_text_vcentered(words, d.x, y + line * 0.5, m.size, color, false, Some(d.w));
                    y += line + GAP;
                }

                let browse_w = button_w(cr, tr::browse(), theme);
                let r = Rect::new(d.x, y, d.w - browse_w - 8.0, field_h);
                self.push_hit(r, HitAction::ModalFocus(1), CursorShape::Text);
                draw_field(cr, r, m.item, save_dir, *focus == 1, &FieldLook { hint: tr::save_to(), icon: Some(Icon::Folder), ..FieldLook::default() }, theme);
                self.button(cr, Rect::new(r.x + r.w + 8.0, y, browse_w, field_h), tr::browse(), Look::Plain, HitAction::ModalBrowseDir, theme);

                let ok = if *preview_loading {
                    (tr::download_now(), Look::Main, HitAction::ModalConfirm)
                } else if preview_error.is_some() {
                    (tr::cannot_read(), Look::Off, HitAction::None)
                } else if files.is_empty() {
                    (tr::show_files(), Look::Main, HitAction::ModalConfirm)
                } else {
                    (tr::start_download(), Look::Main, HitAction::ModalConfirm)
                };
                self.answers(cr, &d, vec![(tr::cancel(), Look::Plain, HitAction::ModalCancel), ok], theme);
            }
            Modal::Delete { ids, name, delete_files } => {
                let title = if ids.len() == 1 { tr::remove_one().to_string() } else { tr::remove_many(ids.len()) };
                let d = self.dialog(cr, w, h, 460.0, line + GAP + CHECK, &title, theme);
                cr.draw_text_vcentered(name, d.x, d.y + line * 0.5, m.size, theme.dim, false, Some(d.w));
                self.check(cr, d.x, d.y + line + GAP, *delete_files, tr::delete_files_too(), theme);
                // It looks the same whether the files go too: only the tick says that.
                let ok = (tr::remove(), Look::Danger, HitAction::ModalConfirm);
                self.answers(cr, &d, vec![(tr::cancel(), Look::Plain, HitAction::ModalCancel), ok], theme);
            }
            Modal::CloseConfirm { remember } => {
                let d = self.dialog(cr, w, h, 460.0, line + GAP + CHECK, tr::still_running(), theme);
                cr.draw_text_vcentered(tr::still_running_hint(), d.x, d.y + line * 0.5, m.size, theme.dim, false, Some(d.w));
                self.check(cr, d.x, d.y + line + GAP, *remember, tr::remember_choice(), theme);
                self.answers(
                    cr,
                    &d,
                    vec![
                        (tr::cancel(), Look::Plain, HitAction::ModalCancel),
                        (tr::quit(), Look::Plain, HitAction::ModalSecondary),
                        (tr::minimize_to_tray(), Look::Main, HitAction::ModalConfirm),
                    ],
                    theme,
                );
            }
            Modal::Settings { download_dir, down_limit, up_limit, close_action, focus } => {
                const BETWEEN: f64 = 8.0;
                let d = self.dialog(cr, w, h, 540.0, field_h * 3.0 + BETWEEN * 2.0, tr::settings(), theme);
                let labels = [tr::default_dir(), tr::speed_limit(), tr::on_close()];
                let label_w = labels.iter().map(|l| cr.measure_text(l, m.size, false).0).fold(0.0, f64::max) + 18.0;
                let y = |i: usize| d.y + i as f64 * (field_h + BETWEEN);
                for (i, l) in labels.iter().enumerate() {
                    cr.draw_text_vcentered(l, d.x, y(i) + field_h * 0.5, m.size, theme.text, false, None);
                }
                let (x, wide) = (d.x + label_w, d.w - label_w);

                let browse_w = button_w(cr, tr::browse(), theme);
                let r = Rect::new(x, y(0), wide - browse_w - 8.0, field_h);
                self.push_hit(r, HitAction::ModalFocus(0), CursorShape::Text);
                draw_field(cr, r, m.item, download_dir, *focus == 0, &FieldLook { hint: "~/Downloads", ..FieldLook::default() }, theme);
                self.button(cr, Rect::new(r.x + r.w + 8.0, r.y, browse_w, field_h), tr::browse(), Look::Plain, HitAction::ModalBrowseDir, theme);

                let half = (wide - 8.0) * 0.5;
                for (i, (field, icon)) in [(down_limit, Icon::Down), (up_limit, Icon::Up)].into_iter().enumerate() {
                    let r = Rect::new(x + i as f64 * (half + 8.0), y(1), half, field_h);
                    let after = if field.value.trim().parse::<u32>().unwrap_or(0) == 0 { tr::no_limit() } else { "KB/s" };
                    self.push_hit(r, HitAction::ModalFocus(i + 1), CursorShape::Text);
                    draw_field(cr, r, m.item, field, *focus == i + 1, &FieldLook { hint: "0", icon: Some(icon), keep: 0.0, after }, theme);
                }

                let choices = [(CloseAction::Ask, tr::ask_every_time()), (CloseAction::MinimizeToTray, tr::minimize_to_tray()), (CloseAction::Quit, tr::quit_directly())];
                // As wide as their words need, and the rest shared.
                let words = choices.map(|(_, l)| cr.measure_text(l, m.size, false).0);
                let spare = ((wide - 16.0 - words.iter().sum::<f64>()) / 3.0).max(0.0);
                let mut at = x;
                for ((action, label), word) in choices.into_iter().zip(words) {
                    let r = Rect::new(at, y(2), word + spare, field_h);
                    let look = if *close_action == action { Look::Main } else { Look::Plain };
                    self.button(cr, r, label, look, HitAction::ModalSetCloseAction(action), theme);
                    at += r.w + 8.0;
                }
                self.answers(cr, &d, vec![(tr::cancel(), Look::Plain, HitAction::ModalCancel), (tr::save(), Look::Main, HitAction::ModalConfirm)], theme);
            }
            Modal::Shortcuts => {
                let keys = [
                    (tr::add_task(), "Ctrl+O"),
                    (tr::key_paste(), "Ctrl+V"),
                    (tr::key_search(), "/"),
                    (tr::key_several(), "Ctrl / Shift"),
                    (tr::select_all(), "Ctrl+A"),
                    (tr::key_pause(), tr::space_key()),
                    (tr::key_details(), "I"),
                    (tr::key_remove(), "Delete"),
                    (tr::settings(), "Ctrl+,"),
                    (tr::shortcuts(), "F1"),
                    (tr::key_escape(), "Esc"),
                    (tr::quit(), "Ctrl+Q"),
                ];
                let row_h = line + 13.0;
                let each = keys.len().div_ceil(2);
                let d = self.dialog(cr, w, h, 580.0, each as f64 * row_h, tr::shortcuts(), theme);
                let wide = (d.w - 32.0) * 0.5;
                for (i, (what, key)) in keys.iter().enumerate() {
                    let x = d.x + (i / each) as f64 * (wide + 32.0);
                    let cy = d.y + ((i % each) as f64 + 0.5) * row_h;
                    let key_w = cr.measure_text(key, m.small, false).0 + 16.0;
                    let r = Rect::new(x + wide - key_w, cy - (m.line(m.small) + 7.0) * 0.5, key_w, m.line(m.small) + 7.0);
                    cr.draw_text_vcentered(what, x, cy, m.size, theme.text, false, Some(wide - key_w - 8.0));
                    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, 7.0, theme.field);
                    cr.draw_text_centered(key, r.x + r.w * 0.5, cy, m.small, theme.text, false);
                }
                self.answers(cr, &d, vec![(tr::close(), Look::Main, HitAction::ModalCancel)], theme);
            }
            Modal::About => {
                let (title, small) = (m.size * 1.2, m.line(m.small));
                let d = self.dialog(cr, w, h, 360.0, 64.0 + 12.0 + m.line(title) + 4.0 + small + 10.0 + line, tr::about(), theme);
                let cx = d.x + d.w * 0.5;
                cr.fill_rounded_rect(cx - 32.0, d.y, 64.0, 64.0, m.outer, theme.field);
                icons::draw(cr, Icon::Down, cx, d.y + 32.0, 38.0, theme.accent);
                let mut y = d.y + 76.0;
                cr.draw_text_centered(tr::app_name(), cx, y + m.line(title) * 0.5, title, theme.text, true);
                y += m.line(title) + 4.0;
                cr.draw_text_centered(&tr::version_line(env!("CARGO_PKG_VERSION")), cx, y + small * 0.5, m.small, theme.dim, false);
                y += small + 10.0;
                cr.draw_text_centered(tr::tagline(), cx, y + line * 0.5, m.size, theme.text, false);
                self.answers(cr, &d, vec![(tr::close(), Look::Main, HitAction::ModalCancel)], theme);
            }
        }
    }

    /// The ground of a dialog and its title. Returns the room for what's in it, `body` high.
    #[allow(clippy::too_many_arguments)]
    fn dialog(&mut self, cr: &Context, w: f64, h: f64, wide: f64, body: f64, title: &str, theme: &Theme) -> Rect {
        let m = &theme.m;
        let (dw, dh) = (wide.min(w - 16.0), dialog_h(theme, body));
        // The title stays in sight if nothing else does.
        let r = Rect::new((w - dw) * 0.5, ((h - dh) * 0.5).max(8.0), dw, dh);
        draw_floating(cr, r, m.outer, DIALOG_SHADOW, theme, if self.apart { theme.frost } else { theme.menu });
        self.dialog_at = Some(r);
        self.push_hit(r, HitAction::None, CursorShape::Default);
        let line = m.line(m.size);
        cr.draw_text_vcentered(title, r.x + DIALOG_PAD, r.y + DIALOG_PAD + line * 0.5, m.size, theme.text, true, Some(r.w - DIALOG_PAD * 2.0));
        Rect::new(r.x + DIALOG_PAD, r.y + DIALOG_PAD + line + GAP, r.w - DIALOG_PAD * 2.0, body)
    }

    /// The buttons below a dialog's body, from the right.
    fn answers(&mut self, cr: &Context, body: &Rect, buttons: Vec<(&str, Look, HitAction)>, theme: &Theme) {
        let mut right = body.x + body.w;
        for (label, look, action) in buttons.into_iter().rev() {
            let wide = button_w(cr, label, theme);
            let r = Rect::new(right - wide, body.y + body.h + GAP, wide, theme.m.high(36.0));
            self.button(cr, r, label, look, action, theme);
            right = r.x - 8.0;
        }
    }

    fn button(&mut self, cr: &Context, r: Rect, label: &str, look: Look, action: HitAction, theme: &Theme) {
        let m = &theme.m;
        let (ground, color, light) = match look {
            Look::Plain => (theme.field, theme.text, theme.text.with_alpha(18)),
            Look::Main => (theme.accent, theme.accent_fg, theme.view.with_alpha(38)),
            // Red words on a plain button: clearly the dangerous one, without inviting the click.
            Look::Danger => (theme.field, theme.danger, theme.danger.with_alpha(51)),
            Look::Off => (theme.field, theme.off, Rgba(0, 0, 0, 0)),
        };
        cr.fill_rounded_rect(r.x, r.y, r.w, r.h, m.item, ground);
        if self.hot(r) {
            cr.fill_rounded_rect(r.x, r.y, r.w, r.h, m.item, light);
        }
        cr.draw_text_centered(label, r.x + r.w * 0.5, r.y + r.h * 0.5, m.size, color, false);
        if look != Look::Off {
            self.push_hit(r, action, CursorShape::Pointer);
        }
    }

    fn check(&mut self, cr: &Context, x: f64, y: f64, on: bool, label: &str, theme: &Theme) {
        let size = theme.m.size;
        draw_check(cr, Rect::new(x, y, CHECK, CHECK), if on { CheckState::Checked } else { CheckState::Unchecked }, theme);
        cr.draw_text_vcentered(label, x + CHECK + 10.0, y + CHECK * 0.5, size, theme.text, false, None);
        let wide = CHECK + 10.0 + cr.measure_text(label, size, false).0;
        self.push_hit(Rect::new(x, y - 4.0, wide, CHECK + 8.0), HitAction::ModalToggleBool, CursorShape::Pointer);
    }
}

// The numbers that aren't the user's to set. Lengths are in points.

/// Between the window's edge and its cards, and between those.
const PAD: f64 = 8.0;
/// Inside of a card, around its rows.
const LIST_PAD: f64 = 4.0;
/// In a dialog: around everything, and between its parts.
const DIALOG_PAD: f64 = 22.0;
const GAP: f64 = 14.0;
const CHECK: f64 = 20.0;
const ROW_PAD: f64 = 10.0;
const ROW_GAP: f64 = 2.0;
const RING: f64 = 26.0;
const MENU_PAD: f64 = 6.0;
const MENU_LINE: f64 = 9.0;
const MENU_SHADOW: f64 = 24.0;
const DIALOG_SHADOW: f64 = 40.0;
/// A menu that closes gets this small while it fades, and takes this long.
const MENU_LEAVES_AT: f32 = 0.95;
const MENU_LEAVES_IN: f32 = 0.12;

/// How far a shadow can be seen.
fn reach_of(shadow: f64) -> f64 {
    shadow * 1.25 + 2.0
}

fn header_h(theme: &Theme) -> f64 {
    theme.m.high(38.0) + PAD * 2.0
}
fn status_h(theme: &Theme) -> f64 {
    (theme.m.line(theme.m.small) + 10.0).max(30.0)
}
fn inspector_h(theme: &Theme) -> f64 {
    theme.m.high(30.0) + tree_row_h(theme) * 4.0 + 14.0
}
fn row_h(theme: &Theme) -> f64 {
    let m = &theme.m;
    ROW_PAD * 2.0 + m.line(m.size) + 4.0 + m.line(m.small)
}
fn tree_row_h(theme: &Theme) -> f64 {
    theme.m.high(30.0)
}
/// How high a dialog is around a body this high.
fn dialog_h(theme: &Theme, body: f64) -> f64 {
    DIALOG_PAD * 2.0 + theme.m.line(theme.m.size) + GAP + body + GAP + theme.m.high(36.0)
}
fn button_w(cr: &Context, label: &str, theme: &Theme) -> f64 {
    (cr.measure_text(label, theme.m.size, false).0 + 36.0).ceil()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Plain,
    Main,
    Danger,
    Off,
}

#[derive(Clone, PartialEq)]
enum OpenMenu {
    Context(ContextMenu),
    Main,
}

struct MenuLayout {
    rect: Rect,
    /// The place it opened from, which it shrinks to.
    at: (f64, f64),
    item_h: f64,
    entries: Vec<MenuEntry>,
}

enum MenuEntry {
    Item { icon: Icon, label: &'static str, hint: &'static str, action: HitAction, danger: bool },
    Line,
}

struct Leaving {
    picture: Layer,
    rect: Rect,
    at: (f64, f64),
    t: f32,
}

impl Leaving {
    /// Quickly at first.
    fn far(&self) -> f32 {
        1.0 - (1.0 - self.t.min(1.0)).powi(2)
    }

    fn size(&self) -> f32 {
        1.0 - (1.0 - MENU_LEAVES_AT) * self.far()
    }

    fn shrunk(&self) -> Rect {
        let (r, k) = (self.rect, self.size() as f64);
        Rect::new(self.at.0 + (r.x - self.at.0) * k, self.at.1 + (r.y - self.at.1) * k, r.w * k, r.h * k)
    }
}

/// How much of a task is there.
fn draw_ring(cr: &Context, cx: f64, cy: f64, part: f64, color: Rgba, theme: &Theme) {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let line = 3.0;
    let r = (RING - line) * 0.5;
    let arc = |part: f64, color| {
        cr.new_path();
        cr.arc(cx, cy, r, -FRAC_PI_2, -FRAC_PI_2 + part * TAU);
        cr.set_color(color);
        cr.stroke();
    };
    cr.save();
    cr.set_line_width(line);
    cr.set_round_caps();
    arc(1.0, theme.field);
    // The round ends would close it before it's all there.
    let part = if part < 1.0 { part.min(0.93) } else { 1.0 };
    if part > 0.001 {
        arc(part, color);
    }
    cr.restore();
}

fn draw_card(cr: &Context, r: Rect, theme: &Theme) {
    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, theme.m.card, theme.view);
    if let Some(c) = theme.card_edge {
        cr.border(r.x, r.y, r.w, r.h, theme.m.card, 1.0, c);
    }
}

/// The ground of menus, dialogs and notes.
fn draw_floating(cr: &Context, r: Rect, radius: f64, shadow: f64, theme: &Theme, ground: Rgba) {
    cr.shadow(r.x, r.y, r.w, r.h, radius, shadow);
    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, radius, ground);
    cr.border(r.x, r.y, r.w, r.h, radius, 1.0, theme.edge);
}

/// What's in a field besides its text.
#[derive(Default)]
struct FieldLook {
    hint: &'static str,
    icon: Option<Icon>,
    /// Room for something at its end.
    keep: f64,
    /// Said at its end.
    after: &'static str,
}

fn draw_field(cr: &Context, r: Rect, radius: f64, field: &TextField, focused: bool, look: &FieldLook, theme: &Theme) {
    let m = &theme.m;
    let cy = r.y + r.h * 0.5;
    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, radius, theme.field);
    let mut x = r.x + 12.0;
    if let Some(icon) = look.icon {
        icons::draw(cr, icon, x + 8.0, cy, 16.0, theme.dim);
        x += 24.0;
    }
    let mut right = r.x + r.w - 12.0 - look.keep;
    if !look.after.is_empty() {
        let wide = cr.measure_text(look.after, m.small, false).0;
        cr.draw_text_vcentered(look.after, right - wide, cy, m.small, theme.dim, false, None);
        right -= wide + 8.0;
    }
    let room = (right - x).max(1.0);
    let text = field.display_text();
    if text.is_empty() {
        cr.draw_text_vcentered(look.hint, x, cy, m.size, theme.dim, false, Some(room));
        if focused {
            cr.fill_rect(x, cy - 8.5, 1.5, 17.0, theme.accent);
        }
        return;
    }
    let wide = cr.measure_text(&text, m.size, false).0.min(room);
    if focused && field.selected_all {
        cr.fill_rounded_rect(x - 2.0, r.y + 7.0, wide + 4.0, r.h - 14.0, 4.0, theme.accent.with_alpha(89));
    }
    cr.draw_text_vcentered(&text, x, cy, m.size, theme.text, false, Some(room));
    if focused && !field.selected_all {
        cr.fill_rect(x + wide + 1.0, cy - 8.5, 1.5, 17.0, theme.accent);
    }
}

fn draw_check(cr: &Context, r: Rect, state: CheckState, theme: &Theme) {
    let radius = r.w / 3.2;
    let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
    if state == CheckState::Unchecked {
        cr.border(r.x, r.y, r.w, r.h, radius, 1.5, theme.off);
        return;
    }
    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, radius, theme.accent);
    if state == CheckState::Checked {
        icons::draw(cr, Icon::Tick, cx, cy, r.w * 0.8, theme.accent_fg);
    } else {
        cr.fill_rounded_rect(cx - r.w * 0.25, cy - 1.0, r.w * 0.5, 2.0, 1.0, theme.accent_fg);
    }
}

/// The handle alone, `shown` strong.
fn draw_scrollbar(cr: &Context, area: Rect, scroll: f64, total: f64, shown: f32, theme: &Theme) {
    if total - area.h < 1.0 {
        return;
    }
    let high = (area.h * area.h / total).clamp(36.0_f64.min(area.h), area.h);
    let y = area.y + (scroll / (total - area.h)).clamp(0.0, 1.0) * (area.h - high);
    let color = theme.text.with_alpha((255.0 * shown).round() as u8);
    cr.fill_rounded_rect(area.x + area.w - 7.0, y + 3.0, 5.0, (high - 6.0).max(5.0), 2.5, color);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    Unchecked,
    Partial,
    Checked,
}

#[derive(Clone, Debug)]
pub enum FileTreeRow {
    Dir {
        key: String,
        name: String,
        depth: usize,
        collapsed: bool,
        check: CheckState,
        file_indices: Vec<usize>,
        total_files: usize,
        selected_files: usize,
        total_bytes: u64,
        progress_bytes: u64,
    },
    File {
        index: usize,
        name: String,
        depth: usize,
        selected: bool,
        len: u64,
        progress_bytes: u64,
    },
}

struct TreeLeaf {
    index: usize,
    name: String,
    len: u64,
    progress_bytes: u64,
    selected: bool,
}

#[derive(Default)]
struct TreeNode {
    dirs: BTreeMap<String, TreeNode>,
    files: Vec<TreeLeaf>,
}

impl TreeNode {
    fn insert(&mut self, parts: &[&str], leaf: TreeLeaf) {
        if parts.len() <= 1 {
            self.files.push(leaf);
        } else {
            self.dirs
                .entry(parts[0].to_string())
                .or_default()
                .insert(&parts[1..], leaf);
        }
    }

    fn aggregate(&self, indices: &mut Vec<usize>) -> (usize, usize, u64, u64) {
        let mut total_files = 0usize;
        let mut selected_files = 0usize;
        let mut total_bytes = 0u64;
        let mut progress_bytes = 0u64;
        for child in self.dirs.values() {
            let (tf, sf, tb, pb) = child.aggregate(indices);
            total_files += tf;
            selected_files += sf;
            total_bytes = total_bytes.saturating_add(tb);
            progress_bytes = progress_bytes.saturating_add(pb);
        }
        for f in &self.files {
            indices.push(f.index);
            total_files += 1;
            if f.selected {
                selected_files += 1;
            }
            total_bytes = total_bytes.saturating_add(f.len);
            progress_bytes = progress_bytes.saturating_add(f.progress_bytes);
        }
        (total_files, selected_files, total_bytes, progress_bytes)
    }

    fn flatten(
        &self,
        prefix: &str,
        depth: usize,
        collapsed: &HashSet<String>,
        out: &mut Vec<FileTreeRow>,
    ) {
        let mut dir_names: Vec<&String> = self.dirs.keys().collect();
        dir_names.sort_by_key(|s| s.to_lowercase());
        for name in dir_names {
            let child = &self.dirs[name];
            let key = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let mut file_indices = Vec::new();
            let (total_files, selected_files, total_bytes, progress_bytes) =
                child.aggregate(&mut file_indices);
            let check = if selected_files == 0 {
                CheckState::Unchecked
            } else if selected_files == total_files {
                CheckState::Checked
            } else {
                CheckState::Partial
            };
            let is_collapsed = collapsed.contains(&key);
            out.push(FileTreeRow::Dir {
                key: key.clone(),
                name: name.clone(),
                depth,
                collapsed: is_collapsed,
                check,
                file_indices,
                total_files,
                selected_files,
                total_bytes,
                progress_bytes,
            });
            if !is_collapsed {
                child.flatten(&key, depth + 1, collapsed, out);
            }
        }

        let mut file_refs: Vec<&TreeLeaf> = self.files.iter().collect();
        file_refs.sort_by_key(|f| f.name.to_lowercase());
        for f in file_refs {
            out.push(FileTreeRow::File {
                index: f.index,
                name: f.name.clone(),
                depth,
                selected: f.selected,
                len: f.len,
                progress_bytes: f.progress_bytes,
            });
        }
    }
}

fn collect_all_dir_keys<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut set = HashSet::new();
    for path in paths {
        let parts: Vec<&str> = path
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() <= 1 {
            continue;
        }
        let mut acc = String::new();
        for seg in &parts[..parts.len() - 1] {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(seg);
            set.insert(acc.clone());
        }
    }
    set.into_iter().collect()
}

fn build_file_tree<'a>(
    items: impl Iterator<Item = (usize, &'a str, u64, u64, bool)>,
    collapsed: &HashSet<String>,
) -> Vec<FileTreeRow> {
    let mut root = TreeNode::default();
    for (index, path, len, progress_bytes, selected) in items {
        let parts: Vec<&str> = path
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .collect();
        let name = parts.last().copied().unwrap_or(path).to_string();
        root.insert(
            &parts,
            TreeLeaf {
                index,
                name,
                len,
                progress_bytes,
                selected,
            },
        );
    }
    let mut out = Vec::new();
    root.flatten("", 0, collapsed, &mut out);
    out
}

fn fast_files_sig(files: &[crate::engine::TorrentFileEntry]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    files.len().hash(&mut h);
    for f in files {
        f.selected.hash(&mut h);
        (f.progress_bytes >> 14).hash(&mut h);
    }
    h.finish()
}
