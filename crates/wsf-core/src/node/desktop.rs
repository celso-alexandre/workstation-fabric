//! The local actions of contexts and their notification policy on the node
//! (D60 point 2, D62, D63): running a context's actions after its setup,
//! the list of monitors, and holding notifications while a peer controls this
//! device. Every adapter call runs on tokio's blocking pool; nothing calls the
//! adapter at start or for a snapshot.

use std::path::Path;

use super::*;
use crate::context::{Action, Context, ItemReport, MAX_ACTIONS};
use crate::ddc::{input_name, same_input};
use crate::desktop::{Area, Launched, Placed};
use crate::unix_now;

/// The adapter and what it was last asked about notifications.
pub(super) struct Local {
    adapter: Option<Box<dyn Desktop>>,
    /// What the last change asked for.
    quiet_target: bool,
    /// Notifications are held now (the adapter said so).
    quiet_on: bool,
}

impl Local {
    pub(super) fn new(adapter: Option<Box<dyn Desktop>>) -> Local {
        Local {
            adapter,
            quiet_target: false,
            quiet_on: false,
        }
    }
}

fn stuck() -> Error {
    Error::Desktop("an earlier call to the system has not returned yet".into())
}

impl Node {
    /// What this device can do for contexts' actions and policies.
    pub fn desktop(&self) -> DesktopAbilities {
        self.inner.desktop_abilities.clone()
    }

    /// Returns once no call to the desktop adapter that timed out is still
    /// running.
    pub async fn desktop_settled(&self) {
        let inner = &self.inner;
        loop {
            let settled = inner.desktop_settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if inner.desktop_stuck.load(Ordering::SeqCst) == 0 {
                return;
            }
            settled.await;
        }
    }

    /// The monitors from the last [`find_monitors`](Node::find_monitors), and
    /// when it ran (seconds since the Unix epoch); none before.
    pub fn monitors(&self) -> (Vec<Monitor>, Option<u64>) {
        match &self.inner.lock().monitors {
            Some((list, at)) => (list.clone(), Some(*at)),
            None => (Vec::new(), None),
        }
    }

    /// Asks the adapter for the monitors that answer DDC/CI now, and keeps
    /// the list. May take seconds.
    pub async fn find_monitors(&self) -> Result<Vec<Monitor>> {
        let inner = &self.inner;
        if let Some(reason) = &inner.desktop_abilities.monitors {
            return Err(Error::Desktop(reason.clone()));
        }
        let limit = inner.timeouts.desktop_call * 2;
        let list = inner.desktop_call(limit, |d| d.monitors()).await?;
        inner.lock().monitors = Some((list.clone(), unix_now()));
        Ok(list)
    }

    /// Adds `action` at the end of the context's actions. Only on this
    /// device.
    pub fn add_context_action(&self, id: ContextId, action: Action) -> Result<()> {
        action.validate()?;
        self.edit_context(id, |c| {
            if c.actions.len() >= MAX_ACTIONS {
                return Err(Error::Config(format!(
                    "a context holds at most {MAX_ACTIONS} actions"
                )));
            }
            c.actions.push(action);
            Ok(())
        })
    }

    /// Removes action `number`, counted from 1 as `context show` lists them.
    pub fn remove_context_action(&self, id: ContextId, number: usize) -> Result<Action> {
        self.edit_context(id, |c| {
            let index = number.checked_sub(1).filter(|i| *i < c.actions.len());
            let index = index.ok_or_else(|| Error::Config(format!("no action {number}")))?;
            Ok(c.actions.remove(index))
        })
    }

    /// Holds this device's notifications while the context is active and a
    /// peer controls this device, or not. At once if that is the case now.
    pub fn set_context_quiet(&self, id: ContextId, on: bool) -> Result<()> {
        self.edit_context(id, |c| {
            c.quiet = on;
            Ok(())
        })
    }

    /// Changes this device's part of a context and applies its policies.
    fn edit_context<T>(
        &self,
        id: ContextId,
        change: impl FnOnce(&mut Context) -> Result<T>,
    ) -> Result<T> {
        let mut st = self.inner.lock();
        let result = st.contexts.edit(|list, _| {
            let context = list.iter_mut().find(|c| c.id == id);
            context.map(change)
        })?;
        let result =
            result.ok_or_else(|| Error::Config(format!("no context {} here", id.short())))?;
        self.inner.refresh_quiet(&mut st);
        result
    }
}

impl Inner {
    /// Runs `call` with the adapter on a blocking thread, within `limit`.
    /// A call that does not return in time keeps its thread and the adapter
    /// until it does; meanwhile every new call fails at once, and a call that
    /// was already waiting gets the adapter only after its own deadline and
    /// then gives up without calling it, so nothing runs late.
    async fn desktop_call<T: Send + 'static>(
        self: &Arc<Self>,
        limit: Duration,
        call: impl FnOnce(&mut dyn Desktop) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        if self.desktop_stuck.load(Ordering::SeqCst) > 0 {
            return Err(stuck());
        }
        let deadline = std::time::Instant::now() + limit;
        let inner = self.clone();
        let run = move || {
            let mut local = lock(&inner.desktop);
            if std::time::Instant::now() >= deadline {
                return Err(stuck());
            }
            match local.adapter.as_deref_mut() {
                Some(adapter) => call(adapter),
                None => Err(Error::Desktop("this device has no desktop adapter".into())),
            }
        };
        let mut task = self.rt.spawn_blocking(run);
        match timeout(limit, &mut task).await {
            Ok(joined) => joined.map_err(|e| Error::Desktop(format!("the call stopped: {e}")))?,
            Err(_) => {
                self.desktop_stuck.fetch_add(1, Ordering::SeqCst);
                let inner = self.clone();
                self.rt.spawn(async move {
                    let _ = task.await;
                    if inner.desktop_stuck.fetch_sub(1, Ordering::SeqCst) == 1 {
                        inner.desktop_settled.notify_waiters();
                    }
                });
                Err(Error::Desktop("the system did not answer in time".into()))
            }
        }
    }

    /// Runs a context's actions in order, each reported as an item. A
    /// placement of a program that this switch started waits for its window,
    /// all of them until one deadline: `window_wait` after the first program
    /// started, so a switch stays well within a peer's `context_reply`.
    pub(super) async fn run_actions(self: &Arc<Self>, actions: &[Action]) -> Vec<ItemReport> {
        let mut started: Vec<&str> = Vec::new();
        let mut deadline: Option<Instant> = None;
        let mut items = Vec::new();
        for action in actions {
            let result = match action {
                Action::Launch { program, args } => {
                    let launched = self.launch(program, args).await;
                    if matches!(launched, Ok(Launched::Started | Launched::StartedUnchecked)) {
                        started.push(program);
                        deadline.get_or_insert_with(|| Instant::now() + self.timeouts.window_wait);
                    }
                    launched.map(|l| match l {
                        Launched::Started => None,
                        Launched::AlreadyRunning => Some("it runs already".into()),
                        Launched::StartedUnchecked => {
                            Some("cannot tell whether it ran already".into())
                        }
                    })
                }
                Action::Place {
                    program,
                    monitor,
                    area,
                } => {
                    let wait = deadline.filter(|_| started.contains(&program.as_str()));
                    self.place_windows(program, *monitor, *area, wait).await
                }
                Action::MonitorInput { monitor, input, .. } => {
                    self.switch_input(monitor, *input).await
                }
            };
            let text = action.to_string();
            items.push(match result {
                Ok(None) => ItemReport {
                    item: text,
                    error: None,
                },
                Ok(Some(note)) => ItemReport {
                    item: format!("{text} ({note})"),
                    error: None,
                },
                Err(error) => ItemReport {
                    item: text,
                    error: Some(error),
                },
            });
        }
        items
    }

    async fn launch(self: &Arc<Self>, program: &str, args: &[String]) -> Result<Launched, String> {
        if let Some(reason) = &self.desktop_abilities.launch {
            return Err(reason.clone());
        }
        let (program, args) = (program.to_string(), args.to_vec());
        let call = move |d: &mut dyn Desktop| d.launch(Path::new(&program), &args);
        self.desktop_call(self.timeouts.desktop_call, call)
            .await
            .map_err(|e| e.to_string())
    }

    /// One try, or with a deadline tries every `window_retry` while the
    /// program has no window, until then.
    async fn place_windows(
        self: &Arc<Self>,
        program: &str,
        monitor: ScreenInfo,
        area: Area,
        wait: Option<Instant>,
    ) -> Result<Option<String>, String> {
        if let Some(reason) = &self.desktop_abilities.place {
            return Err(reason.clone());
        }
        let until = wait.unwrap_or_else(Instant::now);
        loop {
            let program = program.to_string();
            let call = move |d: &mut dyn Desktop| d.place(Path::new(&program), &monitor, area);
            match self
                .desktop_call(self.timeouts.desktop_call, call)
                .await
                .map_err(|e| e.to_string())?
            {
                Placed::Moved { windows, not_sized } => {
                    let mut notes = Vec::new();
                    if windows > 1 {
                        notes.push(format!("{windows} windows"));
                    }
                    match not_sized {
                        0 => {}
                        1 => notes.push("1 kept its size".into()),
                        n => notes.push(format!("{n} kept their size")),
                    }
                    return Ok((!notes.is_empty()).then(|| notes.join(", ")));
                }
                Placed::NoWindow if Instant::now() < until => {
                    sleep(self.timeouts.window_retry).await
                }
                Placed::NoWindow if wait.is_some() => {
                    let secs = self.timeouts.window_wait.as_secs_f64();
                    return Err(format!("no window of it appeared within {secs} s"));
                }
                Placed::NoWindow => return Err("it has no window to place".into()),
            }
        }
    }

    /// Sets the input and reads it back once: a monitor may still report the
    /// old input until the new one has a picture, which is not a failure.
    async fn switch_input(
        self: &Arc<Self>,
        key: &str,
        input: u16,
    ) -> Result<Option<String>, String> {
        if let Some(reason) = &self.desktop_abilities.monitors {
            return Err(reason.clone());
        }
        let key = key.to_string();
        let call = move |d: &mut dyn Desktop| d.set_input(&key, input);
        let back = self
            .desktop_call(self.timeouts.desktop_call, call)
            .await
            .map_err(|e| e.to_string())?;
        Ok(match back {
            Some(back) if same_input(back, input) => None,
            Some(back) => Some(format!(
                "it still reports {}; some monitors do until the new input has a picture",
                input_name(back)
            )),
            None => Some("it did not answer after switching".into()),
        })
    }

    /// Whether notifications should be held: the active context is quiet, a
    /// peer controls this device and the node is not stopping. A change asks
    /// the adapter on a blocking thread.
    pub(super) fn refresh_quiet(self: &Arc<Self>, st: &mut State) {
        let controlled = matches!(st.ownership, Ownership::ControlledBy { .. });
        let quiet = st.contexts.active().is_some_and(|c| c.quiet);
        let want = quiet && controlled && !st.closing;
        if want != st.quiet_wanted {
            st.quiet_wanted = want;
            let inner = self.clone();
            self.rt.spawn_blocking(move || inner.sync_quiet());
        }
    }

    /// Brings the adapter to what is wanted now. Only changes call it; a
    /// failure is logged and reported once, and is never fatal.
    pub(super) fn sync_quiet(&self) {
        let mut local = lock(&self.desktop);
        let want = self.lock().quiet_wanted;
        if want == local.quiet_target {
            return;
        }
        local.quiet_target = want;
        if want == local.quiet_on {
            // Turning off what never turned on.
            return;
        }
        let result = match (&self.desktop_abilities.quiet, local.adapter.as_mut()) {
            (None, Some(adapter)) => adapter.set_quiet(want).map_err(|e| e.to_string()),
            (Some(reason), _) => Err(reason.clone()),
            (None, None) => Err("this device has no desktop adapter".into()),
        };
        match result {
            Ok(()) => {
                local.quiet_on = want;
                info!(
                    held = want,
                    "notifications held while a peer controls this device"
                );
            }
            Err(reason) => {
                warn!(
                    on = want,
                    "cannot change whether notifications show: {reason}"
                );
                if !want {
                    // Counted as shown, so the next episode holds them again
                    // rather than trusting a hold that may have ended.
                    info!("notifications counted as shown after a failed release");
                    local.quiet_on = false;
                }
                self.emit(NodeEvent::QuietFailed { on: want, reason });
            }
        }
    }
}
