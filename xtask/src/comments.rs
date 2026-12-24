use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::error::XtaskError;

const SKIPPED_DIRECTORY_NAMES: [&str; 2] = ["target", ".git"];
const SKIPPED_PATHS: [&str; 6] = [
    "vendor",
    "dist/arch/src",
    "dist/arch/pkg",
    "dist/arch/lib32/src",
    "dist/arch/lib32/pkg",
    ".claude/worktrees",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Rust,
    Toml,
}

impl Language {
    fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "rs" | "wgsl" => Some(Self::Rust),
            "toml" => Some(Self::Toml),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub path: PathBuf,
    pub line: usize,
    pub text: String,
}

pub fn scan_tree(root: &Path) -> Result<Vec<Finding>, XtaskError> {
    let mut files = Vec::new();

    collect(root, Path::new(""), &mut files)?;

    let mut findings = Vec::new();

    for relative in files {
        findings.extend(scan_file(&root.join(&relative), &relative)?);
    }

    Ok(findings)
}

pub fn scan_files(files: &[PathBuf]) -> Result<Vec<Finding>, XtaskError> {
    let mut findings = Vec::new();

    for file in files {
        findings.extend(scan_file(file, file)?);
    }

    Ok(findings)
}

fn collect(root: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> Result<(), XtaskError> {
    let directory = root.join(relative);
    let entries = fs::read_dir(&directory).map_err(|source| XtaskError::ListDirectory {
        path: directory.clone(),
        source,
    })?;

    let mut children = Vec::new();

    for entry in entries {
        let entry = entry.map_err(|source| XtaskError::ListDirectory {
            path: directory.clone(),
            source,
        })?;
        let file_type = entry
            .file_type()
            .map_err(|source| XtaskError::ListDirectory {
                path: directory.clone(),
                source,
            })?;

        children.push((relative.join(entry.file_name()), file_type));
    }

    children.sort_by(|left, right| left.0.cmp(&right.0));

    for (child, file_type) in children {
        if file_type.is_dir() && !is_skipped(&child) {
            collect(root, &child, files)?;
        } else if file_type.is_file() && Language::of(&child).is_some() {
            files.push(child);
        }
    }

    Ok(())
}

fn is_skipped(relative: &Path) -> bool {
    let named_skip = relative
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| SKIPPED_DIRECTORY_NAMES.contains(&name));

    named_skip
        || SKIPPED_PATHS
            .iter()
            .any(|skipped| relative == Path::new(skipped))
}

fn scan_file(path: &Path, shown: &Path) -> Result<Vec<Finding>, XtaskError> {
    let Some(language) = Language::of(path) else {
        return Ok(Vec::new());
    };

    let bytes = fs::read(path).map_err(|source| XtaskError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let text = String::from_utf8_lossy(&bytes);

    Ok(comment_lines(&text, language)
        .into_iter()
        .map(|line| Finding {
            path: shown.to_path_buf(),
            line,
            text: text.lines().nth(line - 1).unwrap_or_default().to_owned(),
        })
        .collect())
}

pub fn comment_lines(text: &str, language: Language) -> Vec<usize> {
    let mut rust = RustState::Code;
    let mut toml = TomlState::Code;

    text.split_inclusive('\n')
        .enumerate()
        .filter(|(_, line)| match language {
            Language::Rust => rust_line_has_comment(line, &mut rust),
            Language::Toml => toml_line_has_comment(line, &mut toml),
        })
        .map(|(index, _)| index + 1)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RustState {
    Code,
    Str,
    Raw { hashes: usize },
}

fn rust_line_has_comment(line: &str, state: &mut RustState) -> bool {
    let mut rest = line;

    while !rest.is_empty() {
        match *state {
            RustState::Raw { hashes } => {
                let closing = format!("\"{}", "#".repeat(hashes));
                let Some(end) = rest.find(&closing) else {
                    return false;
                };

                rest = &rest[end + closing.len()..];
                *state = RustState::Code;
            }

            RustState::Str => {
                if let Some(escaped) = rest.strip_prefix('\\') {
                    rest = skip_char(escaped);
                } else if let Some(tail) = rest.strip_prefix('"') {
                    rest = tail;
                    *state = RustState::Code;
                } else {
                    rest = skip_char(rest);
                }
            }

            RustState::Code => {
                if let Some((hashes, tail)) = raw_string_start(rest) {
                    rest = tail;
                    *state = RustState::Raw { hashes };
                } else if let Some(tail) = rest.strip_prefix('"') {
                    rest = tail;
                    *state = RustState::Str;
                } else if let Some(tail) = char_literal_end(rest) {
                    rest = tail;
                } else if rest.starts_with("//") || rest.starts_with("/*") {
                    return true;
                } else {
                    rest = skip_char(rest);
                }
            }
        }
    }

    false
}

fn skip_char(text: &str) -> &str {
    let mut chars = text.chars();

    chars.next();
    chars.as_str()
}

fn raw_string_start(text: &str) -> Option<(usize, &str)> {
    let after_r = text.strip_prefix('r')?;
    let hashes = after_r.len() - after_r.trim_start_matches('#').len();

    let tail = after_r[hashes..].strip_prefix('"')?;
    Some((hashes, tail))
}

fn char_literal_end(text: &str) -> Option<&str> {
    let body = text.strip_prefix('\'')?;

    let after = if let Some(escaped) = body.strip_prefix('\\') {
        if let Some(unicode) = escaped.strip_prefix("u{") {
            &unicode[unicode.find('}')? + 1..]
        } else {
            let mut chars = escaped.chars();

            if chars.next()? == '\n' {
                return None;
            }
            chars.as_str()
        }
    } else {
        let mut chars = body.chars();

        if matches!(chars.next()?, '\'' | '\\') {
            return None;
        }
        chars.as_str()
    };

    after.strip_prefix('\'')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TomlState {
    Code,
    Basic,
    Literal,
    MultiBasic,
    MultiLiteral,
}

fn toml_line_has_comment(line: &str, state: &mut TomlState) -> bool {
    const TRIPLE_BASIC: &[u8] = b"\"\"\"";
    const TRIPLE_LITERAL: &[u8] = b"'''";

    let bytes = line.as_bytes();
    let mut index = 0;

    while index < bytes.len() {
        let rest = &bytes[index..];
        let byte = rest[0];

        match *state {
            TomlState::Basic => match byte {
                b'\\' => index += 1,
                b'"' => *state = TomlState::Code,
                _ => {}
            },

            TomlState::Literal => {
                if byte == b'\'' {
                    *state = TomlState::Code;
                }
            }

            TomlState::MultiBasic => {
                if byte == b'\\' {
                    index += 1;
                } else if rest.starts_with(TRIPLE_BASIC) {
                    *state = TomlState::Code;
                    index += 2;
                }
            }

            TomlState::MultiLiteral => {
                if rest.starts_with(TRIPLE_LITERAL) {
                    *state = TomlState::Code;
                    index += 2;
                }
            }

            TomlState::Code => {
                if rest.starts_with(TRIPLE_BASIC) {
                    *state = TomlState::MultiBasic;
                    index += 2;
                } else if rest.starts_with(TRIPLE_LITERAL) {
                    *state = TomlState::MultiLiteral;
                    index += 2;
                } else if byte == b'"' {
                    *state = TomlState::Basic;
                } else if byte == b'\'' {
                    *state = TomlState::Literal;
                } else if byte == b'#' {
                    return true;
                }
            }
        }

        index += 1;
    }

    if matches!(*state, TomlState::Basic | TomlState::Literal) {
        *state = TomlState::Code;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust(text: &str) -> Vec<usize> {
        comment_lines(text, Language::Rust)
    }

    fn toml(text: &str) -> Vec<usize> {
        comment_lines(text, Language::Toml)
    }

    #[test]
    fn rust_comments_are_found_on_their_lines() {
        let source = "fn a() {}\n// line\nlet b = 1; /* block */\n/// doc\n//! inner\n";

        assert_eq!(rust(source), [2, 3, 4, 5]);
    }

    #[test]
    fn rust_strings_hide_comment_markers() {
        let sources = [
            "let url = \"https://example.org\";\n",
            "let escaped = \"a \\\" // b\";\n",
            "let quote = '\"'; let s = \"//\";\n",
            "let byte = b'\"'; let s = b\"/*\";\n",
            "let c = '\\u{1F600}'; let s = \"//\";\n",
            "fn f<'a>(x: &'a str) {}\n",
        ];

        for source in sources {
            assert_eq!(rust(source), Vec::<usize>::new(), "{source}");
        }
    }

    #[test]
    fn rust_strings_span_lines() {
        let source = "let s = \"first\n// still the string\nend\"; // after\n";

        assert_eq!(rust(source), [3]);
    }

    #[test]
    fn rust_raw_strings_end_at_their_own_hashes() {
        let source = "let s = r#\"a \"// b\"\n// inside\n\"#; // after\nlet t = r\"//\";\n";

        assert_eq!(rust(source), [3]);
    }

    #[test]
    fn toml_comments_are_found_outside_strings() {
        let source = "a = 1 # trailing\nb = \"#not\"\nc = '#not'\n# whole line\n";

        assert_eq!(toml(source), [1, 4]);
    }

    #[test]
    fn toml_multiline_strings_hide_comment_markers() {
        let source = "a = \"\"\"\n# text\n\"\"\"\nb = '''\n# text\n''' # after\n";

        assert_eq!(toml(source), [6]);
    }

    #[test]
    fn language_follows_the_extension() {
        assert_eq!(Language::of(Path::new("a.rs")), Some(Language::Rust));
        assert_eq!(Language::of(Path::new("a.wgsl")), Some(Language::Rust));
        assert_eq!(Language::of(Path::new("Cargo.toml")), Some(Language::Toml));
        assert_eq!(Language::of(Path::new("README.md")), None);
    }

    #[test]
    fn skipped_directories_are_named_or_rooted() {
        assert!(is_skipped(Path::new("target")));
        assert!(is_skipped(Path::new("fuzz/target")));
        assert!(is_skipped(Path::new("vendor")));
        assert!(is_skipped(Path::new("dist/arch/src")));
        assert!(is_skipped(Path::new("dist/arch/lib32/src")));
        assert!(!is_skipped(Path::new("crates/vendor")));
        assert!(!is_skipped(Path::new("crates/rusplay-core")));
    }
}
