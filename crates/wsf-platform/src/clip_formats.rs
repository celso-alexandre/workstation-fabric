//! The layouts Windows gives files, HTML and images on the clipboard, read
//! from and written to plain bytes, and the HTML macOS apps expect. Pure, so the tests run on every OS. What is
//! read here comes from other programs and may be damaged.

use wsf_core::clip::Pixels;

const START_MARK: &str = "<!--StartFragment-->";
const END_MARK: &str = "<!--EndFragment-->";

/// The HTML in "HTML Format" data (CF_HTML): the part that was copied, else the
/// whole page. The header, with the address of the page it came from, is left
/// out. `None` if no part of it can be made out.
pub fn html_from_cf(data: &[u8]) -> Option<String> {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    let data = &data[..end];
    let header = &data[..data.iter().position(|b| *b == b'<').unwrap_or(end)];
    let header = String::from_utf8_lossy(header);
    let offset = |name: &str| -> Option<usize> {
        let line = header.lines().find_map(|line| line.strip_prefix(name))?;
        line.strip_prefix(':')?.trim().parse().ok()
    };
    // Offsets count bytes from the start of the data.
    let between = |from: &str, to: &str| {
        let html = data.get(offset(from)?..offset(to)?)?;
        let html = std::str::from_utf8(html).ok()?;
        (!html.trim().is_empty()).then(|| html.to_string())
    };
    let marked = || {
        let text = std::str::from_utf8(data).ok()?;
        let start = text.find(START_MARK)? + START_MARK.len();
        let end = start + text[start..].find(END_MARK)?;
        Some(text[start..end].to_string())
    };
    between("StartFragment", "EndFragment")
        .or_else(marked)
        .or_else(|| between("StartHTML", "EndHTML"))
}

/// HTML as "HTML Format" data: a fragment gets a page around it, of a page its
/// body counts as what was copied.
pub fn html_to_cf(html: &str) -> Vec<u8> {
    let lower = html.to_ascii_lowercase();
    let body = lower.find("<body").and_then(|at| {
        let start = at + lower[at..].find('>')? + 1;
        let end = start + lower[start..].rfind("</body")?;
        Some(start..end)
    });
    let page = match body {
        Some(body) => format!(
            "{}{START_MARK}{}{END_MARK}{}",
            &html[..body.start],
            &html[body.clone()],
            &html[body.end..]
        ),
        None => format!("<html><body>\r\n{START_MARK}{html}{END_MARK}\r\n</body></html>"),
    };
    let header = |html: usize, end: usize, start: usize, stop: usize| {
        format!(
            "Version:0.9\r\nStartHTML:{html:010}\r\nEndHTML:{end:010}\r\n\
             StartFragment:{start:010}\r\nEndFragment:{stop:010}\r\n"
        )
    };
    let before = header(0, 0, 0, 0).len();
    let inside = |mark| before + page.find(mark).expect("just added");
    let start = inside(START_MARK) + START_MARK.len();
    let stop = before + page.rfind(END_MARK).expect("just added");
    let mut data = header(before, before + page.len(), start, stop);
    data.push_str(&page);
    data.push('\0');
    data.into_bytes()
}

/// HTML for the macOS pasteboard: it says first that it is UTF-8, as browsers
/// write it there. Without that some apps read a fragment as Latin-1 and
/// garble every letter with an accent.
pub fn html_for_macos(html: &str) -> String {
    const CHARSET: &str = "<meta charset=";
    let start = html.trim_start().get(..CHARSET.len()).unwrap_or_default();
    match start.eq_ignore_ascii_case(CHARSET) {
        true => html.to_string(),
        false => format!("{CHARSET}'utf-8'>{html}"),
    }
}

/// Bytes of the `DROPFILES` structure before the paths.
const DROP_HEADER: usize = 20;

/// The first `max` paths in `CF_HDROP` data, as UTF-16.
pub fn paths_from_drop(data: &[u8], max: usize) -> Option<Vec<Vec<u16>>> {
    let number = |at: usize| {
        let bytes = data.get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    };
    let list = data.get(number(0)? as usize..)?;
    let wide = number(16)? != 0;
    let units: Vec<u16> = match wide {
        true => {
            let pairs = list.as_chunks::<2>().0.iter();
            pairs.map(|&pair| u16::from_le_bytes(pair)).collect()
        }
        // An old program's code page is not known here.
        false if list.is_ascii() => list.iter().map(|&b| u16::from(b)).collect(),
        false => return None,
    };
    // An empty one ends the list.
    let paths = units.split(|&unit| unit == 0);
    let paths = paths.take_while(|path| !path.is_empty());
    Some(paths.take(max).map(<[u16]>::to_vec).collect())
}

/// Paths as `CF_HDROP` data.
pub fn drop_from_paths(paths: &[Vec<u16>]) -> Vec<u8> {
    let mut data = vec![0; DROP_HEADER];
    data[0] = DROP_HEADER as u8;
    // fWide.
    data[16] = 1;
    let units = paths.iter().flat_map(|path| path.iter().chain(&[0]));
    for unit in units.chain(&[0]) {
        data.extend(unit.to_le_bytes());
    }
    data
}

/// Bytes of a `BITMAPV5HEADER`.
const V5_HEADER: u32 = 124;

/// Pixels as `CF_DIBV5` data: 32 bits with alpha, sRGB, bottom row first.
pub fn dib_from_pixels(pixels: &Pixels) -> Vec<u8> {
    const BI_BITFIELDS: u32 = 3;
    const LCS_SRGB: u32 = u32::from_be_bytes(*b"sRGB");
    const LCS_GM_IMAGES: u32 = 4;
    let row = pixels.width as usize * 4;
    let mut header = [0u32; V5_HEADER as usize / 4];
    header[0] = V5_HEADER;
    header[1] = pixels.width;
    header[2] = pixels.height;
    // One plane, 32 bits.
    header[3] = 1 | 32 << 16;
    header[4] = BI_BITFIELDS;
    header[5] = pixels.rgba.len() as u32;
    header[10..14].copy_from_slice(&[0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000]);
    header[14] = LCS_SRGB;
    header[27] = LCS_GM_IMAGES;
    let mut data = Vec::with_capacity(V5_HEADER as usize + pixels.rgba.len());
    data.extend(header.iter().flat_map(|field| field.to_le_bytes()));
    for line in pixels.rgba.chunks_exact(row).rev() {
        let bgra = |&[r, g, b, a]: &[u8; 4]| [b, g, r, a];
        data.extend(line.as_chunks::<4>().0.iter().flat_map(bgra));
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_for_macos_names_its_character_set_once() {
        let html = html_for_macos("<b>é</b>");
        assert_eq!(html, "<meta charset='utf-8'><b>é</b>");
        assert_eq!(html_for_macos(&html), html);
        assert_eq!(html_for_macos("é"), "<meta charset='utf-8'>é");
    }

    /// As a browser puts it there, with characters of more than one byte.
    #[test]
    fn html_format_gives_the_copied_part_without_the_source() {
        let page =
            "<html><body>\r\n<!--StartFragment--><b>é日本</b><!--EndFragment-->\r\n</body></html>";
        let data = |[html, end, start, stop]: [usize; 4]| {
            format!(
                "Version:0.9\r\nStartHTML:{html:05}\r\nEndHTML:{end:05}\r\n\
                 StartFragment:{start:05}\r\nEndFragment:{stop:05}\r\n\
                 SourceURL:https://example.com/private?q=1\r\n{page}"
            )
        };
        let before = data([0; 4]).len() - page.len();
        let at = |text: &str| before + page.find(text).unwrap();
        let (start, stop) = (at("<b>"), at("<!--End"));
        for [start, stop] in [
            [start, stop],
            // Of no use, and one that cuts a character: the marks say it.
            [99_999, 99_999],
            [start, stop - 5],
        ] {
            let data = data([before, before + page.len(), start, stop]);
            let html = html_from_cf(data.as_bytes());
            assert_eq!(html.as_deref(), Some("<b>é日本</b>"), "{start} {stop}");
        }
    }

    #[test]
    fn html_format_without_a_fragment_gives_the_page_and_garbage_gives_nothing() {
        let header = "Version:0.9\r\nStartHTML:0000000055\r\nEndHTML:0000000063\r\n";
        assert_eq!(header.len(), 55);
        let text = format!("{header}<p>a</p>\0\0");
        assert_eq!(html_from_cf(text.as_bytes()).as_deref(), Some("<p>a</p>"));
        for bad in [
            &b""[..],
            b"\0\0\0",
            b"Version:0.9\r\n",
            b"StartFragment:-1\r\nEndFragment:-1\r\n<p>a</p>",
            b"StartFragment:9\r\nEndFragment:3\r\n<p>a</p>",
            b"StartHTML:99999999999999999999999\r\nEndHTML:1\r\n<p>",
            b"\xff\xfe<\xff",
        ] {
            assert_eq!(
                html_from_cf(bad),
                None,
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn html_goes_through_the_format_and_back() {
        for html in ["<b>é</b> 日本", "plain", "<p>1</p>\n<p>2</p>"] {
            let data = html_to_cf(html);
            assert_eq!(html_from_cf(&data).as_deref(), Some(html));
            assert!(!String::from_utf8_lossy(&data).contains("SourceURL"));
            assert_eq!(data.last(), Some(&0));
        }
        // Of a whole page, as a Mac gives it, its body is the copied part, and
        // its styles stay in the data around it.
        let page = "<HTML><head><style>b{}</style></head><BODY class=x><b>a</b></BODY></HTML>";
        let data = html_to_cf(page);
        assert_eq!(html_from_cf(&data).as_deref(), Some("<b>a</b>"));
        assert!(String::from_utf8_lossy(&data).contains("<style>b{}</style>"));
        let text = String::from_utf8(data.clone()).unwrap();
        let end: usize = text[text.find("EndHTML:").unwrap() + 8..][..10]
            .parse()
            .unwrap();
        assert_eq!(end, data.len() - 1);
    }

    #[test]
    fn dropped_paths_go_through_their_format_and_back() {
        let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let paths = [wide(r"C:\a b\é.txt"), wide(r"\\server\share\日本.png")];
        let data = drop_from_paths(&paths);
        assert_eq!(paths_from_drop(&data, 9).unwrap(), paths);
        assert_eq!(paths_from_drop(&data, 1).unwrap(), paths[..1]);
        // An old program's: 8-bit characters.
        let mut old = vec![0; 20];
        old[0] = 20;
        old.extend(b"C:\\x.txt\0D:\\y\0\0ignored");
        assert_eq!(
            paths_from_drop(&old, 9).unwrap(),
            [wide("C:\\x.txt"), wide("D:\\y")]
        );
        // No end, an offset behind the end, and too short.
        assert_eq!(
            paths_from_drop(&data[..data.len() - 5], 9).unwrap().len(),
            2
        );
        let mut bad = data.clone();
        bad[3] = 0xff;
        assert_eq!(paths_from_drop(&bad, 9), None);
        assert_eq!(paths_from_drop(&data[..10], 9), None);
        assert_eq!(paths_from_drop(b"", 9), None);
    }

    #[test]
    fn pixels_become_a_bitmap_with_the_bottom_row_first() {
        let pixels = Pixels {
            width: 1,
            height: 2,
            rgba: vec![1, 2, 3, 255, 4, 5, 6, 128],
        };
        let data = dib_from_pixels(&pixels);
        assert_eq!(data.len(), 124 + 8);
        assert_eq!(data[..4], 124u32.to_le_bytes());
        assert_eq!(data[4..12], [1, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(data[12..20], [1, 0, 32, 0, 3, 0, 0, 0]);
        assert_eq!(data[124..], [6, 5, 4, 128, 3, 2, 1, 255]);
    }
}
