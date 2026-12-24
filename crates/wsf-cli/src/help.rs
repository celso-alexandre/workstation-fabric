//! What every console command is for. `help`, `help <command>` and the list in
//! `docs/COMMAND_LINE.md` all come from [`COMMANDS`].

use std::fmt::Write;

use anyhow::{Result, bail};

pub struct Entry {
    pub name: &'static str,
    /// One line for the list.
    pub about: &'static str,
    /// Each way to type it, and what that does.
    pub uses: &'static [(&'static str, &'static str)],
    /// What else to know. May be empty.
    pub notes: &'static str,
    pub example: &'static str,
}

const fn entry(
    name: &'static str,
    about: &'static str,
    uses: &'static [(&'static str, &'static str)],
    notes: &'static str,
    example: &'static str,
) -> Entry {
    Entry {
        name,
        about,
        uses,
        notes,
        example,
    }
}

const SOUND: &str = "Without a word it is the device's sound, `audio`.";
const CONTEXT: &str = "A context is named by its name, or its ID as `contexts` prints it.";

/// Every console command, in groups.
pub const COMMANDS: &[(&str, &[Entry])] = &[
    (
        "See what is there",
        &[
            entry(
                "status",
                "this device: its ID, name and address",
                &[(
                    "status",
                    "Prints this device's ID, name, address and system.",
                )],
                "",
                "status",
            ),
            entry(
                "peers",
                "paired devices, and who controls whom",
                &[(
                    "peers",
                    "Lists the paired devices, whether they are connected, how fast, and what each may do here. The last line says who controls whom.",
                )],
                "The first word of a line is the device's ID. Its first 6 characters are enough wherever a command takes a `<device>`.",
                "peers",
            ),
            entry(
                "discovered",
                "devices seen on the network",
                &[(
                    "discovered",
                    "Lists the devices on this network that run Workstation Fabric, paired or not.",
                )],
                "",
                "discovered",
            ),
            entry(
                "screens",
                "this device's screens and those of the others",
                &[(
                    "screens",
                    "Lists the screens with their numbers, as `view` takes them.",
                )],
                "",
                "screens",
            ),
            entry(
                "diagnostics",
                "a report for finding a problem",
                &[(
                    "diagnostics",
                    "Prints versions, settings, what runs, permissions that the system has not given, and the last events.",
                )],
                "The same as Copy report in the app. It holds device names and addresses, but no pairing codes and nothing from the clipboard.",
                "diagnostics",
            ),
        ],
    ),
    (
        "Pair devices",
        &[
            entry(
                "accept",
                "let another device pair with this one",
                &[(
                    "accept [secs]",
                    "Opens the pairing window, for 2 minutes unless you say how long.",
                )],
                "Then type `pair` on the other device. Both show a code: answer `y` only if they are the same.",
                "accept",
            ),
            entry(
                "pair",
                "pair with a device that accepts",
                &[
                    (
                        "pair <device>",
                        "Pairs with a device that `discovered` lists.",
                    ),
                    (
                        "pair <host:port>",
                        "Pairs with a device at an address, if it is not found by itself.",
                    ),
                ],
                "The other device has to `accept` first. Pairing allows nothing yet: see `allow`.",
                "pair 192.168.1.20:47800",
            ),
            entry(
                "unpair",
                "remove a paired device",
                &[(
                    "unpair <device>",
                    "Removes the pairing on both devices and ends everything between them.",
                )],
                "",
                "unpair k7f2qa",
            ),
            entry(
                "ping",
                "measure how fast a device answers",
                &[(
                    "ping <device> [count]",
                    "Sends 4 messages, or as many as you say, and prints how long each took.",
                )],
                "",
                "ping k7f2qa 10",
            ),
        ],
    ),
    (
        "Permissions",
        &[
            entry(
                "allow",
                "let a device do something here",
                &[
                    (
                        "allow <device> control",
                        "It may control this keyboard and mouse. Meant too if you name no permission.",
                    ),
                    ("allow <device> view", "It may see this device's screens."),
                    (
                        "allow <device> extend",
                        "It may add virtual displays to this device and see those.",
                    ),
                    (
                        "allow <device> clipboard",
                        "Share the clipboard with it. Both devices have to allow it.",
                    ),
                    (
                        "allow <device> files",
                        "It may send files here. They are saved without a question.",
                    ),
                    (
                        "allow <device> audio",
                        "It may hear the sound of this device.",
                    ),
                    (
                        "allow <device> microphone",
                        "It may hear this device's microphone.",
                    ),
                    (
                        "allow <device> camera",
                        "It may turn this device's camera on and see through it.",
                    ),
                    (
                        "allow <device> contexts",
                        "It may save and switch this device's part of contexts, which also runs the programs you saved in them here.",
                    ),
                    (
                        "allow <device> awake",
                        "Neither device locks by itself while somebody uses the other. Both have to allow it.",
                    ),
                ],
                "Pairing allows nothing. `peers` shows what each device may do.",
                "allow k7f2qa view",
            ),
            entry(
                "deny",
                "take a permission back",
                &[(
                    "deny <device> <permission>",
                    "Takes it back. What runs because of it ends at once.",
                )],
                "The permissions are those of `allow`.",
                "deny k7f2qa microphone",
            ),
        ],
    ),
    (
        "Keyboard and mouse",
        &[
            entry(
                "control",
                "use this keyboard and mouse on a device",
                &[(
                    "control <device>",
                    "Sends this keyboard and mouse to the device. It has to allow `control`.",
                )],
                "Ctrl+Alt+Shift+F12 (Control+Option+Shift+F12 on a Mac) always takes them back.",
                "control k7f2qa",
            ),
            entry(
                "stop",
                "stop controlling a device",
                &[("stop", "Takes this keyboard and mouse back.")],
                "",
                "stop",
            ),
            entry(
                "release",
                "end the control of this device",
                &[(
                    "release",
                    "Ends the control of every device that controls this one.",
                )],
                "They may start again. `deny <device> control` keeps one out.",
                "release",
            ),
            entry(
                "place",
                "say where a device sits, to cross with the pointer",
                &[(
                    "place <device> left|right|above|below",
                    "From now on, moving the pointer over that edge of the screen controls the device.",
                )],
                "",
                "place k7f2qa right",
            ),
            entry(
                "unplace",
                "forget where a device sits",
                &[(
                    "unplace <device>",
                    "The pointer no longer crosses to the device.",
                )],
                "",
                "unplace k7f2qa",
            ),
            entry(
                "keymap",
                "change what keys do on a device",
                &[
                    ("keymap", "Lists the devices that have a key map."),
                    ("keymap presets", "Lists the ready-made maps."),
                    (
                        "keymap <device>",
                        "Shows the map for the keys sent to the device.",
                    ),
                    (
                        "keymap <device> use <preset> [preset...]",
                        "Replaces the map with ready-made ones.",
                    ),
                    (
                        "keymap <device> set <key> <key>",
                        "Sends the second key when you press the first.",
                    ),
                    (
                        "keymap <device> unset <key>",
                        "Sends that key unchanged again.",
                    ),
                    (
                        "keymap <device> fkeys plain|mac",
                        "F1 to F12 arrive as such, or as the top row of a Mac.",
                    ),
                    ("keymap <device> clear", "Removes the map."),
                ],
                "Keys have names such as KeyA, F4, left-ctrl, right-cmd and mission-control. A change counts from the next time you take control.",
                "keymap k7f2qa use ctrl-is-command",
            ),
        ],
    ),
    (
        "Displays",
        &[
            entry(
                "view",
                "show a display of a device here",
                &[
                    (
                        "view <device> on <n>",
                        "Adds a virtual display to the device and shows it on screen n here, in the size of that screen. It has to allow `extend`.",
                    ),
                    (
                        "view <device> on <n> <width>x<height>[@<Hz>][x2]",
                        "The same in another size. `x2` makes everything twice as large (HiDPI).",
                    ),
                    (
                        "view <device> on <n> screen <k>",
                        "Shows a screen that the device has. It has to allow `view`.",
                    ),
                ],
                "`screens` numbers the screens. It stays until `unview`, also after a restart.",
                "view k7f2qa on 2 2560x1440@60",
            ),
            entry(
                "unview",
                "stop showing a display",
                &[("unview <n>", "Shows nothing on screen n any more.")],
                "",
                "unview 2",
            ),
            entry(
                "displays",
                "displays and cameras in use",
                &[(
                    "displays",
                    "Lists what is shown here and what others see of this device, with how well it runs or why it waits.",
                )],
                "",
                "displays",
            ),
            entry(
                "bar",
                "a bar to close and minimize a picture (Linux, Wayland)",
                &[
                    (
                        "bar <device>",
                        "Says whether pictures of the device have a bar.",
                    ),
                    (
                        "bar <device> on|off",
                        "Gives them one, or takes it away, from the next picture on.",
                    ),
                    ("bar <device> <50-400>%", "Sets its size."),
                ],
                "",
                "bar k7f2qa on",
            ),
            entry(
                "wake",
                "turn a device's display on, or start it",
                &[(
                    "wake <device>",
                    "Turns the display on. If the device is off or asleep, starts it over the network (wake-on-LAN).",
                )],
                "A connected device has to allow `control` or `awake`. One that is off needs wake-on-LAN in its firmware, and must have been connected before.",
                "wake k7f2qa",
            ),
            entry(
                "wol",
                "start a device by itself when it is needed",
                &[
                    (
                        "wol <device>",
                        "Shows its hardware address and whether it is started by itself.",
                    ),
                    (
                        "wol <device> on|off",
                        "Whether `view` and `listen` start it when it is not connected.",
                    ),
                    (
                        "wol <device> <address>",
                        "Gives its hardware address, if it was not learned while it was connected.",
                    ),
                ],
                "",
                "wol k7f2qa 30:de:4b:00:00:01",
            ),
        ],
    ),
    (
        "Sound and camera",
        &[
            entry(
                "listen",
                "play a device's sound or microphone here",
                &[
                    (
                        "listen <device> [audio|microphone]",
                        "Plays it on the speakers whenever the device is connected. The device has to allow it.",
                    ),
                    (
                        "listen <device> [audio|microphone] virtual-mic",
                        "Plays it on a virtual microphone that call apps can pick (Linux and macOS).",
                    ),
                    (
                        "listen <device> [audio|microphone] speakers",
                        "Moves it back to the speakers.",
                    ),
                ],
                "Without a word it is the device's sound, `audio`. A Mac needs `wsf virtual-microphone install` first.",
                "listen k7f2qa microphone virtual-mic",
            ),
            entry(
                "unlisten",
                "stop playing it",
                &[(
                    "unlisten <device> [audio|microphone]",
                    "Stops playing it here.",
                )],
                SOUND,
                "unlisten k7f2qa",
            ),
            entry(
                "volume",
                "how loud it plays here",
                &[(
                    "volume <device> [audio|microphone] <0-100>",
                    "Sets the volume.",
                )],
                SOUND,
                "volume k7f2qa 40",
            ),
            entry(
                "mute",
                "silence it",
                &[(
                    "mute <device> [audio|microphone]",
                    "Silences it and keeps the volume.",
                )],
                SOUND,
                "mute k7f2qa",
            ),
            entry(
                "unmute",
                "let it be heard again",
                &[("unmute <device> [audio|microphone]", "Plays it again.")],
                SOUND,
                "unmute k7f2qa",
            ),
            entry(
                "audio",
                "sounds in use",
                &[(
                    "audio",
                    "Lists what plays here, what others hear of this device, and the virtual microphone.",
                )],
                "",
                "audio",
            ),
            entry(
                "camera",
                "use a device's camera in calls here",
                &[
                    (
                        "camera <device>",
                        "Turns its camera on and feeds the OBS Virtual Camera of this computer. The device has to allow `camera`.",
                    ),
                    ("camera off", "Stops using it, which turns it off."),
                ],
                "Needs OBS Studio on this computer. Windows and macOS. It is off again after a restart.",
                "camera k7f2qa",
            ),
        ],
    ),
    (
        "Files and clipboard",
        &[
            entry(
                "file",
                "send files, and where received ones go",
                &[
                    (
                        "file send <device> \"<path>\"",
                        "Sends a file. The device has to allow `files`.",
                    ),
                    ("file cancel <n>", "Cancels transfer n, on both ends."),
                    (
                        "file folder \"<path>\"",
                        "Saves received files in this folder.",
                    ),
                    (
                        "file limit 1|4|16|64",
                        "The largest file a device may send here, in GB.",
                    ),
                    ("file clear", "Forgets the finished transfers."),
                ],
                "Give the full path, in quotes if it has spaces.",
                "file send k7f2qa \"D:\\Docs\\report.pdf\"",
            ),
            entry(
                "files",
                "file transfers",
                &[(
                    "files",
                    "Lists the running and the last 100 finished transfers, the folder for received files and the limit.",
                )],
                "",
                "files",
            ),
            entry(
                "clipboard",
                "what was copied and where it went",
                &[
                    (
                        "clipboard",
                        "Lists what was copied here and what came from others, without what it says.",
                    ),
                    ("clipboard copy <n>", "Puts copy n on the clipboard again."),
                    ("clipboard cancel <n>", "Stops copy n on its way."),
                    ("clipboard clear", "Forgets all of them."),
                ],
                "It is shared while both devices `allow` each other `clipboard`; files need `files` too.",
                "clipboard copy 3",
            ),
        ],
    ),
    (
        "Contexts",
        &[
            entry(
                "contexts",
                "saved setups",
                &[(
                    "contexts",
                    "Lists the contexts: setups of displays, sound and keyboard that you can switch between, on all devices at once.",
                )],
                "",
                "contexts",
            ),
            entry(
                "context",
                "save and switch setups",
                &[
                    (
                        "context save <name>",
                        "Saves how everything is set up now. Every connected device that allows `contexts` saves its own part.",
                    ),
                    (
                        "context switch <context>",
                        "Puts every device back into it.",
                    ),
                    (
                        "context update <context>",
                        "Saves the setup of now into it.",
                    ),
                    ("context rename <context> <name>", "Gives it another name."),
                    ("context delete <context>", "Deletes it on all its devices."),
                    (
                        "context show <context>",
                        "Shows what switching to it does here.",
                    ),
                    (
                        "context <context> clipboard <device> on|off",
                        "`off`: no shared clipboard with the device while the context is active.",
                    ),
                    (
                        "context <context> forget <device>",
                        "Leaves the device out of it.",
                    ),
                    (
                        "context <context> launch \"<program>\" [arguments]",
                        "Switching to it here also opens the program, unless it runs.",
                    ),
                    (
                        "context <context> place \"<program>\" on <n> [full|left|right]",
                        "Switching to it here also moves the program's windows to screen n, or to a half of it.",
                    ),
                    (
                        "context <context> input <monitor> <input>",
                        "Switching to it here also switches a monitor to an input, such as hdmi1 or dp2.",
                    ),
                    (
                        "context <context> quiet on|off",
                        "`on`: no notifications here while it is active and a device controls this one.",
                    ),
                    (
                        "context <context> remove <n>",
                        "Removes action n, as `context show` numbers them.",
                    ),
                ],
                CONTEXT,
                "context switch Work",
            ),
            entry(
                "monitors",
                "monitors whose input can be switched",
                &[(
                    "monitors",
                    "Asks the monitors for their inputs. Takes a few seconds.",
                )],
                "",
                "monitors",
            ),
        ],
    ),
    (
        "The service",
        &[
            entry(
                "settings",
                "what the service may do",
                &[
                    ("settings", "Shows what is saved and what is in effect."),
                    (
                        "settings kvm on|off",
                        "Whether this keyboard and mouse can control other devices.",
                    ),
                    (
                        "settings inject on|off",
                        "`off`: no device ever controls this one, whatever is allowed.",
                    ),
                    (
                        "settings discovery on|off",
                        "Whether to find devices on the network, and be found.",
                    ),
                    (
                        "settings notices on|off",
                        "Whether to tell you when a large copy can be pasted.",
                    ),
                    (
                        "settings shared-control on|off",
                        "Whether several devices may control this one at once.",
                    ),
                    (
                        "settings clipboard-viewing on|off",
                        "Whether to share the clipboard only while a screen is shown.",
                    ),
                ],
                "A change counts after `wsf restart`.",
                "settings shared-control on",
            ),
            entry(
                "shutdown",
                "stop the service",
                &[("shutdown", "Stops it, and everything with other devices.")],
                "`wsf restart` starts it again.",
                "shutdown",
            ),
            entry(
                "quit",
                "leave the console",
                &[(
                    "quit",
                    "Leaves it; the service goes on. In `wsf run` it stops the node.",
                )],
                "",
                "quit",
            ),
            entry(
                "help",
                "this list, or one command explained",
                &[
                    ("help", "Lists the commands."),
                    ("help <command>", "Explains one."),
                    ("help all", "Explains all of them."),
                ],
                "It works without a running service.",
                "help view",
            ),
        ],
    ),
];

fn entries() -> impl Iterator<Item = &'static Entry> {
    COMMANDS.iter().flat_map(|(_, entries)| entries.iter())
}

/// Breaks `text` into lines of at most `width` characters, words whole.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

fn explain(out: &mut String, e: &Entry) {
    let _ = writeln!(out, "{}: {}", e.name, e.about);
    for (typed, does) in e.uses {
        let _ = writeln!(out, "\n  {typed}");
        for line in wrap(does, 72) {
            let _ = writeln!(out, "      {line}");
        }
    }
    if !e.notes.is_empty() {
        let _ = writeln!(out);
        for line in wrap(e.notes, 76) {
            let _ = writeln!(out, "  {line}");
        }
    }
    let _ = writeln!(out, "\n  Example: {}", e.example);
}

/// What `help <what>` prints.
pub fn text(what: &[&str]) -> Result<String> {
    let mut out = String::new();
    match what {
        [] => {
            for (group, entries) in COMMANDS {
                let _ = writeln!(out, "{group}");
                for e in *entries {
                    let _ = writeln!(out, "  {:<12} {}", e.name, e.about);
                }
            }
            out.push_str(
                "\n`help <command>` explains one, `help all` explains all of them.\n\
                 In a terminal, put `wsf console` before a command, or type it alone and then the\n\
                 commands. A `<device>` is the start of its ID, 6 characters or more, as `peers`\n\
                 and `discovered` print it.\n",
            );
        }
        ["all"] => {
            for (i, e) in entries().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                explain(&mut out, e);
            }
        }
        [name] => {
            let Some(e) = entries().find(|e| e.name == *name) else {
                bail!("there is no command {name:?}; `help` lists them");
            };
            explain(&mut out, e);
        }
        _ => bail!("usage: help [command]"),
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part of the guide between its two marks.
    fn guide() -> String {
        let mut out = String::new();
        for (group, entries) in COMMANDS {
            let _ = writeln!(out, "\n### {group}");
            for e in *entries {
                let (first, rest) = e.about.split_at(1);
                let about = first.to_uppercase() + rest;
                let _ = writeln!(out, "\n#### {}\n\n{about}.\n", e.name);
                for (typed, does) in e.uses {
                    let _ = writeln!(out, "- `{typed}`: {does}");
                }
                if !e.notes.is_empty() {
                    let _ = writeln!(out, "\n{}", e.notes);
                }
                if !e.uses.iter().any(|(typed, _)| *typed == e.example) {
                    let _ = writeln!(out, "\nExample: `{}`", e.example);
                }
            }
        }
        out + "\n"
    }

    /// To write it anew after a change: `WSF_WRITE_GUIDE=1 cargo test -p wsf-cli guide`.
    #[test]
    fn the_guide_explains_every_command() {
        const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/COMMAND_LINE.md");
        const START: &str = "<!-- commands: from crates/wsf-cli/src/help.rs -->\n";
        const END: &str = "<!-- end of commands -->";
        let text = std::fs::read_to_string(PATH).unwrap().replace("\r\n", "\n");
        let (before, rest) = text.split_once(START).unwrap();
        let (found, after) = rest.split_once(END).unwrap();
        if std::env::var_os("WSF_WRITE_GUIDE").is_some() {
            std::fs::write(PATH, format!("{before}{START}{}{END}{after}", guide())).unwrap();
        } else {
            assert_eq!(found, guide(), "WSF_WRITE_GUIDE=1 writes it anew");
        }
        // The program's own commands are explained by hand.
        use clap::CommandFactory;
        for command in crate::Cli::command().get_subcommands() {
            let typed = format!("| `wsf {}", command.get_name());
            assert!(text.contains(&typed), "{typed} is not in the guide");
        }
    }

    #[test]
    fn every_command_of_the_console_has_help() {
        let source = include_str!("commands.rs");
        let (_, source) = source.split_once("pub async fn command(").unwrap();
        let (source, _) = source.split_once("unknown command or arguments").unwrap();
        let arms = source.lines().filter_map(|l| l.strip_prefix("        (\""));
        let mut names: Vec<&str> = arms
            .flat_map(|arm| arm.split(',').next().unwrap_or_default().split('|'))
            .map(|name| name.trim().trim_matches('"'))
            .filter(|name| *name != "exit")
            .collect();
        names.dedup();
        assert!(names.len() > 30, "{names:?}");
        for name in names {
            assert!(text(&[name]).is_ok(), "`help {name}` says nothing");
        }
    }

    #[test]
    fn help_lists_the_commands_and_explains_one() {
        let list = text(&[]).unwrap();
        assert!(list.contains("\n  view         show a display of a device here\n"));
        let view = text(&["view"]).unwrap();
        assert!(view.contains("\n  view <device> on <n> screen <k>\n      Shows a screen"));
        assert!(view.ends_with("\n  Example: view k7f2qa on 2 2560x1440@60\n"));
        assert!(text(&["all"]).unwrap().contains(&view));
        let unknown = text(&["veiw"]).unwrap_err().to_string();
        assert_eq!(unknown, "there is no command \"veiw\"; `help` lists them");
    }
}
