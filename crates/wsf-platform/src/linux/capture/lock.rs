//! Tells when the screen is locked. What is typed then is a password for this
//! computer, and not every desktop takes the input back by itself: KDE Plasma
//! locks and leaves it where it is.
//!
//! Screen lockers say it on the session bus under the interface of their
//! desktop, and logind keeps it for the session (`LockedHint`), or asks for it
//! (`Lock`).

use std::thread::JoinHandle;

use ashpd::zbus::match_rule::Builder;
use ashpd::zbus::message::Type;
use ashpd::zbus::{Connection, MatchRule, Message, MessageStream, OwnedObjectPath, Variant};
use futures_util::StreamExt;
use futures_util::stream::{BoxStream, SelectAll};
use tokio::sync::oneshot;

use crate::linux::{PORTAL_CHECK, runtime};

const LOCKERS: [&str; 5] = [
    "org.freedesktop.ScreenSaver",
    "org.gnome.ScreenSaver",
    "org.xfce.ScreenSaver",
    "org.cinnamon.ScreenSaver",
    "org.mate.ScreenSaver",
];
const LOGIND: &str = "org.freedesktop.login1";
const SESSION: &str = "org.freedesktop.login1.Session";
const USER: &str = "org.freedesktop.login1.User";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Watches until it is dropped.
pub struct LockWatch {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl LockWatch {
    /// Calls `tell` with `true` when the screen is locked, or was already, and
    /// `false` when it is not any more.
    pub fn start(tell: impl Fn(bool) + Send + 'static) -> std::io::Result<LockWatch> {
        let (stop, mut stopped) = oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("wsf-lock".into())
            .spawn(move || {
                let Ok(runtime) = runtime() else { return };
                runtime.block_on(async {
                    // Kept here: a stream ends with its connection.
                    let (mut news, mut is, _buses) = tokio::select! {
                        news = listen() => news,
                        _ = &mut stopped => return,
                    };
                    if is {
                        tell(true);
                    }
                    loop {
                        tokio::select! {
                            message = news.next() => match message.as_ref().map(locked) {
                                Some(Some(news)) => after(news, &mut is).iter().for_each(|&l| tell(l)),
                                Some(None) => {}
                                None => break,
                            },
                            _ = &mut stopped => return,
                        }
                    }
                    tracing::warn!("no bus says when the screen is locked");
                    let _ = stopped.await;
                });
            })?;
        Ok(LockWatch {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for LockWatch {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum News {
    /// The screen is locked, or not any more.
    Is(bool),
    /// Somebody asked for it to be locked.
    Wanted,
}

/// What to tell after that, where `is` holds what is known. The two buses may
/// bring the wish to lock after the news that it was done.
fn after(news: News, is: &mut bool) -> &'static [bool] {
    match news {
        News::Is(true) => {
            *is = true;
            &[true]
        }
        News::Is(false) => {
            *is = false;
            &[false]
        }
        News::Wanted if *is => &[],
        // Whatever has the input gives it back, but nothing says that a locker
        // will come, nor that it goes.
        News::Wanted => &[true, false],
    }
}

type Signals = SelectAll<BoxStream<'static, Message>>;

/// The signals of both buses, as far as they are there, whether the screen is
/// locked now, and the connections.
async fn listen() -> (Signals, bool, Vec<Connection>) {
    let mut news = SelectAll::new();
    let mut is = false;
    let mut buses = Vec::new();
    if let Ok(bus) = Connection::session().await {
        for locker in LOCKERS {
            add(&mut news, &bus, rule(locker, "ActiveChanged")).await;
        }
        buses.push(bus);
    }
    if let Ok(bus) = Connection::system().await {
        // Another user's session that is unlocked says nothing about this one.
        let session = session_path(&bus).await;
        let ours = |rule: Builder<'static>| match &session {
            Some(path) => rule.path(path.clone()),
            None => rule.path_namespace("/org/freedesktop/login1/session"),
        };
        for (interface, member) in [(SESSION, "Lock"), (PROPERTIES, "PropertiesChanged")] {
            add(
                &mut news,
                &bus,
                ours(rule(interface, member).sender(LOGIND)),
            )
            .await;
        }
        if let Some(path) = &session {
            is = property(&bus, path, (SESSION, "LockedHint")).await == Some(true);
        }
        buses.push(bus);
    }
    (news, is, buses)
}

/// This user's graphical session, as logind knows it: `wsf` may run outside of
/// it, as a service.
async fn session_path(bus: &Connection) -> Option<String> {
    let user = "/org/freedesktop/login1/user/self";
    let (_, path): (String, OwnedObjectPath) = property(bus, user, (USER, "Display")).await?;
    // `/` without one.
    Some(path.to_string()).filter(|path| path.len() > 1)
}

/// A property of logind's, named by its interface and its name.
async fn property<T>(bus: &Connection, path: &str, name: (&str, &str)) -> Option<T>
where
    T: for<'a> TryFrom<Variant<'a>>,
{
    let call = bus.call_method(Some(LOGIND), path, Some(PROPERTIES), "Get", &name);
    let answer = tokio::time::timeout(PORTAL_CHECK, call).await.ok()?.ok()?;
    let body = answer.body();
    body.deserialize::<Variant<'_>>().ok()?.try_into().ok()
}

fn rule(interface: &'static str, member: &'static str) -> Builder<'static> {
    let rule = MatchRule::builder().msg_type(Type::Signal);
    rule.interface(interface).member(member)
}

async fn add(news: &mut Signals, bus: &Connection, rule: Builder<'static>) {
    let Ok(rule) = rule.build() else { return };
    if let Ok(stream) = MessageStream::for_match_rule(rule, bus, None).await {
        news.push(stream.filter_map(async |m| m.ok()).boxed());
    }
}

/// What a signal says about the lock, if anything.
fn locked(message: &Message) -> Option<News> {
    let header = message.header();
    let body = message.body();
    match header.member()?.as_str() {
        "ActiveChanged" => body.deserialize().ok().map(News::Is),
        "Lock" => Some(News::Wanted),
        "PropertiesChanged" => {
            type Changed<'a> = (
                &'a str,
                std::collections::HashMap<&'a str, Variant<'a>>,
                Vec<&'a str>,
            );
            let (interface, changed, _): Changed<'_> = body.deserialize().ok()?;
            let hint = changed.get("LockedHint").filter(|_| interface == SESSION)?;
            bool::try_from(hint).ok().map(News::Is)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! signal {
        ($interface:expr, $member:expr, $body:expr) => {
            Message::signal("/x", $interface, $member)
                .build(&$body)
                .unwrap()
        };
    }

    #[test]
    fn signals_say_when_the_screen_is_locked() {
        for on in [true, false] {
            let message = signal!("org.freedesktop.ScreenSaver", "ActiveChanged", (on,));
            assert_eq!(locked(&message), Some(News::Is(on)));
            let changed = std::collections::HashMap::from([("LockedHint", Variant::from(on))]);
            let body = (SESSION, changed, Vec::<&str>::new());
            assert_eq!(
                locked(&signal!(PROPERTIES, "PropertiesChanged", body)),
                Some(News::Is(on))
            );
        }
        assert_eq!(locked(&signal!(SESSION, "Lock", ())), Some(News::Wanted));
        // Something else about the session, and nonsense.
        let changed = std::collections::HashMap::from([("IdleHint", Variant::from(true))]);
        let body = (SESSION, changed, Vec::<&str>::new());
        assert_eq!(
            locked(&signal!(PROPERTIES, "PropertiesChanged", body)),
            None
        );
        assert_eq!(
            locked(&signal!("org.gnome.ScreenSaver", "ActiveChanged", ("yes",))),
            None
        );
    }

    #[test]
    fn a_wish_to_lock_that_comes_late_unlocks_nothing() {
        let mut is = false;
        assert_eq!(after(News::Wanted, &mut is), [true, false]);
        assert_eq!(after(News::Is(true), &mut is), [true]);
        assert!(after(News::Wanted, &mut is).is_empty());
        assert_eq!(after(News::Is(false), &mut is), [false]);
        assert_eq!(after(News::Wanted, &mut is), [true, false]);
    }
}
