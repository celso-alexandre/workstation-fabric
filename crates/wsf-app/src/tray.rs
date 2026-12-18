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
}

impl Tray {
    /// Must run on the GPUI main thread after the app started. `None`: no
    /// tray on this desktop.
    pub fn start(actions: async_channel::Sender<TrayAction>) -> Option<Tray> {
        Some(Tray {
            native: Native::start(actions)?,
            shown: None,
        })
    }

    pub fn update(&mut self, entries: Vec<MenuEntry>) {
        if self.shown.as_ref() != Some(&entries) {
            self.native.update(&entries);
            self.shown = Some(entries);
        }
    }
}

const SIZE: usize = 32;

/// The icon, 32x32 RGBA: a rounded blue square with two white monitors, or
/// for a template image (macOS) the monitors in black on transparent.
fn icon_rgba(template: bool) -> Vec<u8> {
    let mut pixels = vec![0u8; SIZE * SIZE * 4];
    let (back, fore) = if template {
        ([0, 0, 0, 0], [0, 0, 0, 255])
    } else {
        ([0x25, 0x63, 0xeb, 0xff], [0xff; 4])
    };
    let mut set = |x: usize, y: usize, color: [u8; 4]| {
        let i = (y * SIZE + x) * 4;
        pixels[i..i + 4].copy_from_slice(&color);
    };
    let radius = 7.0;
    for y in 0..SIZE {
        for x in 0..SIZE {
            // Distance from the nearest corner's centre, outside the middle.
            let cx = (x as f32 + 0.5).clamp(radius, SIZE as f32 - radius);
            let cy = (y as f32 + 0.5).clamp(radius, SIZE as f32 - radius);
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            if dx * dx + dy * dy <= radius * radius {
                set(x, y, back);
            }
        }
    }
    for (left, right) in [(4, 15), (17, 28)] {
        for y in 9..=19 {
            for x in left..=right {
                if y <= 10 || y >= 18 || x <= left + 1 || x >= right - 1 {
                    set(x, y, fore);
                }
            }
        }
        let mid = (left + right) / 2;
        for y in 20..=22 {
            set(mid, y, fore);
            set(mid + 1, y, fore);
        }
        for x in mid - 2..=mid + 3 {
            set(x, 23, fore);
        }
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
            let icon = Icon::from_rgba(icon_rgba(template), SIZE as u32, SIZE as u32).ok()?;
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
            // ksni wants ARGB in network byte order.
            let data = icon_rgba(false)
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|[r, g, b, a]| [*a, *r, *g, *b])
                .collect();
            let icon = ksni::Icon {
                width: SIZE as i32,
                height: SIZE as i32,
                data,
            };
            let model = Model {
                entries: Vec::new(),
                actions,
                icon,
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
    }
}
