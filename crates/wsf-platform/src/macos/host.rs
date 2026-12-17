//! Streams this Mac's displays: capture and encoder behind the core's traits.

use std::path::Path;

use objc2::runtime::AnyClass;
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayCopyDisplayMode, CGDisplayMode, CGDisplayPixelsHigh,
    CGDisplayPixelsWide, CGGetActiveDisplayList, CGMainDisplayID, CGPreflightScreenCaptureAccess,
    CGRequestScreenCaptureAccess,
};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    CodecCaps, DisplayHost, DisplayMode, DisplayTarget, EncodeRequest, Pipeline, SourceFrame,
    StreamConfig, VideoSource, VirtualDisplay,
};
use wsf_core::{Error, Result};

use super::capture::ScreenCapture;
use super::encode::{VideoToolbox, encoders};
use super::virtual_display::{self, Driver};
use super::{display_ids, screen_info};
use crate::displays::{Displays, Held};
use crate::macos_state::screen_mode;

/// Streams this device's displays. Asks for the permission to record the
/// screen if it is missing. `home` is unused (Linux keeps state there).
pub fn display_host(_home: &Path) -> Result<Box<dyn DisplayHost>> {
    if AnyClass::get(c"SCStream").is_none() {
        return Err(Error::Unsupported(
            "streaming a display before macOS 12.3".into(),
        ));
    }
    // ScreenCaptureKit aborts in a process that has not talked to the window
    // server yet. This call connects to it.
    let _ = CGMainDisplayID();
    if !CGPreflightScreenCaptureAccess() {
        let _ = CGRequestScreenCaptureAccess();
    }
    Ok(Box::new(MacHost {
        displays: Displays::new(Driver)?,
    }))
}

struct MacHost {
    displays: Displays<Driver>,
}

impl DisplayHost for MacHost {
    fn encoders(&self) -> Vec<CodecCaps> {
        encoders()
    }

    fn can_extend(&self) -> bool {
        virtual_display::available()
    }

    fn mode(&self, screen: &ScreenInfo) -> Result<DisplayMode> {
        let id = find(screen)?;
        let mode = CGDisplayCopyDisplayMode(id);
        // CoreGraphics may not know the mode of a display that came after it
        // first listed them. Then its size is in points, and the picture of a
        // Retina display gets half of its pixels.
        let (pixels, refresh) = match mode.as_deref() {
            Some(mode) => {
                let mode = Some(mode);
                (
                    (
                        CGDisplayMode::pixel_width(mode),
                        CGDisplayMode::pixel_height(mode),
                    ),
                    CGDisplayMode::refresh_rate(mode),
                )
            }
            None => ((CGDisplayPixelsWide(id), CGDisplayPixelsHigh(id)), 0.0),
        };
        Ok(screen_mode((screen.width, screen.height), pixels, refresh))
    }

    fn open(
        &mut self,
        target: &DisplayTarget,
        config: &StreamConfig,
        key: u64,
    ) -> Result<(ScreenInfo, Box<dyn VideoSource>)> {
        let size = &config.mode;
        if !size.width.is_multiple_of(2) || !size.height.is_multiple_of(2) {
            return Err(Error::Unsupported("streaming an odd size".into()));
        }
        let (id, screen, held) = match target {
            DisplayTarget::Screen(screen) => {
                let id = find(screen)?;
                (id, screen_info(id), None)
            }
            DisplayTarget::Virtual(mode) => {
                let read =
                    |display: &virtual_display::MacDisplay| Ok((display.id, display.screen()?));
                let ((id, screen), held) = self.displays.acquire(key, mode, read)?;
                (id, screen, Some(held))
            }
        };
        let encoder = VideoToolbox::new(config)?;
        let capture = ScreenCapture::start(id, &config.mode)?;
        let source = Source {
            pipeline: Pipeline::new(capture, encoder, &config.mode),
            _held: held,
        };
        Ok((screen, Box::new(source)))
    }
}

/// The display at this place.
fn find(screen: &ScreenInfo) -> Result<CGDirectDisplayID> {
    let place = |s: &ScreenInfo| (s.x, s.y, s.width, s.height);
    display_ids(CGGetActiveDisplayList)?
        .into_iter()
        .find(|id| place(&screen_info(*id)) == place(screen))
        .ok_or_else(|| Error::Video("no display at that place any more".into()))
}

struct Source {
    /// Dropped first, so that the capture ends before its display can.
    pipeline: Pipeline<ScreenCapture, VideoToolbox>,
    _held: Option<Held>,
}

impl VideoSource for Source {
    fn next(&mut self, request: &EncodeRequest) -> Result<Option<SourceFrame>> {
        self.pipeline.next(request)
    }

    fn screen(&self) -> Option<ScreenInfo> {
        self.pipeline.screen()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use wsf_core::video::{Capture, Encoder, Refresh, Window};

    /// Nothing moves on an empty display: only a refresh makes the pipeline go
    /// on encoding.
    fn request(frame: u32) -> EncodeRequest {
        let refresh = match frame {
            0 => Refresh::Keyframe,
            n => Refresh::From(n - 1),
        };
        EncodeRequest {
            frame,
            bitrate_kbps: 20_000,
            refresh,
            acked: frame.checked_sub(1),
        }
    }

    /// Creates a virtual display, streams 60 frames of it and removes it. The
    /// desktop of the Mac rearranges itself for a moment. Writes nothing.
    ///
    /// It also times the encode call per codec, with and without speed over
    /// quality, on one picture of that display. The picture does not change, so
    /// this compares the call on an unchanged picture only; a real stream with
    /// `WSF_MACOS_ENCODER_SPEED=1` and without compares the rest.
    #[test]
    #[ignore = "adds a display to this Mac and records it; set WSF_LIVE_DISPLAY_TESTS=1"]
    fn live_virtual_display() {
        if std::env::var("WSF_LIVE_DISPLAY_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_DISPLAY_TESTS=1 on a spare machine");
            return;
        }
        let mode = DisplayMode {
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            scale_milli: 1000,
        };
        let mut host = display_host(Path::new(".")).unwrap();
        assert!(host.can_extend());
        let before = display_ids(CGGetActiveDisplayList).unwrap();
        for caps in host.encoders() {
            println!("{caps:?}");
            let config = StreamConfig {
                codec: caps.codec,
                chroma: caps.chroma,
                mode,
                max_bitrate_kbps: 30_000,
            };
            let target = DisplayTarget::Virtual(mode);
            let (screen, mut source) = host.open(&target, &config, 1).unwrap();
            println!("{screen:?}");
            assert_eq!((screen.width, screen.height), (1920, 1080));
            let start = Instant::now();
            let (mut sizes, mut keyframes) = (Vec::new(), 0);
            while sizes.len() < 60 {
                assert!(start.elapsed() < Duration::from_secs(20), "{sizes:?}");
                let Some(frame) = source.next(&request(sizes.len() as u32)).unwrap() else {
                    continue;
                };
                assert_eq!(frame.encoded.data[..4], [0, 0, 0, 1]);
                sizes.push(frame.encoded.data.len());
                keyframes += u32::from(frame.encoded.reference.is_none());
            }
            println!("60 frames in {:?}, bytes {sizes:?}", start.elapsed());
            println!("{keyframes} keyframes; 1 if long-term references work");

            let mut capture = ScreenCapture::start(find(&screen).unwrap(), &mode).unwrap();
            let asked = Instant::now();
            let picture = loop {
                assert!(asked.elapsed() < Duration::from_secs(5), "no picture");
                if let Some(captured) = capture.next_frame(Duration::from_secs(1)).unwrap() {
                    break captured.frame;
                }
            };
            for speed in [false, true] {
                let mut encoder = VideoToolbox::with_speed(&config, speed).unwrap();
                let mut calls = Window::default();
                for frame in 0..60 {
                    let begun = Instant::now();
                    encoder.encode(&picture, &request(frame)).unwrap();
                    calls.push(begun.elapsed());
                }
                let codec = caps.codec;
                println!(
                    "{codec:?} encode call, speed over quality {speed}: {}",
                    calls.summary()
                );
            }
        }
        drop(host);
        let start = Instant::now();
        while display_ids(CGGetActiveDisplayList).unwrap() != before {
            assert!(start.elapsed() < Duration::from_secs(10), "not removed");
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}
