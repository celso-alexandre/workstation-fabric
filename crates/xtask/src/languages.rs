//! The languages of what surrounds the app (D91): the questions macOS asks for it, and the
//! Windows setup. The app's own texts are in `crates/wsf-app/i18n`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::{AUDIO_CAPTURE_USAGE, CAMERA_USAGE, MICROPHONE_USAGE, Result};

/// Why the app asks for the microphone, the sound of the Mac and the camera, by the name of the
/// language's `.lproj` folder. macOS shows them in the language of the user, not in the one
/// picked in the app. English is there too: without it a user who reads English first and
/// another of these second would get the second.
const USAGES: [(&str, [&str; 3]); 9] = [
    ("en", [MICROPHONE_USAGE, AUDIO_CAPTURE_USAGE, CAMERA_USAGE]),
    (
        "pt-BR",
        [
            "Os dispositivos pareados que você permitir podem ouvir o microfone deste Mac enquanto o escutam.",
            "Os dispositivos pareados que você permitir podem ouvir o que este Mac reproduz enquanto o escutam.",
            "Mostra a câmera de outro dispositivo nas suas chamadas e envia a câmera deste Mac aos dispositivos pareados que você permitir.",
        ],
    ),
    (
        "es-419",
        [
            "Los dispositivos vinculados que permitas pueden oír el micrófono de esta Mac mientras la escuchan.",
            "Los dispositivos vinculados que permitas pueden oír lo que reproduce esta Mac mientras la escuchan.",
            "Muestra la cámara de otro dispositivo en tus llamadas y envía la cámara de esta Mac a los dispositivos vinculados que permitas.",
        ],
    ),
    (
        "de",
        [
            "Gekoppelte Geräte, denen Sie es erlauben, hören das Mikrofon dieses Mac, solange sie zuhören.",
            "Gekoppelte Geräte, denen Sie es erlauben, hören, was dieser Mac wiedergibt, solange sie zuhören.",
            "Zeigt die Kamera eines anderen Geräts in Ihren Anrufen und gibt die Kamera dieses Mac an gekoppelte Geräte weiter, denen Sie es erlauben.",
        ],
    ),
    (
        "fr",
        [
            "Les appareils jumelés que vous autorisez peuvent entendre le micro de ce Mac pendant qu’ils l’écoutent.",
            "Les appareils jumelés que vous autorisez peuvent entendre ce que ce Mac diffuse pendant qu’ils l’écoutent.",
            "Affiche la caméra d’un autre appareil dans vos appels et transmet la caméra de ce Mac aux appareils jumelés que vous autorisez.",
        ],
    ),
    (
        "ru",
        [
            "Сопряжённые устройства, которым вы это разрешите, слышат микрофон этого Mac, пока они его слушают.",
            "Сопряжённые устройства, которым вы это разрешите, слышат то, что воспроизводит этот Mac, пока они его слушают.",
            "Показывает камеру другого устройства в ваших звонках и передаёт камеру этого Mac сопряжённым устройствам, которым вы это разрешите.",
        ],
    ),
    (
        "zh-Hans",
        [
            "你允许的已配对设备在收听时可以听到这台 Mac 的麦克风。",
            "你允许的已配对设备在收听时可以听到这台 Mac 播放的声音。",
            "在通话中显示另一台设备的摄像头，并将这台 Mac 的摄像头提供给你允许的已配对设备。",
        ],
    ),
    (
        "ko",
        [
            "허용한 페어링된 기기는 청취하는 동안 이 Mac의 마이크 소리를 들을 수 있습니다.",
            "허용한 페어링된 기기는 청취하는 동안 이 Mac에서 재생되는 소리를 들을 수 있습니다.",
            "통화에서 다른 기기의 카메라를 보여 주고, 허용한 페어링된 기기에 이 Mac의 카메라를 제공합니다.",
        ],
    ),
    (
        "ja",
        [
            "許可したペアリング済みのデバイスは、聞いている間、この Mac のマイクの音声を聞くことができます。",
            "許可したペアリング済みのデバイスは、聞いている間、この Mac で再生中の音声を聞くことができます。",
            "通話で別のデバイスのカメラを表示し、許可したペアリング済みのデバイスにこの Mac のカメラを提供します。",
        ],
    ),
];

/// The files of `write_usages`, relative to its folder.
pub fn usage_files() -> impl Iterator<Item = String> {
    USAGES
        .iter()
        .map(|(language, _)| format!("{language}.lproj/InfoPlist.strings"))
}

/// Writes the questions of macOS in every language into `parent`, the app's `Resources` or a
/// folder that cargo-packager copies from, and returns the language folders.
pub fn write_usages(parent: &Path) -> Result<Vec<PathBuf>> {
    let fail = |what: &Path, error: std::io::Error| format!("{}: {error}", what.display());
    let mut folders = Vec::new();
    for (language, [microphone, sound, camera]) in USAGES {
        let folder = parent.join(format!("{language}.lproj"));
        fs::create_dir_all(&folder).map_err(|error| fail(&folder, error))?;
        let file = folder.join("InfoPlist.strings");
        let text = format!(
            "NSMicrophoneUsageDescription = \"{microphone}\";\n\
             NSAudioCaptureUsageDescription = \"{sound}\";\n\
             NSCameraUsageDescription = \"{camera}\";\n"
        );
        fs::write(&file, text).map_err(|error| fail(&file, error))?;
        folders.push(folder);
    }
    Ok(folders)
}

/// The languages of the Windows setup, by NSIS's names. It shows the one of Windows, or English.
pub const SETUP: [&str; 9] = [
    "English",
    "PortugueseBR",
    "Spanish",
    "German",
    "French",
    "Russian",
    "SimpChinese",
    "Korean",
    "Japanese",
];

/// The ones whose messages are in `crates/xtask/nsis`: cargo-packager 0.11.8 has none in German
/// and Russian, and those in Portuguese have mistakes.
pub const SETUP_FILES: [&str; 3] = ["PortugueseBR", "German", "Russian"];
