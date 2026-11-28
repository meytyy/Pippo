//! Menu-bar / system-tray icon: «Начать запись», «Настройки», «Проверить обновления», «Выход».

use anyhow::Context;
use parking_lot::Mutex;
use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    AppHandle, Wry,
};

use crate::controller::{self, Command};

static RECORD_ITEM: Mutex<Option<MenuItem<Wry>>> = Mutex::new(None);

pub fn create(app: &AppHandle) -> anyhow::Result<()> {
    let record = MenuItem::with_id(app, "record", "Начать запись", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Настройки…", true, None::<&str>)?;
    let updates = MenuItem::with_id(app, "updates", "Проверить обновления", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&record, &settings, &updates, &sep, &quit])?;
    *RECORD_ITEM.lock() = Some(record);

    #[cfg(target_os = "macos")]
    let icon = Image::from_bytes(include_bytes!("../icons/tray-template@2x.png"))?;
    #[cfg(not(target_os = "macos"))]
    let icon = Image::from_bytes(include_bytes!("../icons/32x32.png"))?;

    let builder = TrayIconBuilder::with_id("pippo")
        .icon(icon)
        .tooltip("Pippo — голосовой ввод")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "record" => controller::send(Command::Toggle),
            "settings" => crate::open_settings(app),
            "updates" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move { crate::updater::check(&app, true).await });
            }
            "quit" => app.exit(0),
            _ => {}
        });
    #[cfg(target_os = "macos")]
    let builder = builder.icon_as_template(true);
    builder.build(app).context("tray icon")?;
    Ok(())
}

pub fn set_recording(_app: &AppHandle, recording: bool) {
    if let Some(item) = RECORD_ITEM.lock().as_ref() {
        let _ = item.set_text(if recording {
            "Остановить запись"
        } else {
            "Начать запись"
        });
    }
}
