//! The languages of the app and of the notifications of the service (D91). The
//! English text in the source is the key, as in gettext: [`tr!`] looks it up in
//! `texts/<tag>.json` of the language that shows, and English is what is left when nothing is found. A test compares the
//! texts in the source with every file.
//!
//! Rules for the texts:
//!
//! - One text per sentence. Never put a translated word into another sentence:
//!   its form depends on the sentence. Placeholders take names, numbers and
//!   "PC" or "Mac".
//! - Never compare a text that is shown, nor build an ID from it: it changes with
//!   the language.
//! - Where one English word needs two translations, a context goes before it:
//!   `tr!("month|May")`. English shows what follows the bar.

#[cfg(any(test, feature = "testing"))]
use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::{Display, Write};
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

#[cfg(any(test, feature = "testing"))]
pub mod scan;
mod service;

pub use service::service;

/// The text for the reader, of a text in the source: `tr!("Send file")` is a
/// `&'static str`, `tr!("{name} is offline", name)` or
/// `tr!("{name} is offline", name = peer.name())` a `String`.
#[macro_export]
macro_rules! tr {
    ($text:literal $(,)?) => {
        $crate::text($text)
    };
    ($text:literal, $($name:ident $(= $value:expr)?),+ $(,)?) => {
        $crate::fill(
            $crate::text($text),
            &[$((stringify!($name), &$crate::tr!(@value $name $($value)?))),+],
        )
    };
    (@value $name:ident) => { $name };
    (@value $name:ident $value:expr) => { $value };
}

/// A text that depends on a number, which is the first value:
/// `trn!("1 file", "{n} files", n)`. The second text is the key, and a file has
/// as many forms of it as its language needs.
#[macro_export]
macro_rules! trn {
    ($one:literal, $many:literal, $n:ident $(= $count:expr)? $(, $name:ident $(= $value:expr)?)* $(,)?) => {{
        let count = $crate::tr!(@value $n $($count)?) as u64;
        $crate::fill(
            $crate::plural($one, $many, count),
            &[
                (stringify!($n), &count),
                $((stringify!($name), &$crate::tr!(@value $name $($value)?))),*
            ],
        )
    }};
}

/// Marks a text that is kept in English in a constant and translated where it is
/// shown, with [`text`].
#[macro_export]
macro_rules! msg {
    ($text:literal) => {
        $text
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[serde(rename = "en")]
    English,
    #[serde(rename = "pt-BR")]
    Portuguese,
    #[serde(rename = "es-419")]
    Spanish,
    #[serde(rename = "de")]
    German,
    #[serde(rename = "fr")]
    French,
    #[serde(rename = "ru")]
    Russian,
    #[serde(rename = "zh-Hans")]
    Chinese,
    #[serde(rename = "ko")]
    Korean,
    #[serde(rename = "ja")]
    Japanese,
}

impl Language {
    pub const ALL: [Language; 9] = [
        Language::English,
        Language::Portuguese,
        Language::Spanish,
        Language::German,
        Language::French,
        Language::Russian,
        Language::Chinese,
        Language::Korean,
        Language::Japanese,
    ];

    /// Its name for the people who read it.
    pub fn name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Portuguese => "Português (Brasil)",
            Language::Spanish => "Español (Latinoamérica)",
            Language::German => "Deutsch",
            Language::French => "Français",
            Language::Russian => "Русский",
            Language::Chinese => "简体中文",
            Language::Korean => "한국어",
            Language::Japanese => "日本語",
        }
    }

    fn file(self) -> &'static str {
        match self {
            Language::English => "{}",
            Language::Portuguese => include_str!("../texts/pt-BR.json"),
            Language::Spanish => include_str!("../texts/es-419.json"),
            Language::German => include_str!("../texts/de.json"),
            Language::French => include_str!("../texts/fr.json"),
            Language::Russian => include_str!("../texts/ru.json"),
            Language::Chinese => include_str!("../texts/zh-Hans.json"),
            Language::Korean => include_str!("../texts/ko.json"),
            Language::Japanese => include_str!("../texts/ja.json"),
        }
    }

    /// How many forms a text with a number has.
    #[cfg(test)]
    fn forms(self) -> usize {
        match self {
            Language::Russian => 3,
            Language::Chinese | Language::Korean | Language::Japanese => 1,
            _ => 2,
        }
    }

    /// Which form goes with `n`: the rules of the Unicode CLDR for whole numbers.
    fn form(self, n: u64) -> usize {
        match self {
            Language::Chinese | Language::Korean | Language::Japanese => 0,
            Language::French | Language::Portuguese => usize::from(n > 1),
            Language::Russian => match (n % 10, n % 100) {
                (_, 11..=14) => 2,
                (1, _) => 0,
                (2..=4, _) => 1,
                _ => 2,
            },
            _ => usize::from(n != 1),
        }
    }

    /// The language of a system locale such as `pt-BR` or `zh-Hans-CN`. The other
    /// Portuguese and Spanish are close enough. Traditional Chinese is not: its
    /// readers get the next language of their list.
    fn of_locale(locale: &str) -> Option<Language> {
        let locale = locale.to_lowercase().replace('_', "-");
        let mut parts = locale.split(['-', '.']);
        Some(match parts.next()? {
            "en" => Language::English,
            "pt" => Language::Portuguese,
            "es" => Language::Spanish,
            "de" => Language::German,
            "fr" => Language::French,
            "ru" => Language::Russian,
            "zh" if parts.any(|p| ["hant", "tw", "hk", "mo"].contains(&p)) => return None,
            "zh" => Language::Chinese,
            "ko" => Language::Korean,
            "ja" => Language::Japanese,
            _ => return None,
        })
    }

    fn first_of(locales: impl Iterator<Item = String>) -> Language {
        let mut known = locales.filter_map(|l| Language::of_locale(&l));
        known.next().unwrap_or(Language::English)
    }

    /// The language picked in the app's Settings, from its `appearance.json` in the
    /// node home; `None`: the system's, also if the file cannot be read.
    pub fn picked(home: &Path) -> Option<Language> {
        let data = std::fs::read(home.join("appearance.json")).ok()?;
        let file: serde_json::Value = serde_json::from_slice(&data).ok()?;
        Language::deserialize(file.get("language")?).ok()
    }

    /// The first language of the system's list that the app has.
    pub fn of_system() -> Language {
        Language::first_of(sys_locale::get_locales())
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum Entry {
    One(String),
    /// One for each form of a number.
    Forms(Vec<String>),
}

/// The texts of one language.
pub(crate) struct Catalog {
    language: Language,
    pub(crate) texts: HashMap<String, Entry>,
}

impl Catalog {
    fn of(language: Language) -> &'static Catalog {
        static ALL: [OnceLock<Catalog>; 9] = [const { OnceLock::new() }; 9];
        ALL[language as usize].get_or_init(|| Catalog {
            language,
            // A test reads every file, so a damaged one is never built in.
            texts: serde_json::from_str(language.file()).unwrap_or_default(),
        })
    }

    pub(crate) fn text(&self, key: &str) -> Option<&str> {
        match self.texts.get(key)? {
            Entry::One(text) => Some(text),
            Entry::Forms(_) => None,
        }
    }
}

// The bridge writes texts on a thread of its own, so the language is the whole
// process's. Tests run side by side and each has its own.
#[cfg(not(any(test, feature = "testing")))]
static CURRENT: std::sync::RwLock<Option<&'static Catalog>> = std::sync::RwLock::new(None);
#[cfg(any(test, feature = "testing"))]
thread_local! {
    static CURRENT: Cell<Option<&'static Catalog>> = const { Cell::new(None) };
}

#[cfg(not(any(test, feature = "testing")))]
pub(crate) fn current() -> Option<&'static Catalog> {
    *CURRENT.read().unwrap_or_else(|e| e.into_inner())
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn current() -> Option<&'static Catalog> {
    CURRENT.get()
}

fn show(catalog: Option<&'static Catalog>) {
    #[cfg(not(any(test, feature = "testing")))]
    {
        *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = catalog;
    }
    #[cfg(any(test, feature = "testing"))]
    CURRENT.set(catalog);
}

/// Shows the texts of `language` from now on; `None`: of the system's.
pub fn set(language: Option<Language>) {
    // Tests are in English on every computer.
    let system = || match cfg!(any(test, feature = "testing")) {
        true => Language::English,
        false => Language::of_system(),
    };
    let language = language.unwrap_or_else(system);
    show((language != Language::English).then(|| Catalog::of(language)));
}

/// The language that shows.
pub fn language() -> Language {
    current().map_or(Language::English, |c| c.language)
}

/// Every text of the source longer and in brackets, so what is not in brackets
/// in a picture was forgotten. For renders and tests.
#[cfg(any(test, feature = "testing"))]
pub fn show_marked() {
    show(Some(Box::leak(Box::new(Catalog {
        // Its numbers have a comma, so a number that is not adapted shows too.
        language: Language::German,
        texts: scan::marked(),
    }))));
}

/// What the language that shows has for a key, for tests that look texts up.
#[cfg(any(test, feature = "testing"))]
pub fn shown(key: &str) -> Option<String> {
    current().and_then(|c| c.text(key)).map(String::from)
}

/// The English of a key, without its context.
pub fn english(key: &str) -> &str {
    match key.split_once('|') {
        Some((context, text)) if context.bytes().all(|b| b.is_ascii_lowercase()) => text,
        _ => key,
    }
}

/// What [`tr!`](crate::tr) shows. Called for the constants marked with
/// [`msg!`](crate::msg).
pub fn text(key: &'static str) -> &'static str {
    let found = current().and_then(|c| c.text(key));
    found.unwrap_or_else(|| english(key))
}

pub fn plural(one: &'static str, many: &'static str, n: u64) -> &'static str {
    if let Some(c) = current()
        && let Some(Entry::Forms(forms)) = c.texts.get(many)
        && let Some(form) = forms.get(c.language.form(n)).or(forms.last())
    {
        return form;
    }
    english(if n == 1 { one } else { many })
}

/// `text` with the values at the places that name them. What a value holds is
/// never read as a place.
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open + 1..];
        let place = rest.split_once('}').and_then(|(name, after)| {
            let (_, value) = values.iter().find(|(n, _)| *n == name)?;
            Some((value, after))
        });
        match place {
            Some((value, after)) => {
                let _ = write!(out, "{value}");
                rest = after;
            }
            None => out.push('{'),
        }
    }
    out.push_str(rest);
    out
}

/// A number with `digits` decimals as the language writes it.
pub fn decimal(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    match language() {
        Language::Portuguese | Language::German | Language::French | Language::Russian => {
            text.replace('.', ",")
        }
        _ => text,
    }
}

/// `1.2 GB`, in units of 1000 as the Settings page counts GB.
pub fn size_text(bytes: u64) -> String {
    let (n, unit) = size_parts(bytes);
    match unit {
        0 => tr!("{n} B", n),
        1 => tr!("{n} KB", n),
        2 => tr!("{n} MB", n),
        3 => tr!("{n} GB", n),
        _ => tr!("{n} TB", n),
    }
}

/// The number of [`size_text`] and how often 1000 bytes were divided out.
pub fn size_parts(bytes: u64) -> (String, u8) {
    if bytes < 1000 {
        return (bytes.to_string(), 0);
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 1;
    while value >= 1000.0 && unit < 4 {
        value /= 1000.0;
        unit += 1;
    }
    (decimal(value, usize::from(value < 10.0)), unit)
}

/// The names in a row, with the word for "and" before the last one.
pub fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => {
            let first = first.join(tr!("list|, "));
            tr!("{first} and {last}", first, last)
        }
    }
}

/// "Switch: Work": a text of its own, a colon, and what it is about.
pub fn labeled(label: &str, name: &str) -> String {
    tr!("{label}: {name}", label, name)
}

/// The fonts for Chinese, Japanese and Korean, those of the language that shows
/// first: the three write some characters differently, and a system in another
/// language would pick any of them.
pub fn fonts() -> Vec<String> {
    let (ja, zh, ko): (&[&str], &[&str], &[&str]) = if cfg!(windows) {
        (
            &["Yu Gothic UI"],
            &["Microsoft YaHei UI"],
            &["Malgun Gothic"],
        )
    } else if cfg!(target_os = "macos") {
        (
            &["Hiragino Sans"],
            &["PingFang SC"],
            &["Apple SD Gothic Neo"],
        )
    } else {
        // The last ones are for the pictures of `examples/render_pages.rs`.
        (
            &["Noto Sans CJK JP", "Noto Sans JP", "Yu Gothic UI"],
            &["Noto Sans CJK SC", "Noto Sans SC", "Microsoft YaHei UI"],
            &["Noto Sans CJK KR", "Noto Sans KR", "Malgun Gothic"],
        )
    };
    let order = match language() {
        Language::Chinese => [zh, ja, ko],
        Language::Korean => [ko, ja, zh],
        _ => [ja, zh, ko],
    };
    order.concat().into_iter().map(String::from).collect()
}

#[cfg(test)]
mod tests;
