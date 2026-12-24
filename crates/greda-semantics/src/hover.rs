//! What the language server says about a symbol where it is defined: its resolved
//! parameter and return types (`greda_read`'s `types` section).

use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use lsp_types::{HoverContents, MarkedString, Position};

use crate::LspPool;

/// Generous: the first request waits for the server to index the workspace.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Servers stay warm between calls; the pool stops idle ones.
static POOL: LazyLock<LspPool> = LazyLock::new(LspPool::new);

/// Hover text for `name`, defined at or just after 1-based `start_line` of
/// `file`. `None` without a language server for the file (PHP only today).
pub fn symbol_types(root: &Path, file: &str, start_line: u32, name: &str) -> Option<String> {
    if !file.ends_with(".php") {
        return None;
    }
    let path = greda_core::registry::file_in_repo(root, file)?;
    let source = std::fs::read_to_string(&path).ok()?;
    let position = locate(&source, start_line, name)?;
    let mut server = POOL.checkout(root)?;
    let client = server.client_mut();
    client.wait_indexed(TIMEOUT);
    let text = match client.hover(&path, position, TIMEOUT)?.contents {
        HoverContents::Markup(m) => m.value,
        HoverContents::Scalar(s) => marked(s),
        HoverContents::Array(parts) => parts.into_iter().map(marked).collect::<Vec<_>>().join("\n"),
    };
    (!text.trim().is_empty()).then_some(text)
}

fn marked(s: MarkedString) -> String {
    match s {
        MarkedString::String(s) => s,
        MarkedString::LanguageString(l) => l.value,
    }
}

/// Cursor position of the first whole-word `name` from `start_line` on. A
/// definition may start with attributes, so the name can be a few lines down.
fn locate(source: &str, start_line: u32, name: &str) -> Option<Position> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let first = start_line.saturating_sub(1) as usize;
    for (i, line) in source.lines().enumerate().skip(first).take(20) {
        for (at, _) in line.match_indices(name) {
            let before = line[..at].chars().next_back();
            let after = line[at + name.len()..].chars().next();
            if !before.is_some_and(word) && !after.is_some_and(word) {
                let column = line[..at].encode_utf16().count();
                return Some(Position::new(i as u32, column as u32));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_name_past_attributes_and_similar_words() {
        let src = "<?php\n#[Runs]\nfunction run_all() {}\n/* ю */ function run() {}";
        assert_eq!(locate(src, 2, "run"), Some(Position::new(3, 17)));
        assert_eq!(locate(src, 2, "absent"), None);
    }
}
