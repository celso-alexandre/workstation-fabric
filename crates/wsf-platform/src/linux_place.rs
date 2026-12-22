//! Pure parts of window placement on Linux compositors (D68): the sway IPC
//! framing and commands, Hyprland's requests and the version that decides
//! their syntax, the KWin script, and the replies. Compiled and tested on
//! every OS. Only numbers, process IDs and window addresses checked as
//! `0x` and hex digits go into a request; nothing from a window title or a
//! peer does.

use serde_json::Value;
use wsf_core::desktop::Area;
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::DisplayMode;

/// Longest IPC reply read from a compositor.
pub const MAX_REPLY: usize = 16 << 20;

/// A rectangle in the compositor's logical layout: x, y, width, height.
pub type Rect = (i32, i32, u32, u32);

/// Where `area` of `screen` lies: the whole screen, or its left or right
/// half (the right one takes an odd pixel), in logical coordinates.
pub fn area_rect(screen: &ScreenInfo, area: Area) -> Rect {
    let (x, y, w, h) = (screen.x, screen.y, screen.width, screen.height);
    let half = w / 2;
    match area {
        Area::Full => (x, y, w, h),
        Area::Left => (x, y, half, h),
        Area::Right => (x.saturating_add_unsigned(half), y, w - half, h),
    }
}

// sway's IPC (sway-ipc(7)).
pub const I3_MAGIC: &[u8; 6] = b"i3-ipc";
pub const RUN_COMMAND: u32 = 0;
pub const GET_TREE: u32 = 4;
/// The magic, the payload's length and its type.
pub const I3_HEADER: usize = 14;

/// One message: "i3-ipc", the payload's length and type (native byte
/// order), the payload.
pub fn i3_message(kind: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    let mut message = Vec::with_capacity(I3_HEADER + payload.len());
    message.extend_from_slice(I3_MAGIC);
    message.extend_from_slice(&len.to_ne_bytes());
    message.extend_from_slice(&kind.to_ne_bytes());
    message.extend_from_slice(payload);
    message
}

/// The payload's length and type of a reply header, if it is one and the
/// payload is at most [`MAX_REPLY`].
pub fn i3_header(header: &[u8; I3_HEADER]) -> Result<(usize, u32), String> {
    if &header[..6] != I3_MAGIC {
        return Err("sway's socket answered something else".into());
    }
    let number = |at: usize| {
        u32::from_ne_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]])
    };
    let len = number(6) as usize;
    if len > MAX_REPLY {
        return Err(format!("sway's reply is too long ({len} bytes)"));
    }
    Ok((len, number(10)))
}

/// The `con_id`s of the windows of `pids` in a GET_TREE reply, tiled and
/// floating, in the tree's order.
pub fn sway_windows(tree: &Value, pids: &[u32]) -> Vec<u64> {
    let mut found = Vec::new();
    let mut stack = vec![tree];
    while let Some(node) = stack.pop() {
        let pid = node.get("pid").and_then(Value::as_u64);
        if let (Some(pid), Some(id)) = (pid, node.get("id").and_then(Value::as_u64))
            && pids.iter().any(|&p| u64::from(p) == pid)
        {
            found.push(id);
        }
        for key in ["floating_nodes", "nodes"] {
            if let Some(children) = node.get(key).and_then(Value::as_array) {
                stack.extend(children.iter().rev());
            }
        }
    }
    found
}

/// The command that floats window `con_id` and gives it `rect` in the
/// layout's coordinates.
pub fn sway_command(con_id: u64, rect: Rect) -> String {
    let (x, y, w, h) = rect;
    format!("[con_id={con_id}] floating enable, resize set {w} {h}, move absolute position {x} {y}")
}

/// A RUN_COMMAND reply: an array of `{success, error?}`, all successful.
pub fn sway_success(reply: &Value) -> Result<(), String> {
    let Some(results) = reply.as_array().filter(|r| !r.is_empty()) else {
        return Err("sway answered no result".into());
    };
    for result in results {
        if result.get("success").and_then(Value::as_bool) != Some(true) {
            let error = result.get("error").and_then(Value::as_str);
            return Err(format!(
                "sway refused it: {}",
                error.unwrap_or("no reason given")
            ));
        }
    }
    Ok(())
}

pub const GET_OUTPUTS: u32 = 3;

fn number(value: &Value, key: &str) -> Option<i64> {
    let value = value.get(key)?;
    value.as_i64().or_else(|| value.as_f64().map(|v| v as i64))
}

pub const GET_VERSION: u32 = 7;

/// Whether this sway (a GET_VERSION reply) survives that an output is removed.
/// 1.11, with wlroots 0.19, crashes or hangs after 3 to 130 of them, and the
/// whole session with it; 1.12 did not in 590.
pub fn sway_removes_outputs(reply: &Value) -> bool {
    let version = number(reply, "major").zip(number(reply, "minor"));
    version.is_some_and(|version| version >= (1, 12))
}

/// Whether an output's name may enter a request.
pub fn valid_output(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    !name.is_empty() && name.len() <= 64 && name.bytes().all(plain)
}

/// The name and the place of each output in `found`, where `place` reads the
/// latter. Those with a name of another form are skipped.
fn outputs(found: &Value, place: impl Fn(&Value) -> Option<Rect>) -> Vec<(String, Rect)> {
    let found = found.as_array().map(Vec::as_slice).unwrap_or_default();
    let named = found.iter().filter_map(|output| {
        let name = output.get("name")?.as_str().filter(|n| valid_output(n))?;
        Some((name.to_owned(), place(output)?))
    });
    named.collect()
}

fn side(value: i64) -> Option<u32> {
    u32::try_from(value).ok().filter(|&v| v > 0)
}

/// The names in a GET_OUTPUTS reply of the outputs without a screen, also of
/// those that are off.
pub fn sway_headless(reply: &Value) -> Vec<String> {
    let names = outputs(reply, |_| Some((0, 0, 0, 0)));
    let names = names.into_iter().map(|(name, _)| name);
    names.filter(|name| name.starts_with("HEADLESS-")).collect()
}

/// The outputs of a GET_OUTPUTS reply that are on.
pub fn sway_outputs(reply: &Value) -> Vec<(String, Rect)> {
    outputs(reply, |output| {
        let rect = output.get("rect")?;
        let at = |key| i32::try_from(number(rect, key)?).ok();
        let size = |key| side(number(rect, key)?);
        Some((at("x")?, at("y")?, size("width")?, size("height")?))
    })
}

/// The outputs of a `j/monitors` reply, whose sizes are in pixels.
pub fn hyprland_monitors(reply: &Value) -> Vec<(String, Rect)> {
    outputs(reply, |output| {
        let at = |key| i32::try_from(number(output, key)?).ok();
        let scale = output.get("scale").and_then(Value::as_f64);
        let scale = scale.filter(|s| *s > 0.0).unwrap_or(1.0);
        let size = |key| side((number(output, key)? as f64 / scale).round() as i64);
        Some((at("x")?, at("y")?, size("width")?, size("height")?))
    })
}

/// "1600x900@59.94" and the scale of a mode.
fn mode_and_scale(mode: &DisplayMode) -> (String, f64) {
    let rate = f64::from(mode.refresh_mhz) / 1000.0;
    let size = format!("{}x{}@{rate}", mode.width, mode.height);
    (size, f64::from(mode.scale_milli) / 1000.0)
}

/// The command that gives an output without a screen its mode. Callers pass
/// only names from [`sway_outputs`].
pub fn sway_output(name: &str, mode: &DisplayMode) -> String {
    let (size, scale) = mode_and_scale(mode);
    // Off where the configuration turns off what it does not know.
    format!("output {name} enable mode --custom {size}Hz scale {scale}")
}

/// The same for Hyprland, whose newer configuration is Lua.
pub fn hyprland_monitor(form: Dispatch, name: &str, mode: &DisplayMode) -> String {
    let (size, scale) = mode_and_scale(mode);
    match form {
        Dispatch::Classic => format!("keyword monitor {name},{size},auto,{scale}"),
        Dispatch::Lua => format!(
            "eval hl.monitor({{ output = \"{name}\", mode = \"{size}\", position = \"auto\", scale = {scale} }})"
        ),
    }
}

/// How Hyprland's `dispatch` takes its argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dispatch {
    /// `setfloating`, `movewindowpixel` and the others (up to 0.56).
    Classic,
    /// `hl.dsp.window.*` (0.55 and later; only this from 0.57).
    Lua,
}

/// Hyprland's version from a `j/version` reply: its `tag` (`v0.53.3`, maybe
/// with a suffix), else its `version`.
pub fn hyprland_version(reply: &Value) -> Option<(u32, u32)> {
    let text = ["tag", "version"]
        .iter()
        .find_map(|key| reply.get(key).and_then(Value::as_str))?;
    let mut parts = text.trim_start_matches('v').split(['.', '-', '+']);
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// The forms to try, in order: before 0.55 classic, from 0.57 Lua, 0.55 and
/// 0.56 (whose configuration decides) and an unknown version Lua, then
/// classic once.
pub fn dispatch_order(version: Option<(u32, u32)>) -> &'static [Dispatch] {
    match version {
        Some(v) if v < (0, 55) => &[Dispatch::Classic],
        Some(v) if v >= (0, 57) => &[Dispatch::Lua],
        _ => &[Dispatch::Lua, Dispatch::Classic],
    }
}

/// Whether `address` is `0x` and hex digits, the only form that may enter
/// a request.
pub fn valid_address(address: &str) -> bool {
    address.strip_prefix("0x").is_some_and(|hex| {
        !hex.is_empty() && hex.len() <= 16 && hex.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// The addresses of the windows of `pids` in a `j/clients` reply. Entries
/// with an address of another form are skipped.
pub fn hyprland_windows(clients: &Value, pids: &[u32]) -> Vec<String> {
    let clients = clients.as_array().map(Vec::as_slice).unwrap_or_default();
    let of_pids = clients.iter().filter(|c| {
        let pid = c.get("pid").and_then(Value::as_i64);
        pid.is_some_and(|pid| pids.iter().any(|&p| i64::from(p) == pid))
    });
    of_pids
        .filter_map(|c| c.get("address").and_then(Value::as_str))
        .filter(|a| valid_address(a))
        .map(String::from)
        .collect()
}

/// One batch that floats the windows at `addresses` and gives them `rect`.
/// Callers pass only [`valid_address`]es.
pub fn hyprland_batch(dispatch: Dispatch, addresses: &[String], rect: Rect) -> String {
    let (x, y, w, h) = rect;
    let commands = addresses.iter().flat_map(|a| match dispatch {
        Dispatch::Classic => [
            format!("dispatch setfloating address:{a}"),
            format!("dispatch resizewindowpixel exact {w} {h},address:{a}"),
            format!("dispatch movewindowpixel exact {x} {y},address:{a}"),
        ],
        Dispatch::Lua => {
            let window = format!("window = \"address:{a}\"");
            [
                format!("dispatch hl.dsp.window.float({{ {window}, action = \"enable\" }})"),
                format!("dispatch hl.dsp.window.resize({{ {window}, x = {w}, y = {h} }})"),
                format!("dispatch hl.dsp.window.move({{ {window}, x = {x}, y = {y} }})"),
            ]
        }
    });
    format!("[[BATCH]]{}", commands.collect::<Vec<_>>().join(";"))
}

/// Whether every command of a batch answered `ok` (replies are joined with
/// three line breaks).
pub fn hyprland_ok(reply: &str) -> bool {
    let reply = reply.trim();
    !reply.is_empty() && reply.split("\n\n\n").all(|r| r.trim() == "ok")
}

/// A KWin script that gives the normal windows of `pids` the rectangle
/// `rect` (restored first if maximized or full screen) and reports how many
/// it placed to `reply_to`, a unique bus name, with `callDBus`.
pub fn kwin_script(pids: &[u32], rect: Rect, reply_to: &str) -> Option<String> {
    if !valid_unique_name(reply_to) {
        return None;
    }
    let (x, y, w, h) = rect;
    let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
    Some(format!(
        "const pids = [{}];\n\
         let placed = 0;\n\
         for (const w of workspace.windowList()) {{\n\
         \x20   if (!w.normalWindow || !pids.includes(w.pid)) continue;\n\
         \x20   if (w.fullScreen) w.fullScreen = false;\n\
         \x20   w.setMaximize(false, false);\n\
         \x20   w.frameGeometry = {{ x: {x}, y: {y}, width: {w}, height: {h} }};\n\
         \x20   placed += 1;\n\
         }}\n\
         callDBus(\"{reply_to}\", \"{KWIN_REPLY_PATH}\", \"{KWIN_REPLY_INTERFACE}\", \"Placed\", String(placed));\n",
        pids.join(", ")
    ))
}

/// Where a KWin script reports, on the caller's own connection.
pub const KWIN_REPLY_PATH: &str = "/org/workstationfabric/Place";
pub const KWIN_REPLY_INTERFACE: &str = "org.workstationfabric.Place";

/// A D-Bus unique name such as `:1.42`.
fn valid_unique_name(name: &str) -> bool {
    name.strip_prefix(':').is_some_and(|rest| {
        let mut parts = rest.split('.');
        let number = |p: Option<&str>| {
            p.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        };
        number(parts.next()) && number(parts.next()) && parts.next().is_none()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn screen(x: i32, width: u32) -> ScreenInfo {
        ScreenInfo {
            x,
            y: 0,
            width,
            height: 1080,
            scale_milli: 1000,
            primary: false,
        }
    }

    #[test]
    fn areas_split_the_screen() {
        let s = screen(1920, 1281);
        assert_eq!(area_rect(&s, Area::Full), (1920, 0, 1281, 1080));
        assert_eq!(area_rect(&s, Area::Left), (1920, 0, 640, 1080));
        assert_eq!(area_rect(&s, Area::Right), (2560, 0, 641, 1080));
    }

    #[test]
    fn sway_messages_are_framed() {
        let message = i3_message(GET_TREE, b"");
        assert_eq!(&message[..6], b"i3-ipc");
        assert_eq!(message.len(), I3_HEADER);
        let header: [u8; I3_HEADER] = message.try_into().unwrap();
        assert_eq!(i3_header(&header), Ok((0, GET_TREE)));
        let message = i3_message(RUN_COMMAND, b"nop");
        assert_eq!(&message[6..10], &3u32.to_ne_bytes());
        assert_eq!(&message[14..], b"nop");
        let mut header: [u8; I3_HEADER] = message[..I3_HEADER].try_into().unwrap();
        header[6..10].copy_from_slice(&(MAX_REPLY as u32 + 1).to_ne_bytes());
        assert!(i3_header(&header).is_err(), "too long");
        header[0] = b'x';
        assert!(i3_header(&header).is_err(), "no magic");
    }

    /// Shaped like sway 1.11's GET_TREE: an output, a workspace with a
    /// tiled and a floating window of pid 42, and a window of another
    /// process.
    #[test]
    fn sway_windows_and_commands() {
        let tree = json!({
            "id": 1, "type": "root", "nodes": [{
                "id": 3, "type": "output", "nodes": [{
                    "id": 4, "type": "workspace",
                    "nodes": [
                        {"id": 7, "type": "con", "pid": 42, "app_id": "a", "nodes": []},
                        {"id": 8, "type": "con", "pid": 43, "nodes": []}
                    ],
                    "floating_nodes": [
                        {"id": 9, "type": "floating_con", "pid": 42, "nodes": []}
                    ]
                }]
            }]
        });
        assert_eq!(sway_windows(&tree, &[42]), [7, 9]);
        assert_eq!(sway_windows(&tree, &[42, 43]), [7, 8, 9]);
        assert!(sway_windows(&tree, &[5]).is_empty());
        assert_eq!(
            sway_command(7, (640, 0, 640, 720)),
            "[con_id=7] floating enable, resize set 640 720, move absolute position 640 0"
        );
        assert_eq!(sway_success(&json!([{"success": true}])), Ok(()));
        let refused = json!([{"success": true}, {"success": false, "error": "No matching node."}]);
        assert_eq!(
            sway_success(&refused),
            Err("sway refused it: No matching node.".into())
        );
        assert!(sway_success(&json!([])).is_err());
        assert!(sway_success(&json!({"success": true})).is_err());
    }

    #[test]
    fn only_a_sway_that_survives_it_gets_outputs() {
        let version = |major, minor| json!({"major": major, "minor": minor, "patch": 1});
        assert!(!sway_removes_outputs(&version(1, 11)));
        assert!(sway_removes_outputs(&version(1, 12)));
        assert!(sway_removes_outputs(&version(2, 0)));
        assert!(!sway_removes_outputs(&json!({"human_readable": "1.12"})));
    }

    #[test]
    fn outputs_are_read_and_given_a_mode() {
        let sway = json!([
            {"name": "eDP-1", "rect": {"x": 0, "y": 0, "width": 1280, "height": 720}},
            {"name": "HEADLESS-2", "rect": {"x": 1280, "y": -10, "width": 960, "height": 540}},
            {"name": "HEADLESS-3", "rect": {"x": 0, "y": 0, "width": 0, "height": 0}},
            {"name": "x; exec sh", "rect": {"x": 0, "y": 0, "width": 1, "height": 1}},
        ]);
        let laptop = ("eDP-1".to_string(), (0, 0, 1280, 720));
        let extra = |name: &str| (name.to_string(), (1280, -10, 960, 540));
        assert_eq!(sway_outputs(&sway), [laptop.clone(), extra("HEADLESS-2")]);
        assert_eq!(sway_headless(&sway), ["HEADLESS-2", "HEADLESS-3"]);
        let hyprland = json!([
            {"name": "eDP-1", "x": 0, "y": 0, "width": 1280, "height": 720, "scale": 1.0},
            {"name": "wsf-1", "x": 1280, "y": -10, "width": 1920, "height": 1080, "scale": 2.0},
        ]);
        assert_eq!(hyprland_monitors(&hyprland), [laptop, extra("wsf-1")]);
        let mode = DisplayMode {
            width: 1920,
            height: 1080,
            refresh_mhz: 59_940,
            scale_milli: 1500,
        };
        assert_eq!(
            sway_output("HEADLESS-2", &mode),
            "output HEADLESS-2 enable mode --custom 1920x1080@59.94Hz scale 1.5"
        );
        assert_eq!(
            hyprland_monitor(Dispatch::Classic, "wsf-1", &mode),
            "keyword monitor wsf-1,1920x1080@59.94,auto,1.5"
        );
        assert_eq!(
            hyprland_monitor(Dispatch::Lua, "wsf-1", &mode),
            "eval hl.monitor({ output = \"wsf-1\", mode = \"1920x1080@59.94\", position = \"auto\", scale = 1.5 })"
        );
    }

    #[test]
    fn hyprland_version_decides_the_syntax() {
        let version = |v: Value| hyprland_version(&v);
        assert_eq!(
            version(json!({"tag": "v0.53.3", "version": "0.53.3"})),
            Some((0, 53))
        );
        assert_eq!(version(json!({"tag": "v0.57.2-b"})), Some((0, 57)));
        assert_eq!(version(json!({"version": "0.55.0"})), Some((0, 55)));
        assert_eq!(version(json!({"tag": "unknown"})), None);
        assert_eq!(dispatch_order(Some((0, 53))), [Dispatch::Classic]);
        assert_eq!(
            dispatch_order(Some((0, 55))),
            [Dispatch::Lua, Dispatch::Classic]
        );
        assert_eq!(
            dispatch_order(Some((0, 56))),
            [Dispatch::Lua, Dispatch::Classic]
        );
        assert_eq!(dispatch_order(Some((0, 57))), [Dispatch::Lua]);
        assert_eq!(dispatch_order(Some((1, 0))), [Dispatch::Lua]);
        assert_eq!(dispatch_order(None), [Dispatch::Lua, Dispatch::Classic]);
    }

    #[test]
    fn hyprland_requests_take_only_checked_addresses() {
        let clients = json!([
            {"address": "0x55d2a1b0", "pid": 42, "class": "a"},
            {"address": "0x55d2a1c0;dispatch exit", "pid": 42},
            {"address": "0x55d2a1d0", "pid": 43},
            {"address": "0x", "pid": 42}
        ]);
        let found = hyprland_windows(&clients, &[42]);
        assert_eq!(found, ["0x55d2a1b0"]);
        assert!(hyprland_windows(&json!({}), &[42]).is_empty());
        assert!(!valid_address("55d2"));
        assert!(!valid_address("0x12345678901234567"));
        assert_eq!(
            hyprland_batch(Dispatch::Classic, &found, (0, 0, 960, 1080)),
            "[[BATCH]]dispatch setfloating address:0x55d2a1b0;\
             dispatch resizewindowpixel exact 960 1080,address:0x55d2a1b0;\
             dispatch movewindowpixel exact 0 0,address:0x55d2a1b0"
        );
        assert_eq!(
            hyprland_batch(Dispatch::Lua, &found, (960, 0, 960, 1080)),
            "[[BATCH]]dispatch hl.dsp.window.float({ window = \"address:0x55d2a1b0\", action = \"enable\" });\
             dispatch hl.dsp.window.resize({ window = \"address:0x55d2a1b0\", x = 960, y = 1080 });\
             dispatch hl.dsp.window.move({ window = \"address:0x55d2a1b0\", x = 960, y = 0 })"
        );
        assert!(hyprland_ok("ok\n\n\nok\n\n\nok"));
        assert!(!hyprland_ok("ok\n\n\nInvalid dispatcher\n\n\nok"));
        assert!(!hyprland_ok(
            "dispatch in lua is a shorthand for hl.dispatch(...), your syntax might need to be updated"
        ));
        assert!(!hyprland_ok(""));
    }

    #[test]
    fn the_kwin_script_holds_only_numbers() {
        let script = kwin_script(&[42, 43], (-1920, 0, 960, 1080), ":1.42").unwrap();
        assert!(script.starts_with("const pids = [42, 43];\n"), "{script}");
        assert!(script.contains("w.frameGeometry = { x: -1920, y: 0, width: 960, height: 1080 };"));
        assert!(script.contains(
            "callDBus(\":1.42\", \"/org/workstationfabric/Place\", \"org.workstationfabric.Place\", \"Placed\", String(placed));"
        ));
        assert!(kwin_script(&[42], (0, 0, 1, 1), "org.evil\"); x(\"").is_none());
        assert!(kwin_script(&[42], (0, 0, 1, 1), ":1.").is_none());
        assert!(kwin_script(&[42], (0, 0, 1, 1), ":1.2.3").is_none());
    }
}
