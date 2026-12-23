//! The English that the background service sends, for the reader. The service
//! writes for its console as well, which stays in English, so the app translates
//! what it shows of it: whole texts, then texts with places.
//!
//! What has no translation stays in English: errors of the system and of
//! drivers, mostly.

use crate::{Catalog, current, fill};
use crate::{msg, tr};

/// The texts of the service that the app shows. A place named `why` holds
/// another text of the service, one named `list` several with commas between
/// them; every other one holds a name, a path, a number or an error of the
/// system, which stay as they are: a device can have any name. A test looks each
/// one up in the sources of the service.
#[rustfmt::skip]
pub(super) const TEXTS: &[&str] = &[
    // The states of streams.
    msg!("opening"),
    msg!("running"),
    msg!("ending"),
    msg!("waiting ({why})"),
    msg!("not connected"),
    msg!("the local screen is gone"),
    msg!("the peer's version cannot stream audio"),
    msg!("the peer's version cannot share its camera"),
    msg!("would make a loop: {name} hears this device's microphone"),
    msg!("no media connection arrived"),
    msg!("media connection: {error}"),
    msg!("the request stream was closed"),
    msg!("no more data from the peer"),
    msg!("unexpected reply {reply}"),
    msg!("unusable reply: {reply}"),
    msg!("the window was closed"),
    msg!("cannot open a window: {error}"),
    msg!("cannot play: {why}"),
    msg!("the audio output failed: {error}"),
    msg!("the virtual microphone failed: {error}"),
    msg!("refused: {why}"),
    msg!("not allowed"),
    msg!("unsupported"),
    msg!("too many streams"),
    msg!("it would make a loop"),
    msg!("no such screen"),
    msg!("no common codec"),
    msg!("no camera"),
    msg!("camera in use"),
    msg!("camera blocked"),
    msg!("another device uses its camera"),
    msg!("another program there is using its camera"),
    msg!("its privacy settings block the camera, or its screen asks about it"),
    msg!("its camera cannot be opened"),
    msg!("ended by peer: {why}"),
    msg!("stopped by the listener"),
    msg!("stopped by the viewer"),
    msg!("permission withdrawn"),
    msg!("unpaired"),
    msg!("shutdown"),
    msg!("failed"),
    msg!("the OBS Virtual Camera is not installed; it comes with OBS Studio"),
    msg!("the OBS Virtual Camera is not installed, or its camera extension is not allowed in System Settings; it comes with OBS Studio"),
    msg!("macOS does not show the OBS Virtual Camera to this program yet; quit Workstation Fabric from its icon in the menu bar, then open it again"),
    msg!("the OBS Virtual Camera is in use by another program, such as OBS"),

    // What this device cannot do.
    msg!("not available on this device"),
    msg!("no audio here"),
    msg!("Windows needs a signed audio driver for it, which wsf does not have"),
    msg!("this device cannot open programs"),
    msg!("this device cannot place windows"),
    msg!("this device cannot switch monitor inputs"),
    msg!("this device cannot hold its notifications"),
    msg!("Windows has no public interface for Do Not Disturb (focus sessions need a token from Microsoft)"),
    msg!("macOS has no public interface to turn on a Focus; a Shortcut of your own that sets one can run as a launch action (/usr/bin/shortcuts run \"name\"), when the context switches"),
    msg!("switching monitor inputs needs a Mac with Apple silicon"),
    msg!("only GNOME and KDE Plasma let an app hold notifications"),
    msg!("this desktop gives no app a way to place another app's windows (wsf can on sway, Hyprland, KDE Plasma 6 and in X11 sessions; GNOME has none)"),

    // Permissions of the system, and what needs them.
    msg!("Accessibility"),
    msg!("Input Monitoring"),
    msg!("Post Event"),
    msg!("Screen & System Audio Recording"),
    msg!("Paste from Other Apps"),
    msg!("posting and swallowing input on macOS 26 and earlier, where it holds the Post Event right"),
    msg!("capturing this Mac's keyboard and mouse to control peers (wsf run --kvm)"),
    msg!("being controlled by a peer, and swallowing local input while controlling one"),
    msg!("showing this Mac's displays, virtual ones included, on a peer"),
    msg!("sharing the clipboard with peers without a question at every copy (macOS 15.4 and later)"),
    msg!("being controlled by a peer"),
    msg!("peers viewing the screens of this device or extending its desktop"),
    msg!("an X display with the XTEST extension (X11 session)"),
    msg!("the wlroots virtual pointer and keyboard protocols (Wayland session; they ask nobody, the control permission is the gate)"),
    msg!("the xdg-desktop-portal RemoteDesktop portal, version 2 with keyboard and pointer, or the wlroots virtual pointer and keyboard (Wayland session)"),
    msg!("a graphical session (WAYLAND_DISPLAY or DISPLAY)"),
    msg!("the xdg-desktop-portal ScreenCast portal and the PipeWire library"),
    msg!("an X server with the DAMAGE and XFIXES extensions and 8 bits per colour"),
    msg!("a video encoder: NVENC (NVIDIA's proprietary driver, libnvidia-encode) or VA-API (a driver for an AMD or Intel GPU, and the `render` group)"),

    // Where the identity key is.
    msg!("Windows data protection (DPAPI)"),
    msg!("macOS keychain"),
    msg!("a file in the home"),
    msg!("a file in the home ({why})"),
    msg!("a file in the home, moving to {store}"),
    msg!("a file in the home, moving to {store} ({why})"),
    msg!("a file in the home, moving to {store}, which finishes after a restart of the computer"),
    msg!("the boot ID cannot be read, so the move cannot be confirmed"),
    msg!("the identity key of this device is missing from the {store}; `wsf identity reset --yes` makes a new identity, and every paired device must then be paired again"),
    msg!("cannot read the identity key from the {store}: {why}"),
    msg!("the keychain is locked or asks for permission, and no prompt can show here"),
    msg!("the login keychain did not answer within {n} s; a keychain prompt may be waiting"),
    msg!("no D-Bus session bus: {error}"),
    msg!("no Secret Service provider runs or can start (nothing provides {name})"),
    msg!("the Secret Service has no default keyring, and Workstation Fabric does not create one"),
    msg!("the Secret Service did not answer within {n} s; an unlock prompt may be waiting"),
    msg!("the default keyring is not saved to disk"),
    msg!("the default keyring stayed locked: {error}"),

    // What a context sets, and what a switch did.
    msg!("{name} placed on the left"),
    msg!("{name} placed on the right"),
    msg!("{name} placed on the above"),
    msg!("{name} placed on the below"),
    msg!("{name} no longer placed"),
    msg!("key map for {name}"),
    msg!("no key map for {name}"),
    msg!("screen {size} at {place} shows a new {mode} display of {name}"),
    msg!("screen {size} at {place} shows a new {mode} display of {name} (that screen is not connected now)"),
    msg!("screen {size} at {place} shows screen {theirs} at {there} of {name}"),
    msg!("screen {size} at {place} shows screen {theirs} at {there} of {name} (that screen is not connected now)"),
    msg!("screen {size} at {place} shows nothing"),
    msg!("{name}'s sound plays on the speakers"),
    msg!("{name}'s sound plays on the virtual microphone"),
    msg!("{name}'s microphone plays on the speakers"),
    msg!("{name}'s microphone plays on the virtual microphone"),
    msg!("{why}, volume {n}"),
    msg!("{why}, muted"),
    msg!("{why}, volume {n}, muted"),
    msg!("{name}'s sound no longer plays"),
    msg!("{name}'s microphone no longer plays"),
    msg!("{name}'s sound at volume {n}"),
    msg!("{name}'s microphone at volume {n}"),
    msg!("{name}'s sound muted"),
    msg!("{name}'s microphone muted"),
    msg!("{name}'s sound unmuted"),
    msg!("{name}'s microphone unmuted"),
    msg!("open {command}"),
    msg!("place {program} on screen {size} at {place}, whole screen"),
    msg!("place {program} on screen {size} at {place}, left half"),
    msg!("place {program} on screen {size} at {place}, right half"),
    msg!("switch {name} to {input}"),
    msg!("input {n}"),
    msg!("action {n}: {why}"),
    msg!("open a program"),
    msg!("place a program's windows"),
    msg!("switch a monitor's input"),
    msg!("make it the active context"),
    msg!("cannot make it active: {why}"),
    msg!("saved this device's setup: {list}"),
    msg!("nothing set"),
    msg!("1 placement"),
    msg!("{n} placements"),
    msg!("1 key map"),
    msg!("{n} key maps"),
    msg!("1 display"),
    msg!("{n} displays"),
    msg!("1 sound"),
    msg!("{n} sounds"),
    msg!("renamed"),
    msg!("deleted"),
    msg!("kept on this device"),
    msg!("it holds this device's own settings; delete it there"),
    msg!("{n} more items not shown"),
    msg!("{n} of them failed"),
    msg!("failed; the details are on this device"),
    msg!("not paired with this device"),
    msg!("it has no window to place"),
    msg!("no window of it appeared within {n} s"),
    msg!("cannot start it: {error}"),
    msg!("that screen is not connected now"),
    msg!("{n} of its {count} windows did not move; it may run as administrator, and a window of a program that does cannot be moved from here"),
    msg!("this window manager lets no program place another's windows"),
    msg!("its processes run another image (a link to a file of another name, or a script), so its windows cannot be found"),
    msg!("wsf needs Accessibility in System Settings, Privacy & Security, to place windows"),

    // Monitors over DDC/CI.
    msg!("that monitor is not connected to this device now"),
    msg!("the monitor did not take the request over DDC/CI"),
    msg!("the monitor did not take the request ({error})"),
    msg!("the monitor did not answer ({error})"),
    msg!("cannot write to the monitor: {error}"),
    msg!("cannot read from the monitor: {error}"),
    msg!("there is no /dev/i2c-N: load the i2c-dev module (sudo modprobe i2c-dev)"),
    msg!("this user needs read and write on /dev/i2c-{n}: the i2c group or a udev rule such as ddcutil's"),
    msg!("an earlier call to the system has not returned yet"),
    msg!("the system did not answer in time"),
    msg!("this device has no desktop adapter"),

    // Key maps.
    msg!("Ctrl and Windows/Command swap places, on both sides"),
    msg!("Left Ctrl sends Windows/Command, Left Windows/Command sends Alt/Option, Left Alt sends Ctrl; the right side is unchanged"),
    msg!("Alt/Option and Windows/Command swap places, on both sides"),
    msg!("F1 to F12 send the Mac's top-row functions (fkeys mac)"),
    msg!("Play/Pause, Next, Previous, Stop, Mute and the volume keys act on the controlled device instead of this one"),
    msg!("no key map for {name}: all keys unchanged"),
    msg!("key map for {name}:"),
    msg!("fkeys {why}"),
    msg!("plain"),
    msg!("mac (F1 to F12 send the Mac's top-row functions)"),
    msg!("media keys act on {name} (media-keys)"),
    msg!("media keys act on this device"),
    msg!("all other keys unchanged"),

    // The answers to the other lines the app sends.
    msg!("pairing with {address}"),
    msg!("no address known for {id}; use host:port"),
    msg!("no pairing prompt {id} is waiting for an answer"),
    msg!("this device has no clipboard adapter: nothing is shared"),
    msg!("saving context {name}"),
    msg!("saving context {name} again"),
    msg!("switching to context {name}"),
    msg!("renaming context {name} to {new}"),
    msg!("deleting context {name}"),
    msg!("context {name} shares the clipboard with {peer} as allowed"),
    msg!("context {name} pauses the clipboard with {peer}"),
    msg!("context {name}: added {why}"),
    msg!("context {name}: removed {why}"),
    msg!("context {name} holds this device's notifications while a peer controls it"),
    msg!("context {name} leaves this device's notifications alone"),
    msg!("{name} does not list {input}; added anyway"),
    msg!("received files go to {path}"),
    msg!("largest file a device may send: {n} GB"),
    msg!("cleared {n} finished transfers"),
    msg!("cleared {n} copies"),
    msg!("{setting} {value} in service.json; applies at the next start of `wsf service`"),

    // Why a line was refused.
    msg!("I/O error: {why}"),
    msg!("invalid file {path}: {error}"),
    msg!("configuration error: {why}"),
    msg!("not supported on this platform: {why}"),
    msg!("cannot control: {why}"),
    msg!("clipboard error: {error}"),
    msg!("audio error: {error}"),
    msg!("video error: {error}"),
    msg!("protocol error: {error}"),
    msg!("connection error: {error}"),
    msg!("connection closed by peer: {error}"),
    msg!("timed out"),
    msg!("not connected to {id}"),
    msg!("no known device matches {id}"),
    msg!("no context matches {name}"),
    msg!("no context {id} here"),
    msg!("the context does not name {id}"),
    msg!("no action {n}"),
    msg!("no screen {n}; see `screens`"),
    msg!("a context holds at most {n} actions"),
    msg!("a context pauses the clipboard with at most {n} devices"),
    msg!("{path} is not the full path of a program"),
    msg!("a .bat or .cmd file runs through cmd.exe, a shell, so it cannot be an action"),
    msg!("an argument is too long or holds a control character"),
    msg!("at most {n} devices can have a key map"),
    msg!("playing audio of peers"),
    msg!("showing displays of peers"),
    msg!("using cameras of peers"),
    msg!("the virtual microphone: {why}"),
    msg!("the virtual microphone is not installed"),
    msg!("too many sounds of peers"),
    msg!("not playing that sound"),
    msg!("not playing that microphone"),
    msg!("no camera of a peer is used here"),
    msg!("no display is shown on that screen"),
    msg!("display mode out of range"),
    msg!("not controlling a peer"),
    msg!("not being controlled"),
    msg!("this device is being controlled"),
    msg!("this device already controls a peer"),
    msg!("control is already active"),
    msg!("the peer has not announced any screens"),
    msg!("push the pointer past the edge of the screen toward it instead, or onto its picture. This desktop lets no program take the keyboard and mouse from a button"),
    msg!("its version of Workstation Fabric cannot be woken; update it first"),
    msg!("it is not on a network of this device"),
    msg!("clip {n} is not on its way"),
    msg!("clip {n} is not kept any more"),
    msg!("too large"),
    msg!("too many files"),
    msg!("folders are not shared"),
    msg!("the receiver does not allow files"),
    msg!("the device's version shares only text"),
    msg!("a file changed or could not be read"),
    msg!("the receiver's disk would get too full"),
    msg!("invalid content"),
    msg!("stalled"),
    msg!("wrong size"),
    msg!("the receiver could not write it"),
    msg!("the connection ended"),
    msg!("the service stopped"),

    // Files.
    msg!("{path} is not a file; folders are not sent"),
    msg!("{path} is not a folder"),
    msg!("{n} files wait to be sent already"),
    msg!("no transfer {n}"),
    msg!("transfer {n} has ended"),
    msg!("the device's version cannot receive files"),
    msg!("not a file"),
    msg!("the file changed while it was sent: {why}"),
    msg!("it grew"),
    msg!("it shrank"),
    msg!("cannot read the free space: {error}"),
    msg!("every numbered form of the name is taken"),

    // The connection to the service itself.
    msg!("the service closed the connection"),
    msg!("this service speaks control protocol version {n}, the client {other}"),

    // What the platform says to the app: starting at sign-in, and what an
    // administrator installs.
    msg!("the app's path is not valid Unicode"),
    msg!("the app's path contains a double quote"),
    msg!("neither XDG_CONFIG_HOME nor HOME is set"),
    msg!("Cancelled."),
    msg!("osascript failed without a message."),
    msg!("Cannot start osascript: {error}."),
    msg!("Windows' question was answered with No."),
    msg!("Windows did not start it: {error}"),
    msg!("It failed. Run \u{201c}wsf lock-screen {command}\u{201d} in a terminal of an administrator to see why."),

    // Updates.
    msg!("not installed from a release; updates are unavailable"),
    msg!("updates are left out of this build"),
    msg!("no signing key is built into this copy"),
    msg!("no trusted root certificates found on this system: {error}"),
    msg!("the answer is larger than {n} MiB"),
    msg!("the answer is larger than {n} KiB"),
    msg!("the feed is larger than 64 KiB"),
    msg!("the feed is unreadable: {error}"),
    msg!("the feed's version {version} is not x.y.z"),
    msg!("the feed's signature for {file} is larger than 1 KiB"),
    msg!("redirected without an address; not followed"),
    msg!("redirected to an address with spaces or control characters; not followed"),
    msg!("redirected from an address that is not https; not followed"),
    msg!("redirected to {address}; not followed"),
    msg!("more than {n} redirects; not followed"),
    msg!("there is no {kind} release file for {system}; updates are unavailable"),
    msg!("the release does not sign {file}"),
    msg!("the signing key built into this copy is unreadable: {error}"),
    msg!("the signature for {file} is unreadable"),
    msg!("{file} was signed by another key"),
    msg!("{file} is signed in a form this copy does not accept"),
    msg!("{file} does not match its signature"),
    msg!("the signature is for {other}, not for {file}"),
    msg!("{file} of {version} has no address"),
    msg!("{path} is not an app bundle"),
    msg!("{path} is not inside an app bundle"),
    msg!("{path} is not an AppImage file"),
    msg!("APPIMAGE does not name this AppImage: run Workstation Fabric from its AppImage"),
    msg!("this program does not run from the mounted AppImage (APPDIR), so {path} may belong to another program and is not replaced: run Workstation Fabric from its own AppImage"),
    msg!("no archive's {file} beside {path}"),
    msg!("{path} is not the archive's own folder (workstation-fabric-<version>-{system}): updates replace files only there, so that files of the same names elsewhere are never taken over. Keep the folder the archive unpacked into, or install the new version yourself; nothing was replaced"),
    msg!("the release file has no {file}; nothing was replaced"),
    msg!("cannot write to {folder}, and Workstation Fabric never asks for administrator rights; install the new version yourself, or move Workstation Fabric to a folder you can write"),
    msg!("{path} is still in use ({error}): close every Workstation Fabric window and command, then try again"),
    msg!("{why}; every file was put back"),
    msg!("{why}; could not put back {names}: the old ones end in .old"),
    msg!("could not run {path}: {error}"),
    msg!("could not start {path}: {error}"),
    msg!("{path} failed ({status}): {error}"),
    msg!("Replaced Workstation Fabric in {path} with version {version}."),
];

/// How often a text can hold another one.
const DEPTH: usize = 4;

/// `text` of the service in the language that shows, or as it is. Of several
/// lines, each one, with the spaces before it.
pub fn service(text: &str) -> String {
    let Some(c) = current() else {
        return text.to_string();
    };
    let line = |line: &str| {
        let words = line.trim_start();
        let space = &line[..line.len() - words.len()];
        translated(c, words, DEPTH)
            .map_or_else(|| line.to_string(), |text| format!("{space}{text}"))
    };
    text.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

fn translated(c: &'static Catalog, text: &str, depth: usize) -> Option<String> {
    if let Some(found) = c.text(text) {
        return Some(found.to_string());
    }
    let depth = depth.checked_sub(1)?;
    // The text with the most words of its own says the most.
    let fits = TEXTS
        .iter()
        .filter_map(|key| Some((key, places(key, text)?)));
    let (key, values) = fits.max_by_key(|(key, _)| own_length(key))?;
    let values: Vec<(&str, String)> = values
        .into_iter()
        .map(|(name, value)| {
            let inner = |text: &str| translated(c, text, depth).unwrap_or_else(|| text.to_string());
            let value = match name {
                "why" => inner(value),
                "list" => {
                    let texts: Vec<String> = value.split(", ").map(inner).collect();
                    texts.join(tr!("list|, "))
                }
                _ => value.to_string(),
            };
            (name, value)
        })
        .collect();
    let values: Vec<(&str, &dyn std::fmt::Display)> = (values.iter())
        .map(|(name, value)| (*name, value as &dyn std::fmt::Display))
        .collect();
    Some(fill(c.text(key)?, &values))
}

fn own_length(key: &str) -> usize {
    pieces(key).map(|(before, _)| before.len()).sum()
}

/// The parts of a key: the words before each place, and the place's name. The
/// last part has no place.
pub(super) fn pieces(key: &str) -> impl Iterator<Item = (&str, Option<&str>)> {
    let mut rest = Some(key);
    std::iter::from_fn(move || {
        let text = rest?;
        let found = (text.split_once('{')).and_then(|(before, after)| {
            let (name, after) = after.split_once('}')?;
            Some((before, name, after))
        });
        match found {
            Some((before, name, after)) => {
                rest = Some(after);
                Some((before, Some(name)))
            }
            None => {
                rest = None;
                Some((text, None))
            }
        }
    })
}

/// What stands at the places of `key` in `text`, if it is that text.
// ponytail: a place ends at the first of the words after it, so a name that
// holds those very words is cut there. It shows wrong, and changes nothing.
fn places<'a>(key: &'static str, text: &'a str) -> Option<Vec<(&'static str, &'a str)>> {
    let mut parts = pieces(key);
    let (before, mut open) = parts.next()?;
    let mut rest = text.strip_prefix(before)?;
    let mut found = Vec::new();
    for (words, next) in parts {
        let name = open?;
        let at = match (next, words) {
            (None, "") => rest.len(),
            (None, words) => rest.strip_suffix(words)?.len(),
            (Some(_), words) => rest.find(words)?,
        };
        if at == 0 {
            return None;
        }
        found.push((name, &rest[..at]));
        rest = &rest[at + words.len()..];
        open = next;
    }
    (rest.is_empty() && open.is_none()).then_some(found)
}
