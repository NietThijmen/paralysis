use gpui::{actions, App, KeyBinding, Menu, MenuItem, SystemMenuType};

actions!(
    paralysis,
    [
        Quit,
        SendRequest,
        CancelRequest,
        SaveRequest,
        NewRequest,
        JumpToRequest,
        SwitchEnvironment,
        NewFolder,
        ToggleAutosave,
        CloseOverlay,
        FocusFilter,
        CopyAsCurl,
        CopyAsCurlRaw,
        ImportDocument,
        CommandPalette,
        ThemeDark,
        ThemeLight,
        ThemeSystem,
    ]
);

/// Key context set on the main window's root view.
pub(crate) const WORKSPACE_CONTEXT: &str = "Workspace";

pub(crate) fn init(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());

    // `secondary` is Cmd on macOS and Ctrl elsewhere.
    cx.bind_keys([
        KeyBinding::new("secondary-q", Quit, None),
        KeyBinding::new("secondary-enter", SendRequest, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-.", CancelRequest, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-s", SaveRequest, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-n", NewRequest, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-p", JumpToRequest, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-e", SwitchEnvironment, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-shift-n", NewFolder, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-f", FocusFilter, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("escape", CloseOverlay, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-shift-c", CopyAsCurl, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("secondary-shift-p", CommandPalette, Some(WORKSPACE_CONTEXT)),
    ]);

    cx.set_menus(vec![
        Menu {
            name: "Paralysis".into(),
            items: vec![
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Quit Paralysis", Quit),
            ],
        },
        Menu {
            name: "Request".into(),
            items: vec![
                MenuItem::action("New Request", NewRequest),
                MenuItem::action("New Folder", NewFolder),
                MenuItem::action("Save", SaveRequest),
                MenuItem::action("Toggle Autosave", ToggleAutosave),
                MenuItem::separator(),
                MenuItem::action("Copy as curl", CopyAsCurl),
                MenuItem::action("Copy as curl with {{ variables }}", CopyAsCurlRaw),
                MenuItem::action("Import OpenAPI or Insomnia…", ImportDocument),
                MenuItem::separator(),
                MenuItem::action("Send", SendRequest),
                MenuItem::action("Cancel", CancelRequest),
            ],
        },
        Menu {
            name: "Go".into(),
            items: vec![
                MenuItem::action("Jump to Request…", JumpToRequest),
                MenuItem::action("Filter Requests", FocusFilter),
                MenuItem::action("Switch Environment…", SwitchEnvironment),
                MenuItem::separator(),
                MenuItem::action("Command Palette…", CommandPalette),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Dark Theme", ThemeDark),
                MenuItem::action("Light Theme", ThemeLight),
                MenuItem::action("Follow System Theme", ThemeSystem),
            ],
        },
    ]);
}

/// Every command, for the command palette: label, shortcut and the action.
pub(crate) fn commands() -> Vec<(&'static str, &'static str, Box<dyn gpui::Action>)> {
    vec![
        ("Send request", "⌘↩", Box::new(SendRequest)),
        ("Cancel request", "⌘.", Box::new(CancelRequest)),
        ("Save request", "⌘S", Box::new(SaveRequest)),
        ("New request", "⌘N", Box::new(NewRequest)),
        ("New folder", "⇧⌘N", Box::new(NewFolder)),
        ("Jump to request", "⌘P", Box::new(JumpToRequest)),
        ("Switch environment", "⌘E", Box::new(SwitchEnvironment)),
        ("Filter requests", "⌘F", Box::new(FocusFilter)),
        ("Toggle autosave", "", Box::new(ToggleAutosave)),
        ("Copy as curl", "⇧⌘C", Box::new(CopyAsCurl)),
        ("Copy as curl with {{ variables }}", "", Box::new(CopyAsCurlRaw)),
        ("Import OpenAPI or Insomnia…", "", Box::new(ImportDocument)),
        ("Theme: dark", "", Box::new(ThemeDark)),
        ("Theme: light", "", Box::new(ThemeLight)),
        ("Theme: follow the system", "", Box::new(ThemeSystem)),
        ("Quit", "⌘Q", Box::new(Quit)),
    ]
}
