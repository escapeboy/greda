//! Corpus fetcher — clones the pinned public corpora of benchmark-corpus.md into
//! `$GREDA_CORPORA` and records each one's commit SHA in `bench/corpora.lock`.
//!
//! Corpora are public and fetched shallow. The lock file is committed; the
//! checkouts are gitignored. Pinning by SHA is what makes every published number
//! reproducible by a stranger (benchmark-corpus.md: "pinned by commit SHA").

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

/// Default shared corpora root when `$GREDA_CORPORA` is unset. Absolute and
/// shared, per the lane-F brief.
pub const DEFAULT_CORPORA_ROOT: &str = "/Users/katsarov/htdocs/greda-corpora";

/// A corpus in the registry.
#[derive(Debug, Clone, Copy)]
pub struct Corpus {
    /// Canonical slug, e.g. `laravel/framework`.
    pub name: &'static str,
    /// Local checkout directory name under the corpora root.
    pub dir: &'static str,
    /// Git remote to clone from.
    pub url: &'static str,
    /// Huge repos (linux, TypeScript) are fetched only when named explicitly —
    /// never by a bare `corpus fetch` (lane-F brief; benchmark-corpus.md §Cross).
    pub huge: bool,
}

/// The full corpus registry (benchmark-corpus.md — PHP + cross-language tables).
pub const REGISTRY: &[Corpus] = &[
    // PHP — the headline claim.
    Corpus {
        name: "laravel/framework",
        dir: "laravel-framework",
        url: "https://github.com/laravel/framework.git",
        huge: false,
    },
    Corpus {
        name: "firefly-iii/firefly-iii",
        dir: "firefly-iii",
        url: "https://github.com/firefly-iii/firefly-iii.git",
        huge: false,
    },
    Corpus {
        name: "monicahq/monica",
        dir: "monica",
        url: "https://github.com/monicahq/monica.git",
        huge: false,
    },
    Corpus {
        name: "CachetHQ/Cachet",
        dir: "cachet",
        url: "https://github.com/CachetHQ/Cachet.git",
        huge: false,
    },
    Corpus {
        name: "flarum/framework",
        dir: "flarum-framework",
        url: "https://github.com/flarum/framework.git",
        huge: false,
    },
    // Cross-language.
    Corpus {
        name: "django/django",
        dir: "django",
        url: "https://github.com/django/django.git",
        huge: false,
    },
    Corpus {
        name: "symfony/symfony",
        dir: "symfony",
        url: "https://github.com/symfony/symfony.git",
        huge: false,
    },
    Corpus {
        name: "golang/go",
        dir: "go",
        url: "https://github.com/golang/go.git",
        huge: false,
    },
    Corpus {
        name: "microsoft/TypeScript",
        dir: "TypeScript",
        url: "https://github.com/microsoft/TypeScript.git",
        huge: true,
    },
    Corpus {
        name: "torvalds/linux",
        dir: "linux",
        url: "https://github.com/torvalds/linux.git",
        huge: true,
    },
];

/// Resolve a user-supplied name (slug like `laravel/framework`, or the bare repo
/// name / dir alias like `laravel` / `laravel-framework`) to a registry entry.
pub fn resolve(name: &str) -> Option<&'static Corpus> {
    let n = name.trim();
    REGISTRY.iter().find(|c| {
        c.name.eq_ignore_ascii_case(n)
            || c.dir.eq_ignore_ascii_case(n)
            || c.name
                .rsplit('/')
                .next()
                .is_some_and(|r| r.eq_ignore_ascii_case(n))
    })
}

/// The corpora root: `$GREDA_CORPORA` or [`DEFAULT_CORPORA_ROOT`].
pub fn corpora_root() -> PathBuf {
    std::env::var_os("GREDA_CORPORA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CORPORA_ROOT))
}

/// One pinned corpus in the lock file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockEntry {
    pub name: String,
    pub url: String,
    pub sha: String,
    pub fetched_at_unix: u64,
}

/// The `bench/corpora.lock` document: corpora pinned by SHA, sorted by name.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Lock {
    pub corpora: Vec<LockEntry>,
}

impl Lock {
    /// Load the lock file, or an empty lock if it does not exist yet.
    pub fn load(path: &Path) -> anyhow::Result<Lock> {
        if !path.exists() {
            return Ok(Lock::default());
        }
        let text = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Insert or update an entry by name, keeping the list sorted.
    pub fn upsert(&mut self, entry: LockEntry) {
        match self.corpora.iter_mut().find(|e| e.name == entry.name) {
            Some(existing) => *existing = entry,
            None => self.corpora.push(entry),
        }
        self.corpora.sort_by(|a, b| a.name.cmp(&b.name));
    }

    /// Serialise (pretty JSON, trailing newline) to `path`.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        std::fs::write(path, text)?;
        Ok(())
    }

    /// Map of name → pinned SHA, for gate checks.
    pub fn shas(&self) -> BTreeMap<String, String> {
        self.corpora
            .iter()
            .map(|e| (e.name.clone(), e.sha.clone()))
            .collect()
    }
}

/// Shallow-clone `corpus` into the root if absent, then read back its HEAD SHA.
/// Idempotent: an existing checkout is reused (its current SHA is recorded).
pub fn fetch(corpus: &Corpus, root: &Path) -> anyhow::Result<String> {
    std::fs::create_dir_all(root)?;
    let dest = root.join(corpus.dir);
    if !dest.join(".git").exists() {
        let status = Command::new("git")
            .args(["clone", "--depth", "1", corpus.url])
            .arg(&dest)
            .status()?;
        if !status.success() {
            anyhow::bail!("git clone of {} failed", corpus.name);
        }
    }
    head_sha(&dest)
}

/// Read the HEAD commit SHA of a checkout.
pub fn head_sha(dir: &Path) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()?;
    if !out.status.success() {
        anyhow::bail!("git rev-parse failed in {}", dir.display());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_all_ten_named_corpora() {
        assert_eq!(REGISTRY.len(), 10);
    }

    #[test]
    fn only_linux_and_typescript_are_huge() {
        let huge: Vec<_> = REGISTRY.iter().filter(|c| c.huge).map(|c| c.name).collect();
        assert_eq!(huge, vec!["microsoft/TypeScript", "torvalds/linux"]);
    }

    #[test]
    fn resolve_accepts_slug_dir_and_bare_name() {
        assert_eq!(
            resolve("laravel/framework").unwrap().dir,
            "laravel-framework"
        );
        assert_eq!(
            resolve("laravel-framework").unwrap().name,
            "laravel/framework"
        );
        assert_eq!(resolve("django").unwrap().name, "django/django");
        assert!(resolve("nonexistent").is_none());
    }

    #[test]
    fn lock_upsert_is_sorted_and_idempotent() {
        let mut lock = Lock::default();
        lock.upsert(LockEntry {
            name: "z".into(),
            url: "u".into(),
            sha: "1".into(),
            fetched_at_unix: 0,
        });
        lock.upsert(LockEntry {
            name: "a".into(),
            url: "u".into(),
            sha: "2".into(),
            fetched_at_unix: 0,
        });
        lock.upsert(LockEntry {
            name: "a".into(),
            url: "u".into(),
            sha: "3".into(),
            fetched_at_unix: 5,
        });
        assert_eq!(lock.corpora.len(), 2);
        assert_eq!(lock.corpora[0].name, "a");
        assert_eq!(lock.corpora[0].sha, "3");
    }
}
