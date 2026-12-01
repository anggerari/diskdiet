//! Git worktrees and branches you're done with: their branch is already in
//! the default branch and nothing in them is uncommitted. Never selected
//! for you; branches go through `git branch -d`, which refuses unmerged work.

use std::path::{Path, PathBuf};

use rayon::prelude::*;
use walkdir::WalkDir;

use crate::extras::{pretty, Action, Extra, Group};
use crate::git::{default_branch, git, git_ok};
use crate::util::dir_size;

/// Repositories (folders with a `.git` folder) under `roots`.
pub fn repos(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in roots {
        let mut it = WalkDir::new(root)
            .follow_links(false)
            .max_depth(5)
            .into_iter();
        while let Some(Ok(e)) = it.next() {
            if !e.file_type().is_dir() {
                continue;
            }
            if e.path().join(".git").is_dir() {
                out.push(e.path().to_path_buf());
                it.skip_current_dir();
                continue;
            }
            let n = e.file_name().to_string_lossy();
            if e.depth() > 0 && (n.starts_with('.') || crate::targets::is_artifact_name(&n)) {
                it.skip_current_dir();
            }
        }
    }
    out
}

#[derive(Debug, PartialEq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: Option<String>,
}

/// Linked worktrees from `git worktree list --porcelain` (the main one is
/// left out).
pub fn parse_worktrees(text: &str) -> Vec<Worktree> {
    text.split("\n\n")
        .skip(1)
        .filter_map(|block| {
            let mut path = None;
            let mut branch = None;
            for l in block.lines() {
                if let Some(p) = l.strip_prefix("worktree ") {
                    path = Some(PathBuf::from(p));
                } else if let Some(b) = l.strip_prefix("branch refs/heads/") {
                    branch = Some(b.to_string());
                }
            }
            Some(Worktree {
                path: path?,
                branch,
            })
        })
        .collect()
}

fn clean(dir: &Path) -> bool {
    git(dir, &["status", "--porcelain"]).is_some_and(|s| s.is_empty())
}

fn repo_rows(repo: &Path, home: &Path) -> Vec<Extra> {
    let Some(def) = default_branch(repo) else {
        return Vec::new();
    };
    let def_short = def.trim_start_matches("origin/").to_string();
    let list = git(repo, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    let worktrees = parse_worktrees(&list);
    let mut out = Vec::new();
    for w in &worktrees {
        if !w.path.is_dir() || w.branch.as_deref() == Some(def_short.as_str()) {
            continue;
        }
        let merged = git_ok(&w.path, &["merge-base", "--is-ancestor", "HEAD", &def]);
        if !merged || !clean(&w.path) {
            continue;
        }
        let b = w.branch.clone().unwrap_or_else(|| "detached".into());
        let mut r = Extra::row(
            Group::Git,
            "Git",
            format!("Worktree '{b}' (merged)"),
            pretty(&w.path, home),
            Action::Command {
                program: "git".into(),
                args: vec![
                    "worktree".into(),
                    "remove".into(),
                    w.path.display().to_string(),
                ],
                cwd: Some(repo.to_path_buf()),
            },
        );
        r.size = dir_size(&w.path);
        r.reveal = Some(w.path.clone());
        r.warn = Some("branch already merged, nothing uncommitted".into());
        out.push(r);
    }

    // Branches already merged that no worktree has checked out.
    let current = git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let used: Vec<&str> = worktrees
        .iter()
        .filter_map(|w| w.branch.as_deref())
        .collect();
    let merged: Vec<String> = git(
        repo,
        &["branch", "--merged", &def, "--format=%(refname:short)"],
    )
    .unwrap_or_default()
    .lines()
    .map(str::trim)
    .filter(|b| {
        !b.is_empty()
            && *b != def_short
            && *b != current
            && !used.contains(b)
            && !["main", "master", "develop", "dev"].contains(b)
    })
    .map(String::from)
    .collect();
    if !merged.is_empty() {
        let mut args = vec!["branch".to_string(), "-d".to_string()];
        args.extend(merged.iter().cloned());
        let mut r = Extra::row(
            Group::Git,
            "Git",
            format!("Merged branches ({})", merged.len()),
            format!("{} · {}", pretty(repo, home), merged.join(", ")),
            Action::Command {
                program: "git".into(),
                args,
                cwd: Some(repo.to_path_buf()),
            },
        );
        r.reveal = Some(repo.to_path_buf());
        r.warn = Some("tidies the repo; frees almost no space".into());
        out.push(r);
    }
    out
}

pub fn find(roots: &[PathBuf], home: &Path) -> Vec<Extra> {
    if !crate::util::has_command("git") {
        return Vec::new();
    }
    repos(roots)
        .par_iter()
        .flat_map_iter(|r| repo_rows(r, home))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    #[test]
    fn worktree_list() {
        let t = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\n\
                 worktree /r-wt\nHEAD def\nbranch refs/heads/feat/x\n\n\
                 worktree /r-det\nHEAD 123\ndetached\n";
        let w = parse_worktrees(t);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].branch.as_deref(), Some("feat/x"));
        assert_eq!(w[1].branch, None);
    }

    fn run(dir: &Path, args: &[&str]) {
        assert!(Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success());
    }

    #[test]
    fn offers_merged_only() {
        if !crate::util::has_command("git") {
            return;
        }
        let base = std::env::temp_dir().join(format!("diskdiet-gitclean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("code/repo");
        fs::create_dir_all(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        run(&repo, &["config", "user.email", "t@example.com"]);
        run(&repo, &["config", "user.name", "t"]);
        run(&repo, &["config", "commit.gpgsign", "false"]);
        fs::write(repo.join("a"), "a").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-q", "-m", "init"]);
        run(&repo, &["branch", "done"]);
        run(&repo, &["branch", "wip"]);
        run(&repo, &["worktree", "add", "-q", "../wt-done", "done"]);
        run(&repo, &["worktree", "add", "-q", "../wt-wip", "wip"]);
        // Unmerged work in wip.
        let wip = base.join("code/wt-wip");
        fs::write(wip.join("b"), "b").unwrap();
        run(&wip, &["add", "."]);
        run(&wip, &["commit", "-q", "-m", "wip"]);
        run(&repo, &["branch", "old"]);

        let rows = find(&[base.join("code")], &base);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"Worktree 'done' (merged)"), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("wip")));
        let branches = rows
            .iter()
            .find(|r| r.name.starts_with("Merged branches"))
            .unwrap();
        assert!(branches.detail.contains("old"));
        assert!(!branches.detail.contains("wip") && !branches.detail.contains("done"));
        assert!(rows.iter().all(|r| !r.selected && !r.auto));
        fs::remove_dir_all(base).unwrap();
    }
}
