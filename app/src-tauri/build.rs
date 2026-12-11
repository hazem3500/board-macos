fn main() {
    // The app's own commands, declared so the ACL checks them: capabilities/quick.json grants the panel's to the Quick
    // add panel and capabilities/menu.json the popover's to the popover, so the Board page in the main window can't
    // call any of them (security review change 2).
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "panel_info",
            "panel_hide",
            "panel_submit",
            "panel_open_board",
            "menu_load",
            "menu_answer",
            "menu_act",
            "menu_snooze",
            "menu_search",
            "menu_add",
            "menu_open",
            "menu_do",
            "menu_resize",
        ]),
    ))
    .expect("failed to run tauri-build");
}
