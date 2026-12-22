//! The Windows clipboard adapter against the clipboard of another window station
//! than the user's: each has its own, so the user's is never opened, read or changed.
//! `main` moves the whole process there before anything else and stops with a
//! failure, without touching any clipboard, if it cannot. No administrator
//! rights and no window on a screen.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    // Without administrator rights a new station gets the name of the sign-in,
    // so another run of this test would be in the same one: one at a time.
    let lock = std::env::temp_dir().join("wsf-clipboard-test.lock");
    let lock = std::fs::File::create(lock).expect("a lock file");
    lock.lock().expect("the lock");
    let station = station::private();
    // Everything below reaches the clipboard of the process's station.
    station::assert_in(&station);
    tests::text_with_its_formats_comes_back();
    tests::an_image_comes_back_and_programs_get_a_bitmap();
    tests::files_come_back_as_a_copy();
    tests::a_bitmap_of_another_program_becomes_a_png();
    tests::private_content_reads_as_nothing();
    station::assert_in(&station);
    drop(lock);
    println!("the clipboard of a private window station: 5 checks ok");
}

#[cfg(windows)]
mod station {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::StationsAndDesktops::{
        CreateDesktopW, CreateWindowStationW, DESKTOP_CONTROL_FLAGS, GetProcessWindowStation,
        GetUserObjectInformationW, SetProcessWindowStation, SetThreadDesktop, UOI_NAME,
    };
    use windows::core::{PCWSTR, w};

    const WINSTA_ALL_ACCESS: u32 = 0x37f;
    const DESKTOP_ALL_ACCESS: u32 = 0x1ff;

    /// The name of the station this process is in.
    fn name() -> String {
        let mut units = [0u16; 256];
        let mut needed = 0;
        // SAFETY: the process's own station, and a buffer of the size given.
        unsafe {
            let station = GetProcessWindowStation().expect("a window station");
            GetUserObjectInformationW(
                HANDLE(station.0),
                UOI_NAME,
                Some(units.as_mut_ptr().cast()),
                size_of_val(&units) as u32,
                Some(&mut needed),
            )
            .expect("its name");
        }
        String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_string()
    }

    /// Moves this process and thread into a new window station. Its name.
    pub fn private() -> String {
        let users = name();
        // SAFETY: plain calls with constant names; the handles stay open until
        // the process ends.
        unsafe {
            let station = CreateWindowStationW(PCWSTR::null(), 0, WINSTA_ALL_ACCESS, None)
                .expect("a private window station");
            SetProcessWindowStation(station).expect("move into it");
            let desktop = CreateDesktopW(
                w!("wsf-test"),
                None,
                None,
                DESKTOP_CONTROL_FLAGS(0),
                DESKTOP_ALL_ACCESS,
                None,
            )
            .expect("a desktop in it");
            SetThreadDesktop(desktop).expect("move into that");
        }
        let private = name();
        assert_ne!(private, users, "still in the user's window station");
        assert!(!private.eq_ignore_ascii_case("WinSta0"), "{private}");
        private
    }

    /// Fails unless the process is in this station.
    pub fn assert_in(station: &str) {
        assert_eq!(name(), station, "left the private window station");
    }
}

#[cfg(windows)]
mod tests {
    use windows::Win32::Foundation::{HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
        SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::core::HSTRING;
    use wsf_core::Clipboard;
    use wsf_core::clip::{Clip, Pixels, decode_png, encode_png};

    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;

    fn registered(name: &str) -> u32 {
        // SAFETY: a valid name that outlives the call.
        unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
    }

    /// Another program puts these formats on the clipboard.
    fn set(formats: &[(u32, &[u8])]) {
        // SAFETY: the clipboard is opened and closed here; each block of memory
        // has the size of its data and belongs to the clipboard once it is set.
        unsafe {
            OpenClipboard(None).unwrap();
            EmptyClipboard().unwrap();
            for (format, data) in formats {
                let memory = GlobalAlloc(GMEM_MOVEABLE, data.len()).unwrap();
                let to = GlobalLock(memory).cast::<u8>();
                std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
                let _ = GlobalUnlock(memory);
                SetClipboardData(*format, Some(HANDLE(memory.0))).unwrap();
            }
            CloseClipboard().unwrap();
        }
    }

    /// Another program reads a format.
    fn get(format: u32) -> Vec<u8> {
        // SAFETY: the clipboard is open while its memory is read, within the
        // size of the block.
        unsafe {
            OpenClipboard(None).unwrap();
            let memory = HGLOBAL(GetClipboardData(format).unwrap().0);
            let from = GlobalLock(memory).cast::<u8>();
            let data = std::slice::from_raw_parts(from, GlobalSize(memory)).to_vec();
            let _ = GlobalUnlock(memory);
            CloseClipboard().unwrap();
            data
        }
    }

    /// Writes a clip, checks that the counter moved, and reads it back.
    fn round_trip(clipboard: &mut dyn Clipboard, clip: &Clip) {
        let before = clipboard.changes();
        clipboard.write(clip).unwrap();
        assert_ne!(clipboard.changes(), before);
        assert!(clipboard.read().unwrap().as_ref() == Some(clip));
    }

    pub fn text_with_its_formats_comes_back() {
        let mut clipboard = wsf_platform::clipboard().unwrap();
        set(&[]);
        assert!(clipboard.read().unwrap().is_none(), "it is empty");
        let text = Clip::text("wsf clipboard test\nsecond line é 日本");
        round_trip(&mut *clipboard, &text);
        let units: Vec<u8> = "wsf clipboard test\r\nsecond line é 日本\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert!(get(CF_UNICODETEXT).starts_with(&units));
        let formatted = Clip {
            html: Some("<b>é</b> 日本".into()),
            rtf: Some(br"{\rtf1 {\b x}}".to_vec()),
            ..Clip::text("é 日本")
        };
        round_trip(&mut *clipboard, &formatted);
    }

    pub fn an_image_comes_back_and_programs_get_a_bitmap() {
        let mut clipboard = wsf_platform::clipboard().unwrap();
        let pixels = Pixels {
            width: 3,
            height: 1,
            rgba: vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255],
        };
        let image = Clip {
            png: Some(encode_png(&pixels).unwrap()),
            ..Clip::default()
        };
        round_trip(&mut *clipboard, &image);
        // Windows makes the older format from CF_DIBV5.
        let dib = get(CF_DIB);
        assert_eq!(dib[4..12], [3, 0, 0, 0, 1, 0, 0, 0]);
        let pixels = [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255];
        assert!(dib.windows(12).any(|bytes| bytes == pixels), "{dib:?}");
    }

    pub fn files_come_back_as_a_copy() {
        let mut clipboard = wsf_platform::clipboard().unwrap();
        let files = Clip {
            files: vec![r"C:\a b\é.txt".into(), r"C:\日本.png".into()],
            ..Clip::default()
        };
        round_trip(&mut *clipboard, &files);
        let effect = get(registered("Preferred DropEffect"));
        assert_eq!(effect[..4], [1, 0, 0, 0], "copy, not move");
        assert!(!get(CF_HDROP).is_empty());
    }

    pub fn a_bitmap_of_another_program_becomes_a_png() {
        let mut clipboard = wsf_platform::clipboard().unwrap();
        // 2 x 2 pixels of 24 bits, bottom row first, each row padded to 4 bytes.
        let mut dib = Vec::new();
        for field in [40u32, 2, 2, 1 | 24 << 16, 0, 16, 0, 0, 0, 0] {
            dib.extend(field.to_le_bytes());
        }
        dib.extend([10, 11, 12, 20, 21, 22, 0, 0]);
        dib.extend([30, 31, 32, 40, 41, 42, 0, 0]);
        // A copied image comes with HTML that links to it, and no text.
        let html = registered("HTML Format");
        set(&[
            (CF_DIB, &dib),
            (html, b"StartHTML:0\r\n<img src='https://example.com'>\0"),
        ]);
        let clip = clipboard.read().unwrap().unwrap();
        assert!(clip.html.is_none() && clip.text.is_none());
        let pixels = decode_png(&clip.png.unwrap()).unwrap();
        assert_eq!((pixels.width, pixels.height), (2, 2));
        let top = [32, 31, 30, 255, 42, 41, 40, 255];
        let bottom = [12, 11, 10, 255, 22, 21, 20, 255];
        assert_eq!(pixels.rgba, [top, bottom].concat());
    }

    pub fn private_content_reads_as_nothing() {
        let mut clipboard = wsf_platform::clipboard().unwrap();
        let text = [b'x', 0, 0, 0];
        let mark = registered("ExcludeClipboardContentFromMonitorProcessing");
        set(&[(CF_UNICODETEXT, &text)]);
        assert!(clipboard.read().unwrap() == Some(Clip::text("x")));
        set(&[(CF_UNICODETEXT, &text), (mark, &[1])]);
        assert!(clipboard.read().unwrap().is_none());
    }
}
