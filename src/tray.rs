use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use ksni::blocking::TrayMethods;

use crate::tr;

#[derive(Clone, Copy, Debug)]
pub enum TrayEvent {
    ToggleWindow,
    ResumeAll,
    PauseAll,
    Quit,
}

struct SrsTray {
    tx: Sender<TrayEvent>,
    wake_fd: i32,
}

impl SrsTray {
    fn emit(&self, ev: TrayEvent) {
        let _ = self.tx.send(ev);
        let val: u64 = 1;
        unsafe {
            libc::write(self.wake_fd, (&val as *const u64).cast(), 8);
        }
    }
}

impl ksni::Tray for SrsTray {
    fn id(&self) -> String {
        "srstorrent".into()
    }

    fn title(&self) -> String {
        tr::app_name().into()
    }

    fn icon_name(&self) -> String {
        "srstorrent-symbolic".into()
    }

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        self.emit(TrayEvent::ToggleWindow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: tr::tray_toggle().into(),
                activate: Box::new(|this: &mut Self, _| this.emit(TrayEvent::ToggleWindow)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: tr::resume_all().into(),
                activate: Box::new(|this: &mut Self, _| this.emit(TrayEvent::ResumeAll)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: tr::pause_all().into(),
                activate: Box::new(|this: &mut Self, _| this.emit(TrayEvent::PauseAll)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: tr::tray_quit().into(),
                activate: Box::new(|this: &mut Self, _| this.emit(TrayEvent::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct TrayHandle {
    handle: Arc<Mutex<Option<ksni::blocking::Handle<SrsTray>>>>,
}

impl TrayHandle {
    pub fn spawn(tx: Sender<TrayEvent>, wake_fd: i32) -> Self {
        let slot = Arc::new(Mutex::new(None));
        let slot_bg = slot.clone();
        let _ = std::thread::Builder::new()
            .name("sni-tray".into())
            .spawn(move || {
                let tray = SrsTray { tx, wake_fd };
                if let Ok(h) = tray.spawn()
                    && let Ok(mut guard) = slot_bg.lock()
                {
                    *guard = Some(h);
                }
            });
        Self { handle: slot }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.handle.lock()
            && let Some(h) = guard.take()
        {
            h.shutdown();
        }
    }
}
