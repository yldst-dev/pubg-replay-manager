use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use flume::{Receiver, Sender};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    OpenWindow,
    ScanNow,
    UndoSwap,
    Quit,
}

#[derive(Debug, Clone)]
pub struct TrayStatusUpdate {
    pub tooltip: String,
    pub status_line: String,
}

pub struct TrayController {
    pub action_rx: Receiver<TrayAction>,
    status_tx: Sender<TrayStatusUpdate>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl TrayController {
    pub fn spawn() -> Self {
        let (action_tx, action_rx) = flume::unbounded();
        let (status_tx, status_rx) = flume::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = stop.clone();

        let worker = thread::Builder::new()
            .name("replay-tray-thread".to_string())
            .spawn(move || {
                run_tray_loop(action_tx, status_rx, stop_clone);
            })
            .ok();

        Self {
            action_rx,
            status_tx,
            stop,
            worker,
        }
    }

    pub fn update_status(&self, tooltip: impl Into<String>, status_line: impl Into<String>) {
        let _ = self.status_tx.try_send(TrayStatusUpdate {
            tooltip: tooltip.into(),
            status_line: status_line.into(),
        });
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Loads the unified app icon rendered directly from `assets/app-icon.svg` at build time
/// (embedded as Win32 Resource ID 1, with build-time rasterized 32x32 RGBA fallback).
#[cfg(windows)]
fn load_tray_icon() -> Option<tray_icon::Icon> {
    if let Ok(icon) = tray_icon::Icon::from_resource(1, Some((32, 32))) {
        return Some(icon);
    }
    const FALLBACK_RGBA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/app-icon-32.rgba"));
    tray_icon::Icon::from_rgba(FALLBACK_RGBA.to_vec(), 32, 32).ok()
}

#[cfg(windows)]
fn run_tray_loop(
    action_tx: Sender<TrayAction>,
    status_rx: Receiver<TrayStatusUpdate>,
    stop: Arc<AtomicBool>,
) {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };

    let Some(icon) = load_tray_icon() else {
        return;
    };

    let item_open = MenuItem::with_id("open", "창 열기 / 포커스", true, None);
    let item_scan = MenuItem::with_id("scan", "지금 Demos 스캔 및 백업", true, None);
    let item_undo = MenuItem::with_id("undo", "직전 슬롯 원복", true, None);
    let item_status = MenuItem::with_id("status", "상태: 감시 중", false, None);
    let item_quit = MenuItem::with_id("quit", "프로그램 종료", true, None);

    let menu = Menu::new();
    let _ = menu.append(&item_open);
    let _ = menu.append(&item_scan);
    let _ = menu.append(&item_undo);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_status);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_quit);

    let Ok(tray) = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("PUBG 다시 보기 무손실 백업 매니저")
        .with_icon(icon)
        .build()
    else {
        return;
    };

    let menu_rx = MenuEvent::receiver();
    let tray_rx = TrayIconEvent::receiver();

    while !stop.load(Ordering::SeqCst) {
        // Pump Win32 messages for the hidden tray notification window
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        while let Ok(ev) = menu_rx.try_recv() {
            match ev.id.0.as_str() {
                "open" => {
                    let _ = action_tx.send(TrayAction::OpenWindow);
                }
                "scan" => {
                    let _ = action_tx.send(TrayAction::ScanNow);
                }
                "undo" => {
                    let _ = action_tx.send(TrayAction::UndoSwap);
                }
                "quit" => {
                    let _ = action_tx.send(TrayAction::Quit);
                    return;
                }
                _ => {}
            }
        }

        while let Ok(ev) = tray_rx.try_recv() {
            match ev {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => {
                    let _ = action_tx.send(TrayAction::OpenWindow);
                }
                _ => {}
            }
        }

        while let Ok(upd) = status_rx.try_recv() {
            let _ = tray.set_tooltip(Some(&upd.tooltip));
            item_status.set_text(&upd.status_line);
        }

        thread::sleep(Duration::from_millis(30));
    }
}

#[cfg(not(windows))]
fn run_tray_loop(
    _action_tx: Sender<TrayAction>,
    status_rx: Receiver<TrayStatusUpdate>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::SeqCst) {
        let _ = status_rx.recv_timeout(Duration::from_millis(200));
    }
}
