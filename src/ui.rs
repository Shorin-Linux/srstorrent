use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::{AppConfig, CloseAction, format_bytes, format_eta, format_speed};
use crate::engine::{EngineSnapshot, PreviewFile, TorrentPhase, TorrentPreview, TorrentView};
use crate::ffi::Context;
use crate::theme::{Rgba, Theme};
use crate::tr;
use crate::wayland::CursorShape;

pub const HEADER_H: f64 = 50.0;
pub const STATUS_H: f64 = 32.0;
pub const INSPECTOR_H: f64 = 188.0;
pub const ROW_H: f64 = 70.0;
pub const ROW_GAP: f64 = 0.0;
pub const LIST_PAD_X: f64 = 0.0;
pub const LIST_PAD_Y: f64 = 4.0;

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

    pub fn set(&mut self, value: String) {
        *self = Self::new(value);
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
        torrent_id: usize,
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
        alt_down_limit: TextField,
        alt_up_limit: TextField,
        close_action: CloseAction,
        focus: usize, // 0..=4
    },
    Shortcuts,
    About,
}

#[derive(Clone, Debug)]
pub struct ContextMenu {
    pub x: f64,
    pub y: f64,
    pub torrent_id: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollTarget {
    AddPreview { track_y: f64, track_h: f64, max_s: f64 },
    InspectorFiles { track_y: f64, track_h: f64, max_s: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum HitAction {
    None,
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
    ToggleTorrentPause(usize),
    OpenTorrentFolder(usize),
    PromptDeleteTorrent(usize),
    ToggleInspector,
    SetInspectorTab(InspectorTab),
    ToggleFile { torrent_id: usize, file_index: usize },
    ToggleDirFiles { torrent_id: usize, file_indices: Vec<usize> },
    InspectorToggleDir { torrent_id: usize, dir_key: String },
    SelectAllTorrentFiles(usize),
    ToggleAltSpeed,
    ContextAction { torrent_id: usize, idx: usize },
    ModalFocus(usize),
    ModalBrowseFile,
    ModalPasteTarget,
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
    pub selected_id: Option<usize>,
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
    menu_t: f32,
    closing_menu: Option<ContextMenu>,
    main_menu_t: f32,
    scrollbar_until: Option<Instant>,
    scrollbar_t: f32,
    visual_progress: HashMap<usize, f64>,
    row_hover_t: HashMap<usize, f32>,
}

impl UiState {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            filter: FilterTab::All,
            search: TextField::new(""),
            search_focused: false,
            selected_id: None,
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
            menu_t: 0.0,
            closing_menu: None,
            main_menu_t: 0.0,
            scrollbar_until: None,
            scrollbar_t: 0.0,
            visual_progress: HashMap::new(),
            row_hover_t: HashMap::new(),
        }
    }

    pub fn scroll_list_by(&mut self, dy: f64) {
        self.scroll_target = (self.scroll_target + dy).max(0.0);
        self.scrollbar_until = Some(Instant::now() + SCROLLBAR_REST);
    }

    pub fn is_animating(&self) -> bool {
        self.animating
    }

    pub fn tick_animations(&mut self, snap: &EngineSnapshot) -> bool {
        let now = Instant::now();
        let dt = self
            .last_anim
            .replace(now)
            .map_or(0.008, |l| (now - l).as_secs_f32().min(ANIM_STEP));
        let mut moving = false;

        // Auto-reset empty filter tab so user is never stuck on an empty tab
        if self.filter != FilterTab::All
            && !snap.torrents.iter().any(|t| self.filter.matches(t))
        {
            self.filter = FilterTab::All;
            self.scroll_target = 0.0;
        }

        // 1. Inspector slide + fade (180ms in / 150ms out)
        let want_inspector = self.inspector_open && self.selected_id.is_some();
        if want_inspector {
            self.last_inspected_id = self.selected_id;
            self.inspector_closing = false;
            if self.inspector_t < 1.0 {
                self.inspector_t = (self.inspector_t + dt / ANIM_IN).min(1.0);
                if self.inspector_t < 1.0 {
                    moving = true;
                }
            }
        } else if self.inspector_t > 0.0 {
            self.inspector_closing = true;
            self.inspector_t = (self.inspector_t - dt / ANIM_OUT).max(0.0);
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
                self.modal_t = (self.modal_t + dt / ANIM_IN).min(1.0);
                if self.modal_t < 1.0 {
                    moving = true;
                }
            }
        } else if self.modal_t > 0.0 {
            if self.closing_modal.is_none() {
                self.modal_t = 0.0;
            } else {
                self.modal_t = (self.modal_t - dt / ANIM_OUT).max(0.0);
                if self.modal_t > 0.0 {
                    moving = true;
                } else {
                    self.closing_modal = None;
                }
            }
        }

        // 3. Context menu fade-in / fade-out
        if self.context_menu.is_some() {
            self.closing_menu = self.context_menu.clone();
            if self.menu_t < 1.0 {
                self.menu_t = (self.menu_t + dt / ANIM_IN).min(1.0);
                if self.menu_t < 1.0 {
                    moving = true;
                }
            }
        } else if self.menu_t > 0.0 {
            self.menu_t = (self.menu_t - dt / ANIM_OUT).max(0.0);
            if self.menu_t > 0.0 {
                moving = true;
            } else {
                self.closing_menu = None;
            }
        }

        // 3b. Top-right main menu fade-in / fade-out
        if self.main_menu_open {
            if self.main_menu_t < 1.0 {
                self.main_menu_t = (self.main_menu_t + dt / ANIM_IN).min(1.0);
                if self.main_menu_t < 1.0 {
                    moving = true;
                }
            }
        } else if self.main_menu_t > 0.0 {
            self.main_menu_t = (self.main_menu_t - dt / ANIM_OUT).max(0.0);
            if self.main_menu_t > 0.0 {
                moving = true;
            }
        }

        // 4. Smooth scrolling + bowu auto-hiding scrollbar
        let diff = self.scroll_target - self.scroll_y;
        if diff.abs() > 0.25 {
            let alpha = 1.0 - (-18.0_f64 * dt as f64).exp();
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
            (self.scrollbar_t + dt / ANIM_IN).min(1.0)
        } else {
            (self.scrollbar_t - dt / ANIM_OUT).max(0.0)
        };
        if self.scrollbar_t != prev_bar || (bar_on && self.scrollbar_t < 1.0) {
            moving = true;
        }

        // 5. Smooth progress bar interpolation
        let p_alpha = 1.0 - (-10.0_f64 * dt as f64).exp();
        for t in &snap.torrents {
            let target = t.progress_ratio();
            let cur = self.visual_progress.entry(t.id).or_insert(target);
            let d = target - *cur;
            if d.abs() > 0.0005 {
                *cur += d * p_alpha;
                moving = true;
            } else {
                *cur = target;
            }
        }
        self.visual_progress
            .retain(|id, _| snap.torrents.iter().any(|t| t.id == *id));

        // 6. Row hover/action fade
        self.row_hover_t
            .retain(|id, _| snap.torrents.iter().any(|t| t.id == *id));
        for t in &snap.torrents {
            let cur = self.row_hover_t.entry(t.id).or_insert(0.0);
            let is_sel = self.selected_id == Some(t.id);
            let target = if is_sel { 1.0 } else { 0.0 };
            // Note: pointer hover target is updated during draw_list; here we advance decay
            if *cur != target && is_sel {
                *cur = (*cur + dt / ANIM_IN).min(1.0);
                if *cur < 1.0 {
                    moving = true;
                }
            }
        }

        // 7. Toast fade window
        if let Some((_, at)) = &self.toast {
            let el = at.elapsed().as_secs_f32();
            if el < ANIM_IN || (el >= 3.85 && el < 4.0) {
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
        let el = at.elapsed().as_secs_f32();
        if el >= 4.0 {
            0.0
        } else if el < ANIM_IN {
            ease_in_cubic((el + 0.008) / ANIM_IN)
        } else if el > 4.0 - ANIM_OUT {
            ease_out_quad((4.0 - el) / ANIM_OUT)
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
        let row_h = 26.0;
        let visible_rows = tree_rows.len().min(8);
        let max_s = ((tree_rows.len() as f64 - visible_rows as f64) * row_h).max(0.0);
        *file_scroll = file_scroll.clamp(0.0, max_s);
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
        let row_h = 26.0;
        let visible_rows = tree_rows.len().min(8);
        let max_s = ((tree_rows.len() as f64 - visible_rows as f64) * row_h).max(0.0);
        *file_scroll = (*file_scroll + dy).clamp(0.0, max_s);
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
            alt_down_limit: TextField::new(cfg.alt_download_limit_kib.to_string()),
            alt_up_limit: TextField::new(cfg.alt_upload_limit_kib.to_string()),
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
        cfg: &AppConfig,
        snap: &EngineSnapshot,
    ) {
        self.hit_boxes.clear();

        // Background
        cr.fill_rect(0.0, 0.0, w, h, theme.bg);

        let insp_ease = if self.inspector_closing {
            ease_out_quad(self.inspector_t)
        } else {
            ease_in_cubic(self.inspector_t)
        };
        let show_status = !snap.torrents.is_empty() || cfg.alt_speed_enabled || self.active_toast().is_some();
        let status_h = if show_status { STATUS_H } else { 0.0 };
        let max_insp = INSPECTOR_H.min((h - HEADER_H - status_h - 120.0).max(0.0));
        let inspector_h = max_insp * insp_ease as f64;
        let list_y = HEADER_H;
        let list_h = (h - HEADER_H - status_h - inspector_h).max(0.0);

        self.draw_header(cr, w, theme, snap);
        self.draw_list(cr, w, list_y, list_h, theme, snap);
        if inspector_h > 2.0 {
            cr.save();
            cr.set_alpha(insp_ease);
            self.draw_inspector(cr, w, list_y + list_h, inspector_h, theme, snap);
            cr.restore();
        }
        if show_status {
            self.draw_status_bar(cr, w, h, theme, cfg, snap);
        }

        if self.menu_t > 0.0
            && let Some(menu) = self.context_menu.clone().or_else(|| self.closing_menu.clone())
        {
            let alpha = if self.context_menu.is_some() {
                ease_in_cubic(self.menu_t)
            } else {
                ease_out_quad(self.menu_t)
            };
            cr.save();
            cr.set_alpha(alpha);
            self.draw_context_menu(cr, w, h, theme, snap, &menu, self.context_menu.is_some());
            cr.restore();
        }
        if self.main_menu_t > 0.0 {
            let alpha = if self.main_menu_open {
                ease_in_cubic(self.main_menu_t)
            } else {
                ease_out_quad(self.main_menu_t)
            };
            let lift = (1.0 - alpha) as f64 * 4.0;
            cr.save();
            cr.set_alpha(alpha);
            self.draw_main_menu(cr, w, lift, theme, cfg, snap, self.main_menu_open);
            cr.restore();
        }
        if self.modal_t > 0.0 {
            let is_active = self.modal.is_some();
            let modal_opt = if is_active {
                self.modal.take()
            } else {
                self.closing_modal.take()
            };
            if let Some(modal) = modal_opt {
                let alpha = if is_active {
                    ease_in_cubic(self.modal_t)
                } else {
                    ease_out_quad(self.modal_t)
                };
                let lift = (1.0 - alpha) as f64 * 8.0;
                cr.save();
                cr.set_alpha(alpha);
                self.draw_modal(cr, w, h, lift, theme, &modal, is_active);
                cr.restore();
                if is_active {
                    self.modal = Some(modal);
                } else {
                    self.closing_modal = Some(modal);
                }
            }
            if let Some(toast) = self.active_toast() {
                let alpha = self.toast_alpha();
                let (tw, _) = cr.measure_text(toast, &theme.font_family, 12.5, false);
                let pill_w = (tw + 28.0).min(w - 40.0);
                let pill_h = 34.0;
                let px = (w - pill_w) * 0.5;
                let py = h - pill_h - 22.0;
                cr.save();
                cr.set_alpha(alpha);
                cr.fill_rounded_rect(px, py, pill_w, pill_h, 9.0, theme.surface);
                cr.stroke_rounded_rect(px + 0.5, py + 0.5, pill_w - 1.0, pill_h - 1.0, 9.0, 1.0, theme.border);
                cr.draw_text_vcentered(
                    toast,
                    px + 14.0,
                    py + pill_h * 0.5,
                    &theme.font_family,
                    12.5,
                    theme.text,
                    false,
                    Some(pill_w - 28.0),
                );
                cr.restore();
            }
        }
    }

    fn push_hit(&mut self, rect: Rect, action: HitAction, cursor: CursorShape) {
        self.hit_boxes.push(HitBox { rect, action, cursor });
    }

    fn draw_header(&mut self, cr: &Context, w: f64, theme: &Theme, snap: &EngineSnapshot) {
        cr.fill_rect(0.0, 0.0, w, HEADER_H, theme.header_bg);
        cr.fill_rect(0.0, HEADER_H - 1.0, w, 1.0, theme.border_subtle);

        let btn_y = 9.0;
        let btn_h = 32.0;

        // Quiet neutral "+ Add" button
        let add_rect = Rect::new(14.0, btn_y, 76.0, btn_h);
        let add_hover = add_rect.contains(self.mouse_x, self.mouse_y) && self.modal.is_none();
        cr.fill_rounded_rect(
            add_rect.x,
            add_rect.y,
            add_rect.w,
            add_rect.h,
            7.0,
            if add_hover { theme.hover } else { theme.card },
        );
        cr.stroke_rounded_rect(
            add_rect.x + 0.5,
            add_rect.y + 0.5,
            add_rect.w - 1.0,
            add_rect.h - 1.0,
            7.0,
            1.0,
            theme.border_subtle,
        );
        cr.draw_text_centered(
            tr::add_button(),
            add_rect.x + add_rect.w * 0.5,
            add_rect.y + add_rect.h * 0.5,
            &theme.font_family,
            13.5,
            theme.text,
            true,
        );
        self.push_hit(add_rect, HitAction::OpenAdd, CursorShape::Pointer);

        // Right-aligned utility icons: Hamburger menu always, Inspector ONLY when a task is selected
        let menu_r = Rect::new(w - 44.0, btn_y, 32.0, btn_h);
        let mut right_edge = menu_r.x;
        {
            let hovered = menu_r.contains(self.mouse_x, self.mouse_y) && self.modal.is_none();
            if hovered || self.main_menu_open {
                cr.fill_rounded_rect(menu_r.x, menu_r.y, menu_r.w, menu_r.h, 7.0, theme.hover);
            }
            let col = if self.main_menu_open { theme.text } else { theme.text_dim };
            draw_menu_icon(cr, menu_r.x + 16.0, menu_r.y + 16.0, 6.5, col);
            self.push_hit(menu_r, HitAction::ToggleMainMenu, CursorShape::Pointer);
        }
        if self.selected_id.is_some() {
            let info_r = Rect::new(menu_r.x - 36.0, btn_y, 32.0, btn_h);
            right_edge = info_r.x;
            let active = self.inspector_open;
            let hovered = info_r.contains(self.mouse_x, self.mouse_y) && self.modal.is_none();
            if active || hovered {
                cr.fill_rounded_rect(info_r.x, info_r.y, info_r.w, info_r.h, 7.0, theme.hover);
            }
            let col = if active { theme.text } else { theme.text_dim };
            draw_info_icon(cr, info_r.x + 16.0, info_r.y + 16.0, 6.5, col);
            self.push_hit(info_r, HitAction::ToggleInspector, CursorShape::Pointer);
        }

        // Search box: only shown when tasks exist or actively focused
        let show_search = !snap.torrents.is_empty() || self.search_focused || !self.search.value.is_empty();
        if show_search {
            let search_w = (w * 0.22).clamp(130.0, 200.0);
            let search_rect = Rect::new(right_edge - search_w - 10.0, btn_y, search_w, btn_h);
            right_edge = search_rect.x;
            cr.fill_rounded_rect(
                search_rect.x,
                search_rect.y,
                search_rect.w,
                search_rect.h,
                7.0,
                theme.input_bg,
            );
            let border_col = if self.search_focused {
                theme.accent
            } else {
                theme.border_subtle
            };
            cr.stroke_rounded_rect(
                search_rect.x + 0.5,
                search_rect.y + 0.5,
                search_rect.w - 1.0,
                search_rect.h - 1.0,
                7.0,
                1.0,
                border_col,
            );
            let search_disp = self.search.display_text();
            if search_disp.is_empty() {
                if !self.search_focused {
                    cr.draw_text_vcentered(
                        tr::search_hint(),
                        search_rect.x + 10.0,
                        search_rect.y + search_rect.h * 0.5,
                        &theme.font_family,
                        13.0,
                        theme.text_muted,
                        false,
                        Some(search_rect.w - 20.0),
                    );
                }
            } else {
                if self.search_focused && self.search.selected_all {
                    let (tw, _) = cr.measure_text(&search_disp, &theme.font_family, 13.0, false);
                    let sel_w = tw.min(search_rect.w - 36.0);
                    cr.fill_rounded_rect(
                        search_rect.x + 8.0,
                        search_rect.y + 6.0,
                        sel_w + 4.0,
                        search_rect.h - 12.0,
                        3.0,
                        theme.accent.with_alpha(72),
                    );
                }
                cr.draw_text_vcentered(
                    &search_disp,
                    search_rect.x + 10.0,
                    search_rect.y + search_rect.h * 0.5,
                    &theme.font_family,
                    13.0,
                    theme.text,
                    false,
                    Some(search_rect.w - 32.0),
                );
                let clr = Rect::new(search_rect.x + search_rect.w - 24.0, search_rect.y + 4.0, 20.0, 24.0);
                cr.draw_text_centered(
                    "×",
                    clr.x + 10.0,
                    clr.y + 12.0,
                    &theme.font_family,
                    14.0,
                    theme.text_dim,
                    false,
                );
                self.push_hit(clr, HitAction::ClearSearch, CursorShape::Pointer);
            }
            if self.search_focused && !self.search.selected_all {
                let (tw, _) = if search_disp.is_empty() {
                    (0.0, 0.0)
                } else {
                    cr.measure_text(&search_disp, &theme.font_family, 13.0, false)
                };
                let max_cx = search_rect.x + search_rect.w - 28.0;
                let cx = (search_rect.x + 10.0 + tw + 1.0).min(max_cx);
                cr.fill_rect(cx, search_rect.y + (search_rect.h - 15.0) * 0.5, 1.5, 15.0, theme.accent);
            }
            self.push_hit(search_rect, HitAction::FocusSearch, CursorShape::Text);
        }

        // Filter tabs: only shown when tasks span 2+ distinct states (hide useless tabs!)
        let active_categories: Vec<FilterTab> = [FilterTab::Downloading, FilterTab::Seeding, FilterTab::Paused]
            .into_iter()
            .filter(|tab| snap.torrents.iter().any(|t| tab.matches(t)))
            .collect();
        if active_categories.len() >= 2 {
            let mut px = add_rect.x + add_rect.w + 14.0;
            let max_px = right_edge - 12.0;
            let tabs: Vec<_> = std::iter::once(FilterTab::All)
                .chain(active_categories)
                .map(|tab| (tab, cr.measure_text(tab.label(), &theme.font_family, 13.5, self.filter == tab).0))
                .collect();
            // Move closer together when the window is too narrow for all of them
            let full_w: f64 = tabs.iter().map(|(_, tw)| tw + 24.0).sum();
            let pad = if px + full_w - 4.0 > max_px { 10.0 } else { 20.0 };
            for (tab, tw) in tabs {
                let label = tab.label();
                let pill_w = tw + pad;
                if px + pill_w > max_px {
                    break;
                }
                let r = Rect::new(px, btn_y + 1.0, pill_w, btn_h - 2.0);
                let selected = self.filter == tab;
                let hovered = r.contains(self.mouse_x, self.mouse_y) && self.modal.is_none();
                if selected {
                    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, 7.0, theme.hover);
                } else if hovered {
                    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, 7.0, theme.hover.with_alpha(120));
                }
                cr.draw_text_centered(
                    label,
                    r.x + r.w * 0.5,
                    r.y + r.h * 0.5,
                    &theme.font_family,
                    13.5,
                    if selected { theme.text } else { theme.text_muted },
                    selected,
                );
                self.push_hit(r, HitAction::SetFilter(tab), CursorShape::Pointer);
                px += pill_w + 4.0;
            }
        }
    }

    fn draw_list(
        &mut self,
        cr: &Context,
        w: f64,
        list_y: f64,
        list_h: f64,
        theme: &Theme,
        snap: &EngineSnapshot,
    ) {
        let items = self.filtered_torrents(snap);
        let content_h = if items.is_empty() {
            0.0
        } else {
            LIST_PAD_Y * 2.0 + items.len() as f64 * (ROW_H + ROW_GAP) - ROW_GAP
        };
        let max_scroll = (content_h - list_h).max(0.0);
        self.scroll_target = self.scroll_target.clamp(0.0, max_scroll);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);

        cr.save();
        cr.clip_rect(0.0, list_y, w, list_h);

        if items.is_empty() {
            let cx = w * 0.5;
            let cy = list_y + list_h * 0.46;
            // Minimalist vector torrent emblem
            cr.fill_rounded_rect(cx - 26.0, cy - 56.0, 52.0, 52.0, 14.0, theme.card);
            draw_down_arrow(cr, cx, cy - 30.0, 12.0, theme.text_dim);

            let title = if snap.torrents.is_empty() {
                tr::empty_title()
            } else {
                tr::no_match_title()
            };
            let sub = if snap.torrents.is_empty() {
                tr::empty_hint()
            } else {
                tr::no_match_hint()
            };
            cr.draw_text_centered(title, cx, cy + 18.0, &theme.font_family, 16.0, theme.text, true);
            cr.draw_text_centered(sub, cx, cy + 44.0, &theme.font_family, 13.5, theme.text_muted, false);
            cr.restore();
            return;
        }

        let card_w = (w - LIST_PAD_X * 2.0).max(200.0);
        for (idx, t) in items.iter().enumerate() {
            let y = list_y + LIST_PAD_Y + idx as f64 * (ROW_H + ROW_GAP) - self.scroll_y;
            if y + ROW_H < list_y || y > list_y + list_h {
                continue;
            }
            let card = Rect::new(LIST_PAD_X, y, card_w, ROW_H);
            let selected = self.selected_id == Some(t.id);
            let hovered = card.contains(self.mouse_x, self.mouse_y)
                && self.modal.is_none()
                && self.context_menu.is_none();

            if selected {
                cr.fill_rect(card.x, card.y, card.w, card.h, theme.card_hover);
                cr.fill_rect(card.x, card.y + 10.0, 2.5, card.h - 20.0, theme.accent);
            } else if hovered {
                cr.fill_rect(card.x, card.y, card.w, card.h, theme.card);
            }
            cr.fill_rect(
                card.x + 18.0,
                card.y + card.h - 1.0,
                (card.w - 36.0).max(0.0),
                1.0,
                theme.border_subtle,
            );

            let (status_color, status_label) = match t.phase {
                TorrentPhase::Downloading => (theme.accent, tr::phase_downloading()),
                TorrentPhase::Initializing => (theme.warning, tr::phase_connecting()),
                TorrentPhase::Seeding => (theme.success, tr::phase_seeding()),
                TorrentPhase::Paused => (theme.text_muted, tr::phase_paused()),
                TorrentPhase::Error => (theme.danger, tr::phase_error()),
            };

            let pad_x = 18.0;
            let show_actions = hovered || selected;
            let right_reserve = if show_actions { 108.0 } else { 72.0 };
            let content_x = card.x + pad_x;
            let content_w = (card.w - pad_x * 2.0 - right_reserve).max(80.0);

            // Minimal status dot next to title
            cr.fill_rounded_rect(content_x, card.y + 16.0, 7.0, 7.0, 3.5, status_color);

            // Title
            cr.draw_text(
                &t.name,
                content_x + 14.0,
                card.y + 8.0,
                &theme.font_family,
                14.5,
                theme.text,
                true,
                Some((content_w - 14.0).max(60.0)),
            );

            // Slim progress bar
            let bar_y = card.y + 36.0;
            let bar_h = 4.0;
            let bar_w = (card.w - pad_x * 2.0 - if show_actions { 108.0 } else { 0.0 }).max(80.0);
            cr.fill_rounded_rect(content_x, bar_y, bar_w, bar_h, 2.0, theme.progress_track);
            let ratio = t.progress_ratio();
            let vis_ratio = self.visual_progress.get(&t.id).copied().unwrap_or(ratio);
            if vis_ratio > 0.001 {
                let fill_w = (bar_w * vis_ratio).max(4.0);
                let bar_col = match t.phase {
                    TorrentPhase::Seeding => theme.success,
                    TorrentPhase::Paused => theme.text_muted,
                    TorrentPhase::Error => theme.danger,
                    _ => theme.accent,
                };
                cr.fill_rounded_rect(content_x, bar_y, fill_w, bar_h, 2.0, bar_col);
            }

            // Metadata line
            let meta = if let Some(err) = &t.error {
                format!("{status_label} · {err}")
            } else {
                let pct = ratio * 100.0;
                let size_str = if t.total_bytes > 0 {
                    format!(
                        "{} / {}",
                        format_bytes(t.progress_bytes),
                        format_bytes(t.total_bytes)
                    )
                } else {
                    tr::getting_metadata().to_string()
                };
                match t.phase {
                    TorrentPhase::Downloading => tr::row_downloading(
                        size_str,
                        pct,
                        format_speed(t.down_bps),
                        format_eta(t.eta_secs),
                        t.live_peers,
                        tr::s(t.live_peers),
                    ),
                    TorrentPhase::Seeding => tr::row_seeding(size_str, format_speed(t.up_bps), t.share_ratio()),
                    _ => format!("{status_label}  ·  {size_str}"),
                }
            };
            let meta_col = if t.phase == TorrentPhase::Error {
                theme.danger
            } else {
                theme.text_muted
            };
            cr.draw_text(
                &meta,
                content_x,
                card.y + 44.0,
                &theme.font_family,
                12.5,
                meta_col,
                false,
                Some(bar_w),
            );

            // Row click hit box (registered before action buttons so buttons take priority)
            self.push_hit(card, HitAction::SelectTorrent(t.id), CursorShape::Pointer);

            if show_actions {
                let btn_y = card.y + (card.h - 28.0) * 0.5;
                let bx = card.x + card.w - 110.0;
                let is_paused = t.phase == TorrentPhase::Paused;
                let row_btns = [
                    (bx, if is_paused { 0u8 } else { 1u8 }, HitAction::ToggleTorrentPause(t.id), false),
                    (bx + 32.0, 2u8, HitAction::OpenTorrentFolder(t.id), false),
                    (bx + 64.0, 3u8, HitAction::PromptDeleteTorrent(t.id), true),
                ];
                for (rx, kind, act, danger) in row_btns {
                    let br = Rect::new(rx, btn_y, 28.0, 28.0);
                    let bh = br.contains(self.mouse_x, self.mouse_y)
                        && self.modal.is_none()
                        && self.context_menu.is_none();
                    if bh {
                        cr.fill_rounded_rect(
                            br.x,
                            br.y,
                            br.w,
                            br.h,
                            6.0,
                            if danger { theme.danger.with_alpha(40) } else { theme.hover },
                        );
                    }
                    let col = if bh && danger {
                        theme.danger
                    } else {
                        theme.text_dim
                    };
                    let (cx, cy) = (br.x + br.w * 0.5, br.y + br.h * 0.5);
                    match kind {
                        0 => draw_play_icon(cr, cx, cy, 5.0, col),
                        1 => draw_pause_icon(cr, cx, cy, 5.0, col),
                        2 => draw_folder_icon(cr, cx, cy, 6.5, col),
                        _ => draw_close_icon(cr, cx, cy, 4.5, col),
                    }
                    self.push_hit(br, act, CursorShape::Pointer);
                }
            } else {
                let right_lbl = if t.total_bytes > 0 {
                    format!("{:.0}%", ratio * 100.0)
                } else {
                    status_label.to_string()
                };
                let (rw, _) = cr.measure_text(&right_lbl, &theme.font_family, 13.0, false);
                cr.draw_text(
                    &right_lbl,
                    card.x + card.w - pad_x - rw,
                    card.y + 10.0,
                    &theme.font_family,
                    13.0,
                    theme.text_muted,
                    false,
                    None,
                );
            }
        }

        // Auto-hiding overlay scrollbar thumb (bowu Bar behavior: 1s rest, fade in/out)
        if max_scroll > 0.0 && self.scrollbar_t > 0.01 {
            let thumb_h = ((list_h / content_h) * list_h).clamp(28.0, list_h - 8.0);
            let thumb_y = list_y + (self.scroll_y / max_scroll) * (list_h - thumb_h);
            let bar_alpha = (110.0 * ease_in_cubic(self.scrollbar_t)).round() as u8;
            cr.fill_rounded_rect(w - 7.0, thumb_y, 4.0, thumb_h, 2.0, theme.text_muted.with_alpha(bar_alpha));
        }

        cr.restore();
    }

    fn draw_inspector(
        &mut self,
        cr: &Context,
        w: f64,
        y: f64,
        h: f64,
        theme: &Theme,
        snap: &EngineSnapshot,
    ) {
        let Some(tid) = self.selected_id.or(self.last_inspected_id) else { return };
        let Some(t) = snap.torrents.iter().find(|x| x.id == tid) else { return };

        cr.fill_rect(0.0, y, w, h, theme.surface);
        cr.fill_rect(0.0, y, w, 1.0, theme.border);

        // Inspector tab bar
        let tab_h = 34.0;
        let tabs = [
            (InspectorTab::Overview, tr::tab_overview().to_string()),
            (InspectorTab::Files, tr::tab_files(t.files.len())),
            (InspectorTab::Trackers, tr::tab_trackers(t.trackers.len())),
        ];
        let mut tx = 16.0;
        for (tab, label) in tabs {
            let (tw, _) = cr.measure_text(&label, &theme.font_family, 13.0, self.inspector_tab == tab);
            let r = Rect::new(tx, y + 4.0, tw + 18.0, 26.0);
            let active = self.inspector_tab == tab;
            if active {
                cr.fill_rect(r.x + 6.0, y + tab_h - 2.0, r.w - 12.0, 2.0, theme.text_dim);
            }
            cr.draw_text_centered(
                &label,
                r.x + r.w * 0.5,
                r.y + r.h * 0.5,
                &theme.font_family,
                13.0,
                if active { theme.text } else { theme.text_muted },
                active,
            );
            self.push_hit(r, HitAction::SetInspectorTab(tab), CursorShape::Pointer);
            tx += r.w + 6.0;
        }

        // Close inspector button
        let close_r = Rect::new(w - 34.0, y + 5.0, 24.0, 24.0);
        cr.draw_text_centered("×", close_r.x + 12.0, close_r.y + 12.0, &theme.font_family, 15.0, theme.text_dim, false);
        self.push_hit(close_r, HitAction::ToggleInspector, CursorShape::Pointer);

        if self.inspector_tab == InspectorTab::Files && t.files.len() > 1 && t.files.iter().any(|f| !f.selected) {
            let (tw, _) = cr.measure_text(tr::select_all(), &theme.font_family, 12.0, false);
            let bw = (tw + 16.0).max(48.0);
            let sel_all_r = Rect::new(close_r.x - bw - 10.0, y + 6.0, bw, 22.0);
            if sel_all_r.contains(self.mouse_x, self.mouse_y) && self.modal.is_none() {
                cr.fill_rounded_rect(sel_all_r.x, sel_all_r.y, sel_all_r.w, sel_all_r.h, 5.0, theme.hover);
            }
            cr.draw_text_centered(
                tr::select_all(),
                sel_all_r.x + sel_all_r.w * 0.5,
                sel_all_r.y + sel_all_r.h * 0.5,
                &theme.font_family,
                12.0,
                theme.accent,
                false,
            );
            self.push_hit(sel_all_r, HitAction::SelectAllTorrentFiles(t.id), CursorShape::Pointer);
        }

        cr.fill_rect(0.0, y + tab_h, w, 1.0, theme.border_subtle);

        let body_y = y + tab_h + 6.0;
        let body_h = (h - tab_h - 10.0).max(0.0);

        cr.save();
        cr.clip_rect(0.0, body_y, w, body_h);

        match self.inspector_tab {
            InspectorTab::Overview => {
                let left_w = (w * 0.62).max(260.0);
                let rows = [
                    (tr::location(), t.output_folder.to_string_lossy().into_owned()),
                    (tr::info_hash(), t.info_hash.clone()),
                    (
                        tr::transfer(),
                        tr::transfer_value(
                            format_bytes(t.progress_bytes),
                            format_bytes(t.uploaded_bytes),
                            t.share_ratio(),
                        ),
                    ),
                    (
                        tr::peers(),
                        tr::peers_value(t.live_peers, t.seen_peers),
                    ),
                ];
                for (i, (k, v)) in rows.iter().enumerate() {
                    let ry = body_y + 6.0 + i as f64 * 28.0;
                    cr.draw_text(k, 18.0, ry, &theme.font_family, 13.0, theme.text_muted, false, Some(76.0));
                    cr.draw_text(
                        v,
                        98.0,
                        ry,
                        &theme.font_family,
                        13.0,
                        theme.text,
                        false,
                        Some((left_w - 112.0).max(100.0)),
                    );
                }

                // Speed sparkline on right
                let gx = left_w + 8.0;
                let gw = (w - gx - 16.0).max(80.0);
                let gh = (body_h - 16.0).clamp(60.0, 120.0);
                let gy = body_y + 6.0;
                cr.fill_rounded_rect(gx, gy, gw, gh, 8.0, theme.card);
                cr.stroke_rounded_rect(gx + 0.5, gy + 0.5, gw - 1.0, gh - 1.0, 8.0, 1.0, theme.border_subtle);
                cr.draw_text(tr::download_speed(), gx + 10.0, gy + 8.0, &theme.font_family, 11.5, theme.text_muted, false, None);
                if t.speed_history.len() >= 2 {
                    let max_v = t.speed_history.iter().copied().max().unwrap_or(1).max(1024) as f64;
                    let n = t.speed_history.len();
                    let pad = 10.0;
                    let plot_w = (gw - pad * 2.0).max(1.0);
                    let plot_h = (gh - 34.0).max(1.0);
                    cr.new_path();
                    for (i, &v) in t.speed_history.iter().enumerate() {
                        let px = gx + pad + (i as f64 / (n - 1) as f64) * plot_w;
                        let py = gy + gh - 8.0 - (v as f64 / max_v) * plot_h;
                        if i == 0 {
                            cr.move_to(px, py);
                        } else {
                            cr.line_to(px, py);
                        }
                    }
                    cr.set_color(theme.accent);
                    cr.set_line_width(2.0);
                    cr.set_round_caps();
                    cr.stroke();
                }
            }
            InspectorTab::Files => {
                if t.files.is_empty() {
                    cr.draw_text(tr::waiting_for_files(), 16.0, body_y + 12.0, &theme.font_family, 12.0, theme.text_muted, false, None);
                } else {
                    let sig = fast_files_sig(&t.files);
                    if self.inspector_tree_dirty
                        || self.inspector_tree_tid != Some(t.id)
                        || self.inspector_tree_sig != sig
                    {
                        let collapsed: HashSet<String> = self
                            .inspector_collapsed_dirs
                            .iter()
                            .filter(|(tid, _)| *tid == t.id)
                            .map(|(_, k)| k.clone())
                            .collect();
                        self.inspector_tree_rows = Arc::new(build_file_tree(
                            t.files.iter().map(|f| {
                                (f.index, f.path.as_str(), f.len, f.progress_bytes, f.selected)
                            }),
                            &collapsed,
                        ));
                        self.inspector_tree_tid = Some(t.id);
                        self.inspector_tree_sig = sig;
                        self.inspector_tree_dirty = false;
                    }
                    let rows = Arc::clone(&self.inspector_tree_rows);
                    let has_dirs = rows.iter().any(|r| matches!(r, FileTreeRow::Dir { .. }));
                    let row_h = 26.0;
                    let total_h = rows.len() as f64 * row_h;
                    let max_s = (total_h - body_h).max(0.0);
                    self.inspector_scroll = self.inspector_scroll.clamp(0.0, max_s);
                    let sb_pad = if max_s > 0.0 { 16.0 } else { 0.0 };
                    let first_idx = (self.inspector_scroll / row_h).floor().max(0.0) as usize;
                    let last_idx = ((self.inspector_scroll + body_h) / row_h).ceil().max(0.0) as usize;
                    let end_idx = last_idx.min(rows.len());
                    for (i, row) in rows[first_idx..end_idx].iter().enumerate() {
                        let i = first_idx + i;
                        let ry = body_y + i as f64 * row_h - self.inspector_scroll;
                        if ry + row_h < body_y || ry > body_y + body_h {
                            continue;
                        }
                        let row_rect = Rect::new(12.0, ry, w - 24.0 - sb_pad, row_h);
                        if row_rect.contains(self.mouse_x, self.mouse_y) {
                            cr.fill_rounded_rect(row_rect.x, row_rect.y, row_rect.w, row_rect.h, 5.0, theme.hover.with_alpha(110));
                        }
                        match row {
                            FileTreeRow::Dir {
                                key,
                                name,
                                depth,
                                collapsed: is_col,
                                check,
                                file_indices,
                                total_files,
                                selected_files,
                                total_bytes,
                                progress_bytes,
                            } => {
                                let base_x = 16.0 + *depth as f64 * 18.0;
                                draw_chevron(cr, base_x + 6.0, ry + row_h * 0.5, !*is_col, theme.text_muted);
                                let cb = Rect::new(base_x + 16.0, ry + 5.5, 15.0, 15.0);
                                draw_tristate_checkbox(cr, cb, *check, theme);
                                let folder_col = if *check != CheckState::Unchecked {
                                    theme.accent.with_alpha(200)
                                } else {
                                    theme.text_muted
                                };
                                draw_folder_icon(cr, cb.x + 27.0, ry + row_h * 0.5, 6.2, folder_col);
                                let pct = if *total_bytes == 0 {
                                    100.0
                                } else {
                                    (*progress_bytes as f64 / *total_bytes as f64 * 100.0).clamp(0.0, 100.0)
                                };
                                let right_text = tr::dir_progress(selected_files, total_files, tr::s(*total_files), format_bytes(*total_bytes), pct);
                                let (rw, _) = cr.measure_text(&right_text, &theme.font_family, 11.5, false);
                                let text_x = cb.x + 40.0;
                                cr.draw_text_vcentered(
                                    name,
                                    text_x,
                                    ry + row_h * 0.5,
                                    &theme.font_family,
                                    12.0,
                                    if *check != CheckState::Unchecked { theme.text } else { theme.text_muted },
                                    true,
                                    Some((row_rect.x + row_rect.w - text_x - rw - 14.0).max(60.0)),
                                );
                                cr.draw_text_vcentered(
                                    &right_text,
                                    row_rect.x + row_rect.w - rw - 6.0,
                                    ry + row_h * 0.5,
                                    &theme.font_family,
                                    11.5,
                                    theme.text_dim,
                                    false,
                                    None,
                                );
                                // Row click toggles expand/collapse; checkbox hit pushed after so it takes priority
                                self.push_hit(
                                    row_rect,
                                    HitAction::InspectorToggleDir {
                                        torrent_id: t.id,
                                        dir_key: key.clone(),
                                    },
                                    CursorShape::Pointer,
                                );
                                let cb_hit = Rect::new(cb.x - 2.0, ry, cb.w + 4.0, row_h);
                                self.push_hit(
                                    cb_hit,
                                    HitAction::ToggleDirFiles {
                                        torrent_id: t.id,
                                        file_indices: file_indices.clone(),
                                    },
                                    CursorShape::Pointer,
                                );
                            }
                            FileTreeRow::File {
                                index,
                                name,
                                depth,
                                selected,
                                len,
                                progress_bytes,
                            } => {
                                let indent_x = 16.0 + *depth as f64 * 18.0 + if has_dirs { 16.0 } else { 0.0 };
                                let cb = Rect::new(indent_x, ry + 5.5, 15.0, 15.0);
                                draw_tristate_checkbox(
                                    cr,
                                    cb,
                                    if *selected { CheckState::Checked } else { CheckState::Unchecked },
                                    theme,
                                );
                                let pct = if *len == 0 {
                                    100.0
                                } else {
                                    (*progress_bytes as f64 / *len as f64 * 100.0).clamp(0.0, 100.0)
                                };
                                let right_text = format!("{} ({:.0}%)", format_bytes(*len), pct);
                                let (rw, _) = cr.measure_text(&right_text, &theme.font_family, 11.5, false);
                                let text_x = cb.x + 22.0;
                                cr.draw_text_vcentered(
                                    name,
                                    text_x,
                                    ry + row_h * 0.5,
                                    &theme.font_family,
                                    12.0,
                                    if *selected { theme.text } else { theme.text_muted },
                                    false,
                                    Some((row_rect.x + row_rect.w - text_x - rw - 14.0).max(60.0)),
                                );
                                cr.draw_text_vcentered(
                                    &right_text,
                                    row_rect.x + row_rect.w - rw - 6.0,
                                    ry + row_h * 0.5,
                                    &theme.font_family,
                                    11.5,
                                    theme.text_dim,
                                    false,
                                    None,
                                );
                                self.push_hit(
                                    row_rect,
                                    HitAction::ToggleFile {
                                        torrent_id: t.id,
                                        file_index: *index,
                                    },
                                    CursorShape::Pointer,
                                );
                            }
                        }
                    }
                    if max_s > 0.0 {
                        let sb_x = w - 11.0;
                        let track_y = body_y + 2.0;
                        let track_h = body_h - 4.0;
                        let sb_hit = Rect::new(sb_x - 5.0, track_y, 16.0, track_h);
                        let active = matches!(self.scroll_drag, Some(ScrollTarget::InspectorFiles { .. }))
                            || sb_hit.contains(self.mouse_x, self.mouse_y);
                        draw_thin_scrollbar(cr, sb_x, track_y, track_h, self.inspector_scroll, total_h, active, theme);
                        self.push_hit(
                            sb_hit,
                            HitAction::StartScrollbarDrag(ScrollTarget::InspectorFiles {
                                track_y,
                                track_h,
                                max_s,
                            }),
                            CursorShape::Pointer,
                        );
                    }
                }
            }
            InspectorTab::Trackers => {
                if t.trackers.is_empty() {
                    cr.draw_text(tr::no_trackers(), 16.0, body_y + 12.0, &theme.font_family, 12.0, theme.text_muted, false, None);
                } else {
                    let row_h = 24.0;
                    for (i, tr) in t.trackers.iter().enumerate() {
                        let ry = body_y + i as f64 * row_h - self.inspector_scroll;
                        if ry + row_h < body_y || ry > body_y + body_h {
                            continue;
                        }
                        cr.draw_text(tr, 16.0, ry + 4.0, &theme.font_family, 12.0, theme.text_dim, false, Some(w - 32.0));
                    }
                }
            }
        }

        cr.restore();
    }

    fn draw_status_bar(
        &mut self,
        cr: &Context,
        w: f64,
        h: f64,
        theme: &Theme,
        cfg: &AppConfig,
        snap: &EngineSnapshot,
    ) {
        let y = h - STATUS_H;
        cr.fill_rect(0.0, y, w, STATUS_H, theme.header_bg);
        cr.fill_rect(0.0, y, w, 1.0, theme.border_subtle);

        if self.modal_t == 0.0
            && let Some(toast) = self.active_toast()
        {
            cr.save();
            cr.set_alpha(self.toast_alpha());
            cr.draw_text_vcentered(
                toast,
                18.0,
                y + STATUS_H * 0.5,
                &theme.font_family,
                12.5,
                theme.text,
                false,
                Some((w * 0.55).max(140.0)),
            );
            cr.restore();
        } else if !snap.torrents.is_empty() {
            let left_text = tr::task_count(snap.torrents.len(), tr::s(snap.torrents.len()));
            cr.draw_text_vcentered(
                &left_text,
                18.0,
                y + STATUS_H * 0.5,
                &theme.font_family,
                12.5,
                theme.text_muted,
                false,
                Some((w * 0.55).max(140.0)),
            );
        }

        // Right: global speeds; show clickable rate-limit badge ONLY when rate-limiting is actually active
        if !snap.torrents.is_empty() || cfg.alt_speed_enabled {
            let speed_text = format!(
                "↓ {}   ↑ {}",
                format_speed(snap.total_down_bps),
                format_speed(snap.total_up_bps)
            );
            let (sw, _) = cr.measure_text(&speed_text, &theme.font_family, 12.5, false);
            cr.draw_text_vcentered(
                &speed_text,
                w - sw - 18.0,
                y + STATUS_H * 0.5,
                &theme.font_family,
                12.5,
                theme.text_muted,
                false,
                None,
            );

            if cfg.alt_speed_enabled {
                let badge_label = tr::slow_mode_badge();
                let (tw, _) = cr.measure_text(badge_label, &theme.font_family, 12.0, true);
                let tr = Rect::new(w - sw - tw - 46.0, y + 5.0, tw + 16.0, 22.0);
                let hov = tr.contains(self.mouse_x, self.mouse_y) && self.modal.is_none();
                let bg = theme.warning.with_alpha(if hov { 65 } else { 42 });
                cr.fill_rounded_rect(tr.x, tr.y, tr.w, tr.h, 6.0, bg);
                cr.draw_text_centered(
                    badge_label,
                    tr.x + tr.w * 0.5,
                    tr.y + tr.h * 0.5,
                    &theme.font_family,
                    12.0,
                    theme.warning,
                    true,
                );
                self.push_hit(tr, HitAction::ToggleAltSpeed, CursorShape::Pointer);
            }
        }
    }

    fn draw_main_menu(
        &mut self,
        cr: &Context,
        w: f64,
        lift: f64,
        theme: &Theme,
        cfg: &AppConfig,
        snap: &EngineSnapshot,
        interactive: bool,
    ) {
        enum Entry {
            Item(&'static str, &'static str, HitAction, bool),
            Divider,
        }
        let mut entries: Vec<Entry> = Vec::with_capacity(10);
        entries.push(Entry::Item(tr::add_task(), "Ctrl+O", HitAction::OpenAdd, false));
        if !snap.torrents.is_empty() {
            entries.push(Entry::Item(tr::resume_all(), "", HitAction::MainMenuResumeAll, false));
            entries.push(Entry::Item(tr::pause_all(), "", HitAction::MainMenuPauseAll, false));
        }
        entries.push(Entry::Item(
            tr::slow_mode(),
            if cfg.alt_speed_enabled { "✓" } else { "" },
            HitAction::ToggleAltSpeed,
            false,
        ));
        entries.push(Entry::Divider);
        entries.push(Entry::Item(tr::settings(), "Ctrl+,", HitAction::OpenSettings, false));
        entries.push(Entry::Item(tr::shortcuts(), "F1", HitAction::OpenShortcuts, false));
        entries.push(Entry::Item(tr::about(), "", HitAction::OpenAbout, false));
        entries.push(Entry::Divider);
        entries.push(Entry::Item(tr::quit(), "Ctrl+Q", HitAction::QuitApp, true));

        let mw = 196.0;
        let item_h = 32.0;
        let div_h = 9.0;
        let body_h: f64 = entries
            .iter()
            .map(|e| match e {
                Entry::Item(..) => item_h,
                Entry::Divider => div_h,
            })
            .sum();
        let mh = body_h + 10.0;
        let mx = (w - mw - 12.0).max(8.0);
        let my = HEADER_H + 4.0 - lift;

        cr.shadow(mx, my, mw, mh, 10.0, 14.0, if theme.dark { 130 } else { 55 });
        cr.fill_rounded_rect(mx, my, mw, mh, 10.0, theme.surface);
        cr.stroke_rounded_rect(mx + 0.5, my + 0.5, mw - 1.0, mh - 1.0, 10.0, 1.0, theme.border);

        if interactive {
            self.push_hit(Rect::new(mx, my, mw, mh), HitAction::None, CursorShape::Default);
        }

        let mut cy = my + 5.0;
        for entry in entries {
            match entry {
                Entry::Divider => {
                    cr.fill_rect(mx + 10.0, cy + 4.0, mw - 20.0, 1.0, theme.border_subtle);
                    cy += div_h;
                }
                Entry::Item(label, right_hint, action, danger) => {
                    let r = Rect::new(mx + 5.0, cy, mw - 10.0, item_h);
                    let hov = interactive && r.contains(self.mouse_x, self.mouse_y);
                    if hov {
                        cr.fill_rounded_rect(
                            r.x,
                            r.y,
                            r.w,
                            r.h,
                            6.0,
                            if danger { theme.danger.with_alpha(38) } else { theme.hover },
                        );
                    }
                    cr.draw_text_vcentered(
                        label,
                        r.x + 11.0,
                        r.y + r.h * 0.5,
                        &theme.font_family,
                        13.0,
                        if danger { theme.danger } else { theme.text },
                        false,
                        None,
                    );
                    if !right_hint.is_empty() {
                        if right_hint == "✓" {
                            draw_checkmark(cr, r.x + r.w - 16.0, r.y + r.h * 0.5, 9.0, theme.accent);
                        } else {
                            let (hw, _) = cr.measure_text(right_hint, &theme.font_family, 11.5, false);
                            cr.draw_text_vcentered(
                                right_hint,
                                r.x + r.w - hw - 10.0,
                                r.y + r.h * 0.5,
                                &theme.font_family,
                                11.5,
                                theme.text_muted,
                                false,
                                None,
                            );
                        }
                    }
                    if interactive {
                        self.push_hit(r, action, CursorShape::Pointer);
                    }
                    cy += item_h;
                }
            }
        }
    }

    fn draw_context_menu(
        &mut self,
        cr: &Context,
        w: f64,
        h: f64,
        theme: &Theme,
        snap: &EngineSnapshot,
        menu: &ContextMenu,
        interactive: bool,
    ) {
        let Some(t) = snap.torrents.iter().find(|x| x.id == menu.torrent_id) else {
            return;
        };
        let items = [
            (if t.phase == TorrentPhase::Paused { tr::menu_resume() } else { tr::menu_pause() }, false),
            (tr::menu_open_folder(), false),
            (tr::menu_copy_magnet(), false),
            (tr::menu_choose_files(), false),
            (tr::menu_remove(), true),
        ];
        let mw = 176.0;
        let item_h = 32.0;
        let mh = items.len() as f64 * item_h + 10.0;
        let mx = menu.x.min(w - mw - 8.0).max(8.0);
        let my = menu.y.min(h - mh - 8.0).max(8.0);

        cr.shadow(mx, my, mw, mh, 10.0, 14.0, if theme.dark { 120 } else { 55 });
        cr.fill_rounded_rect(mx, my, mw, mh, 10.0, theme.surface);
        cr.stroke_rounded_rect(mx + 0.5, my + 0.5, mw - 1.0, mh - 1.0, 10.0, 1.0, theme.border);

        for (i, (label, danger)) in items.iter().enumerate() {
            let r = Rect::new(mx + 5.0, my + 5.0 + i as f64 * item_h, mw - 10.0, item_h);
            let hov = r.contains(self.mouse_x, self.mouse_y);
            if hov {
                cr.fill_rounded_rect(
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    6.0,
                    if *danger { theme.danger.with_alpha(40) } else { theme.hover },
                );
            }
            cr.draw_text_vcentered(
                label,
                r.x + 10.0,
                r.y + r.h * 0.5,
                &theme.font_family,
                12.5,
                if *danger { theme.danger } else { theme.text },
                false,
                None,
            );
            if interactive {
                self.push_hit(
                    r,
                    HitAction::ContextAction {
                        torrent_id: menu.torrent_id,
                        idx: i,
                    },
                    CursorShape::Pointer,
                );
            }
        }
    }

    fn draw_modal(
        &mut self,
        cr: &Context,
        w: f64,
        h: f64,
        lift: f64,
        theme: &Theme,
        modal: &Modal,
        interactive: bool,
    ) {
        // Dim backdrop
        cr.fill_rect(0.0, 0.0, w, h, Rgba(0, 0, 0, if theme.dark { 130 } else { 85 }));
        // Clicking outside modal cancels it
        if interactive {
            self.push_hit(Rect::new(0.0, 0.0, w, h), HitAction::ModalCancel, CursorShape::Default);
        }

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
                let mw = 580.0_f64.min(w - 32.0);
                let has_files = !files.is_empty();
                let has_dirs = *total_dir_count > 0;
                let file_row_h = 26.0;
                let visible_rows = tree_rows.len().min(8);
                let preview_block_h = if has_files {
                    32.0 + (visible_rows as f64 * file_row_h) + 8.0
                } else if *preview_loading || preview_error.is_some() {
                    40.0
                } else {
                    0.0
                };
                let mh = 246.0 + if preview_block_h > 0.0 { preview_block_h + 14.0 } else { 0.0 };
                let mx = (w - mw) * 0.5;
                let my = (h - mh) * 0.5 + lift;
                self.draw_modal_shell(cr, mx, my, mw, mh, tr::add_task(), theme);

                // Field 0: Magnet / torrent file
                cr.draw_text(tr::target_label(), mx + 20.0, my + 54.0, &theme.font_family, 12.5, theme.text_dim, false, None);
                let inp0 = Rect::new(mx + 20.0, my + 76.0, mw - 164.0, 34.0);
                self.draw_input_box(cr, inp0, target, tr::target_hint(), *focus == 0, theme);
                self.push_hit(inp0, HitAction::ModalFocus(0), CursorShape::Text);

                let paste_r = Rect::new(inp0.x + inp0.w + 8.0, inp0.y, 56.0, 34.0);
                self.draw_button(cr, paste_r, tr::paste(), false, false, theme);
                self.push_hit(paste_r, HitAction::ModalPasteTarget, CursorShape::Pointer);

                let pick_r = Rect::new(paste_r.x + paste_r.w + 6.0, inp0.y, 54.0, 34.0);
                self.draw_button(cr, pick_r, tr::file(), false, false, theme);
                self.push_hit(pick_r, HitAction::ModalBrowseFile, CursorShape::Pointer);

                let mut cur_y = my + 124.0;
                if has_files {
                    let box_r = Rect::new(mx + 20.0, cur_y, mw - 40.0, preview_block_h);
                    cr.fill_rounded_rect(box_r.x, box_r.y, box_r.w, box_r.h, 8.0, theme.input_bg);
                    cr.stroke_rounded_rect(box_r.x + 0.5, box_r.y + 0.5, box_r.w - 1.0, box_r.h - 1.0, 8.0, 1.0, theme.border_subtle);

                    let sel_count = files.iter().filter(|f| f.selected).count();
                    let sel_bytes: u64 = files.iter().filter(|f| f.selected).map(|f| f.len).sum();
                    let summary = if let Some(name) = preview_name {
                        tr::selected_of(name, sel_count, files.len(), format_bytes(sel_bytes))
                    } else {
                        tr::selected_files(sel_count, files.len(), tr::s(files.len()), format_bytes(sel_bytes))
                    };
                    let all_selected = sel_count == files.len();
                    let toggle_lbl = if all_selected { tr::select_none() } else { tr::select_all() };
                    let label_w = |label: &str| cr.measure_text(label, &theme.font_family, 11.5, false).0 + 14.0;
                    let toggle_w = label_w(toggle_lbl).max(if all_selected { 50.0 } else { 38.0 });
                    let toggle_r = Rect::new(box_r.x + box_r.w - toggle_w - 8.0, box_r.y + 5.0, toggle_w, 22.0);
                    let mut hdr_btns: Vec<(Rect, &str, HitAction)> = vec![
                        (toggle_r, toggle_lbl, HitAction::ModalPreviewToggleSelectAll),
                    ];
                    if has_dirs {
                        let col_lbl = if collapsed_dirs.len() >= *total_dir_count { tr::expand() } else { tr::collapse() };
                        let col_w = label_w(col_lbl).max(40.0);
                        let col_r = Rect::new(toggle_r.x - col_w - 4.0, box_r.y + 5.0, col_w, 22.0);
                        hdr_btns.push((col_r, col_lbl, HitAction::ModalPreviewToggleCollapseAll));
                    }
                    let summary_end = hdr_btns.last().map_or(toggle_r.x, |b| b.0.x) - 4.0;
                    cr.draw_text_vcentered(
                        &summary,
                        box_r.x + 10.0,
                        box_r.y + 16.0,
                        &theme.font_family,
                        12.0,
                        theme.text_dim,
                        false,
                        Some(summary_end - box_r.x - 10.0),
                    );
                    for (r, lbl, act) in hdr_btns {
                        if interactive && r.contains(self.mouse_x, self.mouse_y) {
                            cr.fill_rounded_rect(r.x, r.y, r.w, r.h, 5.0, theme.hover);
                        }
                        cr.draw_text_centered(lbl, r.x + r.w * 0.5, r.y + r.h * 0.5, &theme.font_family, 11.5, theme.accent, false);
                        if interactive {
                            self.push_hit(r, act, CursorShape::Pointer);
                        }
                    }

                    cr.fill_rect(box_r.x + 1.0, box_r.y + 31.0, box_r.w - 2.0, 1.0, theme.border_subtle);

                    let list_top = box_r.y + 34.0;
                    let list_h = box_r.h - 38.0;
                    let total_h = tree_rows.len() as f64 * file_row_h;
                    let max_s = (total_h - list_h).max(0.0);
                    let scroll = file_scroll.clamp(0.0, max_s);
                    let sb_pad = if max_s > 0.0 { 16.0 } else { 0.0 };

                    cr.save();
                    cr.clip_rect(box_r.x + 2.0, list_top, box_r.w - 4.0, list_h);
                    let first_idx = (scroll / file_row_h).floor().max(0.0) as usize;
                    let last_idx = ((scroll + list_h) / file_row_h).ceil().max(0.0) as usize;
                    let end_idx = last_idx.min(tree_rows.len());
                    for (i, row) in tree_rows[first_idx..end_idx].iter().enumerate() {
                        let i = first_idx + i;
                        let ry = list_top + i as f64 * file_row_h - scroll;
                        if ry + file_row_h < list_top || ry > list_top + list_h {
                            continue;
                        }
                        let row_r = Rect::new(box_r.x + 6.0, ry, box_r.w - 12.0 - sb_pad, file_row_h);
                        if interactive && row_r.contains(self.mouse_x, self.mouse_y) {
                            cr.fill_rounded_rect(row_r.x, row_r.y, row_r.w, row_r.h, 5.0, theme.hover.with_alpha(120));
                        }
                        match row {
                            FileTreeRow::Dir {
                                key,
                                name,
                                depth,
                                collapsed: is_col,
                                check,
                                file_indices,
                                total_files,
                                selected_files,
                                total_bytes,
                                ..
                            } => {
                                let base_x = row_r.x + 4.0 + *depth as f64 * 18.0;
                                draw_chevron(cr, base_x + 6.0, ry + file_row_h * 0.5, !*is_col, theme.text_muted);
                                let cb = Rect::new(base_x + 16.0, ry + 5.5, 15.0, 15.0);
                                draw_tristate_checkbox(cr, cb, *check, theme);
                                let folder_col = if *check != CheckState::Unchecked {
                                    theme.accent.with_alpha(200)
                                } else {
                                    theme.text_muted
                                };
                                draw_folder_icon(cr, cb.x + 27.0, ry + file_row_h * 0.5, 6.2, folder_col);
                                let sz = if *selected_files == *total_files {
                                    tr::dir_items(total_files, tr::s(*total_files), format_bytes(*total_bytes))
                                } else {
                                    tr::dir_items_of(selected_files, total_files, tr::s(*total_files), format_bytes(*total_bytes))
                                };
                                let (sw, _) = cr.measure_text(&sz, &theme.font_family, 11.5, false);
                                let text_x = cb.x + 40.0;
                                cr.draw_text_vcentered(
                                    name,
                                    text_x,
                                    ry + file_row_h * 0.5,
                                    &theme.font_family,
                                    12.0,
                                    if *check != CheckState::Unchecked { theme.text } else { theme.text_muted },
                                    true,
                                    Some((row_r.x + row_r.w - text_x - sw - 12.0).max(60.0)),
                                );
                                cr.draw_text_vcentered(
                                    &sz,
                                    row_r.x + row_r.w - sw - 6.0,
                                    ry + file_row_h * 0.5,
                                    &theme.font_family,
                                    11.5,
                                    theme.text_muted,
                                    false,
                                    None,
                                );
                                if interactive {
                                    self.push_hit(row_r, HitAction::ModalToggleDirCollapse(key.clone()), CursorShape::Pointer);
                                    let cb_hit = Rect::new(cb.x - 2.0, ry, cb.w + 4.0, file_row_h);
                                    self.push_hit(cb_hit, HitAction::ModalTogglePreviewDir(file_indices.clone()), CursorShape::Pointer);
                                }
                            }
                            FileTreeRow::File {
                                index,
                                name,
                                depth,
                                selected,
                                len,
                                ..
                            } => {
                                let indent_x = row_r.x + 4.0 + *depth as f64 * 18.0 + if has_dirs { 16.0 } else { 0.0 };
                                let cb = Rect::new(indent_x, ry + 5.5, 15.0, 15.0);
                                draw_tristate_checkbox(
                                    cr,
                                    cb,
                                    if *selected { CheckState::Checked } else { CheckState::Unchecked },
                                    theme,
                                );
                                let sz = format_bytes(*len);
                                let (sw, _) = cr.measure_text(&sz, &theme.font_family, 11.5, false);
                                let text_x = cb.x + 22.0;
                                cr.draw_text_vcentered(
                                    name,
                                    text_x,
                                    ry + file_row_h * 0.5,
                                    &theme.font_family,
                                    12.0,
                                    if *selected { theme.text } else { theme.text_muted },
                                    false,
                                    Some((row_r.x + row_r.w - text_x - sw - 12.0).max(60.0)),
                                );
                                cr.draw_text_vcentered(
                                    &sz,
                                    row_r.x + row_r.w - sw - 6.0,
                                    ry + file_row_h * 0.5,
                                    &theme.font_family,
                                    11.5,
                                    theme.text_muted,
                                    false,
                                    None,
                                );
                                if interactive {
                                    self.push_hit(row_r, HitAction::ModalTogglePreviewFile(*index), CursorShape::Pointer);
                                }
                            }
                        }
                    }
                    if max_s > 0.0 {
                        let sb_x = box_r.x + box_r.w - 11.0;
                        let track_y = list_top + 2.0;
                        let track_h = list_h - 4.0;
                        let sb_hit = Rect::new(sb_x - 5.0, track_y, 16.0, track_h);
                        let active = matches!(self.scroll_drag, Some(ScrollTarget::AddPreview { .. }))
                            || (interactive && sb_hit.contains(self.mouse_x, self.mouse_y));
                        draw_thin_scrollbar(cr, sb_x, track_y, track_h, scroll, total_h, active, theme);
                        if interactive {
                            self.push_hit(
                                sb_hit,
                                HitAction::StartScrollbarDrag(ScrollTarget::AddPreview {
                                    track_y,
                                    track_h,
                                    max_s,
                                }),
                                CursorShape::Pointer,
                            );
                        }
                    }
                    cr.restore();
                    cur_y += preview_block_h + 14.0;
                } else if *preview_loading {
                    let box_r = Rect::new(mx + 20.0, cur_y, mw - 40.0, preview_block_h);
                    cr.fill_rounded_rect(box_r.x, box_r.y, box_r.w, box_r.h, 8.0, theme.input_bg);
                    cr.draw_text_vcentered(
                        tr::reading_torrent(),
                        box_r.x + 12.0,
                        box_r.y + box_r.h * 0.5,
                        &theme.font_family,
                        12.0,
                        theme.text_muted,
                        false,
                        Some(box_r.w - 24.0),
                    );
                    cur_y += preview_block_h + 14.0;
                } else if let Some(err) = preview_error {
                    let box_r = Rect::new(mx + 20.0, cur_y, mw - 40.0, preview_block_h);
                    cr.fill_rounded_rect(box_r.x, box_r.y, box_r.w, box_r.h, 8.0, theme.danger.with_alpha(28));
                    cr.draw_text_vcentered(
                        err,
                        box_r.x + 12.0,
                        box_r.y + box_r.h * 0.5,
                        &theme.font_family,
                        12.0,
                        theme.danger,
                        false,
                        Some(box_r.w - 24.0),
                    );
                    cur_y += preview_block_h + 14.0;
                }

                // Field 1: Save directory
                cr.draw_text(tr::save_to(), mx + 20.0, cur_y, &theme.font_family, 12.5, theme.text_dim, false, None);
                let inp1 = Rect::new(mx + 20.0, cur_y + 22.0, mw - 104.0, 34.0);
                self.draw_input_box(cr, inp1, save_dir, "~/Downloads", *focus == 1, theme);
                self.push_hit(inp1, HitAction::ModalFocus(1), CursorShape::Text);

                let dir_r = Rect::new(inp1.x + inp1.w + 8.0, inp1.y, 56.0, 34.0);
                self.draw_button(cr, dir_r, tr::browse(), false, false, theme);
                self.push_hit(dir_r, HitAction::ModalBrowseDir, CursorShape::Pointer);

                // Bottom buttons
                let has_error = preview_error.is_some();
                let ok_label = if *preview_loading {
                    tr::download_now()
                } else if has_error {
                    tr::cannot_read()
                } else if files.is_empty() {
                    tr::show_files()
                } else {
                    tr::start_download()
                };
                let ok_r = Rect::new(mx + mw - 108.0, my + mh - 48.0, 88.0, 34.0);
                let cancel_r = Rect::new(ok_r.x - 84.0, ok_r.y, 76.0, 34.0);
                self.draw_button(cr, cancel_r, tr::cancel(), false, false, theme);
                self.push_hit(cancel_r, HitAction::ModalCancel, CursorShape::Pointer);
                if has_error {
                    cr.fill_rounded_rect(ok_r.x, ok_r.y, ok_r.w, ok_r.h, 7.0, theme.card);
                    cr.stroke_rounded_rect(ok_r.x + 0.5, ok_r.y + 0.5, ok_r.w - 1.0, ok_r.h - 1.0, 7.0, 1.0, theme.border_subtle);
                    cr.draw_text_centered(ok_label, ok_r.x + ok_r.w * 0.5, ok_r.y + ok_r.h * 0.5, &theme.font_family, 13.0, theme.text_muted, false);
                } else {
                    self.draw_button(cr, ok_r, ok_label, true, false, theme);
                    self.push_hit(ok_r, HitAction::ModalConfirm, CursorShape::Pointer);
                }
            }
            Modal::Delete {
                name,
                delete_files,
                ..
            } => {
                let mw = 440.0_f64.min(w - 32.0);
                let mh = 196.0;
                let mx = (w - mw) * 0.5;
                let my = (h - mh) * 0.5 + lift;
                self.draw_modal_shell(cr, mx, my, mw, mh, tr::remove_task(), theme);

                cr.draw_text(
                    name,
                    mx + 20.0,
                    my + 58.0,
                    &theme.font_family,
                    13.0,
                    theme.text,
                    true,
                    Some(mw - 40.0),
                );
                let cb_r = Rect::new(mx + 20.0, my + 94.0, mw - 40.0, 26.0);
                self.draw_checkbox(cr, cb_r.x, cb_r.y + 5.0, *delete_files, tr::delete_files_too(), theme);
                self.push_hit(cb_r, HitAction::ModalToggleBool, CursorShape::Pointer);

                let ok_r = Rect::new(mx + mw - 96.0, my + mh - 48.0, 76.0, 34.0);
                let cancel_r = Rect::new(ok_r.x - 84.0, ok_r.y, 76.0, 34.0);
                self.draw_button(cr, cancel_r, tr::cancel(), false, false, theme);
                self.draw_button(
                    cr,
                    ok_r,
                    if *delete_files { tr::delete() } else { tr::remove() },
                    !*delete_files,
                    *delete_files,
                    theme,
                );
                self.push_hit(cancel_r, HitAction::ModalCancel, CursorShape::Pointer);
                self.push_hit(ok_r, HitAction::ModalConfirm, CursorShape::Pointer);
            }
            Modal::CloseConfirm { remember } => {
                let mw = 450.0_f64.min(w - 32.0);
                let mh = 196.0;
                let mx = (w - mw) * 0.5;
                let my = (h - mh) * 0.5 + lift;
                self.draw_modal_shell(cr, mx, my, mw, mh, tr::still_running(), theme);

                cr.draw_text(
                    tr::still_running_hint(),
                    mx + 20.0,
                    my + 58.0,
                    &theme.font_family,
                    13.0,
                    theme.text_dim,
                    false,
                    Some(mw - 40.0),
                );
                let cb_r = Rect::new(mx + 20.0, my + 96.0, 180.0, 24.0);
                self.draw_checkbox(cr, cb_r.x, cb_r.y + 4.0, *remember, tr::remember_choice(), theme);
                self.push_hit(cb_r, HitAction::ModalToggleBool, CursorShape::Pointer);

                let (tw, _) = cr.measure_text(tr::minimize_to_tray(), &theme.font_family, 12.5, true);
                let tray_w = (tw + 28.0).max(112.0);
                let tray_r = Rect::new(mx + mw - tray_w - 20.0, my + mh - 48.0, tray_w, 34.0);
                let quit_r = Rect::new(tray_r.x - 84.0, tray_r.y, 76.0, 34.0);
                let cancel_r = Rect::new(quit_r.x - 76.0, tray_r.y, 68.0, 34.0);
                self.draw_button(cr, cancel_r, tr::cancel(), false, false, theme);
                self.draw_button(cr, quit_r, tr::quit(), false, true, theme);
                self.draw_button(cr, tray_r, tr::minimize_to_tray(), true, false, theme);
                self.push_hit(cancel_r, HitAction::ModalCancel, CursorShape::Pointer);
                self.push_hit(quit_r, HitAction::ModalSecondary, CursorShape::Pointer);
                self.push_hit(tray_r, HitAction::ModalConfirm, CursorShape::Pointer);
            }
            Modal::Settings {
                download_dir,
                down_limit,
                up_limit,
                alt_down_limit,
                alt_up_limit,
                close_action,
                focus,
            } => {
                let mw = 520.0_f64.min(w - 32.0);
                let mh = 376.0;
                let mx = (w - mw) * 0.5;
                let my = (h - mh) * 0.5 + lift;
                self.draw_modal_shell(cr, mx, my, mw, mh, tr::settings(), theme);

                cr.draw_text(tr::default_dir(), mx + 20.0, my + 54.0, &theme.font_family, 12.5, theme.text_dim, false, None);
                let inp0 = Rect::new(mx + 20.0, my + 74.0, mw - 104.0, 32.0);
                self.draw_input_box(cr, inp0, download_dir, "~/Downloads", *focus == 0, theme);
                self.push_hit(inp0, HitAction::ModalFocus(0), CursorShape::Text);

                let dir_r = Rect::new(inp0.x + inp0.w + 8.0, inp0.y, 56.0, 32.0);
                self.draw_button(cr, dir_r, tr::browse(), false, false, theme);
                self.push_hit(dir_r, HitAction::ModalBrowseDir, CursorShape::Pointer);

                let half_w = (mw - 52.0) * 0.5;
                cr.draw_text(tr::download_limit(), mx + 20.0, my + 120.0, &theme.font_family, 12.5, theme.text_dim, false, None);
                let inp1 = Rect::new(mx + 20.0, my + 140.0, half_w, 32.0);
                self.draw_input_box(cr, inp1, down_limit, "0", *focus == 1, theme);
                self.push_hit(inp1, HitAction::ModalFocus(1), CursorShape::Text);

                cr.draw_text(tr::upload_limit(), mx + 32.0 + half_w, my + 120.0, &theme.font_family, 12.5, theme.text_dim, false, None);
                let inp2 = Rect::new(mx + 32.0 + half_w, my + 140.0, half_w, 32.0);
                self.draw_input_box(cr, inp2, up_limit, "0", *focus == 2, theme);
                self.push_hit(inp2, HitAction::ModalFocus(2), CursorShape::Text);

                cr.draw_text(tr::slow_download(), mx + 20.0, my + 186.0, &theme.font_family, 12.5, theme.text_dim, false, None);
                let inp3 = Rect::new(mx + 20.0, my + 206.0, half_w, 32.0);
                self.draw_input_box(cr, inp3, alt_down_limit, "512", *focus == 3, theme);
                self.push_hit(inp3, HitAction::ModalFocus(3), CursorShape::Text);

                cr.draw_text(tr::slow_upload(), mx + 32.0 + half_w, my + 186.0, &theme.font_family, 12.5, theme.text_dim, false, None);
                let inp4 = Rect::new(mx + 32.0 + half_w, my + 206.0, half_w, 32.0);
                self.draw_input_box(cr, inp4, alt_up_limit, "128", *focus == 4, theme);
                self.push_hit(inp4, HitAction::ModalFocus(4), CursorShape::Text);

                // Close behavior selector
                cr.draw_text(tr::on_close(), mx + 20.0, my + 252.0, &theme.font_family, 12.5, theme.text_dim, false, None);
                let opts = [
                    (CloseAction::Ask, tr::ask_every_time()),
                    (CloseAction::MinimizeToTray, tr::minimize_to_tray()),
                    (CloseAction::Quit, tr::quit_directly()),
                ];
                let seg_w = (mw - 56.0) / 3.0;
                for (i, (act, label)) in opts.iter().enumerate() {
                    let r = Rect::new(mx + 20.0 + i as f64 * (seg_w + 8.0), my + 274.0, seg_w, 32.0);
                    let active = *close_action == *act;
                    cr.fill_rounded_rect(r.x, r.y, r.w, r.h, 7.0, if active { theme.active_bg } else { theme.card });
                    cr.stroke_rounded_rect(
                        r.x + 0.5,
                        r.y + 0.5,
                        r.w - 1.0,
                        r.h - 1.0,
                        7.0,
                        1.0,
                        if active { theme.accent } else { theme.border_subtle },
                    );
                    cr.draw_text_centered(
                        label,
                        r.x + r.w * 0.5,
                        r.y + r.h * 0.5,
                        &theme.font_family,
                        12.0,
                        if active { theme.accent } else { theme.text_dim },
                        active,
                    );
                    self.push_hit(r, HitAction::ModalSetCloseAction(*act), CursorShape::Pointer);
                }

                let ok_r = Rect::new(mx + mw - 96.0, my + mh - 48.0, 76.0, 34.0);
                let cancel_r = Rect::new(ok_r.x - 84.0, ok_r.y, 76.0, 34.0);
                self.draw_button(cr, cancel_r, tr::cancel(), false, false, theme);
                self.draw_button(cr, ok_r, tr::save(), true, false, theme);
                self.push_hit(cancel_r, HitAction::ModalCancel, CursorShape::Pointer);
                self.push_hit(ok_r, HitAction::ModalConfirm, CursorShape::Pointer);
            }
            Modal::Shortcuts => {
                let mw = 420.0_f64.min(w - 32.0);
                let rows = [
                    ("Ctrl + O", tr::add_task()),
                    ("Ctrl + V", tr::key_paste()),
                    ("/", tr::key_search()),
                    ("Space", tr::key_pause()),
                    ("I", tr::key_details()),
                    ("Delete", tr::key_remove()),
                    ("Ctrl + ,", tr::key_settings()),
                    ("F1", tr::key_shortcuts()),
                    ("Esc", tr::key_escape()),
                    ("Ctrl + Q", tr::quit()),
                ];
                let row_h = 28.0;
                let mh = 114.0 + rows.len() as f64 * row_h;
                let mx = (w - mw) * 0.5;
                let my = (h - mh) * 0.5 + lift;
                self.draw_modal_shell(cr, mx, my, mw, mh, tr::shortcuts(), theme);

                for (i, (key, desc)) in rows.iter().enumerate() {
                    let cy = my + 66.0 + i as f64 * row_h;
                    cr.draw_text_vcentered(desc, mx + 20.0, cy, &theme.font_family, 13.0, theme.text, false, None);
                    let (kw, _) = cr.measure_text(key, &theme.font_family, 12.0, false);
                    let kr = Rect::new(mx + mw - kw - 36.0, cy - 11.0, kw + 16.0, 22.0);
                    cr.fill_rounded_rect(kr.x, kr.y, kr.w, kr.h, 5.0, theme.card);
                    cr.stroke_rounded_rect(kr.x + 0.5, kr.y + 0.5, kr.w - 1.0, kr.h - 1.0, 5.0, 1.0, theme.border_subtle);
                    cr.draw_text_centered(key, kr.x + kr.w * 0.5, kr.y + kr.h * 0.5, &theme.font_family, 12.0, theme.text_dim, false);
                }

                let close_r = Rect::new(mx + mw - 96.0, my + mh - 48.0, 76.0, 34.0);
                self.draw_button(cr, close_r, tr::close(), false, false, theme);
                self.push_hit(close_r, HitAction::ModalCancel, CursorShape::Pointer);
            }
            Modal::About => {
                let mw = 380.0_f64.min(w - 32.0);
                let mh = 236.0;
                let mx = (w - mw) * 0.5;
                let my = (h - mh) * 0.5 + lift;
                self.draw_modal_shell(cr, mx, my, mw, mh, tr::about(), theme);

                let cx = mx + mw * 0.5;
                cr.fill_rounded_rect(cx - 24.0, my + 56.0, 48.0, 48.0, 12.0, theme.card);
                cr.stroke_rounded_rect(cx - 23.5, my + 56.5, 47.0, 47.0, 12.0, 1.0, theme.border_subtle);
                draw_down_arrow(cr, cx, my + 80.0, 11.0, theme.accent);

                let ver = format!("{}  {}", tr::app_name(), env!("CARGO_PKG_VERSION"));
                cr.draw_text_centered(&ver, cx, my + 124.0, &theme.font_family, 14.5, theme.text, true);
                cr.draw_text_centered(
                    tr::tagline(),
                    cx,
                    my + 148.0,
                    &theme.font_family,
                    12.5,
                    theme.text_dim,
                    false,
                );
                cr.draw_text_centered(
                    tr::license_line(),
                    cx,
                    my + 170.0,
                    &theme.font_family,
                    12.0,
                    theme.text_muted,
                    false,
                );

                let close_r = Rect::new(mx + mw - 96.0, my + mh - 48.0, 76.0, 34.0);
                self.draw_button(cr, close_r, tr::close(), false, false, theme);
                self.push_hit(close_r, HitAction::ModalCancel, CursorShape::Pointer);
            }
        }
    }

    fn draw_modal_shell(&mut self, cr: &Context, x: f64, y: f64, w: f64, h: f64, title: &str, theme: &Theme) {
        cr.shadow(x, y, w, h, 14.0, 22.0, if theme.dark { 160 } else { 70 });
        cr.fill_rounded_rect(x, y, w, h, 14.0, theme.surface);
        cr.stroke_rounded_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 14.0, 1.0, theme.border);
        cr.draw_text(title, x + 20.0, y + 18.0, &theme.font_family, 15.0, theme.text, true, Some(w - 40.0));
        // Swallow clicks inside modal body
        self.push_hit(Rect::new(x, y, w, h), HitAction::None, CursorShape::Default);
    }

    fn draw_input_box(
        &self,
        cr: &Context,
        r: Rect,
        field: &TextField,
        placeholder: &str,
        focused: bool,
        theme: &Theme,
    ) {
        cr.fill_rounded_rect(r.x, r.y, r.w, r.h, 7.0, theme.input_bg);
        cr.stroke_rounded_rect(
            r.x + 0.5,
            r.y + 0.5,
            r.w - 1.0,
            r.h - 1.0,
            7.0,
            if focused { 1.5 } else { 1.0 },
            if focused { theme.accent } else { theme.border },
        );
        let text = field.display_text();
        if text.is_empty() {
            if !focused {
                cr.draw_text_vcentered(
                    placeholder,
                    r.x + 10.0,
                    r.y + r.h * 0.5,
                    &theme.font_family,
                    13.0,
                    theme.text_muted,
                    false,
                    Some(r.w - 20.0),
                );
            }
        } else {
            if focused && field.selected_all {
                let (tw, _) = cr.measure_text(&text, &theme.font_family, 13.0, false);
                let sel_w = tw.min(r.w - 20.0);
                cr.fill_rounded_rect(
                    r.x + 8.0,
                    r.y + 6.0,
                    sel_w + 4.0,
                    r.h - 12.0,
                    3.0,
                    theme.accent.with_alpha(72),
                );
            }
            cr.draw_text_vcentered(
                &text,
                r.x + 10.0,
                r.y + r.h * 0.5,
                &theme.font_family,
                13.0,
                theme.text,
                false,
                Some(r.w - 20.0),
            );
        }
        if focused && !field.selected_all {
            let (tw, _) = if text.is_empty() {
                (0.0, 0.0)
            } else {
                cr.measure_text(&text, &theme.font_family, 13.0, false)
            };
            let caret_x = (r.x + 10.0 + tw + 1.0).min(r.x + r.w - 9.0);
            let caret_h = 15.0;
            cr.fill_rect(caret_x, r.y + (r.h - caret_h) * 0.5, 1.5, caret_h, theme.accent);
        }
    }

    fn draw_checkbox(&self, cr: &Context, x: f64, y: f64, checked: bool, label: &str, theme: &Theme) {
        if checked {
            cr.fill_rounded_rect(x, y, 16.0, 16.0, 4.0, theme.accent);
            draw_checkmark(cr, x + 8.0, y + 8.0, 8.5, theme.accent_fg);
        } else {
            cr.stroke_rounded_rect(x + 0.5, y + 0.5, 15.0, 15.0, 4.0, 1.3, theme.text_muted);
        }
        cr.draw_text_vcentered(label, x + 24.0, y + 8.0, &theme.font_family, 13.0, theme.text, false, None);
    }

    fn draw_button(&self, cr: &Context, r: Rect, label: &str, primary: bool, danger: bool, theme: &Theme) {
        let hov = r.contains(self.mouse_x, self.mouse_y);
        let (bg, fg) = if danger {
            (
                if hov { blend(theme.danger, Rgba::rgb(255, 255, 255), 0.12) } else { theme.danger },
                Rgba::rgb(255, 255, 255),
            )
        } else if primary {
            (
                if hov { blend(theme.accent, theme.accent_fg, 0.12) } else { theme.accent },
                theme.accent_fg,
            )
        } else {
            (if hov { theme.hover } else { theme.card }, theme.text)
        };
        cr.fill_rounded_rect(r.x, r.y, r.w, r.h, 8.0, bg);
        if !primary && !danger {
            cr.stroke_rounded_rect(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0, 8.0, 1.0, theme.border_subtle);
        }
        cr.draw_text_centered(
            label,
            r.x + r.w * 0.5,
            r.y + r.h * 0.5,
            &theme.font_family,
            12.5,
            fg,
            primary || danger,
        );
    }
}

fn draw_down_arrow(cr: &Context, cx: f64, cy: f64, r: f64, col: Rgba) {
    cr.save();
    cr.set_color(col);
    cr.set_line_width(2.0);
    cr.set_round_caps();
    cr.new_path();
    cr.move_to(cx, cy - r);
    cr.line_to(cx, cy + r);
    cr.move_to(cx - r * 0.7, cy + r * 0.3);
    cr.line_to(cx, cy + r);
    cr.line_to(cx + r * 0.7, cy + r * 0.3);
    cr.stroke();
    cr.restore();
}

fn draw_pause_icon(cr: &Context, cx: f64, cy: f64, r: f64, col: Rgba) {
    cr.fill_rounded_rect(cx - r * 0.85, cy - r, r * 0.55, r * 2.0, 1.5, col);
    cr.fill_rounded_rect(cx + r * 0.3, cy - r, r * 0.55, r * 2.0, 1.5, col);
}

fn blend(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let f = |x: u8, y: u8| ((x as f32) * (1.0 - t) + (y as f32) * t).round().clamp(0.0, 255.0) as u8;
    Rgba(f(a.0, b.0), f(a.1, b.1), f(a.2, b.2), a.3)
}


fn draw_play_icon(cr: &Context, cx: f64, cy: f64, r: f64, col: Rgba) {
    cr.save();
    cr.set_color(col);
    cr.new_path();
    cr.move_to(cx - r * 0.65, cy - r * 0.9);
    cr.line_to(cx + r * 0.95, cy);
    cr.line_to(cx - r * 0.65, cy + r * 0.9);
    cr.close_path();
    cr.fill();
    cr.restore();
}

fn draw_info_icon(cr: &Context, cx: f64, cy: f64, r: f64, col: Rgba) {
    cr.save();
    cr.set_color(col);
    cr.set_line_width(1.4);
    cr.new_path();
    cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
    cr.stroke();
    // Dot
    cr.new_path();
    cr.arc(cx, cy - r * 0.42, 0.9, 0.0, std::f64::consts::TAU);
    cr.fill();
    // Stem
    cr.set_round_caps();
    cr.new_path();
    cr.move_to(cx, cy - r * 0.05);
    cr.line_to(cx, cy + r * 0.48);
    cr.stroke();
    cr.restore();
}

fn draw_menu_icon(cr: &Context, cx: f64, cy: f64, r: f64, col: Rgba) {
    cr.save();
    cr.set_color(col);
    cr.set_line_width(1.65);
    cr.set_round_caps();
    let half_w = r * 1.05;
    let gap = r * 0.72;
    for dy in [-gap, 0.0, gap] {
        cr.new_path();
        cr.move_to(cx - half_w, cy + dy);
        cr.line_to(cx + half_w, cy + dy);
        cr.stroke();
    }
    cr.restore();
}

fn draw_folder_icon(cr: &Context, cx: f64, cy: f64, r: f64, col: Rgba) {
    cr.save();
    cr.set_color(col);
    cr.set_line_width(1.4);
    cr.set_round_caps();
    cr.new_path();
    cr.move_to(cx - r, cy - r * 0.72);
    cr.line_to(cx - r * 0.25, cy - r * 0.72);
    cr.line_to(cx, cy - r * 0.42);
    cr.line_to(cx + r, cy - r * 0.42);
    cr.line_to(cx + r, cy + r * 0.72);
    cr.line_to(cx - r, cy + r * 0.72);
    cr.close_path();
    cr.stroke();
    cr.restore();
}

fn draw_close_icon(cr: &Context, cx: f64, cy: f64, r: f64, col: Rgba) {
    cr.save();
    cr.set_color(col);
    cr.set_line_width(1.6);
    cr.set_round_caps();
    cr.new_path();
    cr.move_to(cx - r, cy - r);
    cr.line_to(cx + r, cy + r);
    cr.move_to(cx + r, cy - r);
    cr.line_to(cx - r, cy + r);
    cr.stroke();
    cr.restore();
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

fn draw_tristate_checkbox(cr: &Context, cb: Rect, state: CheckState, theme: &Theme) {
    match state {
        CheckState::Checked => {
            cr.fill_rounded_rect(cb.x, cb.y, cb.w, cb.h, 4.0, theme.accent);
            draw_checkmark(cr, cb.x + cb.w * 0.5, cb.y + cb.h * 0.5, 8.2, theme.accent_fg);
        }
        CheckState::Partial => {
            cr.fill_rounded_rect(cb.x, cb.y, cb.w, cb.h, 4.0, theme.accent.with_alpha(210));
            cr.fill_rounded_rect(cb.x + 3.5, cb.y + cb.h * 0.5 - 0.9, cb.w - 7.0, 1.8, 0.9, theme.accent_fg);
        }
        CheckState::Unchecked => {
            cr.stroke_rounded_rect(cb.x + 0.5, cb.y + 0.5, cb.w - 1.0, cb.h - 1.0, 4.0, 1.2, theme.text_muted);
        }
    }
}

fn draw_checkmark(cr: &Context, cx: f64, cy: f64, s: f64, col: Rgba) {
    cr.save();
    cr.set_color(col);
    cr.set_line_width(1.9);
    cr.set_round_caps();
    cr.new_path();
    cr.move_to(cx - s * 0.45, cy + s * 0.02);
    cr.line_to(cx - s * 0.12, cy + s * 0.36);
    cr.line_to(cx + s * 0.48, cy - s * 0.34);
    cr.stroke();
    cr.restore();
}

fn draw_chevron(cr: &Context, cx: f64, cy: f64, expanded: bool, col: Rgba) {
    cr.save();
    cr.set_color(col);
    cr.set_line_width(1.5);
    cr.set_round_caps();
    cr.new_path();
    if expanded {
        cr.move_to(cx - 3.5, cy - 1.8);
        cr.line_to(cx, cy + 2.0);
        cr.line_to(cx + 3.5, cy - 1.8);
    } else {
        cr.move_to(cx - 1.8, cy - 3.5);
        cr.line_to(cx + 2.0, cy);
        cr.line_to(cx - 1.8, cy + 3.5);
    }
    cr.stroke();
    cr.restore();
}

fn draw_thin_scrollbar(
    cr: &Context,
    x: f64,
    track_y: f64,
    track_h: f64,
    scroll: f64,
    total_h: f64,
    active: bool,
    theme: &Theme,
) {
    if total_h <= track_h || track_h <= 8.0 {
        return;
    }
    let thumb_h = ((track_h / total_h) * track_h).clamp(24.0, track_h);
    let max_s = (total_h - track_h).max(1.0);
    let ratio = (scroll / max_s).clamp(0.0, 1.0);
    let thumb_y = track_y + ratio * (track_h - thumb_h);
    let w = if active { 6.0 } else { 5.0 };
    let bx = if active { x - 0.5 } else { x };
    cr.fill_rounded_rect(bx, track_y, w, track_h, w * 0.5, theme.border_subtle.with_alpha(if active { 140 } else { 95 }));
    let thumb_col = if active {
        theme.accent.with_alpha(220)
    } else {
        theme.text_muted.with_alpha(185)
    };
    cr.fill_rounded_rect(bx, thumb_y, w, thumb_h, w * 0.5, thumb_col);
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
