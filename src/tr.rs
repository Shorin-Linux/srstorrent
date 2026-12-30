//! Every text the user can read, in English and Chinese.
//!
//! To add one, write a line in the table below and call it as `tr::name()`. A line with only one
//! language does not compile, a line nobody calls gives a warning, and a test fails when Chinese
//! is written anywhere else in the source.

use std::fmt::Display;

/// `name = "English", "中文";` makes `fn name() -> &'static str`.
/// `name(a, b) = "… {a} {b}", "… {a} {b}";` makes `fn name(a, b) -> String`.
macro_rules! texts {
    (@one $name:ident = $en:literal, $zh:literal) => {
        pub fn $name() -> &'static str {
            if chinese() { $zh } else { $en }
        }
    };
    (@one $name:ident ($($arg:ident),+) = $en:literal, $zh:literal) => {
        pub fn $name($($arg: impl Display),+) -> String {
            if chinese() { format!($zh) } else { format!($en) }
        }
    };
    ($($name:ident $(($($arg:ident),+))? = $en:literal, $zh:literal;)+) => {
        $(texts!(@one $name $(($($arg),+))? = $en, $zh);)+
        #[cfg(test)]
        const ALL: &[(&str, &str, &str)] = &[$((stringify!($name), $en, $zh)),+];
    };
}

texts! {
    app_name = "srstorrent", "种子下载器";
    title_downloading(speed) = "srstorrent — ↓ {speed}", "种子下载器 — ↓ {speed}";

    // Command line
    help(version) = "\
srstorrent {version} - Tiny, fast, Wayland-native BitTorrent client

Usage:
  srstorrent [options] [magnet link or .torrent file...]

Options:
  --minimized           Start in the tray
  --config-dir <dir>    Keep settings and data in this folder
  -q, --quit            Quit the running srstorrent
  -h, --help            Show this help
  -V, --version         Show the version", "\
srstorrent {version} - 极简、极速的 Wayland 原生 BitTorrent 客户端

用法:
  srstorrent [选项] [磁力链接或 .torrent 文件...]

选项:
  --minimized           启动后最小化到托盘
  --config-dir <目录>   指定独立的配置与数据目录
  -q, --quit            退出正在运行的 srstorrent
  -h, --help            显示帮助
  -V, --version         显示版本";
    config_dir_missing = "--config-dir needs a folder", "--config-dir 需要指定目录路径";
    warning(e) = "Warning: {e}", "警告: {e}";
    render_error(e) = "Drawing failed: {e}", "渲染错误: {e}";
    event_loop_ended(e) = "Wayland event loop ended: {e}", "Wayland 事件循环结束: {e}";

    // Header, filters and task list
    add = "Add", "添加";
    search_hint = "Search", "搜索";
    filter_all = "All", "全部";
    filter_downloading = "Downloading", "下载中";
    filter_seeding = "Seeding", "做种";
    filter_paused = "Paused", "已暂停";
    empty_title = "No downloads yet", "暂无下载任务";
    empty_hint = "Drop a torrent file here, or paste a magnet link", "拖入种子文件，或粘贴磁力链接";
    no_match_title = "No torrents match", "没有匹配的任务";
    phase_downloading = "Downloading", "下载中";
    phase_connecting = "Connecting", "连接中";
    phase_seeding = "Seeding", "做种中";
    phase_paused = "Paused", "已暂停";
    phase_error = "Error", "错误";
    getting_metadata = "Getting metadata…", "获取元数据…";
    row_downloading(size, speed, eta, peers, s) =
        "{size}  ·  ↓ {speed}  ·  {eta} left  ·  {peers} peer{s}",
        "{size}  ·  ↓ {speed}  ·  剩余 {eta}  ·  {peers} 节点";
    row_seeding(size, speed, ratio) =
        "{size}  ·  ↑ {speed}  ·  Ratio {ratio:.2}",
        "{size}  ·  ↑ {speed}  ·  分享率 {ratio:.2}";
    eta_days(d, h) = "{d}d {h}h", "{d}天 {h}时";
    eta_hours(h, m) = "{h}h {m}m", "{h}时 {m}分";
    eta_minutes(m, s) = "{m}m {s}s", "{m}分 {s}秒";
    eta_seconds(s) = "{s}s", "{s}秒";
    task_count(n, s) = "{n} torrent{s}", "{n} 个任务";
    selected_count(n, all) = "{n} of {all} selected", "已选 {n} / {all} 个任务";

    // Details
    tab_overview = "Overview", "概览";
    tab_files(n) = "Files {n}", "文件 {n}";
    tab_trackers(n) = "Trackers {n}", "Tracker {n}";
    select_all = "Select all", "全选";
    select_none = "Select none", "全不选";
    location = "Location", "保存位置";
    info_hash = "Info hash", "特征码";
    transfer = "Transfer", "传输统计";
    transfer_value(down, up, ratio) =
        "{down} down · {up} up · Ratio {ratio:.2}",
        "已下载 {down} · 已上传 {up} · 分享率 {ratio:.2}";
    peers = "Peers", "节点";
    peers_value(live, seen) = "{live} active / {seen} found", "活跃 {live} / 已发现 {seen}";
    download_speed = "Download speed", "下载速度";
    waiting_for_files = "Waiting for metadata…", "等待元数据…";
    items(n, s) = "{n} item{s}", "{n} 项";
    items_of(n, all, s) = "{n}/{all} item{s}", "{n}/{all} 项";
    no_trackers = "No trackers, only DHT and PEX", "无 Tracker，仅使用 DHT 和 PEX";

    // Menus and tray
    add_task = "Add torrent", "添加任务";
    resume_all = "Resume all", "全部继续";
    pause_all = "Pause all", "全部暂停";
    settings = "Settings", "设置";
    shortcuts = "Keyboard shortcuts", "快捷键";
    about = "About srstorrent", "关于种子下载器";
    quit = "Quit", "退出";
    menu_resume = "Resume", "继续任务";
    menu_pause = "Pause", "暂停任务";
    menu_open_folder = "Open folder", "打开所在目录";
    menu_copy_magnet = "Copy magnet link", "复制磁力链接";
    menu_choose_files = "Choose files", "选择下载文件";
    menu_remove = "Remove…", "移除任务…";
    space_key = "Space", "空格";
    tray_toggle = "Show / hide window", "显示 / 隐藏窗口";
    tray_quit = "Quit srstorrent", "退出种子下载器";

    // Add dialog
    target_label = "Magnet link or torrent file", "磁力链接或种子文件";
    file = "File", "文件";
    browse = "Browse", "浏览";
    cancel = "Cancel", "取消";
    expand = "Expand", "展开";
    collapse = "Collapse", "折叠";
    reading_torrent = "Reading the torrent… You can download it right away.", "正在解析种子内容，也可以直接下载…";
    save_to = "Save to", "保存目录";
    download_now = "Download", "直接下载";
    cannot_read = "Can't read", "解析失败";
    show_files = "Show files", "解析文件";
    start_download = "Download", "开始下载";

    // Remove and close dialogs
    remove_one = "Remove this torrent?", "移除任务？";
    remove_many(n) = "Remove {n} torrents?", "移除 {n} 个任务？";
    delete_files_too = "Also delete the downloaded files", "同时删除本地文件";
    remove = "Remove", "移除";
    still_running = "Downloads are still running", "有任务正在运行";
    still_running_hint = "Minimize to the tray to keep downloading, or quit now.", "可以最小化到托盘继续下载，或直接退出。";
    remember_choice = "Remember my choice", "记住选择";
    minimize_to_tray = "Minimize to tray", "最小化到托盘";

    // Settings, shortcuts and about
    default_dir = "Download folder", "下载目录";
    speed_limit = "Speed limit", "限速";
    no_limit = "No limit", "不限";
    on_close = "On close", "关闭窗口时";
    ask_every_time = "Ask every time", "每次询问";
    quit_directly = "Quit", "直接退出";
    save = "Save", "保存";
    close = "Close", "关闭";
    key_paste = "Paste a magnet link", "粘贴磁力链接";
    key_search = "Search", "搜索任务";
    key_several = "Select several", "多选";
    key_pause = "Pause / resume", "暂停 / 继续";
    key_details = "Show / hide details", "显示 / 隐藏详情";
    key_remove = "Remove", "移除任务";
    key_escape = "Close a dialog or menu", "关闭弹窗或菜单";
    tagline = "A light BitTorrent client, written in Rust", "由 Rust 编写的极简 BT 下载工具";
    version_line(v) = "v{v} · MIT License", "v{v} · MIT 许可证";

    // Short messages
    dropped = "Dropped torrents received", "已接收拖入的种子";
    all_resumed = "All torrents resumed", "已全部继续";
    all_paused = "All torrents paused", "已全部暂停";
    magnet_copied = "Magnet link copied", "已复制磁力链接";
    magnets_copied(n) = "{n} magnet links copied", "已复制 {n} 个磁力链接";
    target_missing = "Enter a magnet link or the path of a .torrent file", "请输入磁力链接或 .torrent 文件路径";
    pick_one_file = "Select at least one file", "请至少选择一个文件";
    saved = "Saved", "已保存";
    clipboard_empty = "The clipboard is empty", "剪贴板为空";

    // File and folder dialogs
    choose_torrent = "Choose a torrent file", "选择种子文件";
    choose_folder = "Choose a download folder", "选择保存目录";
    torrent_filter = "BitTorrent files", "BitTorrent 种子";
    dialog_already_open = "The file dialog is already open", "选择窗口已经打开";
    dialog_unavailable = "Can't open a file dialog: no desktop portal, zenity or kdialog. Type the path instead.",
        "打不开选择窗口：没有可用的桌面门户、zenity 或 kdialog，请直接输入路径";
    dialog_nothing_chosen = "The file dialog closed without a choice", "选择窗口已关闭，没有选中任何内容";
    dialog_bad_path = "Can't use that location, choose one on this computer", "无法使用这个位置，请选择本机上的路径";

    // Engine
    engine_thread_failed(e) = "Couldn't start the BitTorrent thread: {e}", "无法启动 BT 引擎线程: {e}";
    tokio_failed(e) = "Couldn't start Tokio: {e}", "Tokio 启动失败: {e}";
    session_failed(e) = "Couldn't set up the BitTorrent engine: {e}", "BT 引擎初始化失败: {e}";
    files_deleted = "Torrent and its files deleted", "已删除任务及本地文件";
    task_removed = "Torrent removed", "已移除任务";
    many_deleted(n) = "{n} torrents and their files deleted", "已删除 {n} 个任务及本地文件";
    many_removed(n) = "{n} torrents removed", "已移除 {n} 个任务";
    delete_failed(e) = "Couldn't remove the torrent: {e}", "删除失败: {e}";
    some_failed(failed, n, e) = "Couldn't remove {failed} of {n}: {e}", "{n} 个中有 {failed} 个删除失败: {e}";
    settings_unreadable(path, e, kept) =
        "{path}: {e}. The default settings are used, and the old file is kept as {kept}",
        "{path}: {e}，已使用默认设置，原文件另存为 {kept}";
    keep_one_file = "At least one file has to stay selected", "至少保留一个下载文件";
    torrent_read_failed(e) = "Couldn't read the torrent file: {e}", "读取种子文件失败: {e}";
    task_added = "Download added", "已添加下载任务";
    task_parsed = "Torrent read", "任务已解析";
    add_failed(e) = "Couldn't add the torrent: {e}", "添加任务失败: {e}";
    unnamed_torrent = "Unnamed torrent", "未命名种子";
    already_added = "This torrent is already in the list", "该任务已在下载列表中";
    parse_failed(e) = "Couldn't read the torrent: {e}", "解析失败: {e}";
    download_complete = "Download complete", "下载完成";

    // Start-up and Wayland errors
    eventfd_failed = "Couldn't create an eventfd", "创建 eventfd 失败";
    socket_failed(path, e) = "Couldn't bind the single-instance socket {path}: {e}", "无法绑定单实例 socket {path}: {e}";
    ipc_thread_failed(e) = "Couldn't start the IPC thread: {e}", "启动 IPC 线程失败: {e}";
    shm_stride_overflow = "SHM row is too wide", "SHM 行宽溢出";
    shm_too_large = "SHM buffer is too large", "SHM 缓冲区过大";
    call_failed(name) = "{name} failed", "{name} 失败";
    shm_map_failed = "Couldn't map shared memory", "mmap 共享内存失败";
    shm_remap_failed = "Couldn't resize shared memory", "mremap 共享内存失败";
    wayland_connect_failed(e) = "Couldn't connect to the Wayland compositor: {e}", "无法连接到 Wayland 合成器: {e}";
    wayland_init_failed(e) = "Wayland setup failed: {e}", "Wayland 初始化失败: {e}";
    compositor_lacks(name) = "The compositor doesn't support {name}", "合成器缺少 {name}";
    wayland_configure_failed(e) = "Couldn't set up the Wayland window: {e}", "Wayland 配置窗口失败: {e}";
    window_size_overflow = "The Wayland window is too large", "Wayland 窗口尺寸溢出";
    missing(name) = "{name} is missing", "缺少 {name}";
    no_free_buffer = "No free SHM buffer", "没有可用的 SHM 缓冲区";
    surface_failed = "Couldn't make a drawing surface for the SHM buffer", "无法为 SHM 缓冲区创建绘图表面";
    wayland_dispatch_failed(e) = "Wayland event error: {e}", "Wayland 事件分发错误: {e}";
    wayland_write_failed(e) = "Wayland write failed: {e}", "Wayland 写入失败: {e}";
    wayland_poll_failed(e) = "Wayland poll failed: {e}", "Wayland poll 失败: {e}";
    wayland_disconnected = "Lost the connection to the Wayland compositor", "Wayland 连接已断开";
    wayland_read_failed(e) = "Wayland read failed: {e}", "Wayland 读取失败: {e}";
}

/// The English plural ending for `n` things.
pub fn s(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(not(test))]
fn chinese() -> bool {
    static CHINESE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CHINESE.get_or_init(|| wants_chinese(|name| std::env::var(name).ok()))
}

#[cfg(test)]
thread_local!(static CHINESE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

#[cfg(test)]
fn chinese() -> bool {
    CHINESE.get()
}

#[cfg(test)]
pub fn use_chinese(on: bool) {
    CHINESE.set(on);
}

/// Pick the language as gettext does: the first of LC_ALL, LC_MESSAGES and LANG that is set is
/// the locale; unless that is C, the first language in LANGUAGE that we have goes before it.
fn wants_chinese(var: impl Fn(&str) -> Option<String>) -> bool {
    let set = |name| var(name).filter(|v| !v.is_empty());
    let language = |tag: &str| {
        let end = tag.find(['_', '-', '.', '@']).unwrap_or(tag.len());
        tag[..end].to_ascii_lowercase()
    };
    let Some(locale) = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(set) else {
        return false;
    };
    let locale = language(&locale);
    if locale == "c" || locale == "posix" {
        return false;
    }
    set("LANGUAGE")
        .and_then(|list| list.split(':').map(language).find(|l| l == "zh" || l == "en"))
        .unwrap_or(locale)
        == "zh"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_han(s: &str) -> bool {
        s.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
    }

    fn placeholders(text: &str) -> Vec<&str> {
        let mut out: Vec<&str> = text
            .split('{')
            .skip(1)
            .map(|p| p.split('}').next().unwrap())
            .filter(|p| *p != "s") // the English plural ending
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn language_follows_the_locale_variables() {
        let zh = |vars: &[(&str, &str)]| {
            wants_chinese(|name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string()))
        };
        assert!(!zh(&[]));
        assert!(zh(&[("LANG", "zh_CN.UTF-8")]));
        assert!(zh(&[("LANG", "zh_TW")]));
        assert!(zh(&[("LANG", "zh")]));
        assert!(!zh(&[("LANG", "zha_CN.UTF-8")]));
        assert!(!zh(&[("LANG", "en_US.UTF-8")]));
        assert!(!zh(&[("LANG", "ja_JP.UTF-8")]));
        // LC_ALL beats LC_MESSAGES beats LANG, and an empty one counts as unset
        assert!(!zh(&[("LC_ALL", "en_US.UTF-8"), ("LC_MESSAGES", "zh_CN.UTF-8"), ("LANG", "zh_CN.UTF-8")]));
        assert!(zh(&[("LC_MESSAGES", "zh_CN.UTF-8"), ("LANG", "en_US.UTF-8")]));
        assert!(zh(&[("LC_ALL", ""), ("LC_MESSAGES", ""), ("LANG", "zh_CN.UTF-8")]));
        // LANGUAGE goes first, skipping what we don't have, but not in the C locale
        assert!(zh(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "zh_CN:en")]));
        assert!(!zh(&[("LANG", "zh_CN.UTF-8"), ("LANGUAGE", "en_US:zh_CN")]));
        assert!(zh(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "ja:zh_CN:en")]));
        assert!(zh(&[("LANG", "zh_CN.UTF-8"), ("LANGUAGE", "ja")]));
        assert!(zh(&[("LANG", "zh_CN.UTF-8"), ("LANGUAGE", "")]));
        assert!(!zh(&[("LC_ALL", "C"), ("LANG", "zh_CN.UTF-8"), ("LANGUAGE", "zh_CN")]));
        assert!(!zh(&[("LANG", "C.UTF-8"), ("LANGUAGE", "zh_CN")]));
        assert!(!zh(&[("LANGUAGE", "zh_CN")]));
    }

    #[test]
    fn every_text_has_both_languages() {
        for (name, en, zh) in ALL {
            assert!(!en.trim().is_empty() && !zh.trim().is_empty(), "{name} is empty");
            assert!(!has_han(en), "{name}: Chinese in the English text");
            assert!(has_han(zh) || *name == "tab_trackers", "{name}: no Chinese in the Chinese text");
            assert_eq!(placeholders(en), placeholders(zh), "{name}: the two languages show different things");
        }
    }

    #[test]
    fn no_chinese_outside_the_table() {
        let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        for entry in std::fs::read_dir(src).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with("tr.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (i, line) in code.lines().enumerate() {
                let line = line.split("// ").next().unwrap();
                assert!(!has_han(line), "{}:{}: move this text to tr.rs", path.display(), i + 1);
            }
        }
    }

    #[test]
    fn plurals_and_switching() {
        assert_eq!(task_count(1, s(1)), "1 torrent");
        assert_eq!(task_count(0, s(0)), "0 torrents");
        assert_eq!(items_of(1, 12, s(12)), "1/12 items");
        use_chinese(true);
        assert_eq!(task_count(2, s(2)), "2 个任务");
        assert_eq!(cancel(), "取消");
    }
}
