use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use librqbit::api::TorrentIdOrHash;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, DhtSessionConfig, ListenerMode, ListenerOptions, Session,
    SessionOptions, SessionPersistenceConfig, TorrentStatsState,
};
use tokio::sync::mpsc::{self, UnboundedSender};

use crate::config::AppConfig;
use crate::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TorrentPhase {
    Initializing,
    Downloading,
    Seeding,
    Paused,
    Error,
}

impl TorrentPhase {
    /// One in error doesn't: it's started again, not paused.
    pub fn runs(self) -> bool {
        !matches!(self, Self::Paused | Self::Error)
    }
}

#[derive(Clone, Debug)]
pub struct TorrentFileEntry {
    pub index: usize,
    pub path: String,
    pub len: u64,
    pub progress_bytes: u64,
    pub selected: bool,
}

#[derive(Clone, Debug)]
pub struct PreviewFile {
    pub index: usize,
    pub path: String,
    pub len: u64,
    pub selected: bool,
}

#[derive(Clone, Debug)]
pub struct TorrentPreview {
    pub seq: u64,
    pub name: String,
    pub files: Vec<PreviewFile>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TorrentView {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    pub phase: TorrentPhase,
    pub progress_bytes: u64,
    pub total_bytes: u64,
    pub uploaded_bytes: u64,
    pub down_bps: u64,
    pub up_bps: u64,
    pub eta_secs: Option<u64>,
    pub live_peers: usize,
    pub seen_peers: usize,
    pub output_folder: PathBuf,
    pub error: Option<String>,
    pub files: Vec<TorrentFileEntry>,
    pub trackers: Vec<String>,
    pub finished: bool,
    pub speed_history: Vec<u64>,
}

impl TorrentView {
    pub fn progress_ratio(&self) -> f64 {
        if self.total_bytes == 0 {
            if self.finished { 1.0 } else { 0.0 }
        } else {
            (self.progress_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        }
    }

    pub fn share_ratio(&self) -> f64 {
        let denom = self.progress_bytes.max(self.total_bytes);
        if denom == 0 {
            0.0
        } else {
            self.uploaded_bytes as f64 / denom as f64
        }
    }

    pub fn magnet_uri(&self) -> String {
        let mut uri = format!("magnet:?xt=urn:btih:{}", self.info_hash);
        if !self.name.is_empty() {
            uri.push_str("&dn=");
            for b in self.name.as_bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    uri.push(*b as char);
                } else {
                    uri.push_str(&format!("%{:02X}", b));
                }
            }
        }
        uri
    }
}

#[derive(Clone, Debug, Default)]
pub struct EngineSnapshot {
    pub torrents: Vec<TorrentView>,
    pub total_down_bps: u64,
    pub total_up_bps: u64,
    pub listen_port: Option<u16>,
    pub dht_enabled: bool,
    pub status_message: Option<String>,
    pub preview: Option<TorrentPreview>,
    pub ready: bool,
}

#[derive(Debug)]
pub enum EngineCommand {
    Add {
        target: String,
        output_folder: Option<PathBuf>,
        only_files: Option<Vec<usize>>,
    },
    Inspect {
        seq: u64,
        target: String,
    },
    Pause(Vec<usize>),
    Resume(Vec<usize>),
    PauseAll,
    ResumeAll,
    Delete {
        ids: Vec<usize>,
        delete_files: bool,
    },
    ToggleFile {
        id: usize,
        file_index: usize,
    },
    ToggleDirFiles {
        id: usize,
        file_indices: Vec<usize>,
    },
    SelectAllFiles {
        id: usize,
    },
    SetRateLimits {
        download_bps: Option<NonZeroU32>,
        upload_bps: Option<NonZeroU32>,
    },
    Shutdown,
}

pub struct EngineHandle {
    tx: UnboundedSender<EngineCommand>,
    snapshot: Arc<Mutex<EngineSnapshot>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl EngineHandle {
    pub fn start(cfg: &AppConfig, data_dir: PathBuf, wake_raw_fd: i32) -> Result<Self, String> {
        let (tx, mut rx) = mpsc::unbounded_channel::<EngineCommand>();
        let snapshot = Arc::new(Mutex::new(EngineSnapshot::default()));
        let snap_clone = snapshot.clone();
        let cfg_clone = cfg.clone();

        let thread = std::thread::Builder::new()
            .name("bt-engine".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .max_blocking_threads(4)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        if let Ok(mut s) = snap_clone.lock() {
                            s.status_message = Some(tr::tokio_failed(e));
                        }
                        signal_fd(wake_raw_fd);
                        return;
                    }
                };

                rt.block_on(async move {
                    let session_dir = data_dir.join("session");
                    let _ = std::fs::create_dir_all(&session_dir);
                    let _ = std::fs::create_dir_all(&cfg_clone.download_dir);

                    let listen_addr: std::net::SocketAddr =
                        (std::net::Ipv6Addr::UNSPECIFIED, cfg_clone.listen_port).into();
                    let opts = SessionOptions {
                        dht: if cfg_clone.enable_dht {
                            Some(DhtSessionConfig::default())
                        } else {
                            None
                        },
                        fastresume: true,
                        persistence: Some(SessionPersistenceConfig::Json {
                            folder: Some(session_dir),
                        }),
                        listen: Some(ListenerOptions {
                            mode: ListenerMode::TcpAndUtp,
                            listen_addr,
                            enable_upnp_port_forwarding: cfg_clone.enable_upnp,
                            ..Default::default()
                        }),
                        ratelimits: LimitsConfig {
                            download_bps: cfg_clone.download_bps(),
                            upload_bps: cfg_clone.upload_bps(),
                        },
                        runtime_worker_threads: Some(2),
                        ..Default::default()
                    };

                    let session = match Session::new_with_opts(cfg_clone.download_dir.clone(), opts).await {
                        Ok(s) => s,
                        Err(e) => {
                            if let Ok(mut s) = snap_clone.lock() {
                                s.status_message = Some(tr::session_failed(e));
                            }
                            signal_fd(wake_raw_fd);
                            return;
                        }
                    };

                    let mut speed_hist: HashMap<usize, Vec<u64>> = HashMap::new();
                    let mut known_finished: HashSet<usize> = HashSet::new();
                    let initial_finished: Vec<usize> = session.with_torrents(|iter| {
                        iter.filter(|(_, h)| h.stats().finished)
                            .map(|(id, _)| id)
                            .collect()
                    });
                    known_finished.extend(initial_finished);

                    refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, None);
                    signal_fd(wake_raw_fd);

                    let mut tick = tokio::time::interval(Duration::from_millis(500));
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                    loop {
                        tokio::select! {
                            _ = tick.tick() => {
                                refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, true, None);
                                signal_fd(wake_raw_fd);
                            }
                            cmd = rx.recv() => {
                                let Some(cmd) = cmd else { break; };
                                match cmd {
                                    EngineCommand::Shutdown => {
                                        let _ = tokio::time::timeout(Duration::from_millis(350), session.stop()).await;
                                        break;
                                    }
                                    EngineCommand::Add { target, output_folder, only_files } => {
                                        let msg = handle_add(
                                            &session,
                                            &cfg_clone.download_dir,
                                            &target,
                                            output_folder.as_deref(),
                                            only_files,
                                        )
                                        .await;
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, msg);
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::Inspect { seq, target } => {
                                        let sess = session.clone();
                                        let snap_arc = snap_clone.clone();
                                        tokio::spawn(async move {
                                            let preview = handle_inspect(&sess, seq, &target).await;
                                            if let Ok(mut s) = snap_arc.lock() {
                                                if s.preview.as_ref().is_none_or(|p| p.seq <= seq) {
                                                    s.preview = Some(preview);
                                                }
                                            }
                                            signal_fd(wake_raw_fd);
                                        });
                                    }
                                    EngineCommand::Pause(ids) => {
                                        for h in ids.into_iter().filter_map(|id| session.get(TorrentIdOrHash::Id(id))) {
                                            let _ = session.pause(&h).await;
                                        }
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, None);
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::Resume(ids) => {
                                        for h in ids.into_iter().filter_map(|id| session.get(TorrentIdOrHash::Id(id))) {
                                            let _ = session.unpause(&h).await;
                                        }
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, None);
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::PauseAll => {
                                        let handles: Vec<_> = session.with_torrents(|it| it.map(|(_, h)| h.clone()).collect());
                                        for h in handles {
                                            let _ = session.pause(&h).await;
                                        }
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, Some(tr::all_paused().into()));
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::ResumeAll => {
                                        let handles: Vec<_> = session.with_torrents(|it| it.map(|(_, h)| h.clone()).collect());
                                        for h in handles {
                                            let _ = session.unpause(&h).await;
                                        }
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, Some(tr::all_resumed().into()));
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::Delete { ids, delete_files } => {
                                        let n = ids.len();
                                        let (mut failed, mut why) = (0, String::new());
                                        for id in ids {
                                            if let Err(e) = session.delete(TorrentIdOrHash::Id(id), delete_files).await {
                                                failed += 1;
                                                why = e.to_string();
                                            }
                                            speed_hist.remove(&id);
                                            known_finished.remove(&id);
                                        }
                                        let msg = Some(match (failed, n) {
                                            (0, 1) if delete_files => tr::files_deleted().into(),
                                            (0, 1) => tr::task_removed().into(),
                                            (0, _) if delete_files => tr::many_deleted(n),
                                            (0, _) => tr::many_removed(n),
                                            (_, 1) => tr::delete_failed(why),
                                            _ => tr::some_failed(failed, n, why),
                                        });
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, msg);
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::ToggleFile { id, file_index } => {
                                        if let Some(h) = session.get(TorrentIdOrHash::Id(id)) {
                                            let total_files = h.with_metadata(|m| m.file_infos.len()).unwrap_or(0);
                                            if file_index < total_files {
                                                let mut selected: HashSet<usize> = match h.only_files() {
                                                    Some(v) => v.into_iter().collect(),
                                                    None => (0..total_files).collect(),
                                                };
                                                if selected.contains(&file_index) {
                                                    if selected.len() > 1 {
                                                        selected.remove(&file_index);
                                                    }
                                                } else {
                                                    selected.insert(file_index);
                                                }
                                                let _ = session.update_only_files(&h, &selected).await;
                                            }
                                        }
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, None);
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::ToggleDirFiles { id, file_indices } => {
                                        let mut toast_msg = None;
                                        if let Some(h) = session.get(TorrentIdOrHash::Id(id)) {
                                            let total_files = h.with_metadata(|m| m.file_infos.len()).unwrap_or(0);
                                            let valid: Vec<usize> = file_indices
                                                .into_iter()
                                                .filter(|&i| i < total_files)
                                                .collect();
                                            if !valid.is_empty() {
                                                let mut selected: HashSet<usize> = match h.only_files() {
                                                    Some(v) => v.into_iter().collect(),
                                                    None => (0..total_files).collect(),
                                                };
                                                let all_selected = valid.iter().all(|i| selected.contains(i));
                                                if all_selected {
                                                    let remaining = selected
                                                        .iter()
                                                        .filter(|i| !valid.contains(i))
                                                        .count();
                                                    if remaining == 0 {
                                                        toast_msg = Some(tr::keep_one_file().into());
                                                    } else {
                                                        for i in valid {
                                                            selected.remove(&i);
                                                        }
                                                        let _ = session.update_only_files(&h, &selected).await;
                                                    }
                                                } else {
                                                    for i in valid {
                                                        selected.insert(i);
                                                    }
                                                    let _ = session.update_only_files(&h, &selected).await;
                                                }
                                            }
                                        }
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, toast_msg);
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::SelectAllFiles { id } => {
                                        if let Some(h) = session.get(TorrentIdOrHash::Id(id)) {
                                            let total_files = h.with_metadata(|m| m.file_infos.len()).unwrap_or(0);
                                            if total_files > 0 {
                                                let all: HashSet<usize> = (0..total_files).collect();
                                                let _ = session.update_only_files(&h, &all).await;
                                            }
                                        }
                                        refresh_snapshot(&session, &snap_clone, &mut speed_hist, &mut known_finished, false, None);
                                        signal_fd(wake_raw_fd);
                                    }
                                    EngineCommand::SetRateLimits { download_bps, upload_bps } => {
                                        session.ratelimits.set_download_bps(download_bps);
                                        session.ratelimits.set_upload_bps(upload_bps);
                                        signal_fd(wake_raw_fd);
                                    }
                                }
                            }
                        }
                    }
                });
                rt.shutdown_timeout(Duration::from_millis(200));
            })
            .map_err(tr::engine_thread_failed)?;

        Ok(Self {
            tx,
            snapshot,
            thread: Some(thread),
        })
    }

    pub fn send(&self, cmd: EngineCommand) {
        let _ = self.tx.send(cmd);
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        self.snapshot.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn shutdown(mut self) {
        let _ = self.tx.send(EngineCommand::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

async fn handle_add(
    session: &Arc<Session>,
    default_download_dir: &Path,
    target: &str,
    output_folder: Option<&Path>,
    only_files: Option<Vec<usize>>,
) -> Option<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Some(tr::target_missing().into());
    }
    let add = if trimmed.starts_with("magnet:?")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        AddTorrent::from_url(trimmed)
    } else {
        match AddTorrent::from_local_filename(trimmed) {
            Ok(a) => a,
            Err(e) => return Some(tr::torrent_read_failed(e)),
        }
    };

    // Pass `output_folder: None` when targeting the default download directory so librqbit
    // uses `get_default_subfolder_for_torrent` and puts multi-file torrents in `<name>/`
    // rather than dumping files directly into the root of ~/Downloads.
    let effective_output = output_folder
        .filter(|p| *p != default_download_dir)
        .map(|p| p.to_string_lossy().into_owned());

    let opts = AddTorrentOptions {
        paused: false,
        overwrite: true,
        output_folder: effective_output,
        only_files,
        ..Default::default()
    };

    match session.add_torrent(add, Some(opts)).await {
        Ok(resp) => {
            if resp.into_handle().is_some() {
                Some(tr::task_added().into())
            } else {
                Some(tr::task_parsed().into())
            }
        }
        Err(e) => Some(tr::add_failed(e)),
    }
}

async fn handle_inspect(session: &Arc<Session>, seq: u64, target: &str) -> TorrentPreview {
    let trimmed = target.trim();
    let add = if trimmed.starts_with("magnet:?")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        AddTorrent::from_url(trimmed)
    } else {
        match AddTorrent::from_local_filename(trimmed) {
            Ok(a) => a,
            Err(e) => {
                return TorrentPreview {
                    seq,
                    name: String::new(),
                    files: Vec::new(),
                    error: Some(tr::torrent_read_failed(e)),
                };
            }
        }
    };

    let opts = AddTorrentOptions {
        list_only: true,
        ..Default::default()
    };

    match session.add_torrent(add, Some(opts)).await {
        Ok(librqbit::AddTorrentResponse::ListOnly(resp)) => {
            let name = resp
                .info
                .name()
                .map(|c| c.into_owned())
                .unwrap_or_else(|| tr::unnamed_torrent().into());
            let files = resp
                .info
                .iter_file_details()
                .enumerate()
                .map(|(i, fd)| PreviewFile {
                    index: i,
                    path: fd.filename.to_pathbuf().to_string_lossy().into_owned(),
                    len: fd.len,
                    selected: true,
                })
                .collect();
            TorrentPreview {
                seq,
                name,
                files,
                error: None,
            }
        }
        Ok(_) => TorrentPreview {
            seq,
            name: String::new(),
            files: Vec::new(),
            error: Some(tr::already_added().into()),
        },
        Err(e) => TorrentPreview {
            seq,
            name: String::new(),
            files: Vec::new(),
            error: Some(tr::parse_failed(e)),
        },
    }
}

fn refresh_snapshot(
    session: &Arc<Session>,
    snap_arc: &Arc<Mutex<EngineSnapshot>>,
    speed_hist: &mut HashMap<usize, Vec<u64>>,
    known_finished: &mut HashSet<usize>,
    notify_on_finish: bool,
    status_override: Option<String>,
) {
    let mut torrents = Vec::new();
    let mut total_down = 0u64;
    let mut total_up = 0u64;

    let handles: Vec<_> = session.with_torrents(|iter| {
        iter.map(|(id, h)| (id, h.clone())).collect()
    });
    for (id, handle) in handles {
            let st = handle.stats();
            let (down_bps, up_bps, live_peers, seen_peers) = if let Some(live) = &st.live {
                (
                    live.download_speed.as_bytes(),
                    live.upload_speed.as_bytes(),
                    live.snapshot.peer_stats.live as usize,
                    live.snapshot.peer_stats.seen as usize,
                )
            } else {
                (0, 0, 0, 0)
            };
            let eta_secs = if !st.finished && down_bps > 0 && st.total_bytes > st.progress_bytes {
                Some((st.total_bytes - st.progress_bytes) / down_bps)
            } else {
                None
            };

            total_down = total_down.saturating_add(down_bps);
            total_up = total_up.saturating_add(up_bps);

            let phase = match st.state {
                TorrentStatsState::Error => TorrentPhase::Error,
                TorrentStatsState::Paused => TorrentPhase::Paused,
                TorrentStatsState::Initializing { paused: true } => TorrentPhase::Paused,
                TorrentStatsState::Initializing { paused: false } => TorrentPhase::Initializing,
                TorrentStatsState::Live => {
                    if st.finished {
                        TorrentPhase::Seeding
                    } else {
                        TorrentPhase::Downloading
                    }
                }
            };

            let name = handle
                .name()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("magnet:{}", &handle.info_hash().as_string()[..12]));

            if notify_on_finish && st.finished && known_finished.insert(id) {
                send_desktop_notification(tr::download_complete(), &name);
            }

            let selected_set: Option<HashSet<usize>> =
                handle.only_files().map(|v| v.into_iter().collect());
            let files = handle
                .with_metadata(|m| {
                    m.file_infos
                        .iter()
                        .enumerate()
                        .map(|(i, fi)| TorrentFileEntry {
                            index: i,
                            path: fi.relative_filename.to_string_lossy().into_owned(),
                            len: fi.len,
                            progress_bytes: st.file_progress.get(i).copied().unwrap_or(0),
                            selected: selected_set.as_ref().is_none_or(|s| s.contains(&i)),
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            let trackers: Vec<String> = handle
                .shared()
                .trackers
                .iter()
                .map(|u| u.to_string())
                .collect();

            let hist = speed_hist.entry(id).or_default();
            hist.push(down_bps);
            if hist.len() > 48 {
                hist.remove(0);
            }

            torrents.push(TorrentView {
                id,
                info_hash: handle.info_hash().as_string(),
                name,
                phase,
                progress_bytes: st.progress_bytes,
                total_bytes: st.total_bytes,
                uploaded_bytes: st.uploaded_bytes,
                down_bps,
                up_bps,
                eta_secs,
                live_peers,
                seen_peers,
                output_folder: handle.output_folder().to_path_buf(),
                error: st.error,
                files,
                trackers,
                finished: st.finished,
                speed_history: hist.clone(),
            });
    }

    torrents.sort_by_key(|t| t.id);

    if let Ok(mut snap) = snap_arc.lock() {
        snap.torrents = torrents;
        snap.total_down_bps = total_down;
        snap.total_up_bps = total_up;
        snap.listen_port = session.announce_port();
        snap.dht_enabled = session.get_dht().is_some();
        snap.ready = true;
        if let Some(msg) = status_override {
            snap.status_message = Some(msg);
        }
    }
}

fn send_desktop_notification(title: &str, body: &str) {
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "srstorrent", title, body])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn signal_fd(raw_fd: i32) {
    let val: u64 = 1;
    unsafe {
        libc::write(raw_fd, (&val as *const u64).cast(), 8);
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_torrent(progress: u64, total: u64, uploaded: u64, finished: bool) -> TorrentView {
        TorrentView {
            id: 0,
            info_hash: "0123456789abcdef0123456789abcdef01234567".into(),
            name: "Arch Linux 2026.iso".into(),
            phase: TorrentPhase::Downloading,
            progress_bytes: progress,
            total_bytes: total,
            uploaded_bytes: uploaded,
            down_bps: 0,
            up_bps: 0,
            eta_secs: None,
            live_peers: 0,
            seen_peers: 0,
            output_folder: PathBuf::from("/tmp"),
            error: None,
            files: vec![],
            trackers: vec![],
            finished,
            speed_history: vec![],
        }
    }

    #[test]
    fn magnet_uri_encodes_spaces_and_hash() {
        let t = dummy_torrent(0, 100, 0, false);
        assert_eq!(
            t.magnet_uri(),
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Arch%20Linux%202026.iso"
        );
    }

    #[test]
    fn zero_byte_torrent_does_not_divide_by_zero() {
        let t0 = dummy_torrent(0, 0, 0, false);
        assert_eq!(t0.progress_ratio(), 0.0);
        assert_eq!(t0.share_ratio(), 0.0);
        let t1 = dummy_torrent(0, 0, 0, true);
        assert_eq!(t1.progress_ratio(), 1.0);
    }
}
