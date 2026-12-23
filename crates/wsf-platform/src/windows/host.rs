//! Streams this PC's displays: capture and encoder behind the core's traits.

use std::path::Path;

use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    CodecCaps, DisplayHost, DisplayMode, DisplayTarget, EncodeRequest, Pipeline, SourceFrame,
    StreamConfig, VideoSource,
};
use wsf_core::{Error, Result};

use super::duplicate::DesktopCapture;
use super::encode::{MfEncoder, encoders};
use super::mf::MediaFoundation;
use super::present::FineTimers;
use super::virtual_display::{Driver, WindowsDisplay, active_paths, available};
use crate::displays::{Displays, Held};

/// Streams this device's displays. `home` is unused (Linux keeps state there).
pub fn display_host(_home: &Path) -> Result<Box<dyn DisplayHost>> {
    MediaFoundation::get()?;
    Ok(Box::new(WindowsHost {
        displays: Displays::new(Driver)?,
    }))
}

struct WindowsHost {
    displays: Displays<Driver>,
}

impl DisplayHost for WindowsHost {
    fn encoders(&self) -> Vec<CodecCaps> {
        encoders()
    }

    fn can_extend(&self) -> bool {
        available()
    }

    fn mode(&self, screen: &ScreenInfo) -> Result<DisplayMode> {
        let (name, screen) = find(screen)?;
        let path = active_paths()?.into_iter().find(|path| path.name == name);
        Ok(DisplayMode {
            width: screen.width,
            height: screen.height,
            refresh_mhz: path.map_or(60_000, |path| path.refresh_mhz),
            scale_milli: screen.scale_milli.clamp(1_000, 4_000),
        })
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
        let ((name, screen), held) = match target {
            DisplayTarget::Screen(screen) => (find(screen)?, None),
            DisplayTarget::Camera => {
                return Err(Error::Unsupported("a camera as a display".into()));
            }
            DisplayTarget::Virtual(mode) => {
                let (found, held) = self.displays.acquire(key, mode, WindowsDisplay::find)?;
                (found, Some(held))
            }
        };
        let capture = DesktopCapture::start(&name, screen, &config.mode)?;
        let kbps = config.max_bitrate_kbps;
        let encoder = MfEncoder::new(capture.gpu(), config.codec, &config.mode, kbps)?;
        let source = Source {
            pipeline: Pipeline::new(capture, encoder, &config.mode),
            _held: held,
            _timers: FineTimers::new(),
        };
        Ok((screen, Box::new(source)))
    }
}

/// The monitor at this place.
fn find(screen: &ScreenInfo) -> Result<(String, ScreenInfo)> {
    let mut monitors = super::monitors()?.into_iter();
    monitors
        .find(|(_, found)| found.same_place(screen))
        .ok_or_else(|| Error::Video("no display at that place any more".into()))
}

struct Source {
    /// Dropped first, so that the capture ends before its display can.
    pipeline: Pipeline<DesktopCapture, MfEncoder>,
    _held: Option<Held>,
    _timers: FineTimers,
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
    use super::super::gpu::outputs;
    use super::super::video_tests::live_gpu;
    use super::super::{device_name, monitors, rect};
    use super::*;
    use std::time::{Duration, Instant};
    use wsf_core::video::Refresh;

    /// Only reads what Windows says about the monitors.
    #[test]
    #[ignore = "needs the monitors of a desktop; set WSF_LIVE_GPU_TESTS=1"]
    fn gpu_monitors_have_one_name_everywhere() {
        if !live_gpu() {
            return;
        }
        let host = display_host(Path::new(".")).unwrap();
        let (outputs, paths) = (outputs().unwrap(), active_paths().unwrap());
        for (name, screen) in monitors().unwrap() {
            let mode = host.mode(&screen).unwrap();
            eprintln!("{name}: {screen:?}, {mode:?}");
            assert!(mode.is_valid());
            assert_eq!(find(&screen).unwrap().0, name);
            let mut outputs = outputs.iter();
            let output = outputs.find(|o| device_name(&o.desc.DeviceName) == name);
            assert_eq!(output.unwrap().desc.DesktopCoordinates, rect(&screen));
            assert!(paths.iter().any(|path| path.name == name), "{paths:?}");
        }
    }

    /// Streams 60 pictures of every monitor, then of a virtual display if the
    /// driver is there. Writes nothing.
    #[test]
    #[ignore = "records the screen and adds a display; set WSF_LIVE_DISPLAY_TESTS=1"]
    fn live_displays() {
        if std::env::var("WSF_LIVE_DISPLAY_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_DISPLAY_TESTS=1 on a spare machine");
            return;
        }
        let mut host = display_host(Path::new(".")).unwrap();
        let virtual_mode = DisplayMode {
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            scale_milli: 1000,
        };
        let mut targets = Vec::new();
        for screen in super::super::screens().unwrap() {
            targets.push((DisplayTarget::Screen(screen), host.mode(&screen).unwrap()));
        }
        eprintln!("virtual displays: {}", host.can_extend());
        if host.can_extend() {
            targets.push((DisplayTarget::Virtual(virtual_mode), virtual_mode));
        }
        for (target, mode) in targets {
            for caps in host.encoders() {
                let config = StreamConfig {
                    codec: caps.codec,
                    chroma: caps.chroma,
                    mode,
                    max_bitrate_kbps: 30_000,
                };
                let (screen, mut source) = host.open(&target, &config, 1).unwrap();
                eprintln!("{target:?} at {screen:?}, {caps:?}");
                assert_eq!((screen.width, screen.height), (mode.width, mode.height));
                let (start, mut sizes) = (Instant::now(), Vec::new());
                while sizes.len() < 60 {
                    assert!(start.elapsed() < Duration::from_secs(20), "{sizes:?}");
                    let frame = sizes.len() as u32;
                    let request = EncodeRequest {
                        frame,
                        bitrate_kbps: 20_000,
                        // Nothing may move: a refresh makes it go on.
                        refresh: match frame % 10 {
                            0 => Refresh::Keyframe,
                            _ => Refresh::None,
                        },
                        acked: None,
                    };
                    if let Some(next) = source.next(&request).unwrap() {
                        let keyframe = frame.is_multiple_of(10);
                        assert_eq!(next.encoded.reference.is_none(), keyframe);
                        sizes.push(next.encoded.data.len());
                    }
                }
                eprintln!("60 frames in {:?}, bytes {sizes:?}", start.elapsed());
            }
        }
    }
}
