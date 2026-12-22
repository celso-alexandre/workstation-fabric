//! The app's picture: a monitor and a laptop, the two screens of the app icon.
//! The icon's ribbon runs across both only while one controls the other, and the
//! pointer stands on the one that is controlled. Decoration: the text beside it
//! says the same, so it has no accessible name.

use std::sync::{Arc, LazyLock};

use gpui::{Image, ImageFormat, Img, img};

/// What the picture says about the two devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// Neither controls the other.
    None,
    /// This device controls the other one.
    There,
    /// The other one controls this device.
    Here,
}

/// Width over height.
pub const ASPECT: f32 = 340. / 188.;

/// The picture for a link; the caller sets its size.
pub fn devices(link: Link) -> Img {
    static IMAGES: LazyLock<[Arc<Image>; 3]> = LazyLock::new(|| {
        [Link::None, Link::There, Link::Here].map(|link| {
            let (ribbon, pointer) = match link {
                Link::None => ("", String::new()),
                Link::There => (RIBBON, POINTER.into()),
                Link::Here => (
                    RIBBON,
                    format!("<g transform='translate(-164 -8)'>{POINTER}</g>"),
                ),
            };
            let source = format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='510' height='282' \
                 viewBox='0 0 340 188' fill='none'>{DEVICES}{ribbon}{pointer}</svg>"
            );
            Arc::new(Image::from_bytes(ImageFormat::Svg, source.into_bytes()))
        })
    });
    img(IMAGES[link as usize].clone())
}

/// The mouse pointer, for pictures of what to click.
pub fn pointer() -> Img {
    static IMAGE: LazyLock<Arc<Image>> = LazyLock::new(|| {
        let source = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='72' height='88' \
             viewBox='245.5 81 21 25' fill='none'>{POINTER}</svg>"
        );
        Arc::new(Image::from_bytes(ImageFormat::Svg, source.into_bytes()))
    });
    img(IMAGE.clone())
}

const DEVICES: &str = r##"<defs>
<linearGradient id="bezel" x2=".3" y2="1">
<stop stop-color="#a9bfd9"/>
<stop offset=".55" stop-color="#7188a7"/>
<stop offset="1" stop-color="#354d6e"/>
</linearGradient>
<linearGradient id="metal" x2=".3" y2=".9">
<stop stop-color="#dce8f9"/>
<stop offset="1" stop-color="#8199b9"/>
</linearGradient>
<linearGradient id="blue" x2=".95" y2=".65">
<stop stop-color="#112743"/>
<stop offset=".7" stop-color="#20467b"/>
<stop offset="1" stop-color="#1d60bd"/>
</linearGradient>
<linearGradient id="wave" x2=".2" y2="1">
<stop stop-color="#64ecff"/>
<stop offset=".4" stop-color="#18b9ff"/>
<stop offset=".98" stop-color="#1762fe"/>
</linearGradient>
<linearGradient id="deep" x2=".5" y2="1">
<stop stop-color="#1044ab"/>
<stop offset="1" stop-color="#317bfc"/>
</linearGradient>
<pattern id="keyboard" width="7" height="5" patternUnits="userSpaceOnUse">
<rect width="6" height="4" rx="1" fill="#273954"/>
</pattern>
</defs>
<path d="M12 144l95-28 69 22-99 28zM150 149l123-25 64 28-113 30z" fill="#457ab8" opacity=".115"/>
<path d="M53 144l48-13 34 10-47 15-35-9z" fill="#3c577c"/>
<path d="M53 144l48-15 34 11-47 13z" fill="url(#metal)"/>
<path d="M77 111l23-7 2 30 15 5-24 7-15-5z" fill="url(#bezel)"/>
<path d="M77 110l6 1 2 27 8 8-15-5z" fill="#415d83"/>
<path d="M24 23q-1-8 9-7l118 28q6 1 6 7v92q0 7-8 7L27 118q-6-1-6-7z" fill="url(#bezel)"/>
<g transform="matrix(1 .248 0 1 20 15)">
<rect width="134" height="99" rx="6" fill="#101e32" stroke="#6683a6"/>
<rect x="5" y="5" width="124" height="86" rx="2" fill="url(#blue)"/>
<path d="M5 70Q46 70 72 51T129 39V91H5" fill="#174290"/>
<path d="M5 77Q53 89 87 61T129 62V91H5" fill="#2b70e6"/>
<path d="M5 77Q53 89 87 61T129 62" stroke="#529aff"/>
<path d="M5 44Q43 17 81 40T129 44" stroke="#85b6ff" stroke-opacity=".28"/>
<circle cx="122" cy="95" r="1" fill="#87deff"/>
</g>
<path d="M187 73l110-31q6-1 7 5l4 82-113 32z" fill="#7c94b5"/>
<g transform="matrix(1 -.27 .057 1 182 74)">
<rect width="119" height="85" rx="6" fill="#101d32" stroke="#6a8ab1"/>
<rect x="4" y="5" width="111" height="74" rx="2" fill="url(#blue)"/>
<path d="M4 32Q27 47 61 40T115 57V79H4" fill="#1554b6"/>
<path d="M4 57Q32 65 67 52T115 54V79H4" fill="#3385f5"/>
<path d="M4 57Q32 65 67 52T115 54" stroke="#7ac9ff"/>
<circle cx="60" cy="2.5" r=".8" fill="#7391b7"/>
</g>
<path d="M186 156L306 124 339 139 339 143 224 178Q220 179 215 177L186 161Z" fill="#516987"/>
<path d="M186 156L306 124 339 139 221 174Z" fill="url(#metal)"/>
<g transform="matrix(1 -.28 .94 .46 196 156)">
<rect width="105" height="19" rx="2" fill="url(#keyboard)"/>
<rect x="35" y="21" width="34" height="9" rx="1" fill="#a2b8d1" stroke="#839bb8" stroke-width=".8"/>
</g>
<path d="M221 174l118-35" stroke="#d2e5ff" stroke-width="1.2"/>"##;

const RIBBON: &str = r##"<path d="M25 65C68 29 101 54 143 89S211 116 241 85 281 69 299 71L300 90C267 81 256 106 231 119 184 146 154 122 119 91S65 56 25 84Z" fill="#082766" opacity=".35"/>
<path d="M25 64C84 13 126 83 166 99L172 117C116 100 86 36 25 82Z" fill="url(#wave)"/>
<path d="M132 79C160 97 179 130 218 94L236 96C185 149 165 107 139 98Z" fill="url(#deep)"/>
<path d="M151 96C205 136 225 47 299 68L300 86C237 64 206 157 151 112Z" fill="url(#wave)"/>
<path d="M25 64C74 22 111 64 145 88M151 96C205 136 225 47 299 68" stroke="#8af5ff" stroke-width="1.4"/>"##;

const POINTER: &str = r##"<path d="M247 83l8 19 3-8 9-3z" fill="#fff" stroke="#103069" stroke-width="1.4" stroke-linejoin="round"/>"##;
