//! The names Linux programs give clipboard content, and the lists of files
//! among it. Pure, so the tests run on every OS. What is read here comes from
//! other programs and may be damaged.

use std::path::{Path, PathBuf};

use wsf_core::clip::{Clip, MAX_CLIP_FILES, MAX_PNG, MAX_RICH};
use wsf_core::protocol::MAX_CLIPBOARD;
use wsf_core::{Error, Result};

use crate::clip_formats::html_for_macos;
use crate::clipboard_marks::{KDE_MARK, kde_secret};

const URI_LIST: &str = "text/uri-list";
/// What GNOME's and other file managers put beside the list: `copy` or `cut`,
/// then the addresses.
const GNOME_FILES: &str = "x-special/gnome-copied-files";
const HTML: &str = "text/html";
const RTF: [&str; 3] = ["text/rtf", "application/rtf", "text/richtext"];
const PNG: &str = "image/png";
/// Text, best first. The names without a slash are X11's, which Xwayland
/// passes on.
const TEXT: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];
/// More than the addresses of [`MAX_CLIP_FILES`] files of the longest path.
const MAX_LIST: usize = 4 << 20;

/// Content under the names other programs ask for it by.
pub type Formats = Vec<(&'static str, Vec<u8>)>;

/// What is on the clipboard, whose content has the names `types`. `fetch`
/// gives the data of one name, at most so many bytes and one more, by which
/// too much is told; `None`: the program that has it did not give it.
pub fn clip_from(
    types: &[String],
    mut fetch: impl FnMut(&str, usize) -> Option<Vec<u8>>,
) -> Result<Option<Clip>> {
    // As it is offered: its program may know it in that spelling only.
    let offered = |name: &str| types.iter().find(|t| t.eq_ignore_ascii_case(name));
    if let Some(mark) = offered(KDE_MARK)
        && kde_secret(fetch(mark, 64).as_deref())
    {
        return Ok(None);
    }
    // What the first of `names` that has anything gives.
    let mut first = |names: &[&str], max: usize| {
        let mut data = names.iter().filter_map(|name| fetch(offered(name)?, max));
        data.find(|data| !data.is_empty())
    };
    let within = |data: Option<Vec<u8>>, max: usize| data.filter(|data| data.len() <= max);
    // A browser's list holds the address of a copied link, which is no file.
    let list = within(first(&[URI_LIST], MAX_LIST), MAX_LIST);
    let files = list.map_or_else(Vec::new, |list| paths_from_list(&list));
    if !files.is_empty() {
        return Ok(Some(Clip {
            files,
            ..Clip::default()
        }));
    }
    // One that is too long is told by its one byte more.
    if let Some(data) = first(&TEXT, MAX_CLIPBOARD) {
        let text = text_from(&data);
        if !text.is_empty() {
            return Ok(Some(Clip {
                html: within(first(&[HTML], MAX_RICH), MAX_RICH).map(|html| text_from(&html)),
                rtf: within(first(&RTF, MAX_RICH), MAX_RICH),
                ..Clip::text(text)
            }));
        }
    }
    let Some(name) = offered(PNG) else {
        return match TEXT.iter().any(|name| offered(name).is_some()) {
            true => Err(Error::Clipboard(
                "the program that has the text gave none".into(),
            )),
            false => Ok(None),
        };
    };
    let png = fetch(name, MAX_PNG)
        .ok_or_else(|| Error::Clipboard("the program that has the image gave none".into()))?;
    let image_too_large = png.len() > MAX_PNG;
    Ok(Some(Clip {
        png: (!image_too_large).then_some(png),
        image_too_large,
        ..Clip::default()
    }))
}

/// A clip under every name programs look for it by.
pub fn formats(clip: &Clip) -> Formats {
    let mut formats = Vec::new();
    if !clip.files.is_empty() {
        let addresses: Vec<String> = clip.files.iter().map(|path| uri(path)).collect();
        let list: String = addresses.iter().map(|uri| format!("{uri}\r\n")).collect();
        formats.push((URI_LIST, list.into_bytes()));
        let gnome = format!("copy\n{}", addresses.join("\n"));
        formats.push((GNOME_FILES, gnome.into_bytes()));
    }
    if let Some(html) = &clip.html {
        formats.push((HTML, html_for_macos(html).into_bytes()));
    }
    if let Some(rtf) = &clip.rtf {
        formats.extend(RTF.map(|name| (name, rtf.clone())));
    }
    if let Some(text) = &clip.text {
        formats.extend(TEXT.map(|name| (name, text.clone().into_bytes())));
    }
    if let Some(png) = &clip.png {
        formats.push((PNG, png.clone()));
    }
    formats
}

/// Text as UTF-8 with LF. Some programs give UTF-16 with a mark in front
/// (Firefox its HTML) or end the text with a zero.
fn text_from(data: &[u8]) -> String {
    let text = match data {
        [0xFF, 0xFE, rest @ ..] => {
            let pairs = rest.as_chunks::<2>().0.iter();
            let units: Vec<u16> = pairs.map(|&pair| u16::from_le_bytes(pair)).collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(data).into_owned(),
    };
    text.trim_end_matches('\0').replace("\r\n", "\n")
}

/// The local files a `text/uri-list` names, one more than are shared.
fn paths_from_list(list: &[u8]) -> Vec<PathBuf> {
    let list = String::from_utf8_lossy(list);
    let lines = list.lines().map(|line| line.trim_matches(['\0', ' ']));
    lines
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(path)
        .take(MAX_CLIP_FILES + 1)
        .collect()
}

/// The path of a `file:` address on this computer.
fn path(uri: &str) -> Option<PathBuf> {
    let rest = uri.get(..5).filter(|s| s.eq_ignore_ascii_case("file:"));
    let rest = rest.map(|_| &uri[5..])?;
    let path = match rest.strip_prefix("//") {
        // An empty host or this one; another computer's files are not here.
        Some(rest) => {
            let (host, _) = rest.split_once('/')?;
            let local = host.is_empty() || host.eq_ignore_ascii_case("localhost");
            local.then(|| &rest[host.len()..])?
        }
        None => rest,
    };
    let mut bytes = Vec::with_capacity(path.len());
    let mut left = path.as_bytes();
    while let [first, rest @ ..] = left {
        left = rest;
        bytes.push(match (first, rest) {
            (b'%', [high, low, after @ ..]) => {
                left = after;
                let digit = |b: &u8| char::from(*b).to_digit(16);
                (digit(high)? * 16 + digit(low)?) as u8
            }
            (b'%', _) => return None,
            _ => *first,
        });
    }
    (bytes.starts_with(b"/") && !bytes.contains(&0)).then(|| path_of(bytes))
}

#[cfg(unix)]
fn path_of(bytes: Vec<u8>) -> PathBuf {
    <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes).into()
}

#[cfg(unix)]
fn bytes_of(path: &Path) -> Vec<u8> {
    std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec()
}

// For the tests on Windows.
#[cfg(not(unix))]
fn path_of(bytes: Vec<u8>) -> PathBuf {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

#[cfg(not(unix))]
fn bytes_of(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

/// A path as a `file:` address.
fn uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in bytes_of(path) {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                uri.push(char::from(byte));
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(content: &[(&str, &[u8])]) -> Option<Clip> {
        let types: Vec<String> = content.iter().map(|(name, _)| name.to_string()).collect();
        clip_from(&types, |name, max| {
            let (_, data) = content.iter().find(|(n, _)| n.eq_ignore_ascii_case(name))?;
            Some(data[..data.len().min(max + 1)].to_vec())
        })
        .unwrap()
    }

    /// Typed as programs write them, not taken from the constants.
    #[test]
    fn reads_what_programs_put_there() {
        let text = read(&[("TARGETS", b""), ("UTF8_STRING", "é\r\nb\0".as_bytes())]);
        assert!(text == Some(Clip::text("é\nb")));
        // Firefox: HTML in UTF-16 beside the text.
        let html = b"\xFF\xFE<\0b\0>\0\xE9\0";
        let rich = read(&[
            ("text/html", html),
            ("text/plain;charset=utf-8", "é".as_bytes()),
        ]);
        let rich = rich.unwrap();
        assert_eq!(rich.html.as_deref(), Some("<b>é"));
        assert_eq!(rich.text.as_deref(), Some("é"));
        // A name in another spelling, asked for as it is offered; and one that
        // gives nothing beside one that does.
        let types = ["text/plain;charset=UTF-8"].map(String::from);
        let own = |name: &str, _| (name == types[0]).then(|| b"x".to_vec());
        assert!(clip_from(&types, own).unwrap() == Some(Clip::text("x")));
        let second = read(&[("UTF8_STRING", b""), ("STRING", b"x")]);
        assert!(second == Some(Clip::text("x")));
        assert!(clip_from(&types, |_, _| None).is_err(), "it gave nothing");
        // A file manager's files, also when it gives their names as text.
        let list = b"# from here\r\nfile:///home/a/b%20c%23.txt\r\nfile://localhost/x\r\n";
        let files = read(&[("text/plain", b"b c#.txt"), ("text/uri-list", list)]).unwrap();
        assert_eq!(files.files, ["/home/a/b c#.txt", "/x"].map(PathBuf::from));
        // A copied link, and a file of another computer, are no files here.
        for list in [&b"https://a.b/c"[..], b"file://nas/share/x"] {
            let link = read(&[("text/uri-list", list), ("text/plain", b"link")]);
            assert!(link == Some(Clip::text("link")));
        }
        // HTML without text comes with an image and only links to it.
        let image = read(&[("text/html", b"<img src=x>"), ("image/png", b"png")]).unwrap();
        assert!(image.html.is_none() && image.png.as_deref() == Some(&b"png"[..]));
        assert!(read(&[("application/x-other", b"x")]).is_none());
        assert!(read(&[]).is_none());
    }

    #[test]
    fn a_password_managers_text_is_not_read() {
        let mut asked = Vec::new();
        let types = ["text/plain", "x-kde-passwordManagerHint"].map(String::from);
        let clip = clip_from(&types, |name, _| {
            asked.push(name.to_string());
            Some(b"secret".to_vec())
        });
        assert!(clip.unwrap().is_none());
        assert_eq!(asked, ["x-kde-passwordManagerHint"]);
        assert!(read(&[("x-kde-passwordManagerHint", b""), ("text/plain", b"x")]).is_none());
        // A mark nobody can read counts as one.
        assert!(clip_from(&types, |_, _| None).unwrap().is_none());
        let public = read(&[
            ("x-kde-passwordManagerHint", b"public"),
            ("text/plain", b"x"),
        ]);
        assert!(public == Some(Clip::text("x")));
    }

    #[test]
    fn limits_hold() {
        let long = vec![b'a'; MAX_CLIPBOARD + 10];
        let text = read(&[("text/plain", &long)]).unwrap().text.unwrap();
        assert_eq!(text.len(), MAX_CLIPBOARD + 1, "read no further");
        let page = vec![b'<'; MAX_RICH + 1];
        let rich = read(&[("text/plain", b"x"), ("text/html", &page)]).unwrap();
        assert!(rich.html.is_none() && rich.text.is_some());
        let png = vec![0; MAX_PNG + 1];
        let image = read(&[("image/png", &png)]).unwrap();
        assert!(image.image_too_large && image.png.is_none());
        let list = "file:///a\n".repeat(MAX_CLIP_FILES + 5);
        let files = read(&[("text/uri-list", list.as_bytes())]).unwrap().files;
        assert_eq!(files.len(), MAX_CLIP_FILES + 1);
    }

    #[test]
    fn damaged_addresses_are_no_files() {
        for uri in [
            "file:///a%2",
            "file:///a%zz",
            "file:///a%00b",
            "file:",
            "file://",
            "fil",
            "é",
        ] {
            assert_eq!(path(uri), None, "{uri}");
        }
    }

    #[test]
    fn what_is_written_reads_back() {
        let clips = [
            Clip::text("one\ntwo é 日本"),
            Clip {
                html: Some("<meta charset='utf-8'><b>é</b>".into()),
                rtf: Some(br"{\rtf1 x}".to_vec()),
                ..Clip::text("é")
            },
            Clip {
                png: Some(vec![1, 2, 3]),
                ..Clip::default()
            },
            Clip {
                files: vec!["/tmp/a b.txt".into(), "/tmp/é#1%.txt".into()],
                ..Clip::default()
            },
        ];
        for clip in clips {
            let formats = formats(&clip);
            let content: Vec<_> = formats.iter().map(|(n, d)| (*n, d.as_slice())).collect();
            assert!(read(&content) == Some(clip));
        }
        let files = formats(&Clip {
            files: vec!["/a b".into(), "/c".into()],
            ..Clip::default()
        });
        assert_eq!(files[0].1, b"file:///a%20b\r\nfile:///c\r\n");
        assert_eq!(files[1].1, b"copy\nfile:///a%20b\nfile:///c");
    }
}
