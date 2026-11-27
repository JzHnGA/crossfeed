//! Menu bar icon (macOS) / tray icon (Windows, Linux).
//!
//! A sender usually runs for hours in the background, so the session must
//! not depend on the window: closing the window during a session only hides
//! it, and the icon shows what is going on, brings the window back, stops
//! the session or quits. Outside a session, closing the window quits as
//! before.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, Runtime};

use crate::live::{LiveService, LiveStatus};

/// The UI's language, set by the frontend (`set_locale`).
static ZH: AtomicBool = AtomicBool::new(false);

pub fn set_locale(locale: &str) {
    ZH.store(locale == "zh", Ordering::Relaxed);
}

fn tr(en: &'static str, zh: &'static str) -> &'static str {
    if ZH.load(Ordering::Relaxed) { zh } else { en }
}

/// One line for the menu and the icon's tooltip.
pub fn summary(s: &LiveStatus) -> String {
    match s.role {
        "sender" => {
            let n = s.devices.len() + usize::from(s.local.is_some());
            let code = s.code.as_deref().unwrap_or("—");
            if ZH.load(Ordering::Relaxed) {
                format!("正在发送 · {n} 台设备 · 配对码 {code}")
            } else {
                format!("Sending · {n} device{} · code {code}", if n == 1 { "" } else { "s" })
            }
        }
        "receiver" => {
            let from = s.sender_name.as_deref().filter(|n| !n.is_empty()).unwrap_or("?");
            if ZH.load(Ordering::Relaxed) { format!("正在接收 · 来自 {from}") } else { format!("Receiving from {from}") }
        }
        _ => tr("Not in a session", "未在会话中").to_string(),
    }
}

pub fn show_main<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main").or_else(|| app.webview_windows().into_values().next()) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

pub fn install<R: Runtime>(app: &AppHandle<R>, service: Arc<LiveService>) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", summary(&LiveStatus::default()), false, None::<&str>)?;
    let show = MenuItem::with_id(app, "show", tr("Show Crossfeed", "显示 Crossfeed"), true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", tr("Stop session", "停止会话"), false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", tr("Quit Crossfeed", "退出 Crossfeed"), true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&status, &show, &stop, &sep, &quit])?;

    let mut builder = TrayIconBuilder::with_id("main")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip("Crossfeed")
        .on_menu_event({
            let service = service.clone();
            move |app, event| match event.id().as_ref() {
                "show" => show_main(app),
                "stop" => service.stop(),
                "quit" => app.exit(0),
                _ => {}
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let tray = builder.build(app)?;

    // Keep the menu current. Two seconds is plenty for a glance, and the
    // status call is cheap next to the UI's own 300 ms polling.
    std::thread::Builder::new().name("cf-tray".into()).spawn(move || {
        let mut last = (String::new(), false, false);
        loop {
            let s = service.status();
            let text = summary(&s);
            let now = (text, s.role != "idle", ZH.load(Ordering::Relaxed));
            if now != last {
                let _ = status.set_text(&now.0);
                let _ = stop.set_enabled(now.1);
                let _ = show.set_text(tr("Show Crossfeed", "显示 Crossfeed"));
                let _ = stop.set_text(tr("Stop session", "停止会话"));
                let _ = quit.set_text(tr("Quit Crossfeed", "退出 Crossfeed"));
                let _ = tray.set_tooltip(Some(format!("Crossfeed · {}", now.0)));
                last = now;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    })?;
    Ok(())
}
