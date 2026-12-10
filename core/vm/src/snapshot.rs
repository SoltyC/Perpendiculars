// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Snapshots: saved copies of a stopped VM's disk, UEFI variables and TPM,
//! kept inside the bundle.
//!
//! ```text
//! Windows 11.perpvm/snapshots/3f9c2a1b/
//! ├─ snapshot.json   Snapshot
//! ├─ disk.img        clone of the disk
//! ├─ nvram.fd        clone of the UEFI variables (if the VM had booted)
//! └─ tpm/            clone of the TPM state
//! ```
//!
//! The TPM goes with the disk: BitLocker and Windows Hello keys live in it,
//! so a disk restored without its TPM would ask for a recovery key.
//!
//! Snapshots are taken and restored only while the VM is stopped. On APFS
//! they are clones, so they are instant and use space only for the blocks
//! that change afterwards.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::bundle::{BundleError, VmBundle, io_err};
use crate::clone::{clone_dir, clone_file};
use crate::config::{DiskInterface, Media, VmConfig};

const SNAPSHOT_FILE: &str = "snapshot.json";
const PARTIAL: &str = ".partial";
pub const MAX_SNAPSHOT_NAME: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Eight hex digits, also the folder name.
    pub id: String,
    pub name: String,
    /// When it was taken, in seconds since 1970 (UTC).
    pub created: u64,
    /// Order of taking within this VM (clocks can jump).
    #[serde(default)]
    pub seq: u64,
    /// The disk file's name inside the snapshot folder.
    pub disk_file: String,
    /// Whether the VM had UEFI variables yet (it has after its first start).
    pub has_nvram: bool,
    /// Windows setup had not finished when the snapshot was taken.
    #[serde(default)]
    pub install_pending: bool,
    /// Discs attached at the time (they belong with a mid-install disk).
    #[serde(default)]
    pub media: Vec<Media>,
    /// The disk's interface then: a disk from before a switch to virtio
    /// cannot boot from virtio. Missing from older snapshots.
    #[serde(default)]
    pub disk_interface: Option<DiskInterface>,
}

pub fn validate_snapshot_name(name: &str) -> Result<(), BundleError> {
    let name_ok = !name.trim().is_empty()
        && name.trim() == name
        && name.chars().count() <= MAX_SNAPSHOT_NAME
        && !name.chars().any(char::is_control);
    if name_ok {
        Ok(())
    } else {
        Err(BundleError::InvalidSnapshotName(name.to_string()))
    }
}

impl VmBundle {
    pub fn snapshots_dir(&self) -> PathBuf {
        self.root().join("snapshots")
    }

    /// The VM's snapshots, oldest first.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>, BundleError> {
        let dir = self.snapshots_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_err(format!("reading {}", dir.display()))(e)),
        };
        let mut snaps = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path().join(SNAPSHOT_FILE);
            // Half-written snapshots have no snapshot.json (or end in .partial).
            if entry.file_name().to_string_lossy().ends_with(PARTIAL) || !path.is_file() {
                continue;
            }
            let json =
                fs::read_to_string(&path).map_err(io_err(format!("reading {}", path.display())))?;
            let snap: Snapshot = serde_json::from_str(&json).map_err(|e| BundleError::Io {
                context: format!("reading {}", path.display()),
                source: io::Error::new(io::ErrorKind::InvalidData, e),
            })?;
            snaps.push(snap);
        }
        snaps.sort_by(|a, b| (a.seq, a.created, &a.id).cmp(&(b.seq, b.created, &b.id)));
        Ok(snaps)
    }

    /// Finds a snapshot by id or by name.
    pub fn find_snapshot(&self, key: &str) -> Result<Snapshot, BundleError> {
        let snaps = self.snapshots()?;
        if let Some(s) = snaps.iter().find(|s| s.id == key) {
            return Ok(s.clone());
        }
        snaps
            .into_iter()
            .find(|s| s.name == key)
            .ok_or_else(|| BundleError::SnapshotNotFound(key.to_string()))
    }

    /// Saves the disk, UEFI variables and TPM as they are now. The VM must be
    /// stopped. `name` defaults to "Snapshot N".
    pub fn take_snapshot(&self, name: Option<&str>) -> Result<Snapshot, BundleError> {
        let _lock = self.try_lock()?.ok_or(BundleError::Running)?;
        self.require_not_suspended()?;
        let existing = self.snapshots()?;
        let name = match name {
            Some(n) => {
                validate_snapshot_name(n)?;
                if existing.iter().any(|s| s.name == n) {
                    return Err(BundleError::SnapshotExists(n.to_string()));
                }
                n.to_string()
            }
            None => default_name(&existing),
        };

        let dir = self.snapshots_dir();
        fs::create_dir_all(&dir).map_err(io_err(format!("creating {}", dir.display())))?;
        self.remove_partial_snapshots();

        let id = loop {
            let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
            if !dir.join(&id).exists() {
                break id;
            }
        };
        let partial = dir.join(format!("{id}{PARTIAL}"));
        fs::create_dir(&partial).map_err(io_err(format!("creating {}", partial.display())))?;

        let config = self.config();
        let nvram = self.nvram_path();
        let snap = Snapshot {
            id: id.clone(),
            name,
            created: now(),
            seq: existing.iter().map(|s| s.seq).max().unwrap_or(0) + 1,
            disk_file: config.disk.file.clone(),
            has_nvram: nvram.is_file(),
            install_pending: config.setup.install_pending,
            media: config.media.clone(),
            disk_interface: Some(config.disk.interface),
        };
        let result = (|| {
            let disk = self.disk_path();
            clone_file(&disk, &partial.join(&snap.disk_file))
                .map_err(io_err(format!("copying {}", disk.display())))?;
            if snap.has_nvram {
                clone_file(&nvram, &partial.join("nvram.fd"))
                    .map_err(io_err(format!("copying {}", nvram.display())))?;
            }
            let tpm = self.tpm_dir();
            if tpm.is_dir() {
                clone_dir(&tpm, &partial.join("tpm"))
                    .map_err(io_err(format!("copying {}", tpm.display())))?;
            }
            let json = serde_json::to_string_pretty(&snap).expect("Snapshot serializes") + "\n";
            let path = partial.join(SNAPSHOT_FILE);
            fs::write(&path, json).map_err(io_err(format!("writing {}", path.display())))?;
            let done = dir.join(&id);
            fs::rename(&partial, &done).map_err(io_err(format!("writing {}", done.display())))
        })();
        if let Err(e) = result {
            let _ = fs::remove_dir_all(&partial);
            return Err(e);
        }
        Ok(snap)
    }

    /// Puts the disk, UEFI variables and TPM back as they were in `snap`.
    /// What the VM did since is lost (take a snapshot first to keep it).
    /// The VM must be stopped. Settings such as CPUs and memory stay as they
    /// are now.
    pub fn restore_snapshot(&mut self, snap: &Snapshot) -> Result<(), BundleError> {
        let _lock = self.try_lock()?.ok_or(BundleError::Running)?;
        self.require_not_suspended()?;
        let src = self.snapshots_dir().join(&snap.id);
        if !src.join(SNAPSHOT_FILE).is_file() {
            return Err(BundleError::SnapshotNotFound(snap.id.clone()));
        }
        if snap.install_pending {
            // The setup disc carries on the install; it must still be there.
            for m in &snap.media {
                let path = self.resolve(&m.path);
                if !path.is_file() {
                    return Err(BundleError::MissingMedia(path.display().to_string()));
                }
            }
        }

        let (files, config) = self.stage_restore(snap)?;
        let swapped = files.swap_in(snap.has_nvram).and_then(|()| files.commit());
        if let Err(e) = swapped {
            // A rollback that can't finish leaves its journal: whoever next
            // takes the bundle's lock tries again.
            if files.roll_back().is_ok() {
                files.finish();
            }
            return Err(e);
        }
        *self.config_mut() = config;
        files.finish();
        Ok(())
    }

    /// Copies the snapshot's files next to their destinations and writes the
    /// config they need and the journal, ready to swap: nothing live
    /// changes. On failure everything staged is removed.
    fn stage_restore(&self, snap: &Snapshot) -> Result<(RestoreFiles, VmConfig), BundleError> {
        let src = self.snapshots_dir().join(&snap.id);
        let files = RestoreFiles::new(self);
        // Left by a restore that finished (try_lock completed any that
        // didn't): only copies, never the live files.
        files.clear_staging();
        let staged = (|| {
            let from = src.join(&snap.disk_file);
            clone_file(&from, &files.disk_new)
                .map_err(io_err(format!("copying {}", from.display())))?;
            if snap.has_nvram {
                let from = src.join("nvram.fd");
                clone_file(&from, &files.nvram_new)
                    .map_err(io_err(format!("copying {}", from.display())))?;
            }
            let from = src.join("tpm");
            if from.is_dir() {
                clone_dir(&from, &files.tpm_new)
                    .map_err(io_err(format!("copying {}", from.display())))?;
            } else {
                fs::create_dir(&files.tpm_new).map_err(io_err("creating the TPM folder"))?;
            }

            let mut config = self.config().clone();
            // The disk may have grown since the snapshot.
            config.disk.size_bytes = fs::metadata(&files.disk_new)
                .map_err(io_err(format!("reading {}", files.disk_new.display())))?
                .len();
            config.setup.install_pending = snap.install_pending;
            if let Some(interface) = snap.disk_interface {
                // Back on NVMe after choosing virtio: the move starts over, as
                // that disk may not have the virtio driver yet.
                let wanted_virtio = config.disk.interface == DiskInterface::VirtioBlk
                    || config.disk.switch_to_virtio;
                config.disk.interface = interface;
                config.disk.switch_to_virtio =
                    wanted_virtio && interface == DiskInterface::Nvme && !snap.install_pending;
            }
            if snap.install_pending {
                config.media = snap.media.clone();
            }
            fs::write(&files.config_new, config.to_json())
                .map_err(io_err(format!("writing {}", files.config_new.display())))?;
            files.write_journal(&RestoreJournal {
                had_nvram: files.nvram.exists(),
                had_tpm: files.tpm.exists(),
            })?;
            Ok(config)
        })();
        match staged {
            Ok(config) => Ok((files, config)),
            Err(e) => {
                files.clear_staging();
                let _ = fs::remove_file(&files.journal);
                Err(e)
            }
        }
    }

    /// Finishes what a restore that was cut short (a crash, a power cut)
    /// left: undone if it never wrote config.json, tidied up if it did.
    /// Only with the bundle's lock held.
    pub(crate) fn recover_interrupted_restore(&self) -> Result<(), BundleError> {
        let files = RestoreFiles::new(self);
        if !files.journal.exists() {
            return Ok(());
        }
        if files.config_new.exists() {
            files.roll_back()?;
        }
        files.finish();
        Ok(())
    }

    /// Deletes a snapshot. Allowed while the VM runs: snapshots are separate
    /// files.
    pub fn delete_snapshot(&self, snap: &Snapshot) -> Result<(), BundleError> {
        let dir = self.snapshots_dir().join(&snap.id);
        if !dir.join(SNAPSHOT_FILE).is_file() {
            return Err(BundleError::SnapshotNotFound(snap.id.clone()));
        }
        // Rename first so a half-deleted snapshot is never listed.
        let doomed = self.snapshots_dir().join(format!("{}{PARTIAL}", snap.id));
        fs::rename(&dir, &doomed).map_err(io_err(format!("deleting {}", dir.display())))?;
        fs::remove_dir_all(&doomed).map_err(io_err(format!("deleting {}", doomed.display())))
    }

    /// Renames a snapshot.
    pub fn rename_snapshot(&self, snap: &Snapshot, name: &str) -> Result<Snapshot, BundleError> {
        validate_snapshot_name(name)?;
        if self
            .snapshots()?
            .iter()
            .any(|s| s.name == name && s.id != snap.id)
        {
            return Err(BundleError::SnapshotExists(name.to_string()));
        }
        let mut snap = self.find_snapshot(&snap.id)?;
        snap.name = name.to_string();
        let path = self.snapshots_dir().join(&snap.id).join(SNAPSHOT_FILE);
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(&snap).expect("Snapshot serializes") + "\n";
        fs::write(&tmp, json).map_err(io_err(format!("writing {}", tmp.display())))?;
        fs::rename(&tmp, &path).map_err(io_err(format!("writing {}", path.display())))?;
        Ok(snap)
    }

    fn remove_partial_snapshots(&self) {
        if let Ok(entries) = fs::read_dir(self.snapshots_dir()) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().ends_with(PARTIAL) {
                    let _ = fs::remove_dir_all(e.path());
                }
            }
        }
    }
}

fn default_name(existing: &[Snapshot]) -> String {
    let next = existing
        .iter()
        .filter_map(|s| s.name.strip_prefix("Snapshot ")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    format!("Snapshot {next}")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `2026-12-10 01:27 UTC`, for people.
pub fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// What a restore found before it changed anything, to undo it.
#[derive(Debug, Serialize, Deserialize)]
struct RestoreJournal {
    had_nvram: bool,
    had_tpm: bool,
}

/// The files a restore replaces, with the new copies staged beside them
/// and the current ones kept until the restore is final.
///
/// The order: stage copies, the new config and the journal; keep the
/// current disk and variables as hard links; swap the copies in; rename
/// the new config over config.json, which is the moment the restore
/// happens; then remove the kept files and the journal. A journal with the
/// new config beside it means the swap may be half done, and is undone.
struct RestoreFiles {
    disk: PathBuf,
    disk_new: PathBuf,
    disk_old: PathBuf,
    nvram: PathBuf,
    nvram_new: PathBuf,
    nvram_old: PathBuf,
    tpm: PathBuf,
    tpm_new: PathBuf,
    tpm_old: PathBuf,
    config: PathBuf,
    config_new: PathBuf,
    journal: PathBuf,
}

impl RestoreFiles {
    fn new(bundle: &VmBundle) -> Self {
        let root = bundle.root();
        Self {
            disk: bundle.disk_path(),
            disk_new: root.join(".restore-disk"),
            disk_old: root.join(".restore-disk-old"),
            nvram: bundle.nvram_path(),
            nvram_new: root.join(".restore-nvram"),
            nvram_old: root.join(".restore-nvram-old"),
            tpm: bundle.tpm_dir(),
            tpm_new: root.join(".restore-tpm"),
            tpm_old: root.join(".restore-tpm-old"),
            config: root.join("config.json"),
            config_new: root.join(".restore-config.json"),
            journal: root.join(".restore-journal"),
        }
    }

    /// Removes the staged copies and the kept originals. Only when no
    /// journal says a swap may be half done: never the live files.
    fn clear_staging(&self) {
        for p in [
            &self.disk_new,
            &self.disk_old,
            &self.nvram_new,
            &self.nvram_old,
            &self.config_new,
        ] {
            let _ = fs::remove_file(p);
        }
        for p in [&self.tpm_new, &self.tpm_old] {
            let _ = fs::remove_dir_all(p);
        }
    }

    /// The restore is done (or undone): the kept files go, then the journal.
    fn finish(&self) {
        self.clear_staging();
        let _ = fs::remove_file(&self.journal);
    }

    /// Written whole or not at all.
    fn write_journal(&self, journal: &RestoreJournal) -> Result<(), BundleError> {
        let tmp = self.journal.with_extension("tmp");
        let json = serde_json::to_string(journal).expect("the journal always serializes");
        fs::write(&tmp, json).map_err(io_err(format!("writing {}", tmp.display())))?;
        fs::rename(&tmp, &self.journal)
            .map_err(io_err(format!("writing {}", self.journal.display())))
    }

    fn read_journal(&self) -> Result<RestoreJournal, BundleError> {
        let text = fs::read_to_string(&self.journal)
            .map_err(io_err(format!("reading {}", self.journal.display())))?;
        serde_json::from_str(&text)
            .map_err(|e| io_err(format!("reading {}", self.journal.display()))(io::Error::other(e)))
    }

    /// Puts the staged copies in place. The current disk and variables are
    /// kept as hard links first (no copying), and files are replaced by
    /// rename, so the live names never go missing.
    fn swap_in(&self, snap_has_nvram: bool) -> Result<(), BundleError> {
        let keep = |live: &PathBuf, old: &PathBuf| match fs::hard_link(live, old) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_err(format!("keeping {}", live.display()))(e)),
        };
        keep(&self.disk, &self.disk_old)?;
        keep(&self.nvram, &self.nvram_old)?;
        fs::rename(&self.disk_new, &self.disk)
            .map_err(io_err(format!("replacing {}", self.disk.display())))?;
        if snap_has_nvram {
            fs::rename(&self.nvram_new, &self.nvram)
                .map_err(io_err(format!("replacing {}", self.nvram.display())))?;
        } else {
            // Taken before the first start: firmware makes fresh variables.
            match fs::remove_file(&self.nvram) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_err(format!("deleting {}", self.nvram.display()))(e)),
            }
        }
        if self.tpm.exists() {
            fs::rename(&self.tpm, &self.tpm_old)
                .map_err(io_err(format!("replacing {}", self.tpm.display())))?;
        }
        fs::rename(&self.tpm_new, &self.tpm)
            .map_err(io_err(format!("replacing {}", self.tpm.display())))
    }

    /// The moment the restore happens: the config for the restored files.
    fn commit(&self) -> Result<(), BundleError> {
        fs::rename(&self.config_new, &self.config)
            .map_err(io_err(format!("writing {}", self.config.display())))
    }

    /// Undoes whatever [`Self::swap_in`] did, as far as it got (run again,
    /// it carries on). Stops at the first step that fails, keeping what
    /// it hasn't put back.
    fn roll_back(&self) -> Result<(), BundleError> {
        let journal = self.read_journal()?;
        let put_back = |old: &PathBuf, live: &PathBuf| -> Result<(), BundleError> {
            if old.exists() {
                fs::rename(old, live)
                    .map_err(io_err(format!("putting back {}", live.display())))?;
            }
            Ok(())
        };
        let remove = |r: io::Result<()>, what: &PathBuf| match r {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                Err(io_err(format!("removing {}", what.display()))(e))
            }
            _ => Ok(()),
        };
        put_back(&self.disk_old, &self.disk)?;
        if journal.had_nvram {
            put_back(&self.nvram_old, &self.nvram)?;
        } else {
            remove(fs::remove_file(&self.nvram), &self.nvram)?;
        }
        if journal.had_tpm {
            // The snapshot's copy goes only while the original is safe
            // beside it.
            if self.tpm_old.is_dir() {
                remove(fs::remove_dir_all(&self.tpm), &self.tpm)?;
                put_back(&self.tpm_old, &self.tpm)?;
            }
        } else {
            remove(fs::remove_dir_all(&self.tpm), &self.tpm)?;
        }
        // No new config beside the journal: nothing left to undo.
        remove(fs::remove_file(&self.config_new), &self.config_new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MediaKind, VmConfig, VmOptions};
    use crate::host::HostInfo;
    use crate::size::GIB;

    fn bundle(lib: &std::path::Path) -> VmBundle {
        let host = HostInfo {
            chip: "Test".into(),
            performance_cores: 4,
            efficiency_cores: 6,
            total_cores: 10,
            memory_bytes: 16 * GIB,
        };
        let cfg = VmConfig::new_windows("Win", &host, &VmOptions::default()).unwrap();
        VmBundle::create(lib, cfg).unwrap()
    }

    fn write_at(path: &std::path::Path, offset: u64, data: &[u8]) {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.seek(SeekFrom::Start(offset)).unwrap();
        f.write_all(data).unwrap();
    }

    fn read_at(path: &std::path::Path, offset: u64, len: usize) -> Vec<u8> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = fs::File::open(path).unwrap();
        f.seek(SeekFrom::Start(offset)).unwrap();
        let mut buf = vec![0; len];
        f.read_exact(&mut buf).unwrap();
        buf
    }

    #[test]
    fn take_restore_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let mut b = bundle(tmp.path());
        assert!(b.snapshots().unwrap().is_empty());

        write_at(&b.disk_path(), 5 * GIB, b"before");
        fs::write(b.nvram_path(), b"vars-before").unwrap();
        fs::write(b.tpm_dir().join("tpm2-00.permall"), b"tpm-before").unwrap();
        let s1 = b.take_snapshot(None).unwrap();
        assert_eq!(s1.name, "Snapshot 1");
        assert_eq!(s1.id.len(), 8);
        assert!(s1.has_nvram);

        write_at(&b.disk_path(), 5 * GIB, b"after!");
        fs::write(b.nvram_path(), b"vars-after").unwrap();
        fs::write(b.tpm_dir().join("tpm2-00.permall"), b"tpm-after").unwrap();
        fs::write(b.tpm_dir().join("extra"), b"new").unwrap();
        let s2 = b.take_snapshot(Some("Clean install")).unwrap();
        let s3 = b.take_snapshot(None).unwrap();
        assert_eq!(s3.name, "Snapshot 2");
        assert!(matches!(
            b.take_snapshot(Some("Clean install")),
            Err(BundleError::SnapshotExists(_))
        ));
        assert!(matches!(
            b.take_snapshot(Some(" padded")),
            Err(BundleError::InvalidSnapshotName(_))
        ));

        let names: Vec<_> = b.snapshots().unwrap().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["Snapshot 1", "Clean install", "Snapshot 2"]);
        assert_eq!(b.find_snapshot("Clean install").unwrap(), s2);
        assert_eq!(b.find_snapshot(&s1.id).unwrap(), s1);
        assert!(matches!(
            b.find_snapshot("nope"),
            Err(BundleError::SnapshotNotFound(_))
        ));

        b.restore_snapshot(&s1).unwrap();
        assert_eq!(read_at(&b.disk_path(), 5 * GIB, 6), b"before");
        assert_eq!(fs::metadata(b.disk_path()).unwrap().len(), 128 * GIB);
        assert_eq!(fs::read(b.nvram_path()).unwrap(), b"vars-before");
        assert_eq!(
            fs::read(b.tpm_dir().join("tpm2-00.permall")).unwrap(),
            b"tpm-before"
        );
        assert!(!b.tpm_dir().join("extra").exists());
        let leftovers: Vec<_> = fs::read_dir(b.root())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".restore"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        // The snapshot itself is untouched by the restore.
        b.restore_snapshot(&s2).unwrap();
        assert_eq!(read_at(&b.disk_path(), 5 * GIB, 6), b"after!");

        // A bigger disk goes back to its size at the snapshot.
        b.grow_disk(200 * GIB).unwrap();
        assert_eq!(fs::metadata(b.disk_path()).unwrap().len(), 200 * GIB);
        b.restore_snapshot(&s1).unwrap();
        assert_eq!(b.config().disk.size_bytes, 128 * GIB);
        assert_eq!(
            VmBundle::open(b.root()).unwrap().config().disk.size_bytes,
            128 * GIB
        );
        b.restore_snapshot(&s2).unwrap();

        let renamed = b.rename_snapshot(&s3, "Before update").unwrap();
        assert_eq!(b.find_snapshot("Before update").unwrap().id, s3.id);
        assert!(matches!(
            b.rename_snapshot(&renamed, "Clean install"),
            Err(BundleError::SnapshotExists(_))
        ));

        b.delete_snapshot(&s2).unwrap();
        assert_eq!(b.snapshots().unwrap().len(), 2);
        assert!(!b.snapshots_dir().join(&s2.id).exists());
    }

    #[test]
    fn a_snapshot_keeps_the_disk_interface() {
        let tmp = tempfile::tempdir().unwrap();
        let mut b = bundle(tmp.path());
        b.config_mut().setup.install_pending = false;
        b.config_mut().disk.switch_to_virtio = true;
        let on_nvme = b.take_snapshot(None).unwrap();
        assert_eq!(on_nvme.disk_interface, Some(DiskInterface::Nvme));

        b.finish_virtio_switch().unwrap();
        assert_eq!(b.config().disk.interface, DiskInterface::VirtioBlk);
        assert!(!b.config().disk.switch_to_virtio);
        let on_virtio = b.take_snapshot(None).unwrap();

        // That disk may have no viostor: it must boot from NVMe again, and
        // the switch starts over.
        b.restore_snapshot(&on_nvme).unwrap();
        let disk = &VmBundle::open(b.root()).unwrap().config().disk.clone();
        assert_eq!(disk.interface, DiskInterface::Nvme);
        assert!(disk.switch_to_virtio);
        b.restore_snapshot(&on_virtio).unwrap();
        assert_eq!(b.config().disk.interface, DiskInterface::VirtioBlk);
        assert!(!b.config().disk.switch_to_virtio);

        // Snapshots from before this was recorded leave the disk alone.
        let mut old = on_nvme.clone();
        old.disk_interface = None;
        b.restore_snapshot(&old).unwrap();
        assert_eq!(b.config().disk.interface, DiskInterface::VirtioBlk);
    }

    #[test]
    fn refuses_while_running() {
        let tmp = tempfile::tempdir().unwrap();
        let mut b = bundle(tmp.path());
        let s = b.take_snapshot(None).unwrap();
        let _engine = b.try_lock().unwrap().unwrap();
        assert!(matches!(b.take_snapshot(None), Err(BundleError::Running)));
        assert!(matches!(b.restore_snapshot(&s), Err(BundleError::Running)));
        // Deleting is fine.
        b.delete_snapshot(&s).unwrap();
    }

    #[test]
    fn snapshot_before_first_start_and_during_setup() {
        let tmp = tempfile::tempdir().unwrap();
        let mut b = bundle(tmp.path());
        fs::write(b.setup_iso_path(), b"iso").unwrap();
        let cfg = b.config_mut();
        cfg.setup.install_pending = true;
        cfg.media = vec![Media {
            kind: MediaKind::Setup,
            path: "setup.iso".into(),
        }];
        b.save().unwrap();

        let fresh = b.take_snapshot(Some("Fresh")).unwrap();
        assert!(!fresh.has_nvram);
        assert!(fresh.install_pending);

        fs::write(b.nvram_path(), b"vars").unwrap();
        b.finish_setup().unwrap();
        // The setup disc is gone, so the mid-install snapshot can't be used.
        assert!(matches!(
            b.restore_snapshot(&fresh),
            Err(BundleError::MissingMedia(_))
        ));
        fs::write(b.setup_iso_path(), b"iso").unwrap();
        b.restore_snapshot(&fresh).unwrap();
        assert!(!b.nvram_path().exists());
        assert!(b.config().setup.install_pending);
        assert_eq!(b.config().media.len(), 1);
        let reopened = VmBundle::open(b.root()).unwrap();
        assert!(reopened.config().setup.install_pending);
    }

    fn leftovers(b: &VmBundle) -> Vec<String> {
        fs::read_dir(b.root())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".restore"))
            .collect()
    }

    /// Puts a folder where config.json goes, so writing it fails (as it
    /// could on a full disk). Returns what to call to clear the way.
    fn block_config(b: &VmBundle) -> impl FnOnce() + use<> {
        let path = b.root().join("config.json");
        let saved = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::create_dir_all(path.join("in the way")).unwrap();
        move || {
            fs::remove_dir_all(&path).unwrap();
            fs::write(&path, saved).unwrap();
        }
    }

    /// A restore that fails part-way (here: at its very last step, writing
    /// config.json) leaves the VM exactly as it was: never a disk from the
    /// snapshot with the current TPM, or the other way round.
    #[test]
    fn a_failed_restore_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let mut b = bundle(tmp.path());
        write_at(&b.disk_path(), GIB, b"before");
        fs::write(b.nvram_path(), b"vars-before").unwrap();
        fs::write(b.tpm_dir().join("tpm2-00.permall"), b"tpm-before").unwrap();
        let snap = b.take_snapshot(None).unwrap();

        write_at(&b.disk_path(), GIB, b"after!");
        fs::write(b.nvram_path(), b"vars-after").unwrap();
        fs::write(b.tpm_dir().join("tpm2-00.permall"), b"tpm-after").unwrap();
        b.grow_disk(200 * GIB).unwrap();
        b.config_mut().disk.interface = DiskInterface::VirtioBlk;
        b.save().unwrap();
        let config = b.config().clone();

        let unblock = block_config(&b);
        assert!(b.restore_snapshot(&snap).is_err());
        unblock();

        assert_eq!(read_at(&b.disk_path(), GIB, 6), b"after!");
        assert_eq!(fs::metadata(b.disk_path()).unwrap().len(), 200 * GIB);
        assert_eq!(fs::read(b.nvram_path()).unwrap(), b"vars-after");
        assert_eq!(
            fs::read(b.tpm_dir().join("tpm2-00.permall")).unwrap(),
            b"tpm-after"
        );
        assert_eq!(b.config(), &config);
        assert_eq!(VmBundle::open(b.root()).unwrap().config(), &config);
        assert!(leftovers(&b).is_empty(), "{:?}", leftovers(&b));

        // With the way clear it works, and the snapshot was untouched.
        b.restore_snapshot(&snap).unwrap();
        assert_eq!(read_at(&b.disk_path(), GIB, 6), b"before");
        assert_eq!(fs::read(b.nvram_path()).unwrap(), b"vars-before");
        assert_eq!(
            fs::read(b.tpm_dir().join("tpm2-00.permall")).unwrap(),
            b"tpm-before"
        );
        assert!(leftovers(&b).is_empty(), "{:?}", leftovers(&b));

        // A snapshot from before the first start has no UEFI variables:
        // a failed restore of it keeps the current ones.
        let mut fresh_bundle = bundle(&tmp.path().join("other"));
        let fresh = fresh_bundle.take_snapshot(Some("Fresh")).unwrap();
        assert!(!fresh.has_nvram);
        fs::write(fresh_bundle.nvram_path(), b"vars").unwrap();
        let unblock = block_config(&fresh_bundle);
        assert!(fresh_bundle.restore_snapshot(&fresh).is_err());
        unblock();
        assert_eq!(fs::read(fresh_bundle.nvram_path()).unwrap(), b"vars");
        assert!(leftovers(&fresh_bundle).is_empty());
        fresh_bundle.restore_snapshot(&fresh).unwrap();
        assert!(!fresh_bundle.nvram_path().exists());
    }

    /// A bundle with a snapshot ("before") and different files now
    /// ("after", a bigger disk, virtio).
    fn changed_since(lib: &std::path::Path) -> (VmBundle, Snapshot) {
        let mut b = bundle(lib);
        write_at(&b.disk_path(), GIB, b"before");
        fs::write(b.nvram_path(), b"vars-before").unwrap();
        fs::write(b.tpm_dir().join("tpm2-00.permall"), b"tpm-before").unwrap();
        let snap = b.take_snapshot(None).unwrap();
        write_at(&b.disk_path(), GIB, b"after!");
        fs::write(b.nvram_path(), b"vars-after").unwrap();
        fs::write(b.tpm_dir().join("tpm2-00.permall"), b"tpm-after").unwrap();
        b.grow_disk(200 * GIB).unwrap();
        b.config_mut().disk.interface = DiskInterface::VirtioBlk;
        b.save().unwrap();
        (b, snap)
    }

    /// The files say `which` ("before" or "after"), and so does config.json.
    fn assert_whole(root: &std::path::Path, which: &str) {
        let b = VmBundle::open(root).unwrap();
        let (disk, size, interface) = match which {
            "before" => (&b"before"[..], 128 * GIB, DiskInterface::Nvme),
            _ => (&b"after!"[..], 200 * GIB, DiskInterface::VirtioBlk),
        };
        assert_eq!(read_at(&b.disk_path(), GIB, 6), disk);
        assert_eq!(fs::metadata(b.disk_path()).unwrap().len(), size);
        assert_eq!(b.config().disk.size_bytes, size);
        assert_eq!(b.config().disk.interface, interface);
        assert_eq!(
            fs::read(b.nvram_path()).unwrap(),
            format!("vars-{which}").as_bytes()
        );
        assert_eq!(
            fs::read(b.tpm_dir().join("tpm2-00.permall")).unwrap(),
            format!("tpm-{which}").as_bytes()
        );
    }

    /// A restore cut short (a crash, a power cut) is undone if it never
    /// wrote config.json and kept if it did, by whoever next takes the
    /// bundle's lock: perpctl, the app or the engine starting the VM.
    #[test]
    fn an_interrupted_restore_is_finished_or_undone() {
        let tmp = tempfile::tempdir().unwrap();

        // Cut short after swapping the files in.
        let (b, snap) = changed_since(&tmp.path().join("swapped"));
        let (files, _) = b.stage_restore(&snap).unwrap();
        files.swap_in(true).unwrap();
        assert_eq!(read_at(&b.disk_path(), GIB, 6), b"before");
        // Only reading (perpctl list) changes nothing.
        assert!(!b.is_suspended());
        assert!(b.root().join(".restore-journal").exists());
        drop(b.try_lock().unwrap().unwrap());
        assert_whole(b.root(), "after");
        assert!(leftovers(&b).is_empty(), "{:?}", leftovers(&b));

        // Cut short half-way through the swap: the disk is the
        // snapshot's, the TPM still the current one.
        let (b, snap) = changed_since(&tmp.path().join("half"));
        let (files, _) = b.stage_restore(&snap).unwrap();
        fs::hard_link(&files.disk, &files.disk_old).unwrap();
        fs::rename(&files.disk_new, &files.disk).unwrap();
        assert!(!b.is_running());
        assert_whole(b.root(), "after");
        assert!(leftovers(&b).is_empty(), "{:?}", leftovers(&b));

        // Cut short before anything was swapped.
        let (b, snap) = changed_since(&tmp.path().join("staged"));
        let _ = b.stage_restore(&snap).unwrap();
        drop(b.try_lock().unwrap().unwrap());
        assert_whole(b.root(), "after");
        assert!(leftovers(&b).is_empty(), "{:?}", leftovers(&b));

        // Cut short after config.json was written: the restore happened.
        let (b, snap) = changed_since(&tmp.path().join("committed"));
        let (files, _) = b.stage_restore(&snap).unwrap();
        files.swap_in(true).unwrap();
        files.commit().unwrap();
        assert!(!leftovers(&b).is_empty());
        drop(b.try_lock().unwrap().unwrap());
        assert_whole(b.root(), "before");
        assert!(leftovers(&b).is_empty(), "{:?}", leftovers(&b));
    }

    #[test]
    fn ignores_half_written_snapshots() {
        let tmp = tempfile::tempdir().unwrap();
        let b = bundle(tmp.path());
        fs::create_dir_all(b.snapshots_dir().join("deadbeef.partial")).unwrap();
        fs::create_dir_all(b.snapshots_dir().join("cafebabe")).unwrap();
        assert!(b.snapshots().unwrap().is_empty());
        b.take_snapshot(None).unwrap();
        assert!(!b.snapshots_dir().join("deadbeef.partial").exists());
    }

    #[test]
    fn formats_times() {
        assert_eq!(format_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(format_utc(1_796_866_020), "2026-12-10 01:27 UTC");
    }
}
