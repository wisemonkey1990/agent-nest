mod commands;
mod state;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nest_core::mcp::McpManager;
use nest_core::store::Store;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, Runtime, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::state::{AppState, KeyringSecrets};

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let store = Store::open(&data_dir.join("agent-nest.db"))?;
            let state = AppState {
                store: Arc::new(store),
                secrets: Arc::new(KeyringSecrets),
                mcp: Arc::new(McpManager::new()),
                http: nest_core::http_client(),
                runs: Arc::new(Mutex::new(HashMap::new())),
                approvals: Arc::new(Mutex::new(HashMap::new())),
            };
            app.manage(state.clone());

            setup_tray(app.handle())?;

            app.handle().plugin(
                tauri_plugin_global_shortcut::Builder::new()
                    .with_handler(|app, _shortcut, event| {
                        if event.state() == ShortcutState::Pressed {
                            toggle_main(app);
                        }
                    })
                    .build(),
            )?;
            let shortcut = state.settings().shortcut;
            if let Err(e) = register_shortcut(app.handle(), "", &shortcut) {
                // Another program may own the shortcut; the app works without it.
                eprintln!("global shortcut not registered: {e:#}");
            }

            // Connect the enabled MCP servers in the background.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let servers = state.store.list_mcp_servers().unwrap_or_default();
                for s in servers.into_iter().filter(|s| s.enabled) {
                    let _ = state.mcp.connect(s).await;
                    let _ = handle.emit("mcp-changed", ());
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps the app in the tray; quit from the tray menu.
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let _ = window.hide();
                    api.prevent_close();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_providers,
            commands::save_provider,
            commands::delete_provider,
            commands::fetch_models,
            commands::list_mcp_servers,
            commands::save_mcp_server,
            commands::delete_mcp_server,
            commands::reconnect_mcp_server,
            commands::list_mcp_tools,
            commands::resolve_tool_approval,
            commands::list_conversations,
            commands::create_conversation,
            commands::get_conversation,
            commands::rename_conversation,
            commands::delete_conversation,
            commands::set_conversation_model,
            commands::set_system_prompt,
            commands::get_messages,
            commands::send_message,
            commands::regenerate,
            commands::stop_generation,
            commands::running_conversations,
            commands::get_settings,
            commands::save_settings,
            commands::app_version,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Agent Nest");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            // Stop MCP child processes so none are left running.
            if let Some(state) = app.try_state::<AppState>() {
                let mcp = state.mcp.clone();
                tauri::async_runtime::block_on(async move { mcp.disconnect_all().await });
            }
        }
    });
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "显示 Agent Nest", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Agent Nest")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

pub(crate) fn register_shortcut(app: &AppHandle, old: &str, new: &str) -> anyhow::Result<()> {
    let gs = app.global_shortcut();
    if !old.trim().is_empty() {
        let _ = gs.unregister(old);
    }
    if !new.trim().is_empty() {
        gs.register(new).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    Ok(())
}

fn show_main<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn toggle_main<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main") {
        let visible = w.is_visible().unwrap_or(false);
        let focused = w.is_focused().unwrap_or(false);
        if visible && focused {
            let _ = w.hide();
        } else {
            show_main(app);
        }
    }
}
