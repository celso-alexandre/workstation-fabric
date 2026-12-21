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
    /// The tooltip and the dot shown now.
    status: Option<(String, bool)>,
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
    /// icon while one runs. Changes nothing when both are the same.
    pub fn set_status(&mut self, tooltip: String, dot: bool) {
        let status = Some((tooltip, dot));
        if self.status != status {
            let (tooltip, dot) = status.clone().expect("just set");
            let icon_changed = self.status.as_ref().is_none_or(|(_, d)| *d != dot);
            self.native.set_status(&tooltip, dot, icon_changed);
            self.status = status;
        }
    }
}

const SIZE: usize = 32;

/// The icon, 32x32 RGBA with smoothed edges ([`wsf_app::icon`]), or for a
/// template image (macOS) its frames and ribbon in black on transparent;
/// with `dot` the mark of a running file transfer.
fn icon_rgba(template: bool, dot: bool) -> Vec<u8> {
    let mut pixels = wsf_app::icon::rgba(SIZE, 0, 4, template);
    if dot {
        wsf_app::icon::add_dot(&mut pixels, SIZE, template);
    }
    pixels
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use std::sync::{Arc, Mutex, MutexGuard};

    use tray_icon::menu::{
        CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
    };
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    use super::{MenuEntry, SIZE, TrayAction, icon_rgba};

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
            let template = cfg!(target_os = "macos");
            let icon =
                Icon::from_rgba(icon_rgba(template, false), SIZE as u32, SIZE as u32).ok()?;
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

        pub fn set_status(&mut self, tooltip: &str, dot: bool, icon_changed: bool) {
            let _ = self.icon.set_tooltip(Some(tooltip));
            if !icon_changed {
                return;
            }
            let template = cfg!(target_os = "macos");
            let icon = Icon::from_rgba(icon_rgba(template, dot), SIZE as u32, SIZE as u32);
            if let Ok(icon) = icon {
                #[cfg(target_os = "macos")]
                let _ = self.icon.set_icon_templated(Some(icon));
                #[cfg(windows)]
                let _ = self.icon.set_icon(Some(icon));
            }
        }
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

    use super::{MenuEntry, SIZE, TrayAction, icon_rgba};

    struct Model {
        entries: Vec<MenuEntry>,
        actions: async_channel::Sender<TrayAction>,
        icon: ksni::Icon,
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
            vec![self.icon.clone()]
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
                icon: pixmap(false),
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

        pub fn set_status(&mut self, tooltip: &str, dot: bool, _: bool) {
            let (tooltip, icon) = (tooltip.to_string(), pixmap(dot));
            self.0.update(move |model| {
                model.tooltip = tooltip;
                model.icon = icon;
            });
        }
    }

    /// The icon as ksni wants it: ARGB in network byte order.
    fn pixmap(dot: bool) -> ksni::Icon {
        let data = icon_rgba(false, dot)
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|[r, g, b, a]| [*a, *r, *g, *b])
            .collect();
        ksni::Icon {
            width: SIZE as i32,
            height: SIZE as i32,
            data,
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    use super::{MenuEntry, TrayAction};

    pub struct Native;

    impl Native {
        pub fn start(_: async_channel::Sender<TrayAction>) -> Option<Native> {
            None
        }

        pub fn update(&mut self, _: &[MenuEntry]) {}

        pub fn set_status(&mut self, _: &str, _: bool, _: bool) {}
    }
}
