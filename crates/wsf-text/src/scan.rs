//! Reads the texts for translation out of the source: what stands in `tr!`,
//! `trn!` and `msg!`. For the test that compares them with the files of the
//! languages, and for the marked texts of renders.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use super::Entry;

/// A text of the source.
pub struct Found {
    /// The number's name, for a text that depends on one.
    pub count: Option<String>,
    /// The values the call gives.
    pub values: Vec<String>,
    /// Where it stands: `model.rs, fn peer_status`.
    pub at: Vec<String>,
}

fn folder(part: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../{part}/src"))
}

/// The Rust files under a folder.
pub fn files(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).expect("a source folder");
    let mut found = Vec::new();
    for path in entries.map(|e| e.expect("an entry").path()) {
        match path.is_dir() {
            true => found.extend(files(&path)),
            false if path.extension().is_some_and(|e| e == "rs") => found.push(path),
            false => {}
        }
    }
    found.sort();
    found
}

/// Every text by its key.
pub fn texts() -> BTreeMap<String, Found> {
    // The files here that hold texts of their own; the app; the notifications.
    let app = folder("wsf-app");
    let mut all = vec![folder("wsf-text").join("lib.rs")];
    all.push(folder("wsf-text").join("service.rs"));
    all.push(folder("wsf-cli").join("clip_notice.rs"));
    all.extend(files(&app));
    let mut found = BTreeMap::new();
    for path in all {
        let name = path.strip_prefix(&app).unwrap_or_else(|_| {
            let name = path.file_name().expect("a file");
            Path::new(name)
        });
        let name = name.to_string_lossy().replace('\\', "/");
        let source = std::fs::read_to_string(&path).expect("a source file");
        let source = source.replace('\r', "");
        let source = source.split("\n#[cfg(test)]\nmod ").next();
        let source = source.and_then(|s| s.split("\n#[cfg(test)]\npub(crate) mod ").next());
        read(&name, source.unwrap_or_default(), &mut found);
    }
    found
}

/// A file with the strings that go over several lines put into one.
#[cfg(test)]
pub fn in_one_line(path: &Path) -> String {
    let source = std::fs::read_to_string(path).expect("a source file");
    let quotes = source.replace("\\u{201c}", "“").replace("\\u{201d}", "”");
    let mut lines = quotes.replace('\r', "").replace("\\\"", "\"");
    while let Some((before, after)) = lines.split_once("\\\n") {
        lines = format!("{before}{}", after.trim_start());
    }
    lines
}

fn read(name: &str, source: &str, found: &mut BTreeMap<String, Found>) {
    let mut function = "";
    let mut rest = source;
    while let Some(token) = Token::next(&mut rest) {
        let Token::Word(word) = token else { continue };
        if word == "fn" {
            function = rest.trim_start().split(['(', '<']).next().unwrap_or("");
        }
        if !["tr", "trn", "msg"].contains(&word) || !rest.starts_with("!(") {
            continue;
        }
        rest = &rest[2..];
        let Some(Token::Text(first)) = Token::next(&mut rest) else {
            continue;
        };
        let mut key = first;
        if word == "trn" {
            Token::next(&mut rest);
            let Some(Token::Text(many)) = Token::next(&mut rest) else {
                panic!("{name}: trn! takes two texts, after {key:?}");
            };
            key = many;
        }
        let mut values = arguments(&mut rest);
        let count = (word == "trn").then(|| values.remove(0));
        let at = format!("{name}, fn {function}");
        let entry = found.entry(key.clone()).or_insert_with(|| Found {
            count: count.clone(),
            values: values.clone(),
            at: Vec::new(),
        });
        assert_eq!(entry.count, count, "{name}: {key:?} is used in two ways");
        entry.values.retain(|v| values.contains(v));
        entry.at.push(at);
    }
}

/// The names of a macro's values, up to its end.
fn arguments(rest: &mut &str) -> Vec<String> {
    let (mut names, mut depth, mut starts) = (Vec::new(), 0, false);
    while let Some(token) = Token::next(rest) {
        match token {
            Token::Mark(',') if depth == 0 => {
                starts = true;
                continue;
            }
            Token::Mark('(' | '[' | '{') => depth += 1,
            Token::Mark(')') if depth == 0 => break,
            Token::Mark(')' | ']' | '}') => depth -= 1,
            Token::Word(word) if starts => names.push(word.to_string()),
            _ => {}
        }
        starts = false;
    }
    names
}

enum Token<'a> {
    Word(&'a str),
    Text(String),
    Mark(char),
}

impl<'a> Token<'a> {
    fn next(rest: &mut &'a str) -> Option<Token<'a>> {
        loop {
            let text = rest.trim_start();
            *rest = text;
            if text.starts_with("//") {
                *rest = text.split_once('\n').map_or("", |(_, after)| after);
                continue;
            }
            let first = text.chars().next()?;
            if first.is_alphabetic() || first == '_' {
                let end = text.find(|c: char| !(c.is_alphanumeric() || c == '_'));
                let (word, after) = text.split_at(end.unwrap_or(text.len()));
                *rest = after;
                return Some(Token::Word(word));
            }
            *rest = &text[first.len_utf8()..];
            if first == '"' {
                return Some(Token::Text(string(rest)));
            }
            // A character such as '"', not a lifetime.
            if first == '\'' {
                let mut chars = rest.char_indices();
                let (_, c) = chars.next()?;
                let end = match c {
                    '\\' => rest[1..]
                        .find('\'')
                        .map(|at| at + 1)
                        .filter(|at| *at > 1)
                        .or(Some(2)),
                    _ => chars.next().filter(|(_, c)| *c == '\'').map(|(at, _)| at),
                };
                if let Some(end) = end {
                    *rest = &rest[end + 1..];
                }
                continue;
            }
            return Some(Token::Mark(first));
        }
    }
}

/// A string literal as the compiler reads it; `rest` starts after its quote.
fn string(rest: &mut &str) -> String {
    let mut out = String::new();
    loop {
        let c = rest.chars().next().expect("a closed string");
        *rest = &rest[c.len_utf8()..];
        match c {
            '"' => return out,
            '\\' => {
                let escaped = rest.chars().next().expect("an escape");
                *rest = &rest[escaped.len_utf8()..];
                match escaped {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    '\r' | '\n' => *rest = rest.trim_start(),
                    'u' => {
                        let (code, after) = rest[1..].split_once('}').expect("a code");
                        let code = u32::from_str_radix(code, 16).expect("hex digits");
                        out.push(char::from_u32(code).expect("a character"));
                        *rest = after;
                    }
                    other => out.push(other),
                }
            }
            c => out.push(c),
        }
    }
}

/// Each text in brackets and about 40 % longer.
pub(crate) fn marked() -> HashMap<String, Entry> {
    let mark = |key: &str| {
        let text = super::english(key);
        let more = "é".repeat(text.chars().count() * 2 / 5);
        // Broken into words, as longer texts are.
        let more: Vec<String> = (more.chars().collect::<Vec<_>>().chunks(9))
            .map(|c| c.iter().collect())
            .collect();
        match more.is_empty() {
            true => format!("⟦{text}⟧"),
            false => format!("⟦{text} {}⟧", more.join(" ")),
        }
    };
    let entry = |(key, found): (String, Found)| {
        let text = mark(&key);
        let entry = match found.count {
            Some(_) => Entry::Forms(vec![text.clone(), text]),
            None => Entry::One(text),
        };
        (key, entry)
    };
    texts().into_iter().map(entry).collect()
}
