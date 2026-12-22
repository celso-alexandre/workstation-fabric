//! The tray icon (Windows, Linux) or menu bar item (macOS) with the menu of
//! [`model::tray_menu`], rebuilt when its entries change. Choices arrive as
//! [`TrayAction`]s on a channel. Windows and macOS use `tray-icon`'s native
//! menus, Linux a StatusNotifierItem through `ksni`.

use wsf_app::model::{MenuEntry, TrayAction};

use imp::Native;

/// The tray or menu bar item. Its menu changes only when the entries do, so
/// a menu the user has open is not replaced on every snapshot.
pub struct Tray {
    native: Native,
    shown: Option<Vec<MenuEntry>>,
    /// The tooltip and the icon shown now.
    status: Option<(String, Look)>,
}

impl Tray {
    /// Must run on the GPUI main thread after the app started. `None`: no
    /// tray on this desktop.
    pub fn start(actions: async_channel::Sender<TrayAction>) -> Option<Tray> {
        Some(Tray {
            native: Native::start(actions)?,
            shown: None,
            status: None,
        })
    }

    pub fn update(&mut self, entries: Vec<MenuEntry>) {
        if self.shown.as_ref() != Some(&entries) {
            self.native.update(&entries);
            self.shown = Some(entries);
        }
    }

    /// The tooltip with the live numbers of transfers, and the dot on the
    /// icon while one runs. Also draws the icon anew when the scaling of the
    /// display changed. Changes nothing when all are the same.
    pub fn set_status(&mut self, tooltip: String, dot: bool) {
        let look = Look::now(dot);
        if self.status.as_ref() != Some(&(tooltip.clone(), look)) {
            let new = self.status.as_ref().is_none_or(|(_, shown)| *shown != look);
            self.native.set_status(&tooltip, new.then_some(look));
            self.status = Some((tooltip, look));
        }
    }
}

/// How the icon is drawn.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    /// The mark of a running file transfer.
    dot: bool,
    /// Its side in pixels. Windows shows tray icons at 16 pixels, times the
    /// scaling of the primary display, and blurs any other size. Linux gets
    /// several sizes and macOS scales the one it gets.
    side: usize,
}

impl Look {
    // ponytail: a new scaling shows with the next news from the service, not at once; that would
    // need tray-icon's hidden window to pass on WM_DPICHANGED.
    fn now(dot: bool) -> Look {
        let side = if cfg!(windows) {
            let screens = wsf_platform::screens().unwrap_or_default();
            let primary = screens.iter().find(|s| s.primary);
            let scale = primary.map_or(1000, |s| s.scale_milli as usize);
            (16 * scale + 500) / 1000
        } else {
            32
        };
        Look { dot, side }
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use std::sync::{Arc, Mutex, MutexGuard};

    use tray_icon::menu::{
        CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
    };
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    use super::{Look, MenuEntry, TrayAction};

    /// The actions of the menu shown now, by item id `<generation>:<index>`.
    #[derive(Default)]
    struct Table {
        generation: u64,
        actions: Vec<TrayAction>,
    }

    fn lock(table: &Mutex<Table>) -> MutexGuard<'_, Table> {
        table.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub struct Native {
        icon: TrayIcon,
        table: Arc<Mutex<Table>>,
    }

    impl Native {
        /// Must run on the GPUI main thread after the app started.
        pub fn start(actions: async_channel::Sender<TrayAction>) -> Option<Native> {
            let table = Arc::new(Mutex::new(Table::default()));
            let menu_table = table.clone();
            let menu_actions = actions.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let table = lock(&menu_table);
                let action = event.id.0.split_once(':').and_then(|(generation, index)| {
                    let current = generation.parse::<u64>().ok() == Some(table.generation);
                    let index: usize = index.parse().ok()?;
                    current.then(|| table.actions.get(index).cloned()).flatten()
                });
                if let Some(action) = action {
                    let _ = menu_actions.try_send(action);
                }
            })));
            // A left click on the Windows icon opens the window; the menu
            // is on the right button.
            #[cfg(windows)]
            tray_icon::TrayIconEvent::set_event_handler(Some(
                move |event: tray_icon::TrayIconEvent| {
                    if let tray_icon::TrayIconEvent::Click {
                        button: tray_icon::MouseButton::Left,
                        button_state: tray_icon::MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let _ = actions.try_send(TrayAction::Open);
                    }
                },
            ));
            let icon = draw(Look::now(false))?;
            let builder = TrayIconBuilder::new().with_tooltip("Workstation Fabric");
            // macOS draws a template icon in the menu bar's own colour.
            #[cfg(target_os = "macos")]
            let builder = builder.with_icon_templated(icon);
            #[cfg(windows)]
            let builder = builder.with_icon(icon);
            let built = builder.with_menu_on_left_click(!cfg!(windows)).build();
            match built {
                Ok(icon) => Some(Native { icon, table }),
                Err(e) => {
                    eprintln!("no tray icon: {e}; the window works without it");
                    None
                }
            }
        }

        pub fn update(&mut self, entries: &[MenuEntry]) {
            let menu = Menu::new();
            {
                let mut table = lock(&self.table);
                table.generation += 1;
                table.actions.clear();
                for entry in entries {
                    let _ = menu.append(build(entry, &mut table).as_ref());
                }
            }
            self.icon.set_menu(Some(Box::new(menu)));
        }

        pub fn set_status(&mut self, tooltip: &str, look: Option<Look>) {
            let _ = self.icon.set_tooltip(Some(tooltip));
            if let Some(icon) = look.and_then(draw) {
                #[cfg(target_os = "macos")]
                let _ = self.icon.set_icon_templated(Some(icon));
                #[cfg(windows)]
                let _ = self.icon.set_icon(Some(icon));
            }
        }
    }

    fn draw(Look { dot, side }: Look) -> Option<Icon> {
        let pixels = if cfg!(target_os = "macos") {
            wsf_app::icon::menu_bar(side, dot)
        } else {
            wsf_app::icon::tray(side, dot)
        };
        Icon::from_rgba(pixels, side as u32, side as u32).ok()
    }

    /// `&` marks a mnemonic in menu texts.
    fn escape(label: &str) -> String {
        label.replace('&', "&&")
    }

    fn id(table: &mut Table, action: &Option<TrayAction>) -> String {
        match action {
            Some(action) => {
                table.actions.push(action.clone());
                format!("{}:{}", table.generation, table.actions.len() - 1)
            }
            None => format!("{}:-", table.generation),
        }
    }

    fn build(entry: &MenuEntry, table: &mut Table) -> Box<dyn IsMenuItem> {
        match entry {
            MenuEntry::Item { label, action } => Box::new(MenuItem::with_id(
                id(table, action),
                escape(label),
                action.is_some(),
                None,
            )),
            MenuEntry::Check {
                label,
                checked,
                action,
            } => Box::new(CheckMenuItem::with_id(
                id(table, action),
                escape(label),
                action.is_some(),
                *checked,
                None,
            )),
            MenuEntry::Submenu { label, entries } => {
                let submenu = Submenu::new(escape(label), true);
                for entry in entries {
                    let _ = submenu.append(build(entry, table).as_ref());
                }
                Box::new(submenu)
            }
            MenuEntry::Separator => Box::new(PredefinedMenuItem::separator()),
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};

    use super::{Look, MenuEntry, TrayAction};

    struct Model {
        entries: Vec<MenuEntry>,
        actions: async_channel::Sender<TrayAction>,
        dot: bool,
        tooltip: String,
    }

    impl ksni::Tray for Model {
        fn id(&self) -> String {
            "workstation-fabric".into()
        }

        fn title(&self) -> String {
            "Workstation Fabric".into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            // The usual panel sizes; the desktop picks the nearest one.
            [16, 22, 24, 32, 48]
                .map(|side| pixmap(side, self.dot))
                .to_vec()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: self.tooltip.clone(),
                ..Default::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            let _ = self.actions.try_send(TrayAction::Open);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            self.entries.iter().map(convert).collect()
        }
    }

    /// `_` marks a mnemonic in DBusMenu texts.
    fn escape(label: &str) -> String {
        label.replace('_', "__")
    }

    fn activate(action: &Option<TrayAction>) -> Box<dyn Fn(&mut Model) + Send> {
        let action = action.clone();
        Box::new(move |model: &mut Model| {
            if let Some(action) = &action {
                let _ = model.actions.try_send(action.clone());
            }
        })
    }

    fn convert(entry: &MenuEntry) -> ksni::MenuItem<Model> {
        match entry {
            MenuEntry::Item { label, action } => StandardItem {
                label: escape(label),
                enabled: action.is_some(),
                activate: activate(action),
                ..Default::default()
            }
            .into(),
            MenuEntry::Check {
                label,
                checked,
                action,
            } => CheckmarkItem {
                label: escape(label),
                enabled: action.is_some(),
                checked: *checked,
                activate: activate(action),
                ..Default::default()
            }
            .into(),
            MenuEntry::Submenu { label, entries } => SubMenu {
                label: escape(label),
                submenu: entries.iter().map(convert).collect(),
                ..Default::default()
            }
            .into(),
            MenuEntry::Separator => ksni::MenuItem::Separator,
        }
    }

    pub struct Native(Handle<Model>);

    impl Native {
        pub fn start(actions: async_channel::Sender<TrayAction>) -> Option<Native> {
            let model = Model {
                entries: Vec::new(),
                actions,
                dot: false,
                tooltip: "Workstation Fabric".into(),
            };
            match model.spawn() {
                Ok(handle) => Some(Native(handle)),
                Err(e) => {
                    eprintln!("no tray icon: {e}; the window works without it");
                    None
                }
            }
        }

        pub fn update(&mut self, entries: &[MenuEntry]) {
            let entries = entries.to_vec();
            self.0.update(move |model| model.entries = entries);
        }

        pub fn set_status(&mut self, tooltip: &str, look: Option<Look>) {
            let tooltip = tooltip.to_string();
            self.0.update(move |model| {
                model.tooltip = tooltip;
                model.dot = look.map_or(model.dot, |look| look.dot);
            });
        }
    }

    /// The icon as ksni wants it: ARGB in network byte order.
    fn pixmap(side: usize, dot: bool) -> ksni::Icon {
        let data = wsf_app::icon::tray(side, dot)
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|[r, g, b, a]| [*a, *r, *g, *b])
            .collect();
        ksni::Icon {
            width: side as i32,
            height: side as i32,
            data,
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    use super::{Look, MenuEntry, TrayAction};

    pub struct Native;

    impl Native {
        pub fn start(_: async_channel::Sender<TrayAction>) -> Option<Native> {
            None
        }

        pub fn update(&mut self, _: &[MenuEntry]) {}

        pub fn set_status(&mut self, _: &str, _: Option<Look>) {}
    }
}
