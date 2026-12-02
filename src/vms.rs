//! Virtual machines you haven't started in a while: Parallels and VirtualBox.
//! UTM and OrbStack keep their disks inside their sandboxes, which are never
//! read (macOS would ask for permission), so they only get a note on where to
//! look. Docker Desktop's disk file gets a note on how to shrink it.
//!
//! Nothing here is ever selected for you. VMs go to the Trash.

use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::docker::DiskFile;
use crate::extras::{name, newest_mtime, pretty, size_of, subdirs, Action, Extra, Group};
use crate::util::human_bytes;

const TRASH_NOTE: &str = "goes to the Trash: space is only freed once you empty the Trash";

fn vm_row(
    tool: &'static str,
    vm: &Path,
    process: &'static str,
    cutoff: SystemTime,
    home: &Path,
) -> Option<Extra> {
    let last = newest_mtime(vm);
    if last.is_some_and(|t| t > cutoff) {
        return None;
    }
    let n = name(vm);
    let mut r = Extra::row(
        Group::Vm,
        tool,
        n.trim_end_matches(".pvm").to_string(),
        pretty(vm, home),
        Action::Trash(vec![vm.to_path_buf()]),
    );
    r.size = size_of(vm);
    r.modified = last;
    r.reveal = Some(vm.to_path_buf());
    r.process = Some(process);
    r.warn = Some(TRASH_NOTE.into());
    r.detail = format!(
        "{} · {tool} lists it as missing until you remove it there",
        r.detail
    );
    Some(r)
}

fn note(tool: &'static str, name: &str, detail: String, cmd: String) -> Extra {
    let mut r = Extra::row(Group::Vm, tool, name.into(), detail, Action::Report(cmd));
    r.warn = Some("Disk Diet only shows this; the note says what to do".into());
    r
}

/// VMs not started for `days` days, plus notes for UTM and OrbStack.
pub fn find(home: &Path, days: u32) -> Vec<Extra> {
    let cutoff = SystemTime::now() - Duration::from_secs(u64::from(days) * 86_400);
    let mut out = Vec::new();
    for vm in subdirs(&home.join("Parallels")) {
        if vm.extension().is_some_and(|e| e == "pvm") {
            out.extend(vm_row("Parallels", &vm, "prl_client_app", cutoff, home));
        }
    }
    for vm in subdirs(&home.join("VirtualBox VMs")) {
        out.extend(vm_row("VirtualBox", &vm, "VirtualBoxVM", cutoff, home));
    }
    let apps = crate::apps::bundles(&crate::apps::app_dirs(home));
    let has_app = |n: &str| apps.iter().any(|a| name(a) == n);
    if has_app("UTM.app") {
        out.push(note(
            "UTM",
            "UTM virtual machines",
            "kept inside UTM's sandbox, which Disk Diet doesn't open".into(),
            "In UTM, right-click a VM → Show in Finder to see its size, or delete it there".into(),
        ));
    }
    if has_app("OrbStack.app") || home.join(".orbstack").is_dir() {
        out.push(note(
            "OrbStack",
            "OrbStack machines",
            "kept inside OrbStack's sandbox, which Disk Diet doesn't open".into(),
            "orbctl list, then orbctl delete <machine>; Docker data: OrbStack → Settings → Storage"
                .into(),
        ));
    }
    out
}

/// Docker Desktop's disk file holds more than Docker uses: what to do.
pub fn docker_row(d: &DiskFile, home: &Path) -> Extra {
    let steps = d.advice().join(" ");
    let mut r = note(
        "Docker Desktop",
        &format!(
            "Docker.raw: {} allocated, {} used",
            human_bytes(d.on_disk),
            human_bytes(d.used)
        ),
        pretty(&d.path, home),
        steps,
    );
    r.size = d.stuck();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn old_vms_only_never_selected() {
        let home = std::env::temp_dir().join(format!("diskdiet-vms-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let old = home.join("Parallels/Win.pvm");
        let new = home.join("VirtualBox VMs/Ubuntu");
        for d in [&old, &new] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("disk.hdd"), vec![1u8; 4096]).unwrap();
        }
        let t = SystemTime::now() - Duration::from_secs(100 * 86_400);
        fs::File::options()
            .write(true)
            .open(old.join("disk.hdd"))
            .unwrap()
            .set_modified(t)
            .unwrap();
        let f = fs::File::open(&old).unwrap();
        f.set_modified(t).unwrap();
        // UTM / OrbStack notes depend on what's installed here.
        let rows: Vec<Extra> = find(&home, 30)
            .into_iter()
            .filter(|r| !r.report_only())
            .collect();
        assert_eq!(
            rows.len(),
            1,
            "{:?}",
            rows.iter().map(|r| &r.name).collect::<Vec<_>>()
        );
        assert_eq!(rows[0].name, "Win");
        assert!(!rows[0].selected && !rows[0].auto);
        assert!(matches!(rows[0].action, Action::Trash(_)));
        assert!(rows[0].warn.as_deref().unwrap().contains("empty the Trash"));
        fs::remove_dir_all(home).unwrap();
    }
}
