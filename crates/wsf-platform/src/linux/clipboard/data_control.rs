//! The data-control protocol: `ext-data-control-v1`, or the older wlroots one
//! it was made from, which has the same requests and events under other names.

use std::os::fd::AsFd;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop, event_created_child,
};
use wsf_core::{Clipboard, Error, Result};

use super::{Formats, LinuxClipboard, News, Selection, give, read_pipe};

/// How long the compositor may take to answer at the start.
const ANSWER: Duration = Duration::from_secs(5);

fn failed(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Clipboard(format!("Wayland: {what}: {e}"))
}

/// The clipboard, if the compositor gives it to programs without a window.
pub fn connect() -> Result<Option<Box<dyn Clipboard>>> {
    if let Some(found) = ext::connect()? {
        return Ok(Some(Box::new(LinuxClipboard(found))));
    }
    let found = wlr::connect()?;
    Ok(found.map(|found| Box::new(LinuxClipboard(found)) as Box<dyn Clipboard>))
}

macro_rules! data_control {
    ($module:ident, $($import:item)+) => {
        mod $module {
            use super::*;
            $($import)+

            pub struct Control {
                connection: Connection,
                handle: QueueHandle<State>,
                manager: Manager,
                device: Device,
                shared: Arc<Shared>,
            }

            #[derive(Default)]
            struct Shared {
                news: News,
                /// What another program, or this one, offers now.
                offer: Mutex<Option<Offer>>,
            }

            struct State(Arc<Shared>);

            /// The names an offer came with.
            type Names = Mutex<Vec<String>>;

            /// Connects on the thread that then listens, so that a compositor
            /// that does not answer holds up nothing.
            pub fn connect() -> Result<Option<Control>> {
                let (tell, told) = mpsc::channel();
                std::thread::Builder::new()
                    .name("wsf-clipboard".into())
                    .spawn(move || {
                        let (mut queue, mut state) = match start() {
                            Ok(Some((control, queue, state))) => {
                                let _ = tell.send(Ok(Some(control)));
                                (queue, state)
                            }
                            Ok(None) => return drop(tell.send(Ok(None))),
                            Err(e) => return drop(tell.send(Err(e))),
                        };
                        while queue.blocking_dispatch(&mut state).is_ok() {}
                        state.0.news.lose();
                    })?;
                told.recv_timeout(ANSWER)
                    .map_err(|_| failed("the clipboard", "the compositor did not answer"))?
            }

            type Started = (Control, EventQueue<State>, State);

            fn start() -> Result<Option<Started>> {
                let connection =
                    Connection::connect_to_env().map_err(|e| failed("no connection", e))?;
                let (globals, mut queue): (GlobalList, EventQueue<State>) =
                    registry_queue_init(&connection).map_err(|e| failed("no registry", e))?;
                let handle = queue.handle();
                let Ok(manager) = globals.bind::<Manager, _, _>(&handle, 1..=1, ()) else {
                    return Ok(None);
                };
                let seat: WlSeat = globals
                    .bind(&handle, 1..=1, ())
                    .map_err(|e| failed("no seat", e))?;
                let device = manager.get_data_device(&seat, &handle, ());
                let shared = Arc::new(Shared::default());
                let mut state = State(shared.clone());
                // What is there already, which is no change.
                queue
                    .roundtrip(&mut state)
                    .map_err(|e| failed("no answer", e))?;
                let control = Control { connection, handle, manager, device, shared };
                Ok(Some((control, queue, state)))
            }

            impl Control {
                fn flush(&self) -> Result<()> {
                    self.connection.flush().map_err(|e| failed("the clipboard", e))
                }
            }

            impl Selection for Control {
                fn news(&self) -> &News {
                    &self.shared.news
                }

                fn types(&mut self) -> Result<Vec<String>> {
                    let offer = self.shared.offer();
                    let names = offer.as_ref().and_then(|offer| offer.data::<Names>());
                    Ok(names.map_or_else(Vec::new, |names| {
                        names.lock().unwrap_or_else(PoisonError::into_inner).clone()
                    }))
                }

                fn fetch(&mut self, name: &str, max: usize) -> Option<Vec<u8>> {
                    let (reader, writer) = std::io::pipe().ok()?;
                    // Locked, so the offer is not taken away in between.
                    self.shared
                        .offer()
                        .as_ref()?
                        .receive(name.to_owned(), writer.as_fd());
                    self.flush().ok()?;
                    // Else the pipe never ends.
                    drop(writer);
                    read_pipe(reader, max)
                }

                fn own(&mut self, formats: Formats) -> Result<()> {
                    let formats = Arc::new(formats);
                    let source = self
                        .manager
                        .create_data_source(&self.handle, formats.clone());
                    for (name, _) in formats.iter() {
                        source.offer((*name).to_owned());
                    }
                    self.device.set_selection(Some(&source));
                    self.flush()
                }
            }

            impl Shared {
                fn offer(&self) -> std::sync::MutexGuard<'_, Option<Offer>> {
                    self.offer.lock().unwrap_or_else(PoisonError::into_inner)
                }
            }

            impl Dispatch<Device, ()> for State {
                fn event(
                    state: &mut Self,
                    _: &Device,
                    event: device::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    match event {
                        device::Event::Selection { id } => {
                            let old = std::mem::replace(&mut *state.0.offer(), id);
                            if let Some(old) = old {
                                old.destroy();
                            }
                            state.0.news.change();
                        }
                        // The selection of the middle mouse button is not shared.
                        device::Event::PrimarySelection { id: Some(offer) } => offer.destroy(),
                        device::Event::Finished => state.0.news.lose(),
                        _ => {}
                    }
                }

                event_created_child!(State, Device, [
                    device::EVT_DATA_OFFER_OPCODE => (Offer, Names::default()),
                ]);
            }

            impl Dispatch<Offer, Names> for State {
                fn event(
                    _: &mut Self,
                    _: &Offer,
                    event: offer::Event,
                    names: &Names,
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    if let offer::Event::Offer { mime_type } = event {
                        let mut names = names.lock().unwrap_or_else(PoisonError::into_inner);
                        names.push(mime_type);
                    }
                }
            }

            impl Dispatch<Source, Arc<Formats>> for State {
                fn event(
                    _: &mut Self,
                    source: &Source,
                    event: source::Event,
                    formats: &Arc<Formats>,
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    match event {
                        source::Event::Send { mime_type, fd } => give(fd, formats, &mime_type),
                        source::Event::Cancelled => source.destroy(),
                        _ => {}
                    }
                }
            }

            impl Dispatch<WlRegistry, GlobalListContents> for State {
                fn event(
                    _: &mut Self,
                    _: &WlRegistry,
                    _: wl_registry::Event,
                    _: &GlobalListContents,
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }

            impl Dispatch<WlSeat, ()> for State {
                fn event(
                    _: &mut Self,
                    _: &WlSeat,
                    _: wl_seat::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }

            delegate_noop!(State: Manager);
        }
    };
}

data_control! { ext,
    use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1 as Device};
    use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1 as Manager;
    use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{self as offer, ExtDataControlOfferV1 as Offer};
    use wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1::{self as source, ExtDataControlSourceV1 as Source};
    use wayland_client::Proxy as _;
}

data_control! { wlr,
    use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_device_v1::{self as device, ZwlrDataControlDeviceV1 as Device};
    use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 as Manager;
    use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_offer_v1::{self as offer, ZwlrDataControlOfferV1 as Offer};
    use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_source_v1::{self as source, ZwlrDataControlSourceV1 as Source};
    use wayland_client::Proxy as _;
}
