//! The line icons of the app: 24 by 24 units, one stroke, drawn for it. An icon
//! takes the color of the text around it. Icons never stand alone: a label or an
//! accessible name says the same.

use gpui::{Svg, prelude::*, svg};

macro_rules! icons {
    ($($name:ident $path:literal)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Icon {
            $($name),*
        }

        impl Icon {
            fn source(self) -> &'static str {
                match self {
                    $(Icon::$name => concat!(
                        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' \
                         stroke='black' stroke-linecap='round' stroke-linejoin='round' \
                         stroke-width='1.75'><path d='", $path, "'/></svg>"
                    )),*
                }
            }
        }
    };
}

icons! {
    Devices "M3 5h13v10H3z M6 19h6m-3-4v4 M18 9h4v11h-7v-3"
    Clipboard "M8 5H5v16h14V5h-3 M9 3h6v4H9z M9 12h6m-6 4h4"
    Arrangement "M3 5h8v6H3z M14 5h7v14h-7z M3 14h8v5H3z"
    Display "M2.5 4h19v13h-19z M8 21h8m-4-4v4"
    Sound "M3 10v4m4-8v12m5-15v18m5-15v12m4-8v4"
    Keyboard "M2 5h20v14H2z M6 9h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M6 12h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M8 15h8"
    Layers "m2.5 7 9.5-5 9.5 5-9.5 5zM3 12l9 5 9-5M3 17l9 5 9-5"
    Help "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0 M9.3 9.5a2.8 2.8 0 1 1 4.2 2.4c-1 .6-1.5 1.1-1.5 2.1M12 17v.1"
    Pulse "M2 12h5l3-8 4 16 3-8h5"
    Sliders "M3 6h9m4 0h5M3 12h4m4 0h10M3 18h10m4 0h4 M12 4v4h4V4zM7 10v4h4v-4zM13 16v4h4v-4z"
    Sun "M16.5 12a4.5 4.5 0 1 1-9 0 4.5 4.5 0 1 1 9 0 M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5"
    Moon "M20.5 14A9 9 0 0 1 10 3.5 9 9 0 1 0 20.5 14Z"
    Plus "M12 4v16m-8-8h16"
    Right "m9 6 6 6-6 6"
    Back "m15 6-6 6 6 6"
    Arrow "M3 12h17m-6-6 6 6-6 6"
    Laptop "M4 5h16v12H4z M2 17h20l-2 2H4z"
    Tower "M5 3h14v18H5z M9 7h6M9 17h1"
    Stop "M5 5h14v14H5z"
    Pointer "M4 3l16 8-7 2-2 7z M13 13l7 7"
    Send "M4 14v6h16v-6M12 15V3m-5 5 5-5 5 5"
    Receive "M4 14v6h16v-6M12 3v12m-5-5 5 5 5-5"
    Microphone "M9 6a3 3 0 0 1 6 0v6a3 3 0 0 1-6 0zm-4 5a7 7 0 1 0 14 0M12 18v4m-4 0h8"
    Camera "M3 7h12v10H3z M15 11l6-3.5v9L15 13"
    Warning "M12 3 2 21h20zM12 10v4m0 3v.2"
    Close "m5 5 14 14M5 19 19 5"
    File "M5 3h9l5 5v13H5zM14 3v6h5"
    Text "M5 3h9l5 5v13H5zM14 3v6h5M9 13h6m-6 4h5"
    Clock "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 7v5l4 2"
    Image "M3 4h18v16H3zM3 18l6-7 4 4 3-3 5 5M16 8h.1"
    Copy "M9 9h11v12H9zM5 15H3V3h11v2"
    Shield "M12 2 4 5v6q0 7 8 11 8-4 8-11V5zM9 12l2 2 4-5"
    Check "M4 13l5 5L20 6"
    Muted "M3 9h4l5-4v14l-5-4H3zM16 10l5 5m0-5-5 5"
    Volume "M3 9h4l5-4v14l-5-4H3zM16 9q3 3 0 6m3-9q5 6 0 12"
    Eye "M2 12Q12-3 22 12 12 27 2 12ZM15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0"
    Refresh "M4 10a8 8 0 1 1 1 7M4 4v6h6"
    Down "m6 9 6 6 6-6"
    More "M6 12a.8.8 0 1 1-1.6 0 .8.8 0 0 1 1.6 0zm6.8 0a.8.8 0 1 1-1.6 0 .8.8 0 0 1 1.6 0zm6.8 0a.8.8 0 1 1-1.6 0 .8.8 0 0 1 1.6 0z"
    Globe "M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0ZM3 12h18M12 3c5 5 5 13 0 18-5-5-5-13 0-18Z"
    Undo "M4 9h11a5 5 0 0 1 0 10H9M8 5 4 9l4 4"
}

impl Icon {
    pub fn draw(self) -> Svg {
        svg().flex_none().data(self.source().as_bytes())
    }
}
