//! `greda symbol-info <qname>` — the Inspector's two git-history signals
//! (docs/ux-design.md): **blame** (last touched: who, when, which commit) and
//! **co-change partners** (`FILE_CHANGES_WITH` — "this file changes with these
//! N files X% of the time").
//!
//! Both signals are read by shelling `git` (std::process), not `gix` (the
//! convention used by [`greda_core::blast`]): `git blame --porcelain` and
//! `git log --name-only` are simple, well-specified text formats, and shelling
//! out to the user's own `git` sidesteps re-implementing blame line-attribution
//! and relative-date formatting (`--format=%cr`) in `gix`, which has no blame
//! API. `null`/`[]` on any failure (not a git repo, untracked file, no history)
//! — this is a best-effort UI signal, not a correctness-critical path.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use greda_core::graph::Store;
use rusqlite::OptionalExtension;
use serde::Serialize;
use serde_json::json;

/// Directory names whose files are excluded from co-change grouping — vendored
/// / generated trees pollute "changes together" with mass-touch commits
/// (a `composer update` co-changes `file` with a thousand vendor files).
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "vendor", "target", ".greda"];

#[derive(Debug, Clone, Serialize)]
struct BlameInfo {
    author: String,
    date: String,
    relative: String,
    commit: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct CochangePartner {
    file: String,
    together: usize,
    pct: u32,
}

/// `greda symbol-info <qname> --repo <root> --project <name> | --db <db> [--json]`.
/// Locates the symbol's defining file + line range from the graph, then shells
/// `git` inside `root` for blame + co-change. `root` is the repo checkout the
/// git commands run in (required — `--db` alone has no working tree to blame).
pub fn run(db: &Path, root: &Path, symbol: &str, as_json: bool) -> Result<()> {
    let store = Store::open(db).with_context(|| format!("open {}", db.display()))?;
    let local = greda_core::trace::local_name(symbol);
    // Exact qname first; a bare/ambiguous local name (e.g. `mount`) falls back to
    // a `%::<local>` suffix match ONLY when no exact hit exists — an OR'd single
    // query would let an unrelated same-named symbol with a lower row id win.
    let located: Option<(String, String, i64, i64)> = store
        .conn()
        .query_row(
            "SELECT qname, file, start_line, end_line FROM nodes
              WHERE qname = ?1 AND file != '' ORDER BY id LIMIT 1",
            rusqlite::params![symbol],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .context("locate symbol (exact)")?;
    let located = match located {
        Some(row) => Some(row),
        None => store
            .conn()
            .query_row(
                "SELECT qname, file, start_line, end_line FROM nodes
                  WHERE qname LIKE '%::' || ?1 AND file != '' ORDER BY id LIMIT 1",
                rusqlite::params![local],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .context("locate symbol (suffix)")?,
    };

    let Some((qname, file, start_line, end_line)) = located else {
        anyhow::bail!("symbol `{symbol}` not found in {}", db.display());
    };

    let blame = git_blame(root, &file, start_line, end_line);
    let cochange = git_cochange(root, &file);

    if as_json {
        let out = json!({
            "qname": qname,
            "file": file,
            "blame": blame,
            "cochange": cochange,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!("{qname}");
    println!("  file: {file}");
    match &blame {
        Some(b) => println!(
            "  blame: {} — {} ({}, {})",
            b.author, b.relative, b.date, b.commit
        ),
        None => println!("  blame: (none — not tracked, or blame failed)"),
    }
    println!("  co-change ({}):", cochange.len());
    for p in &cochange {
        println!("    {} — {} together ({}%)", p.file, p.together, p.pct);
    }
    Ok(())
}

/// `git blame -L <start>,<end> --porcelain -- <file>`, parsed for the MOST
/// RECENT commit touching the range (max `author-time` among distinct commits
/// seen). `None` if `root` isn't a git repo, `file` is untracked, every touching
/// line is uncommitted (all-zero sha), or the command fails.
fn git_blame(root: &Path, file: &str, start_line: i64, end_line: i64) -> Option<BlameInfo> {
    let range = format!("{start_line},{end_line}");
    let out = Command::new("git")
        .args(["blame", "-L", &range, "--porcelain", "--", file])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);

    // Porcelain repeats a commit's full metadata (author/author-time/...) only
    // the FIRST time that commit is seen in the output; later lines for the same
    // commit are just the header + a tab-indented content line. So `block_time`
    // resets to None at every header and is only recorded into `commits` on a
    // content line if this block actually carried metadata — never reused from
    // a stale prior block that happened to belong to a different commit.
    let mut commits: HashMap<String, i64> = HashMap::new();
    let mut cur_sha: Option<String> = None;
    let mut block_time: Option<i64> = None;
    for line in text.lines() {
        if let Some(sha) = blame_header_sha(line) {
            cur_sha = Some(sha.to_string());
            block_time = None;
            continue;
        }
        if let Some(rest) = line.strip_prefix("author-time ") {
            block_time = rest.trim().parse().ok();
        } else if line.starts_with('\t')
            && let (Some(sha), Some(t)) = (&cur_sha, block_time)
        {
            commits.entry(sha.clone()).or_insert(t);
        }
    }

    let (winner, _) = commits
        .into_iter()
        .filter(|(sha, _)| !sha.chars().all(|c| c == '0')) // uncommitted lines
        .max_by_key(|&(_, t)| t)?;

    let log_out = Command::new("git")
        .args([
            "log",
            "-1",
            "--format=%an\x1f%ad\x1f%cr\x1f%h",
            "--date=short",
            &winner,
        ])
        .current_dir(root)
        .output()
        .ok()?;
    if !log_out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&log_out.stdout);
    let mut parts = text.trim_end().splitn(4, '\u{1f}');
    Some(BlameInfo {
        author: parts.next()?.to_string(),
        date: parts.next()?.to_string(),
        relative: parts.next()?.to_string(),
        commit: parts.next()?.to_string(),
    })
}

/// A blame `--porcelain` header line is `<40-hex-sha> <orig-line> <final-line>
/// [<num-lines>]`; returns the sha, or `None` for a metadata/content line.
fn blame_header_sha(line: &str) -> Option<&str> {
    let mut it = line.split_whitespace();
    let sha = it.next()?;
    if sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit()) {
        let orig_line_ok = it
            .next()
            .is_some_and(|n| n.bytes().all(|c| c.is_ascii_digit()));
        if orig_line_ok {
            return Some(sha);
        }
    }
    None
}

/// `git log --name-only --format=%H --no-merges -n 500`, grouped into
/// commit -> files, then [`cochange_partners`] over `file`. The `-n 500` bound
/// caps cost on large histories — a heuristic recency window, not the full log.
fn git_cochange(root: &Path, file: &str) -> Vec<CochangePartner> {
    let out = Command::new("git")
        .args([
            "log",
            "--name-only",
            "--format=%H",
            "--no-merges",
            "-n",
            "500",
        ])
        .current_dir(root)
        .output();
    let Ok(out) = out else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let commits = parse_commit_files(&text);
    cochange_partners(&commits, file)
}

/// Parse `git log --name-only --format=%H` output into one file list per
/// commit, in commit order. Vendor/generated paths are dropped at parse time
/// (never counted as co-change partners, never inflate `base`... except when
/// the symbol's own file is itself vendored, which callers won't ask about).
fn parse_commit_files(text: &str) -> Vec<Vec<String>> {
    let mut commits = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.len() == 40 && line.bytes().all(|c| c.is_ascii_hexdigit()) {
            if !cur.is_empty() {
                commits.push(std::mem::take(&mut cur));
            }
        } else if !line.trim().is_empty() && !is_skipped_path(line) {
            cur.push(line.to_string());
        }
    }
    if !cur.is_empty() {
        commits.push(cur);
    }
    commits
}

fn is_skipped_path(path: &str) -> bool {
    path.split('/').any(|seg| SKIP_DIRS.contains(&seg))
}

/// Pure aggregation: for `file`, `base` = commits that touch it, `together` per
/// other file = commits that touch both. Top ~5 partners by `together` (ties
/// broken by file name for a stable order), `pct = round(together/base*100)`.
/// Empty when `base < 2` — one data point isn't a pattern.
fn cochange_partners(commits: &[Vec<String>], file: &str) -> Vec<CochangePartner> {
    let mut base = 0usize;
    let mut together: HashMap<&str, usize> = HashMap::new();
    for commit_files in commits {
        if !commit_files.iter().any(|f| f == file) {
            continue;
        }
        base += 1;
        for f in commit_files {
            if f != file {
                *together.entry(f.as_str()).or_insert(0) += 1;
            }
        }
    }
    if base < 2 {
        return Vec::new();
    }
    let mut partners: Vec<CochangePartner> = together
        .into_iter()
        .map(|(f, n)| CochangePartner {
            file: f.to_string(),
            together: n,
            pct: ((n as f64 / base as f64) * 100.0).round() as u32,
        })
        .collect();
    partners.sort_by(|a, b| {
        b.together
            .cmp(&a.together)
            .then_with(|| a.file.cmp(&b.file))
    });
    partners.truncate(5);
    partners
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commits(pairs: &[&[&str]]) -> Vec<Vec<String>> {
        pairs
            .iter()
            .map(|files| files.iter().map(|s| s.to_string()).collect())
            .collect()
    }

    #[test]
    fn empty_below_two_base_commits() {
        let c = commits(&[&["app/Foo.php", "app/Bar.php"]]);
        assert_eq!(cochange_partners(&c, "app/Foo.php"), Vec::new());
    }

    #[test]
    fn ranks_by_together_count_and_computes_pct() {
        // Foo.php touched in 4 commits: with Bar.php x4, Baz.php x2, Qux.php x1.
        let c = commits(&[
            &["app/Foo.php", "app/Bar.php"],
            &["app/Foo.php", "app/Bar.php", "app/Baz.php"],
            &["app/Foo.php", "app/Bar.php", "app/Baz.php"],
            &["app/Foo.php", "app/Bar.php", "app/Qux.php"],
            &["app/Unrelated.php"],
        ]);
        let got = cochange_partners(&c, "app/Foo.php");
        assert_eq!(
            got,
            vec![
                CochangePartner {
                    file: "app/Bar.php".into(),
                    together: 4,
                    pct: 100
                },
                CochangePartner {
                    file: "app/Baz.php".into(),
                    together: 2,
                    pct: 50
                },
                CochangePartner {
                    file: "app/Qux.php".into(),
                    together: 1,
                    pct: 25
                },
            ]
        );
    }

    #[test]
    fn truncates_to_top_five_and_breaks_ties_by_name() {
        let c = commits(&[
            &["f.php", "a.php", "b.php", "c.php", "d.php", "e.php"],
            &["f.php", "a.php", "b.php", "c.php", "d.php", "e.php"],
        ]);
        let got = cochange_partners(&c, "f.php");
        assert_eq!(got.len(), 5);
        let names: Vec<&str> = got.iter().map(|p| p.file.as_str()).collect();
        assert_eq!(names, vec!["a.php", "b.php", "c.php", "d.php", "e.php"]);
    }

    #[test]
    fn skips_vendor_and_generated_paths() {
        let text = "\
deadbeefdeadbeefdeadbeefdeadbeefdeadbeef
app/Foo.php
vendor/pkg/File.php
node_modules/x/y.js
app/Bar.php
";
        let parsed = parse_commit_files(text);
        assert_eq!(
            parsed,
            vec![vec!["app/Foo.php".to_string(), "app/Bar.php".to_string()]]
        );
    }

    #[test]
    fn blame_header_sha_matches_only_header_lines() {
        assert_eq!(
            blame_header_sha("a1b2c3d4a1b2c3d4a1b2c3d4a1b2c3d4a1b2c3d4 12 12 3"),
            Some("a1b2c3d4a1b2c3d4a1b2c3d4a1b2c3d4a1b2c3d4")
        );
        assert_eq!(blame_header_sha("author Jane Doe"), None);
        assert_eq!(blame_header_sha("\tfoo();"), None);
    }
}
