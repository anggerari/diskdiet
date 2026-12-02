//! Archive a project you're done with: `<name>.tar.zst` next to it (or in
//! `archive_dir`), without the build output a clean would remove anyway.
//!
//! The archive is read back and compared (file count and total size) before
//! the original is removed. A project with uncommitted git changes is refused.
//! Symlinks are stored as links, never followed.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use walkdir::WalkDir;

use crate::config::CustomRule;

/// What went into an archive.
#[derive(Debug, Clone, PartialEq)]
pub struct Packed {
    pub archive: PathBuf,
    /// Regular files and symlinks.
    pub files: u64,
    /// Total size of the regular files.
    pub bytes: u64,
}

/// `<dir>/<name>.tar.zst`.
pub fn archive_path(project: &Path, out_dir: Option<&Path>) -> Option<PathBuf> {
    let name = project.file_name()?.to_string_lossy().into_owned();
    let dir = out_dir.or(project.parent())?;
    Some(dir.join(format!("{name}.tar.zst")))
}

/// Uncommitted changes inside `project` (nothing when it isn't in git).
pub fn dirty(project: &Path) -> bool {
    crate::git::git(project, &["status", "--porcelain", "--", "."]).is_some_and(|s| !s.is_empty())
}

/// Write the archive. Build output (`node_modules`, `target`, ... next to
/// their build file) is left out. Fails if the archive already exists.
pub fn pack(project: &Path, archive: &Path, custom: &[CustomRule]) -> Result<Packed> {
    let meta = fs::symlink_metadata(project).with_context(|| project.display().to_string())?;
    if !meta.is_dir() {
        bail!("{} is not a folder", project.display());
    }
    if dirty(project) {
        bail!(
            "{} has uncommitted git changes; commit or stash them first",
            project.display()
        );
    }
    if archive.exists() {
        bail!("{} already exists", archive.display());
    }
    if archive.starts_with(project) {
        bail!("the archive can't go inside the project itself");
    }
    let top = PathBuf::from(project.file_name().context("project has no name")?);
    let res = (|| -> Result<Packed> {
        let f = File::create_new(archive).with_context(|| archive.display().to_string())?;
        let mut tar = tar::Builder::new(zstd::Encoder::new(f, 3)?);
        tar.follow_symlinks(false);
        let (mut files, mut bytes) = (0u64, 0u64);
        let mut it = WalkDir::new(project).follow_links(false).into_iter();
        while let Some(e) = it.next() {
            let e = e?;
            let rel = e.path().strip_prefix(project)?;
            let ft = e.file_type();
            if ft.is_dir() && e.depth() > 0 {
                let name = e.file_name().to_string_lossy();
                if let Some(parent) = e.path().parent() {
                    if crate::scan::match_rule(&name, parent, custom).is_some() {
                        it.skip_current_dir();
                        continue;
                    }
                }
            }
            let name = top.join(rel);
            if !(ft.is_dir() || ft.is_file() || ft.is_symlink()) {
                continue; // sockets, pipes
            }
            if ft.is_dir() {
                tar.append_dir(&name, e.path())?;
            } else {
                tar.append_path_with_name(e.path(), &name)?;
                files += 1;
                if ft.is_file() {
                    bytes += e.metadata()?.len();
                }
            }
        }
        tar.into_inner()?.finish()?.sync_all()?;
        Ok(Packed {
            archive: archive.to_path_buf(),
            files,
            bytes,
        })
    })();
    if res.is_err() {
        let _ = fs::remove_file(archive);
    }
    res
}

/// Read the whole archive back: (files, bytes), counted like `pack`.
pub fn read_back(archive: &Path) -> Result<(u64, u64)> {
    let mut a = tar::Archive::new(zstd::Decoder::new(File::open(archive)?)?);
    let (mut files, mut bytes) = (0u64, 0u64);
    for e in a.entries()? {
        let mut e = e?;
        let t = e.header().entry_type();
        if t.is_dir() {
            continue;
        }
        files += 1;
        if t.is_file() {
            bytes += io::copy(&mut e, &mut io::sink())?;
        }
    }
    Ok((files, bytes))
}

/// The archive holds exactly what `pack` put in.
pub fn verify(p: &Packed) -> Result<()> {
    let (files, bytes) =
        read_back(&p.archive).with_context(|| format!("reading back {}", p.archive.display()))?;
    if (files, bytes) != (p.files, p.bytes) {
        bail!(
            "{} doesn't match the project ({files} files / {bytes} bytes instead of {} / {})",
            p.archive.display(),
            p.files,
            p.bytes
        );
    }
    Ok(())
}

/// Pack, verify, then remove the original. Nothing is removed unless the
/// archive checks out; a bad archive is deleted again.
pub fn archive(project: &Path, out_dir: Option<&Path>, custom: &[CustomRule]) -> Result<Packed> {
    let dest = archive_path(project, out_dir).context("can't name the archive")?;
    let packed = pack(project, &dest, custom)?;
    if let Err(e) = verify(&packed) {
        let _ = fs::remove_file(&dest);
        return Err(e);
    }
    fs::remove_dir_all(project).with_context(|| format!("removing {}", project.display()))?;
    Ok(packed)
}

/// The folder an archive unpacks to inside `dest`.
pub fn unpacked_name(archive: &Path) -> Option<String> {
    let n = archive.file_name()?.to_string_lossy();
    n.strip_suffix(".tar.zst").map(String::from)
}

/// Unpack into `dest` (the folder that will hold the project), then delete
/// the archive. Refuses when the project folder already exists there.
pub fn unpack(archive: &Path, dest: &Path) -> Result<PathBuf> {
    let name = unpacked_name(archive).context("not a .tar.zst file")?;
    let target = dest.join(&name);
    if target.exists() {
        bail!("{} already exists", target.display());
    }
    // Read it first so a broken archive changes nothing.
    read_back(archive).with_context(|| format!("reading {}", archive.display()))?;
    fs::create_dir_all(dest)?;
    let mut a = tar::Archive::new(zstd::Decoder::new(File::open(archive)?)?);
    a.set_preserve_mtime(true);
    a.unpack(dest)
        .with_context(|| format!("unpacking {}", archive.display()))?;
    fs::remove_file(archive)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("diskdiet-archive-{n}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn round_trip_skips_build_output() {
        let d = tmp("rt");
        let p = d.join("app");
        fs::create_dir_all(p.join("src")).unwrap();
        fs::create_dir_all(p.join("node_modules/x")).unwrap();
        fs::write(p.join("package.json"), "{}").unwrap();
        fs::write(p.join("src/a.js"), vec![1u8; 3000]).unwrap();
        fs::write(p.join("node_modules/x/big.js"), vec![1u8; 9000]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/nonexistent", p.join("link")).unwrap();
        let packed = archive(&p, None, &[]).unwrap();
        assert!(!p.exists());
        assert_eq!(packed.bytes, 3002);
        let back = unpack(&packed.archive, &d).unwrap();
        assert_eq!(back, p);
        assert!(!packed.archive.exists());
        assert_eq!(fs::read(p.join("src/a.js")).unwrap().len(), 3000);
        assert!(!p.join("node_modules").exists());
        #[cfg(unix)]
        assert!(p.join("link").is_symlink());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn unpack_refuses_to_overwrite() {
        let d = tmp("ow");
        let p = d.join("app");
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("f"), "x").unwrap();
        let packed = archive(&p, None, &[]).unwrap();
        fs::create_dir_all(&p).unwrap();
        assert!(unpack(&packed.archive, &d).is_err());
        assert!(packed.archive.exists());
        fs::remove_dir_all(d).unwrap();
    }
}
