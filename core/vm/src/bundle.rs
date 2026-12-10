// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! VM bundles: one folder per VM, `<name>.perpvm`, holding everything the VM
//! owns.
//!
//! ```text
//! Windows 11.perpvm/
//! ├─ config.json     VmConfig
//! ├─ disk.img        raw sparse disk (APFS clones make snapshots cheap)
//! ├─ nvram.fd        UEFI variables (boot entries, Secure Boot keys)
//! ├─ tpm/            software TPM state
//! ├─ setup.iso       setup disc, removed once Windows is installed
//! ├─ logs/           engine, QEMU, serial console, TPM logs
//! ├─ snapshots/      saved disk + UEFI + TPM states (see `snapshot`)
//! └─ .lock           held by the engine while the VM runs
//! ```

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::clone::{clone_dir, clone_file};
use crate::config::{ConfigError, VmConfig};
use crate::paths;

pub const BUNDLE_EXTENSION: &str = "perpvm";

#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    #[error("a VM named \"{0}\" already exists")]
    AlreadyExists(String),
    #[error("no VM named \"{0}\"")]
    NotFound(String),
    #[error("the VM is running; stop it first")]
    Running,
    #[error(
        "the VM is suspended; start it and shut it down first (or discard what it was doing: perpctl stop --force)"
    )]
    Suspended,
    #[error("disks can only grow: {new} is smaller than the current {current}")]
    DiskShrink { current: String, new: String },
    #[error("no snapshot called \"{0}\"")]
    SnapshotNotFound(String),
    #[error("there is already a snapshot called \"{0}\"")]
    SnapshotExists(String),
    #[error(
        "\"{0}\" can't be a snapshot name: use 1-64 characters, no line breaks, no spaces at the ends"
    )]
    InvalidSnapshotName(String),
    #[error("the snapshot was taken during Windows setup and needs {0}, which is gone")]
    MissingMedia(String),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("{context}: {source}")]
    Io { context: String, source: io::Error },
}

pub(crate) fn io_err(context: impl Into<String>) -> impl FnOnce(io::Error) -> BundleError {
    let context = context.into();
    move |source| BundleError::Io { context, source }
}

#[derive(Debug, Clone)]
pub struct VmBundle {
    root: PathBuf,
    config: VmConfig,
}

/// Paths of runtime files (sockets, pid) for a running VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePaths {
    pub dir: PathBuf,
    pub engine_socket: PathBuf,
    pub qmp_socket: PathBuf,
    pub tpm_socket: PathBuf,
    pub agent_socket: PathBuf,
    /// QEMU's VNC server, which the engine reads the screen from.
    pub display_socket: PathBuf,
    /// The screen as shared memory, for the app.
    pub framebuffer: PathBuf,
    pub pid_file: PathBuf,
    /// A link to the bundle's saved state, for QEMU: its `file:` paths
    /// cannot hold commas, which a VM's name can.
    pub saved_state_link: PathBuf,
}

impl RuntimePaths {
    pub fn under(dir: PathBuf) -> Self {
        Self {
            engine_socket: dir.join("engine.sock"),
            qmp_socket: dir.join("qmp.sock"),
            tpm_socket: dir.join("tpm.sock"),
            agent_socket: dir.join("agent.sock"),
            display_socket: dir.join("display.sock"),
            framebuffer: dir.join("screen.fb"),
            pid_file: dir.join("engine.pid"),
            saved_state_link: dir.join("saved-state"),
            dir,
        }
    }
}

impl VmBundle {
    /// Creates the bundle folder, writes `config.json` and an empty sparse disk.
    pub fn create(library: &Path, config: VmConfig) -> Result<Self, BundleError> {
        let root = library.join(format!("{}.{BUNDLE_EXTENSION}", config.name));
        fs::create_dir_all(library).map_err(io_err(format!("creating {}", library.display())))?;
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(BundleError::AlreadyExists(config.name.clone()));
            }
            Err(e) => return Err(io_err(format!("creating {}", root.display()))(e)),
        }
        let bundle = Self { root, config };
        let result = (|| {
            for dir in [bundle.tpm_dir(), bundle.logs_dir()] {
                fs::create_dir_all(&dir).map_err(io_err(format!("creating {}", dir.display())))?;
            }
            create_sparse_file(&bundle.disk_path(), bundle.config.disk.size_bytes)?;
            bundle.save()
        })();
        if let Err(e) = result {
            let _ = fs::remove_dir_all(&bundle.root);
            return Err(e);
        }
        Ok(bundle)
    }

    pub fn open(root: &Path) -> Result<Self, BundleError> {
        let path = root.join("config.json");
        let json =
            fs::read_to_string(&path).map_err(io_err(format!("reading {}", path.display())))?;
        let config = VmConfig::from_json(&json)?;
        Ok(Self {
            root: root.to_path_buf(),
            config,
        })
    }

    /// Finds a VM in `library` by name.
    pub fn find(library: &Path, name: &str) -> Result<Self, BundleError> {
        let root = library.join(format!("{name}.{BUNDLE_EXTENSION}"));
        if !root.join("config.json").is_file() {
            return Err(BundleError::NotFound(name.to_string()));
        }
        Self::open(&root)
    }

    /// All VM bundles in `library`, sorted by name. Unreadable bundles are
    /// returned as errors so callers can report them.
    pub fn list(library: &Path) -> Vec<Result<Self, BundleError>> {
        let Ok(entries) = fs::read_dir(library) else {
            return Vec::new();
        };
        let mut roots: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == BUNDLE_EXTENSION) && p.is_dir())
            .collect();
        roots.sort();
        roots.iter().map(|r| Self::open(r)).collect()
    }

    pub fn save(&self) -> Result<(), BundleError> {
        let path = self.root.join("config.json");
        let tmp = self.root.join(".config.json.tmp");
        fs::write(&tmp, self.config.to_json())
            .map_err(io_err(format!("writing {}", tmp.display())))?;
        fs::rename(&tmp, &path).map_err(io_err(format!("writing {}", path.display())))
    }

    /// After Windows is installed: detaches the installer, driver and setup
    /// discs, marks setup as done and deletes the setup disc, which holds the
    /// account password in reversible form.
    ///
    /// Call it only while the VM is stopped (`perpctl finish-setup`, or the
    /// engine once QEMU has exited).
    pub fn finish_setup(&mut self) -> Result<FinishedSetup, BundleError> {
        self.require_not_suspended()?;
        let before = self.config.media.len();
        self.config.media.clear();
        self.config.setup.install_pending = false;
        self.save()?;
        let path = self.setup_iso_path();
        let setup_disc_deleted = match fs::remove_file(&path) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(io_err(format!("deleting {}", path.display()))(e)),
        };
        Ok(FinishedSetup {
            discs_detached: before,
            setup_disc_deleted,
        })
    }

    /// Boots from the virtio disk from now on: called once Windows has
    /// installed viostor as a boot driver and shut down (see
    /// [`crate::config::DiskConfig::switch_to_virtio`]).
    pub fn finish_virtio_switch(&mut self) -> Result<(), BundleError> {
        self.require_not_suspended()?;
        self.config.disk.interface = crate::config::DiskInterface::VirtioBlk;
        self.config.disk.switch_to_virtio = false;
        self.save()
    }

    /// Makes a copy of this VM called `name` in `library`: same settings,
    /// disk, UEFI variables and TPM, but a new identity (id, SMBIOS UUID and
    /// MAC address), no snapshots and no port forwards (they would clash
    /// with this VM's). On APFS the disk is a clone and takes no space until
    /// one of the two VMs changes it. The VM must be stopped.
    ///
    /// The copy is the same Windows installation: it needs its own licence,
    /// and Windows may ask to be activated again because the hardware id
    /// changed.
    pub fn duplicate(&self, library: &Path, name: &str) -> Result<VmBundle, BundleError> {
        crate::config::validate_name(name)?;
        let _lock = self.try_lock()?.ok_or(BundleError::Running)?;
        self.require_not_suspended()?;
        let mut config = self.config.clone();
        config.id = uuid::Uuid::new_v4();
        config.name = name.to_string();
        config.network.port_forwards.clear();

        let root = library.join(format!("{name}.{BUNDLE_EXTENSION}"));
        fs::create_dir_all(library).map_err(io_err(format!("creating {}", library.display())))?;
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(BundleError::AlreadyExists(name.to_string()));
            }
            Err(e) => return Err(io_err(format!("creating {}", root.display()))(e)),
        }
        let copy = Self { root, config };
        let result = (|| {
            fs::create_dir(copy.logs_dir())
                .map_err(io_err(format!("creating {}", copy.logs_dir().display())))?;
            let disk = self.disk_path();
            clone_file(&disk, &copy.disk_path())
                .map_err(io_err(format!("copying {}", disk.display())))?;
            for (from, to) in [
                (self.nvram_path(), copy.nvram_path()),
                (self.setup_iso_path(), copy.setup_iso_path()),
            ] {
                if from.is_file() {
                    clone_file(&from, &to)
                        .map_err(io_err(format!("copying {}", from.display())))?;
                }
            }
            if self.tpm_dir().is_dir() {
                clone_dir(&self.tpm_dir(), &copy.tpm_dir())
                    .map_err(io_err(format!("copying {}", self.tpm_dir().display())))?;
            } else {
                fs::create_dir(copy.tpm_dir())
                    .map_err(io_err(format!("creating {}", copy.tpm_dir().display())))?;
            }
            copy.save()
        })();
        if let Err(e) = result {
            let _ = fs::remove_dir_all(&copy.root);
            return Err(e);
        }
        Ok(copy)
    }

    /// Makes the disk bigger. The new space is unallocated until Windows
    /// extends C: into it, which the guest tools do at their next start.
    /// Disks never shrink: that would cut off Windows' data. The VM must be
    /// stopped.
    pub fn grow_disk(&mut self, size_bytes: u64) -> Result<(), BundleError> {
        self.require_not_suspended()?;
        let current = self.config.disk.size_bytes;
        if size_bytes < current {
            return Err(BundleError::DiskShrink {
                current: crate::size::format_size(current),
                new: crate::size::format_size(size_bytes),
            });
        }
        let _lock = self.try_lock()?.ok_or(BundleError::Running)?;
        let path = self.disk_path();
        let file = OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(io_err(format!("opening {}", path.display())))?;
        let on_disk = file
            .metadata()
            .map_err(io_err(format!("reading {}", path.display())))?
            .len();
        if size_bytes > on_disk {
            file.set_len(size_bytes)
                .map_err(io_err(format!("growing {}", path.display())))?;
        }
        self.config.disk.size_bytes = size_bytes.max(on_disk);
        self.save()
    }

    /// Renames the VM (and its bundle folder). The VM must be stopped.
    pub fn rename(&mut self, name: &str) -> Result<(), BundleError> {
        crate::config::validate_name(name)?;
        if name == self.config.name {
            return Ok(());
        }
        let lock = self.try_lock()?.ok_or(BundleError::Running)?;
        let parent = self.root.parent().unwrap_or(Path::new("."));
        let new_root = parent.join(format!("{name}.{BUNDLE_EXTENSION}"));
        // A case-only rename on a case-insensitive volume finds "itself".
        let same_folder = fs::canonicalize(&new_root)
            .ok()
            .zip(fs::canonicalize(&self.root).ok())
            .is_some_and(|(a, b)| a == b);
        if new_root.exists() && !same_folder {
            return Err(BundleError::AlreadyExists(name.to_string()));
        }
        fs::rename(&self.root, &new_root).map_err(io_err(format!(
            "renaming {} to {}",
            self.root.display(),
            new_root.display()
        )))?;
        drop(lock);
        let old_name = std::mem::replace(&mut self.config.name, name.to_string());
        self.root = new_root;
        if let Err(e) = self.save() {
            self.config.name = old_name;
            return Err(e);
        }
        Ok(())
    }

    /// Deletes the whole bundle. Refuses while the VM runs.
    pub fn delete(self) -> Result<(), BundleError> {
        let _lock = self.try_lock()?.ok_or(BundleError::Running)?;
        fs::remove_dir_all(&self.root).map_err(io_err(format!("deleting {}", self.root.display())))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn config(&self) -> &VmConfig {
        &self.config
    }
    pub fn config_mut(&mut self) -> &mut VmConfig {
        &mut self.config
    }
    pub fn disk_path(&self) -> PathBuf {
        self.root.join(&self.config.disk.file)
    }
    pub fn nvram_path(&self) -> PathBuf {
        self.root.join("nvram.fd")
    }
    pub fn tpm_dir(&self) -> PathBuf {
        self.root.join("tpm")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn setup_iso_path(&self) -> PathBuf {
        self.root.join("setup.iso")
    }
    /// The suspended VM's memory and devices; the next start resumes from
    /// it. While it exists the VM's hardware and disk must not change.
    pub fn saved_state_path(&self) -> PathBuf {
        self.root.join("saved-state.bin")
    }
    pub fn is_suspended(&self) -> bool {
        self.saved_state_path().is_file()
    }
    /// For changes to the VM's hardware, disk or firmware settings, which
    /// would not match what the saved state expects.
    pub fn require_not_suspended(&self) -> Result<(), BundleError> {
        if self.is_suspended() {
            return Err(BundleError::Suspended);
        }
        Ok(())
    }

    /// Resolves a media path from config.json (absolute, or relative to the bundle).
    pub fn resolve(&self, path: &str) -> PathBuf {
        let p = Path::new(path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        }
    }

    pub fn runtime_paths(&self) -> io::Result<RuntimePaths> {
        Ok(RuntimePaths::under(
            paths::runtime_dir()?.join(self.config.short_id()),
        ))
    }

    /// Takes the bundle's run lock without waiting. `Ok(None)` means another
    /// process (a running engine) holds it.
    ///
    /// With the lock, it first finishes a snapshot restore that was cut
    /// short, so nothing starts or changes a VM whose files are half
    /// swapped. The lock is released when a process dies, so holding it
    /// means no restore is under way.
    pub fn try_lock(&self) -> Result<Option<BundleLock>, BundleError> {
        let Some(lock) = BundleLock::try_acquire(&self.root.join(".lock"))? else {
            return Ok(None);
        };
        self.recover_interrupted_restore()?;
        Ok(Some(lock))
    }

    pub fn is_running(&self) -> bool {
        matches!(self.try_lock(), Ok(None))
    }
}

/// Exclusive advisory lock (flock) on a bundle; released on drop or when the
/// process exits, even if it crashes.
#[derive(Debug)]
pub struct BundleLock {
    _file: File,
}

impl BundleLock {
    fn try_acquire(path: &Path) -> Result<Option<Self>, BundleError> {
        use std::os::fd::AsRawFd;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(io_err(format!("opening {}", path.display())))?;
        // SAFETY: the fd is valid for the lifetime of `file`.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(Some(Self { _file: file }));
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            Ok(None)
        } else {
            Err(io_err(format!("locking {}", path.display()))(err))
        }
    }
}

/// Creates a file of `size` bytes that uses no disk space until written.
/// What [`VmBundle::finish_setup`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinishedSetup {
    pub discs_detached: usize,
    pub setup_disc_deleted: bool,
}

pub fn create_sparse_file(path: &Path, size: u64) -> Result<(), BundleError> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(io_err(format!("creating {}", path.display())))?;
    file.set_len(size)
        .map_err(io_err(format!("sizing {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VmOptions;
    use crate::host::HostInfo;
    use crate::size::GIB;

    fn host() -> HostInfo {
        HostInfo {
            chip: "Test".into(),
            performance_cores: 4,
            efficiency_cores: 6,
            total_cores: 10,
            memory_bytes: 16 * GIB,
        }
    }

    #[test]
    fn create_open_list_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("VMs");
        let cfg = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        let id = cfg.id;
        let b = VmBundle::create(&lib, cfg).unwrap();
        assert_eq!(fs::metadata(b.disk_path()).unwrap().len(), 128 * GIB);
        assert!(b.tpm_dir().is_dir());

        let found = VmBundle::find(&lib, "Win").unwrap();
        assert_eq!(found.config().id, id);
        assert!(matches!(
            VmBundle::find(&lib, "Nope"),
            Err(BundleError::NotFound(_))
        ));

        let again = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        assert!(matches!(
            VmBundle::create(&lib, again),
            Err(BundleError::AlreadyExists(_))
        ));

        let list = VmBundle::list(&lib);
        assert_eq!(list.len(), 1);

        found.delete().unwrap();
        assert!(VmBundle::list(&lib).is_empty());
    }

    #[test]
    fn lock_is_exclusive() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        let b = VmBundle::create(tmp.path(), cfg).unwrap();
        assert!(!b.is_running());
        let lock = b.try_lock().unwrap().expect("first lock");
        // flock locks are per open file description, so a second open in the
        // same process conflicts too.
        assert!(b.is_running());
        assert!(matches!(b.clone().delete(), Err(BundleError::Running)));
        drop(lock);
        assert!(!b.is_running());
    }

    #[test]
    fn save_persists_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        let mut b = VmBundle::create(tmp.path(), cfg).unwrap();
        b.config_mut().setup.install_pending = false;
        b.save().unwrap();
        assert!(
            !VmBundle::open(b.root())
                .unwrap()
                .config()
                .setup
                .install_pending
        );
    }

    #[test]
    fn finish_setup_detaches_discs_and_deletes_the_setup_disc() {
        use crate::config::{Media, MediaKind};
        let tmp = tempfile::tempdir().unwrap();
        let cfg = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        let mut b = VmBundle::create(tmp.path(), cfg).unwrap();
        b.config_mut().media.push(Media {
            kind: MediaKind::Setup,
            path: "setup.iso".into(),
        });
        b.save().unwrap();
        fs::write(b.setup_iso_path(), b"iso").unwrap();

        let done = b.finish_setup().unwrap();
        assert_eq!(
            done,
            FinishedSetup {
                discs_detached: 1,
                setup_disc_deleted: true
            }
        );
        assert!(!b.setup_iso_path().exists());
        let reopened = VmBundle::open(b.root()).unwrap();
        assert!(reopened.config().media.is_empty());
        assert!(!reopened.config().setup.install_pending);
        // A second time is harmless.
        assert!(!b.finish_setup().unwrap().setup_disc_deleted);
    }

    #[test]
    fn duplicate_gets_a_new_identity() {
        use crate::config::{PortForward, Protocol};
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("VMs");
        let mut cfg = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        cfg.network.port_forwards.push(PortForward {
            protocol: Protocol::Tcp,
            host_port: 3389,
            guest_port: 3389,
        });
        let b = VmBundle::create(&lib, cfg).unwrap();
        fs::write(b.nvram_path(), b"vars").unwrap();
        fs::write(b.tpm_dir().join("tpm2-00.permall"), b"tpm").unwrap();
        b.take_snapshot(None).unwrap();

        let c = b.duplicate(&lib, "Win copy").unwrap();
        assert_eq!(c.disk_path(), lib.join("Win copy.perpvm/disk.img"));
        assert_eq!(c.root(), lib.join("Win copy.perpvm"));
        assert_ne!(c.config().id, b.config().id);
        assert_ne!(c.config().mac_address(), b.config().mac_address());
        assert_eq!(c.config().name, "Win copy");
        assert_eq!(c.config().cpu, b.config().cpu);
        assert!(c.config().network.port_forwards.is_empty());
        assert_eq!(fs::metadata(c.disk_path()).unwrap().len(), 128 * GIB);
        assert_eq!(fs::read(c.nvram_path()).unwrap(), b"vars");
        assert_eq!(
            fs::read(c.tpm_dir().join("tpm2-00.permall")).unwrap(),
            b"tpm"
        );
        assert!(c.logs_dir().is_dir());
        assert!(c.snapshots().unwrap().is_empty());
        assert_eq!(
            VmBundle::find(&lib, "Win copy").unwrap().config(),
            c.config()
        );

        assert!(matches!(
            b.duplicate(&lib, "Win copy"),
            Err(BundleError::AlreadyExists(_))
        ));
        assert!(matches!(
            b.duplicate(&lib, "bad/name"),
            Err(BundleError::Config(_))
        ));
        let _engine = b.try_lock().unwrap().unwrap();
        assert!(matches!(
            b.duplicate(&lib, "Other"),
            Err(BundleError::Running)
        ));
    }

    #[test]
    fn rename_moves_the_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("VMs");
        let cfg = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        let mut b = VmBundle::create(&lib, cfg).unwrap();
        let other = VmConfig::new_windows("Taken", &host(), &VmOptions::default()).unwrap();
        VmBundle::create(&lib, other).unwrap();

        b.rename("Work PC").unwrap();
        assert_eq!(b.root(), lib.join("Work PC.perpvm"));
        assert!(!lib.join("Win.perpvm").exists());
        assert_eq!(
            VmBundle::find(&lib, "Work PC").unwrap().config().name,
            "Work PC"
        );
        assert!(matches!(
            b.rename("Taken"),
            Err(BundleError::AlreadyExists(_))
        ));
        assert!(matches!(b.rename(""), Err(BundleError::Config(_))));
        b.rename("Work PC").unwrap();

        let _engine = b.try_lock().unwrap().unwrap();
        assert!(matches!(b.rename("Else"), Err(BundleError::Running)));
    }

    #[test]
    fn grow_disk_only_grows() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("VMs");
        let cfg = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        let mut b = VmBundle::create(&lib, cfg).unwrap();
        b.grow_disk(256 * GIB).unwrap();
        assert_eq!(fs::metadata(b.disk_path()).unwrap().len(), 256 * GIB);
        assert_eq!(
            VmBundle::open(b.root()).unwrap().config().disk.size_bytes,
            256 * GIB
        );
        b.grow_disk(256 * GIB).unwrap();
        assert!(matches!(
            b.grow_disk(100 * GIB),
            Err(BundleError::DiskShrink { .. })
        ));
        let _engine = b.try_lock().unwrap().unwrap();
        assert!(matches!(b.grow_disk(300 * GIB), Err(BundleError::Running)));
    }

    #[test]
    fn a_suspended_vm_keeps_its_hardware() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("VMs");
        let cfg = VmConfig::new_windows("Win", &host(), &VmOptions::default()).unwrap();
        let mut b = VmBundle::create(&lib, cfg).unwrap();
        assert!(!b.is_suspended());
        fs::write(b.saved_state_path(), "state").unwrap();
        assert!(b.is_suspended());
        assert!(matches!(
            b.grow_disk(256 * GIB),
            Err(BundleError::Suspended)
        ));
        assert!(matches!(b.finish_setup(), Err(BundleError::Suspended)));
        assert!(matches!(b.take_snapshot(None), Err(BundleError::Suspended)));
        assert!(matches!(
            b.duplicate(&lib, "Copy"),
            Err(BundleError::Suspended)
        ));
        fs::remove_file(b.saved_state_path()).unwrap();
        b.take_snapshot(None).unwrap();
    }
}
