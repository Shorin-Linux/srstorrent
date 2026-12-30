mod config;
mod engine;
mod ffi;
mod icons;
mod ipc;
mod look;
mod theme;
mod tray;
mod ui;
mod wayland;

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::config::{AppConfig, CloseAction};
use crate::engine::{EngineCommand, EngineHandle, EngineSnapshot, TorrentPhase};
use crate::ipc::{IpcCommand, IpcServer, WakeFd};
use crate::look::Desktop;
use crate::theme::Theme;
use crate::tray::{TrayEvent, TrayHandle};
use crate::ui::{ContextMenu, FilterTab, HitAction, InspectorTab, Modal, UiState};
use crate::wayland::{BTN_LEFT, BTN_RIGHT, CursorShape, Region, WaylandWindow, WlEvent};

// XKB keysyms
const XKB_ESCAPE: u32 = 0xff1b;
const XKB_RETURN: u32 = 0xff0d;
const XKB_KP_ENTER: u32 = 0xff8d;
const XKB_TAB: u32 = 0xff09;
const XKB_BACKSPACE: u32 = 0xff08;
const XKB_DELETE: u32 = 0xffff;
const XKB_UP: u32 = 0xff52;
const XKB_DOWN: u32 = 0xff54;
const XKB_SPACE: u32 = 0x0020;
const XKB_F1: u32 = 0xffbe;

struct CliArgs {
    targets: Vec<String>,
    minimized: bool,
    quit: bool,
    config_dir: Option<PathBuf>,
}

fn parse_args() -> Result<CliArgs, i32> {
    let mut args = std::env::args().skip(1);
    let mut out = CliArgs {
        targets: Vec::new(),
        minimized: false,
        quit: false,
        config_dir: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "srstorrent {} - 极简、极速的 Wayland 原生 BitTorrent 客户端\n\n\
                     用法:\n  srstorrent [选项] [磁力链接或 .torrent 文件...]\n\n\
                     选项:\n  --minimized           启动后最小化到托盘\n  \
                     --config-dir <目录>   指定独立的配置与数据目录\n  \
                     -q, --quit            退出正在运行的 srstorrent\n  \
                     -h, --help            显示帮助\n  \
                     -V, --version         显示版本",
                    env!("CARGO_PKG_VERSION")
                );
                return Err(0);
            }
            "-V" | "--version" => {
                println!("srstorrent {}", env!("CARGO_PKG_VERSION"));
                return Err(0);
            }
            "--minimized" => out.minimized = true,
            "-q" | "--quit" => out.quit = true,
            "--config-dir" => {
                let Some(dir) = args.next() else {
                    eprintln!("--config-dir 需要指定目录路径");
                    return Err(2);
                };
                out.config_dir = Some(PathBuf::from(dir));
            }
            _ => out.targets.push(arg),
        }
    }
    Ok(out)
}

fn main() {
    let cli = match parse_args() {
        Ok(c) => c,
        Err(code) => std::process::exit(code),
    };

    let cfg_dir = config::config_dir(cli.config_dir.as_deref());
    let data_dir = config::data_dir(cli.config_dir.as_deref());
    let sock_path = config::socket_path(cli.config_dir.as_deref());

    // Single-instance handoff
    if cli.quit {
        let _ = ipc::try_send(&sock_path, &IpcCommand::Quit);
        return;
    }
    if !cli.targets.is_empty() {
        if ipc::try_send(&sock_path, &IpcCommand::AddTargets(cli.targets.clone())) {
            return;
        }
    } else if !cli.minimized && ipc::try_send(&sock_path, &IpcCommand::Show) {
        return;
    }

    let wake = WakeFd::new().expect("创建 eventfd 失败");
    let wake_raw = wake.raw_fd();

    let mut cfg = AppConfig::load(&cfg_dir);
    let mut desktop = Desktop::known(&data_dir);
    let mut theme = Theme::load(&cfg.look, &desktop);
    let mut ui = UiState::new(&cfg);
    let mut dirty = true;
    let mut window: Option<WaylandWindow> = if cli.minimized {
        None
    } else {
        match WaylandWindow::connect("种子下载器", "srstorrent", cfg.window_width, cfg.window_height) {
            Ok(mut w) => {
                // Present frame 1 immediately before spinning up BT engine / IPC / D-Bus tray
                // so the window maps on screen with minimal latency.
                let empty_snap = EngineSnapshot::default();
                if w.can_present()
                    && w.present(Region::FULL, |cr, ww, hh| {
                        ui.render(cr, ww, hh, &theme, &cfg, &empty_snap);
                    })
                    .is_ok()
                {
                    dirty = false;
                }
                Some(w)
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    };

    let (ipc_tx, ipc_rx) = mpsc::channel::<IpcCommand>();
    let _ipc_server = match IpcServer::start(sock_path, ipc_tx, wake_raw) {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("警告: {e}");
            None
        }
    };

    let (tray_tx, tray_rx) = mpsc::channel::<TrayEvent>();
    let _tray = TrayHandle::spawn(tray_tx, wake_raw);

    // It's only asked now, so that the window doesn't wait for it.
    let (desktop_tx, desktop_rx) = mpsc::channel::<Desktop>();
    let ask_desktop = {
        let data_dir = data_dir.clone();
        move |known: Desktop| {
            let tx = desktop_tx.clone();
            known.ask(data_dir.clone(), move |now| {
                let _ = tx.send(now);
                ipc::wake(wake_raw);
            });
        }
    };
    ask_desktop(desktop);

    let engine = EngineHandle::start(&cfg, data_dir, wake_raw).expect("启动 BT 引擎失败");
    if cli.targets.len() == 1 && !cli.minimized {
        let target = cli.targets.into_iter().next().unwrap();
        if let Some((seq, t)) = ui.open_add_modal(&cfg.download_dir, Some(target)) {
            engine.send(EngineCommand::Inspect { seq, target: t });
        }
        dirty = true;
    } else {
        for target in cli.targets {
            engine.send(EngineCommand::Add {
                target,
                output_folder: Some(cfg.download_dir.clone()),
                only_files: None,
            });
        }
    }

    let mut running = true;
    let mut last_theme_check = Instant::now();
    let mut last_status_msg: Option<String> = None;

    while running {
        wake.drain();

        // Drain IPC commands
        while let Ok(cmd) = ipc_rx.try_recv() {
            match cmd {
                IpcCommand::Show => {
                    if window.is_none() {
                        if let Ok(w) = WaylandWindow::connect("种子下载器", "srstorrent", cfg.window_width, cfg.window_height) {
                            window = Some(w);
                            ask_desktop(desktop);
                        }
                    }
                    dirty = true;
                }
                IpcCommand::AddTargets(targets) => {
                    if targets.len() == 1 {
                        let t = targets.into_iter().next().unwrap();
                        if let Some((seq, target)) = ui.open_add_modal(&cfg.download_dir, Some(t)) {
                            engine.send(EngineCommand::Inspect { seq, target });
                        }
                    } else {
                        for t in targets {
                            engine.send(EngineCommand::Add {
                                target: t,
                                output_folder: Some(cfg.download_dir.clone()),
                                only_files: None,
                            });
                        }
                    }
                    if window.is_none() {
                        if let Ok(w) = WaylandWindow::connect("种子下载器", "srstorrent", cfg.window_width, cfg.window_height) {
                            window = Some(w);
                            ask_desktop(desktop);
                        }
                    }
                    dirty = true;
                }
                IpcCommand::Quit => {
                    running = false;
                }
            }
        }

        // Drain Tray events
        while let Ok(ev) = tray_rx.try_recv() {
            match ev {
                TrayEvent::ToggleWindow => {
                    if window.is_some() {
                        window = None;
                    } else if let Ok(w) = WaylandWindow::connect("种子下载器", "srstorrent", cfg.window_width, cfg.window_height) {
                        window = Some(w);
                        ask_desktop(desktop);
                        dirty = true;
                    }
                }
                TrayEvent::ResumeAll => engine.send(EngineCommand::ResumeAll),
                TrayEvent::PauseAll => engine.send(EngineCommand::PauseAll),
                TrayEvent::Quit => running = false,
            }
        }

        if !running {
            break;
        }

        if last_theme_check.elapsed() >= Duration::from_secs(2) {
            last_theme_check = Instant::now();
            if theme.is_stale() {
                theme = Theme::load(&cfg.look, &desktop);
                // Who changes the colours often changes the rest too.
                ask_desktop(desktop);
                dirty = true;
            }
        }

        if let Some(now) = desktop_rx.try_iter().last() {
            desktop = now;
            theme = Theme::load(&cfg.look, &desktop);
            dirty = true;
        }

        let snap = engine.snapshot();
        if let Some(preview) = &snap.preview
            && ui.apply_preview(preview)
        {
            dirty = true;
        }
        if snap.status_message != last_status_msg {
            last_status_msg = snap.status_message.clone();
            if let Some(msg) = &last_status_msg {
                ui.set_toast(msg.clone());
            }
            dirty = true;
        }
        // Keep selection valid
        if let Some(sel) = ui.selected_id
            && !snap.torrents.iter().any(|t| t.id == sel)
        {
            ui.selected_id = None;
        }
        if let Some(menu) = &ui.context_menu
            && !snap.torrents.iter().any(|t| t.id == menu.torrent_id)
        {
            ui.context_menu = None;
        }

        if let Some(win) = window.as_mut() {
            if ui.tick_animations(&snap, theme.m.motion) {
                dirty = true;
            }
            if dirty && win.can_present() {
                let title = if snap.total_down_bps > 0 {
                    format!("种子下载器 — ↓ {}", config::format_speed(snap.total_down_bps))
                } else {
                    "种子下载器".to_string()
                };
                win.set_title(&title);
                if let Err(e) = win.present(Region::FULL, |cr, w, h| {
                    ui.render(cr, w, h, &theme, &cfg, &snap);
                }) {
                    eprintln!("渲染错误: {e}");
                    break;
                }
                dirty = false;
            } else {
                win.commit_ack();
            }

            let timeout_ms = if dirty || ui.is_animating() { 8 } else { 500 };
            let events = match win.poll_events(timeout_ms, wake_raw) {
                Ok(ev) => ev,
                Err(e) => {
                    eprintln!("Wayland 事件循环结束: {e}");
                    break;
                }
            };

            let mut hide_window = false;
            for ev in events {
                match ev {
                    WlEvent::Configure { width, height } => {
                        cfg.window_width = width;
                        cfg.window_height = height;
                        dirty = true;
                    }
                    WlEvent::ScaleChanged => dirty = true,
                    WlEvent::Close => {
                        let has_active = snap.torrents.iter().any(|t| {
                            matches!(t.phase, TorrentPhase::Downloading | TorrentPhase::Initializing)
                        });
                        if !has_active || cfg.close_action == CloseAction::Quit {
                            running = false;
                        } else if cfg.close_action == CloseAction::MinimizeToTray {
                            hide_window = true;
                        } else {
                            ui.modal = Some(Modal::CloseConfirm { remember: false });
                            dirty = true;
                        }
                    }
                    WlEvent::PointerEnter { x, y } | WlEvent::PointerMotion { x, y } => {
                        ui.mouse_x = x;
                        ui.mouse_y = y;
                        if ui.scroll_drag.is_some() {
                            ui.update_scrollbar_drag(y);
                            win.set_cursor(CursorShape::Pointer);
                            dirty = true;
                            continue;
                        }
                        let cursor = ui
                            .hit_test(x, y)
                            .map(|h| h.cursor)
                            .unwrap_or(CursorShape::Default);
                        win.set_cursor(cursor);
                        dirty = true;
                    }
                    WlEvent::PointerLeave => {
                        ui.mouse_x = -1.0;
                        ui.mouse_y = -1.0;
                        dirty = true;
                    }
                    WlEvent::PointerButton { button: BTN_LEFT, pressed: false } => {
                        if ui.scroll_drag.take().is_some() {
                            dirty = true;
                        }
                    }
                    WlEvent::PointerAxis { dy } => {
                        if ui.scroll_add_preview_by(dy * 2.5) {
                            dirty = true;
                            continue;
                        }
                        if ui.inspector_rect.contains(ui.mouse_x, ui.mouse_y) {
                            ui.inspector_scroll = (ui.inspector_scroll + dy * 2.5).max(0.0);
                        } else {
                            ui.scroll_list_by(dy * 2.5);
                        }
                        dirty = true;
                    }
                    WlEvent::PointerButton { button, pressed: true } => {
                        if button == BTN_RIGHT {
                            if ui.modal.is_none() {
                                ui.main_menu_open = false;
                                if let Some(hit) = ui.hit_test(ui.mouse_x, ui.mouse_y).cloned() {
                                    if let HitAction::SelectTorrent(id)
                                    | HitAction::ToggleTorrentPause(id)
                                    | HitAction::OpenTorrentFolder(id)
                                    | HitAction::PromptDeleteTorrent(id) = hit.action
                                    {
                                        ui.selected_id = Some(id);
                                        ui.context_menu = Some(ContextMenu {
                                            x: ui.mouse_x,
                                            y: ui.mouse_y,
                                            torrent_id: id,
                                        });
                                        dirty = true;
                                        continue;
                                    }
                                }
                                ui.context_menu = None;
                                dirty = true;
                            }
                        } else if button == BTN_LEFT {
                            handle_left_click(
                                win,
                                &mut ui,
                                &mut cfg,
                                &cfg_dir,
                                &engine,
                                &snap,
                                &mut running,
                                &mut hide_window,
                            );
                            win.set_ime(ui.has_text_focus(), None);
                            dirty = true;
                        }
                    }
                    WlEvent::Key {
                        sym,
                        utf8,
                        pressed: true,
                        ctrl,
                        ..
                    } => {
                        handle_key(
                            win,
                            sym,
                            &utf8,
                            ctrl,
                            &mut ui,
                            &mut cfg,
                            &cfg_dir,
                            &engine,
                            &snap,
                            &mut running,
                            &mut hide_window,
                        );
                        if ui.modal.is_some() {
                            ui.context_menu = None;
                            ui.main_menu_open = false;
                        }
                        win.set_ime(ui.has_text_focus(), None);
                        dirty = true;
                    }
                    WlEvent::ImePreedit(text) => {
                        apply_ime(&mut ui, Some(text), None);
                        dirty = true;
                    }
                    WlEvent::ImeCommit(text) => {
                        apply_ime(&mut ui, None, Some(text));
                        dirty = true;
                    }
                    WlEvent::Drop(items) => {
                        if items.len() == 1 {
                            let item = items.into_iter().next().unwrap();
                            if let Some((seq, target)) = ui.open_add_modal(&cfg.download_dir, Some(item)) {
                                engine.send(EngineCommand::Inspect { seq, target });
                            }
                        } else {
                            for item in items {
                                engine.send(EngineCommand::Add {
                                    target: item,
                                    output_folder: Some(cfg.download_dir.clone()),
                                    only_files: None,
                                });
                            }
                            ui.set_toast("已接收拖入的种子");
                        }
                        dirty = true;
                    }
                    _ => {}
                }
            }

            if hide_window {
                ui.modal = None;
                window = None;
            } else {
                // Always refresh UI on periodic engine tick when active
                if snap.total_down_bps > 0
                    || snap.total_up_bps > 0
                    || snap.torrents.iter().any(|t| t.phase == TorrentPhase::Initializing)
                    || ui.active_toast().is_some()
                {
                    dirty = true;
                }
            }
        } else {
            // Minimized to tray: zero Wayland SHM buffers, sleep on wake_fd at 0% CPU.
            let mut pfd = libc::pollfd {
                fd: wake_raw,
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe {
                libc::poll(&mut pfd, 1, 1000);
            }
        }
    }

    cfg.show_inspector = ui.inspector_open;
    cfg.save(&cfg_dir);
    drop(window);
    engine.shutdown();
}

#[allow(clippy::too_many_arguments)]
fn handle_left_click(
    win: &WaylandWindow,
    ui: &mut UiState,
    cfg: &mut AppConfig,
    cfg_dir: &PathBuf,
    engine: &EngineHandle,
    snap: &EngineSnapshot,
    running: &mut bool,
    hide_window: &mut bool,
) {
    let Some(hit) = ui.hit_test(ui.mouse_x, ui.mouse_y).cloned() else {
        ui.context_menu = None;
        ui.main_menu_open = false;
        ui.search_focused = false;
        return;
    };

    if !matches!(hit.action, HitAction::ContextAction { .. }) {
        ui.context_menu = None;
    }
    if !matches!(hit.action, HitAction::ToggleMainMenu) {
        ui.main_menu_open = false;
    }
    if !matches!(hit.action, HitAction::FocusSearch) {
        ui.search_focused = false;
    }

    match hit.action {
        HitAction::None => {}
        HitAction::OpenAdd => {
            let clip = win.read_clipboard().filter(|s| s.starts_with("magnet:?"));
            if let Some((seq, target)) = ui.open_add_modal(&cfg.download_dir, clip) {
                engine.send(EngineCommand::Inspect { seq, target });
            }
        }
        HitAction::ToggleMainMenu => {
            ui.context_menu = None;
            ui.main_menu_open = !ui.main_menu_open;
        }
        HitAction::OpenSettings => ui.open_settings_modal(cfg),
        HitAction::OpenShortcuts => {
            ui.search_focused = false;
            ui.modal = Some(Modal::Shortcuts);
        }
        HitAction::OpenAbout => {
            ui.search_focused = false;
            ui.modal = Some(Modal::About);
        }
        HitAction::MainMenuResumeAll => {
            engine.send(EngineCommand::ResumeAll);
            ui.set_toast("已全部继续");
        }
        HitAction::MainMenuPauseAll => {
            engine.send(EngineCommand::PauseAll);
            ui.set_toast("已全部暂停");
        }
        HitAction::QuitApp => {
            *running = false;
        }
        HitAction::SetFilter(tab) => {
            ui.filter = tab;
            ui.scroll_y = 0.0;
            ui.scroll_target = 0.0;
        }
        HitAction::FocusSearch => ui.search_focused = true,
        HitAction::ClearSearch => {
            ui.search.value.clear();
            ui.search.preedit.clear();
        }
        HitAction::SelectTorrent(id) => {
            let now = Instant::now();
            let double = ui
                .last_click
                .is_some_and(|(prev, at)| prev == id && at.elapsed() < Duration::from_millis(380));
            ui.selected_id = Some(id);
            ui.last_click = Some((id, now));
            if double {
                ui.inspector_open = !ui.inspector_open;
                if ui.inspector_open
                    && snap.torrents.iter().find(|x| x.id == id).is_some_and(|t| t.files.len() > 1)
                {
                    ui.inspector_tab = InspectorTab::Files;
                }
            }
        }
        HitAction::ToggleTorrentPause(id) => {
            if let Some(t) = snap.torrents.iter().find(|x| x.id == id) {
                if t.phase == TorrentPhase::Paused {
                    engine.send(EngineCommand::Resume(id));
                } else {
                    engine.send(EngineCommand::Pause(id));
                }
            }
        }
        HitAction::OpenTorrentFolder(id) => {
            if let Some(t) = snap.torrents.iter().find(|x| x.id == id) {
                open_folder(&t.output_folder);
            }
        }
        HitAction::PromptDeleteTorrent(id) => {
            if let Some(t) = snap.torrents.iter().find(|x| x.id == id) {
                ui.modal = Some(Modal::Delete {
                    torrent_id: id,
                    name: t.name.clone(),
                    delete_files: false,
                });
            }
        }
        HitAction::ToggleInspector => {
            ui.inspector_open = !ui.inspector_open;
            if ui.inspector_open && ui.selected_id.is_none() {
                ui.selected_id = ui.filtered_torrents(snap).first().map(|t| t.id);
            }
        }
        HitAction::SetInspectorTab(tab) => {
            ui.inspector_tab = tab;
            ui.inspector_scroll = 0.0;
        }
        HitAction::ToggleFile { torrent_id, file_index } => {
            engine.send(EngineCommand::ToggleFile {
                id: torrent_id,
                file_index,
            });
        }
        HitAction::ToggleDirFiles { torrent_id, file_indices } => {
            engine.send(EngineCommand::ToggleDirFiles {
                id: torrent_id,
                file_indices,
            });
        }
        HitAction::InspectorToggleDir { torrent_id, dir_key } => {
            let key = (torrent_id, dir_key);
            if !ui.inspector_collapsed_dirs.remove(&key) {
                ui.inspector_collapsed_dirs.insert(key);
            }
            ui.invalidate_inspector_tree();
        }
        HitAction::SelectAllTorrentFiles(torrent_id) => {
            engine.send(EngineCommand::SelectAllFiles { id: torrent_id });
        }
        HitAction::ToggleAltSpeed => {
            cfg.alt_speed_enabled = !cfg.alt_speed_enabled;
            cfg.save(cfg_dir);
            engine.send(EngineCommand::SetRateLimits {
                download_bps: cfg.effective_download_bps(),
                upload_bps: cfg.effective_upload_bps(),
            });
            ui.set_toast(if cfg.alt_speed_enabled {
                format!("已开启限速模式 (↓ {} KB/s)", cfg.alt_download_limit_kib)
            } else {
                "已关闭限速模式".into()
            });
        }
        HitAction::ContextAction { torrent_id, idx } => {
            ui.context_menu = None;
            if let Some(t) = snap.torrents.iter().find(|x| x.id == torrent_id) {
                match idx {
                    0 => {
                        if t.phase == TorrentPhase::Paused {
                            engine.send(EngineCommand::Resume(torrent_id));
                        } else {
                            engine.send(EngineCommand::Pause(torrent_id));
                        }
                    }
                    1 => open_folder(&t.output_folder),
                    2 => {
                        copy_to_clipboard(&t.magnet_uri());
                        ui.set_toast("已复制磁力链接");
                    }
                    3 => {
                        ui.selected_id = Some(torrent_id);
                        ui.inspector_open = true;
                        ui.inspector_tab = InspectorTab::Files;
                    }
                    4 => {
                        ui.modal = Some(Modal::Delete {
                            torrent_id,
                            name: t.name.clone(),
                            delete_files: false,
                        });
                    }
                    _ => {}
                }
            }
        }
        HitAction::ModalFocus(f) => {
            if let Some(field) = active_modal_field(ui.modal.as_mut()) {
                field.deselect();
            }
            if let Some(Modal::Add { focus, .. } | Modal::Settings { focus, .. }) = ui.modal.as_mut() {
                *focus = f;
            }
        }
        HitAction::ModalPasteTarget => {
            if let Some(Modal::Add { target, .. }) = ui.modal.as_mut()
                && let Some(clip) = win.read_clipboard()
            {
                target.value = clip;
                target.preedit.clear();
                if let Some((seq, t)) = ui.trigger_add_preview() {
                    engine.send(EngineCommand::Inspect { seq, target: t });
                }
            }
        }
        HitAction::ModalBrowseFile => {
            if let Some(path) = pick_file_dialog()
                && let Some(Modal::Add { target, .. }) = ui.modal.as_mut()
            {
                target.value = path;
                target.preedit.clear();
                if let Some((seq, t)) = ui.trigger_add_preview() {
                    engine.send(EngineCommand::Inspect { seq, target: t });
                }
            }
        }
        HitAction::ModalBrowseDir => {
            if let Some(dir) = pick_folder_dialog() {
                match ui.modal.as_mut() {
                    Some(Modal::Add { save_dir, .. }) => {
                        save_dir.value = dir;
                        save_dir.preedit.clear();
                    }
                    Some(Modal::Settings { download_dir, .. }) => {
                        download_dir.value = dir;
                        download_dir.preedit.clear();
                    }
                    _ => {}
                }
            }
        }
        HitAction::ModalTogglePreviewFile(idx) => {
            if let Some(Modal::Add { files, .. }) = ui.modal.as_mut()
                && let Some(f) = files.iter_mut().find(|x| x.index == idx)
            {
                f.selected = !f.selected;
            }
            ui.rebuild_add_tree();
        }
        HitAction::ModalTogglePreviewDir(indices) => {
            if let Some(Modal::Add { files, .. }) = ui.modal.as_mut() {
                let all_sel = indices
                    .iter()
                    .all(|idx| files.iter().find(|f| f.index == *idx).is_some_and(|f| f.selected));
                let new_val = !all_sel;
                for idx in indices {
                    if let Some(f) = files.iter_mut().find(|x| x.index == idx) {
                        f.selected = new_val;
                    }
                }
            }
            ui.rebuild_add_tree();
        }
        HitAction::ModalToggleDirCollapse(dir_key) => {
            if let Some(Modal::Add { collapsed_dirs, .. }) = ui.modal.as_mut() {
                if !collapsed_dirs.remove(&dir_key) {
                    collapsed_dirs.insert(dir_key);
                }
            }
            ui.rebuild_add_tree();
        }
        HitAction::ModalPreviewToggleCollapseAll => {
            ui.toggle_add_collapse_all();
        }
        HitAction::ModalPreviewToggleSelectAll => {
            if let Some(Modal::Add { files, .. }) = ui.modal.as_mut() {
                let target = !files.iter().all(|f| f.selected);
                for f in files.iter_mut() {
                    f.selected = target;
                }
            }
            ui.rebuild_add_tree();
        }
        HitAction::ModalToggleBool => match ui.modal.as_mut() {
            Some(Modal::Delete { delete_files, .. }) => *delete_files = !*delete_files,
            Some(Modal::CloseConfirm { remember }) => *remember = !*remember,
            _ => {}
        },
        HitAction::ModalSetCloseAction(act) => {
            if let Some(Modal::Settings { close_action, .. }) = ui.modal.as_mut() {
                *close_action = act;
            }
        }
        HitAction::ModalConfirm => {
            confirm_modal(ui, cfg, cfg_dir, engine, hide_window);
        }
        HitAction::ModalSecondary => {
            if let Some(Modal::CloseConfirm { remember }) = ui.modal.take() {
                if remember {
                    cfg.close_action = CloseAction::Quit;
                    cfg.save(cfg_dir);
                }
                *running = false;
            }
        }
        HitAction::ModalCancel => {
            ui.modal = None;
        }
        HitAction::StartScrollbarDrag(target) => {
            ui.scroll_drag = Some(target);
            ui.update_scrollbar_drag(ui.mouse_y);
        }
    }
}

fn confirm_modal(
    ui: &mut UiState,
    cfg: &mut AppConfig,
    cfg_dir: &PathBuf,
    engine: &EngineHandle,
    hide_window: &mut bool,
) {
    let Some(modal) = ui.modal.take() else { return };
    match modal {
        Modal::Add {
            target,
            save_dir,
            focus,
            preview_seq,
            preview_loading,
            preview_name,
            preview_error,
            files,
            file_scroll,
            collapsed_dirs,
            tree_rows,
            total_dir_count,
        } => {
            let t = target.value.trim().to_string();
            if t.is_empty() {
                ui.modal = Some(Modal::Add {
                    target,
                    save_dir,
                    focus,
                    preview_seq,
                    preview_loading,
                    preview_name,
                    preview_error,
                    files,
                    file_scroll,
                    collapsed_dirs,
                    tree_rows,
                    total_dir_count,
                });
                ui.set_toast("请输入磁力链接或 .torrent 文件路径");
                return;
            }
            if preview_error.is_some() {
                ui.modal = Some(Modal::Add {
                    target,
                    save_dir,
                    focus,
                    preview_seq,
                    preview_loading,
                    preview_name,
                    preview_error,
                    files,
                    file_scroll,
                    collapsed_dirs,
                    tree_rows,
                    total_dir_count,
                });
                return;
            }
            if files.is_empty() && !preview_loading {
                ui.modal = Some(Modal::Add {
                    target,
                    save_dir,
                    focus,
                    preview_seq,
                    preview_loading,
                    preview_name,
                    preview_error,
                    files,
                    file_scroll,
                    collapsed_dirs,
                    tree_rows,
                    total_dir_count,
                });
                if let Some((seq, target_str)) = ui.trigger_add_preview() {
                    engine.send(EngineCommand::Inspect { seq, target: target_str });
                }
                return;
            }
            let only_files = if files.is_empty() {
                None
            } else {
                let selected: Vec<usize> = files.iter().filter(|f| f.selected).map(|f| f.index).collect();
                if selected.is_empty() {
                    ui.modal = Some(Modal::Add {
                        target,
                        save_dir,
                        focus,
                        preview_seq,
                        preview_loading,
                        preview_name,
                        preview_error,
                        files,
                        file_scroll,
                        collapsed_dirs,
                        tree_rows,
                        total_dir_count,
                    });
                    ui.set_toast("请至少选择一个文件");
                    return;
                }
                if selected.len() == files.len() {
                    None
                } else {
                    Some(selected)
                }
            };
            let dir = expand_tilde(save_dir.value.trim());
            engine.send(EngineCommand::Add {
                target: t,
                output_folder: Some(dir),
                only_files,
            });
        }
        Modal::Delete {
            torrent_id,
            delete_files,
            ..
        } => {
            engine.send(EngineCommand::Delete {
                id: torrent_id,
                delete_files,
            });
        }
        Modal::CloseConfirm { remember } => {
            if remember {
                cfg.close_action = CloseAction::MinimizeToTray;
                cfg.save(cfg_dir);
            }
            *hide_window = true;
        }
        Modal::Settings {
            download_dir,
            down_limit,
            up_limit,
            alt_down_limit,
            alt_up_limit,
            close_action,
            ..
        } => {
            let dir = expand_tilde(download_dir.value.trim());
            if !dir.as_os_str().is_empty() {
                cfg.download_dir = dir;
            }
            cfg.download_limit_kib = down_limit.value.trim().parse().unwrap_or(0);
            cfg.upload_limit_kib = up_limit.value.trim().parse().unwrap_or(0);
            cfg.alt_download_limit_kib = alt_down_limit.value.trim().parse().unwrap_or(512);
            cfg.alt_upload_limit_kib = alt_up_limit.value.trim().parse().unwrap_or(128);
            cfg.close_action = close_action;
            cfg.save(cfg_dir);
            engine.send(EngineCommand::SetRateLimits {
                download_bps: cfg.effective_download_bps(),
                upload_bps: cfg.effective_upload_bps(),
            });
            ui.set_toast("已保存");
        }
        Modal::Shortcuts | Modal::About => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_key(
    win: &WaylandWindow,
    sym: u32,
    utf8: &str,
    ctrl: bool,
    ui: &mut UiState,
    cfg: &mut AppConfig,
    cfg_dir: &PathBuf,
    engine: &EngineHandle,
    snap: &EngineSnapshot,
    running: &mut bool,
    hide_window: &mut bool,
) {
    if sym == XKB_ESCAPE {
        if ui.modal.is_some() {
            ui.modal = None;
            return;
        }
        if ui.context_menu.is_some() {
            ui.context_menu = None;
            return;
        }
        if ui.main_menu_open {
            ui.main_menu_open = false;
            return;
        }
        if ui.search_focused {
            ui.search_focused = false;
            return;
        }
        if ui.inspector_open {
            ui.inspector_open = false;
            return;
        }
    }

    // Modal keyboard handling
    if ui.modal.is_some() {
        if sym == XKB_RETURN || sym == XKB_KP_ENTER {
            confirm_modal(ui, cfg, cfg_dir, engine, hide_window);
            return;
        }
        if sym == XKB_TAB {
            if let Some(field) = active_modal_field(ui.modal.as_mut()) {
                field.deselect();
            }
            match ui.modal.as_mut() {
                Some(Modal::Add { focus, .. }) => *focus = (*focus + 1) % 2,
                Some(Modal::Settings { focus, .. }) => *focus = (*focus + 1) % 5,
                _ => {}
            }
            return;
        }
        if ctrl && sym_is_ascii(sym, b'a') {
            if let Some(field) = active_modal_field(ui.modal.as_mut()) {
                field.select_all();
            }
            return;
        }
        if ctrl && sym_is_ascii(sym, b'u') {
            if let Some(field) = active_modal_field(ui.modal.as_mut()) {
                field.clear();
                if matches!(ui.modal, Some(Modal::Add { focus: 0, .. })) {
                    ui.invalidate_add_preview();
                }
            }
            return;
        }
        if ctrl && sym_is_ascii(sym, b'v') {
            if let Some(clip) = win.read_clipboard()
                && let Some(field) = active_modal_field(ui.modal.as_mut())
            {
                field.push_str(&clip);
                if matches!(ui.modal, Some(Modal::Add { focus: 0, .. }))
                    && let Some((seq, t)) = ui.trigger_add_preview()
                {
                    engine.send(EngineCommand::Inspect { seq, target: t });
                }
            }
            return;
        }
        if sym == XKB_BACKSPACE || sym == XKB_DELETE {
            if let Some(field) = active_modal_field(ui.modal.as_mut()) {
                if sym == XKB_DELETE {
                    if field.selected_all {
                        field.clear();
                    }
                } else {
                    field.backspace();
                }
                if matches!(ui.modal, Some(Modal::Add { focus: 0, .. })) {
                    ui.invalidate_add_preview();
                }
            }
            return;
        }
        if !ctrl && !utf8.is_empty() && !utf8.chars().all(|c| c.is_control()) {
            if let Some(field) = active_modal_field(ui.modal.as_mut()) {
                field.push_str(utf8);
                if matches!(ui.modal, Some(Modal::Add { focus: 0, .. })) {
                    ui.invalidate_add_preview();
                }
            }
        }
        return;
    }

    // Search input mode
    if ui.search_focused {
        if sym == XKB_RETURN || sym == XKB_KP_ENTER {
            ui.search_focused = false;
            ui.search.deselect();
        } else if ctrl && sym_is_ascii(sym, b'a') {
            ui.search.select_all();
        } else if ctrl && sym_is_ascii(sym, b'u') {
            ui.search.clear();
        } else if sym == XKB_BACKSPACE {
            ui.search.backspace();
        } else if sym == XKB_DELETE && ui.search.selected_all {
            ui.search.clear();
        } else if ctrl && sym_is_ascii(sym, b'v') {
            if let Some(clip) = win.read_clipboard() {
                ui.search.push_str(&clip);
            }
        } else if !ctrl && !utf8.is_empty() && !utf8.chars().all(|c| c.is_control()) {
            ui.search.push_str(utf8);
        }
        return;
    }

    // Global & vim-like shortcuts
    if ctrl {
        if sym_is_ascii(sym, b'v') {
            if let Some(clip) = win.read_clipboard() {
                if let Some((seq, target)) = ui.open_add_modal(&cfg.download_dir, Some(clip)) {
                    engine.send(EngineCommand::Inspect { seq, target });
                }
            } else {
                ui.set_toast("剪贴板为空");
            }
        } else if sym_is_ascii(sym, b'o') {
            let _ = ui.open_add_modal(&cfg.download_dir, None);
        } else if sym_is_ascii(sym, b'q') {
            *running = false;
        } else if sym == b',' as u32 {
            ui.open_settings_modal(cfg);
        }
        return;
    }

    let items = ui.filtered_torrents(snap);
    match (sym, utf8) {
        (XKB_F1, _) => {
            ui.main_menu_open = false;
            ui.modal = Some(Modal::Shortcuts);
        }
        (_, "/") => ui.search_focused = true,
        (_, "a") => {
            let _ = ui.open_add_modal(&cfg.download_dir, None);
        }
        (_, "1") => ui.filter = FilterTab::All,
        (_, "2") => ui.filter = FilterTab::Downloading,
        (_, "3") => ui.filter = FilterTab::Seeding,
        (_, "4") => ui.filter = FilterTab::Paused,
        (_, "i") => {
            ui.inspector_open = !ui.inspector_open;
            if ui.inspector_open && ui.selected_id.is_none() {
                ui.selected_id = items.first().map(|t| t.id);
            }
        }
        (_, "q") => *running = false,
        (XKB_DOWN, _) | (_, "j") => {
            if !items.is_empty() {
                let next_idx = ui
                    .selected_id
                    .and_then(|id| items.iter().position(|t| t.id == id))
                    .map(|i| (i + 1).min(items.len() - 1))
                    .unwrap_or(0);
                ui.selected_id = Some(items[next_idx].id);
            }
        }
        (XKB_UP, _) | (_, "k") => {
            if !items.is_empty() {
                let prev_idx = ui
                    .selected_id
                    .and_then(|id| items.iter().position(|t| t.id == id))
                    .map(|i| i.saturating_sub(1))
                    .unwrap_or(0);
                ui.selected_id = Some(items[prev_idx].id);
            }
        }
        (XKB_SPACE, _) => {
            if let Some(id) = ui.selected_id
                && let Some(t) = snap.torrents.iter().find(|x| x.id == id)
            {
                if t.phase == TorrentPhase::Paused {
                    engine.send(EngineCommand::Resume(id));
                } else {
                    engine.send(EngineCommand::Pause(id));
                }
            }
        }
        (XKB_RETURN, _) | (_, "o") => {
            if let Some(id) = ui.selected_id
                && let Some(t) = snap.torrents.iter().find(|x| x.id == id)
            {
                open_folder(&t.output_folder);
            }
        }
        (XKB_DELETE, _) | (_, "d") => {
            if let Some(id) = ui.selected_id
                && let Some(t) = snap.torrents.iter().find(|x| x.id == id)
            {
                ui.modal = Some(Modal::Delete {
                    torrent_id: id,
                    name: t.name.clone(),
                    delete_files: false,
                });
            }
        }
        _ => {}
    }
}

fn active_modal_field(modal: Option<&mut Modal>) -> Option<&mut ui::TextField> {
    match modal? {
        Modal::Add {
            target,
            save_dir,
            focus,
            ..
        } => match *focus {
            0 => Some(target),
            1 => Some(save_dir),
            _ => None,
        },
        Modal::Settings {
            download_dir,
            down_limit,
            up_limit,
            alt_down_limit,
            alt_up_limit,
            focus,
            ..
        } => match *focus {
            0 => Some(download_dir),
            1 => Some(down_limit),
            2 => Some(up_limit),
            3 => Some(alt_down_limit),
            4 => Some(alt_up_limit),
            _ => None,
        },
        _ => None,
    }
}

fn apply_ime(ui: &mut UiState, preedit: Option<String>, commit: Option<String>) {
    let field = if ui.modal.is_some() {
        active_modal_field(ui.modal.as_mut())
    } else if ui.search_focused {
        Some(&mut ui.search)
    } else {
        None
    };
    if let Some(f) = field {
        if let Some(p) = preedit {
            f.preedit = p;
        }
        if let Some(c) = commit {
            f.preedit.clear();
            f.value.push_str(&c);
        }
    }
}

fn sym_is_ascii(sym: u32, lower: u8) -> bool {
    sym == lower as u32 || sym == lower.to_ascii_uppercase() as u32
}

fn copy_to_clipboard(text: &str) {
    if let Ok(mut child) = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
}

fn open_folder(path: &std::path::Path) {
    // Prefer bowu if installed, fallback to xdg-open
    if Command::new("bowu")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_err()
    {
        let _ = Command::new("xdg-open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

fn pick_file_dialog() -> Option<String> {
    for (cmd, args) in [
        (
            "zenity",
            vec![
                "--file-selection",
                "--title=选择种子文件",
                "--file-filter=BitTorrent 种子 | *.torrent",
            ],
        ),
        (
            "kdialog",
            vec!["--getopenfilename", ".", "*.torrent|BitTorrent 种子"],
        ),
    ] {
        if let Ok(out) = Command::new(cmd).args(args).stderr(Stdio::null()).output()
            && out.status.success()
        {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn pick_folder_dialog() -> Option<String> {
    for (cmd, args) in [
        ("zenity", vec!["--file-selection", "--directory", "--title=选择保存目录"]),
        ("kdialog", vec!["--getexistingdirectory", "."]),
    ] {
        if let Ok(out) = Command::new(cmd).args(args).stderr(Stdio::null()).output()
            && out.status.success()
        {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(p)
}
