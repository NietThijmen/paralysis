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
                MenuItem::action("Save", SaveRequest),
                MenuItem::separator(),
                MenuItem::action("Send", SendRequest),
                MenuItem::action("Cancel", CancelRequest),
            ],
        },
        Menu {
            name: "Go".into(),
            items: vec![
                MenuItem::action("Jump to Request…", JumpToRequest),
                MenuItem::action("Switch Environment…", SwitchEnvironment),
            ],
        },
    ]);
}
