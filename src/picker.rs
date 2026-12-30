//! File and folder dialogs, without holding up the window.
//!
//! The desktop portal comes first, then zenity, then kdialog. The next one only gets a turn when
//! the one before could not show a dialog at all: after the user closed one, no second one opens.
//! Each dialog has a thread of its own that ends with it, so this costs nothing until it is used.

use std::collections::HashMap;
use std::io::Read;
use std::pin::pin;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};
use zbus::{Connection, MatchRule, Message, MessageStream, OwnedObjectPath, OwnedVariant, Variant};

use crate::{tr, uri};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const REQUEST: &str = "org.freedesktop.portal.Request";

/// How long the portal may take to accept the request. It may have to be started first.
const ACCEPT: Duration = Duration::from_secs(8);
/// A dialog that ends this soon without an answer never got to the screen.
const NEVER_SHOWN: Duration = Duration::from_millis(700);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Torrent,
    Folder,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Picked(String),
    Cancelled,
    /// No path, and something the user should read.
    Failed(&'static str),
}

/// `None`: this way of asking could not show a dialog, try the next.
type Answer = Option<Outcome>;

struct Open {
    /// Dropping this closes the dialog.
    _stop: oneshot::Sender<()>,
    id: u64,
    want: Want,
    owner: u64,
}

pub struct Picker {
    tx: Sender<(u64, Outcome)>,
    rx: Receiver<(u64, Outcome)>,
    wake_fd: i32,
    last_id: u64,
    open: Option<Open>,
    thread: Option<JoinHandle<()>>,
}

impl Picker {
    pub fn new(wake_fd: i32) -> Self {
        let (tx, rx) = channel();
        Self { tx, rx, wake_fd, last_id: 0, open: None, thread: None }
    }

    /// Who asked for the dialog that is open now.
    pub fn owner(&self) -> Option<u64> {
        self.open.as_ref().map(|o| o.owner)
    }

    /// Show a dialog, unless one is open already. `parent` is a portal window identifier,
    /// `owner` comes back from [`Picker::owner`].
    pub fn open(&mut self, want: Want, parent: String, owner: u64) {
        if self.open.is_some() {
            return;
        }
        self.last_id += 1;
        let id = self.last_id;
        let (stop, stopped) = oneshot::channel();
        let (tx, wake_fd) = (self.tx.clone(), self.wake_fd);
        let thread = std::thread::Builder::new().name("file-dialog".into()).spawn(move || {
            let outcome = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_or(Outcome::Failed(tr::dialog_unavailable()), |rt| {
                    rt.block_on(ask(want, &parent, id, stopped))
                });
            let _ = tx.send((id, outcome));
            let val: u64 = 1;
            unsafe {
                libc::write(wake_fd, (&val as *const u64).cast(), 8);
            }
        });
        match thread {
            Ok(t) => self.thread = Some(t),
            Err(_) => {
                let _ = self.tx.send((id, Outcome::Failed(tr::dialog_unavailable())));
            }
        }
        self.open = Some(Open { _stop: stop, id, want, owner });
    }

    /// Close the dialog and forget it: its answer has nowhere to go any more.
    pub fn cancel(&mut self) {
        self.open = None;
    }

    /// What was asked for and the answer, once there is one.
    pub fn poll(&mut self) -> Option<(Want, Outcome)> {
        while let Ok((id, outcome)) = self.rx.try_recv() {
            if let Some(open) = self.open.take_if(|o| o.id == id) {
                return Some((open.want, outcome));
            }
        }
        None
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.cancel();
        // Give the thread a moment to take its dialog off the screen, but never hang on it.
        let since = Instant::now();
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) && since.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

async fn ask(want: Want, parent: &str, id: u64, mut stop: oneshot::Receiver<()>) -> Outcome {
    if let Some(outcome) = portal(want, parent, id, &mut stop).await {
        return outcome;
    }
    for (program, args) in programs(want) {
        if let Some(outcome) = run(program, &args, &mut stop).await {
            return outcome;
        }
    }
    Outcome::Failed(tr::dialog_unavailable())
}

/// Connect and start listening. This comes before asking, so that not even an instant answer is
/// missed: once for what the user chose, once for the portal going away.
async fn listen() -> zbus::Result<(Connection, MessageStream, MessageStream)> {
    let conn = Connection::session().await?;
    let signal = || MatchRule::builder().msg_type(zbus::message::Type::Signal);
    let answers = signal().sender(PORTAL).interface(REQUEST).member("Response");
    let owners = signal()
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .add_arg(PORTAL);
    let answers = MessageStream::for_match_rule(answers.build()?, &conn, None).await?;
    let owners = MessageStream::for_match_rule(owners.build()?, &conn, None).await?;
    Ok((conn, answers, owners))
}

async fn portal(want: Want, parent: &str, id: u64, stop: &mut oneshot::Receiver<()>) -> Answer {
    let (conn, mut answers, mut owners) = tokio::select! {
        r = timeout(ACCEPT, listen()) => r.ok()?.ok()?,
        _ = &mut *stop => return Some(Outcome::Cancelled),
    };

    // The portal derives the request's path from our bus name and this token.
    let token = format!("srstorrent_{}_{id}", std::process::id());
    let sender = conn.unique_name()?.as_str().trim_start_matches(':').replace('.', "_");
    let expected = format!("{PORTAL_PATH}/request/{sender}/{token}");
    let (title, mut options) = match want {
        Want::Torrent => {
            let filter = (tr::torrent_filter(), vec![(0u32, "*.torrent")]);
            (tr::choose_torrent(), HashMap::from([("filters", Variant::from(vec![filter]))]))
        }
        Want::Folder => (tr::choose_folder(), HashMap::from([("directory", Variant::from(true))])),
    };
    options.insert("handle_token", Variant::from(token));

    let body = (parent, title, options);
    let started = Instant::now();
    let reply = {
        let call = conn.call_method(
            Some(PORTAL),
            PORTAL_PATH,
            Some("org.freedesktop.portal.FileChooser"),
            "OpenFile",
            &body,
        );
        tokio::select! {
            r = timeout(ACCEPT, call) => Some(r),
            _ = &mut *stop => None,
        }
    };
    let handle = match reply {
        Some(Ok(Ok(reply))) => reply
            .body()
            .deserialize::<OwnedObjectPath>()
            .map_or(expected, |p| p.to_string()),
        Some(Ok(Err(_))) => return None, // no portal, or none that can choose files
        late_or_stopped => {
            // It may still show the dialog later; take the request back.
            close(&conn, &expected).await;
            return late_or_stopped.is_none().then_some(Outcome::Cancelled);
        }
    };

    let answer = async {
        while let Some(Ok(msg)) = answers.next().await {
            if msg.header().path().is_some_and(|p| p.as_str() == handle) {
                return Some(msg);
            }
        }
        None
    };
    let gone = async {
        while let Some(Ok(msg)) = owners.next().await {
            let had_owner = msg
                .body()
                .deserialize::<(String, String, String)>()
                .is_ok_and(|(_, old, _)| !old.is_empty());
            if had_owner {
                break;
            }
        }
    };
    let answer = tokio::select! {
        biased;
        r = pin!(answer) => r.and_then(|msg| read_response(&msg)),
        _ = pin!(gone) => None,
        _ = &mut *stop => {
            close(&conn, &handle).await;
            return Some(Outcome::Cancelled);
        }
    };
    // Without an answer the dialog either never came up, or was on screen until something ended
    // it. Some portals say so when the user closes its window, so don't open another one then.
    answer.or_else(|| (started.elapsed() >= NEVER_SHOWN).then_some(Outcome::Failed(tr::dialog_nothing_chosen())))
}

/// None when the dialog ended without either a choice or a cancel.
fn read_response(msg: &Message) -> Option<Outcome> {
    let (code, mut results) = msg.body().deserialize::<(u32, HashMap<String, OwnedVariant>)>().ok()?;
    match code {
        0 => {
            let uris = results.remove("uris").and_then(|v| Vec::<String>::try_from(v).ok());
            let path = uris.and_then(|u| uri::file_path(u.first()?));
            Some(path.map_or(Outcome::Failed(tr::dialog_bad_path()), Outcome::Picked))
        }
        1 => Some(Outcome::Cancelled),
        _ => None,
    }
}

async fn close(conn: &Connection, request: &str) {
    let call = conn.call_method(Some(PORTAL), request, Some(REQUEST), "Close", &());
    let _ = timeout(Duration::from_millis(300), call).await;
}

fn programs(want: Want) -> [(&'static str, Vec<String>); 2] {
    let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
    match want {
        Want::Torrent => {
            let (title, filter) = (tr::choose_torrent(), tr::torrent_filter());
            [
                (
                    "zenity",
                    args(&["--file-selection", "--title", title, "--file-filter", &format!("{filter} | *.torrent")]),
                ),
                (
                    "kdialog",
                    args(&["--title", title, "--getopenfilename", ".", &format!("*.torrent|{filter}")]),
                ),
            ]
        }
        Want::Folder => {
            let title = tr::choose_folder();
            [
                ("zenity", args(&["--file-selection", "--directory", "--title", title])),
                ("kdialog", args(&["--title", title, "--getexistingdirectory", "."])),
            ]
        }
    }
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill(); // does nothing once it has been waited for
        let _ = self.0.wait();
    }
}

async fn run(program: &str, args: &[String], stop: &mut oneshot::Receiver<()>) -> Answer {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map(KillOnDrop)
        .ok()?;
    let status = loop {
        if let Some(status) = child.0.try_wait().ok()? {
            break status;
        }
        tokio::select! {
            _ = sleep(Duration::from_millis(50)) => {}
            _ = &mut *stop => return Some(Outcome::Cancelled),
        }
    };
    match status.code() {
        Some(0) => {
            let mut out = Vec::new();
            child.0.stdout.take()?.read_to_end(&mut out).ok()?;
            if out.last() == Some(&b'\n') {
                out.pop();
            }
            let path = String::from_utf8(out).ok().filter(|p| p.starts_with('/'));
            Some(path.map_or(Outcome::Failed(tr::dialog_bad_path()), Outcome::Picked))
        }
        Some(1) => Some(Outcome::Cancelled),
        _ => None,
    }
}
