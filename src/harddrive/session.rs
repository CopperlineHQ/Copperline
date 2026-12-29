// SPDX-License-Identifier: GPL-3.0-or-later

//! Session disks share immutable sectors; rollback records only writes.
//! The base identifier resolves only within this process. These references
//! require the matching base to be loaded first; they do not transfer media.
//! The exception is a disk marked [`SessionImage::carry_base`], whose states
//! hold the base as well and so load anywhere.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use serde::{Deserialize, Serialize};

type Bases = BTreeMap<[u8; 32], Weak<Vec<u8>>>;

fn bases() -> &'static Mutex<Bases> {
    static BASES: OnceLock<Mutex<Bases>> = OnceLock::new();
    BASES.get_or_init(Mutex::default)
}

#[derive(Clone)]
pub(super) struct SessionImage {
    base: Arc<Vec<u8>>,
    id: [u8; 32],
    writes: BTreeMap<u64, Vec<u8>>,
    read_only: bool,
    /// Whether serializing the disk includes `base`.
    carries_base: bool,
}

#[derive(Serialize, Deserialize)]
struct State<W = BTreeMap<u64, Vec<u8>>, B = Vec<u8>> {
    id: [u8; 32],
    writes: W,
    read_only: bool,
    #[serde(default)]
    base: Option<B>,
}

impl Serialize for SessionImage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        State {
            id: self.id,
            writes: &self.writes,
            read_only: self.read_only,
            base: self.carries_base.then_some(self.base.as_slice()),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SessionImage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let state: State = State::deserialize(deserializer)?;
        let carries_base = state.base.is_some();
        let base = match state.base {
            Some(bytes) => {
                if bytes.len() % super::SECTOR_SIZE != 0
                    || crate::netplay::digest(&bytes) != state.id
                {
                    return Err(serde::de::Error::custom("damaged session disk"));
                }
                share_base(state.id, bytes)
            }
            None => bases()
                .lock()
                .unwrap()
                .get(&state.id)
                .and_then(Weak::upgrade)
                .ok_or_else(|| {
                    serde::de::Error::custom("netplay disk is no longer available in this process")
                })?,
        };
        if state.writes.iter().any(|(&sector, bytes)| {
            sector >= (base.len() / super::SECTOR_SIZE) as u64 || bytes.len() != super::SECTOR_SIZE
        }) {
            return Err(serde::de::Error::custom("invalid netplay disk sector"));
        }
        Ok(Self {
            base,
            id: state.id,
            writes: state.writes,
            read_only: state.read_only,
            carries_base,
        })
    }
}

/// The one copy of a base every disk with the same contents uses.
fn share_base(id: [u8; 32], bytes: Vec<u8>) -> Arc<Vec<u8>> {
    let mut bases = bases().lock().unwrap();
    bases.retain(|_, base| base.strong_count() != 0);
    let base = bases
        .get(&id)
        .and_then(Weak::upgrade)
        .unwrap_or_else(|| Arc::new(bytes));
    bases.insert(id, Arc::downgrade(&base));
    base
}

impl SessionImage {
    pub(super) fn overlay(&self) -> anyhow::Result<Vec<u8>> {
        let mut bytes = b"CLSECT01".to_vec();
        let writes = State::<_, &[u8]> {
            id: self.id,
            writes: &self.writes,
            read_only: self.read_only,
            base: None,
        };
        crate::savestate::chunk::encode(&writes, &mut bytes)?;
        Ok(bytes)
    }
    pub(super) fn restore_overlay(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        anyhow::ensure!(
            bytes.starts_with(b"CLSECT01"),
            "unsupported session overlay"
        );
        let restored: Self = crate::savestate::chunk::decode(&bytes[8..])?;
        anyhow::ensure!(
            restored.id == self.id && restored.read_only == self.read_only,
            "session overlay belongs to another disk"
        );
        self.writes = restored.writes;
        Ok(())
    }

    /// SHA-256 of the disk as it was before anything was written to it.
    pub(super) fn id(&self) -> [u8; 32] {
        self.id
    }
    /// Put the whole disk in save states, not only what was written to it.
    /// For a host that cannot be counted on to have the disk again.
    pub(super) fn carry_base(&mut self) {
        self.carries_base = true;
    }

    pub(super) fn read_only(&self) -> bool {
        self.read_only
    }
    pub(super) fn set_read_only(&mut self, value: bool) {
        self.read_only = value;
    }
    pub(super) fn new(bytes: Vec<u8>, read_only: bool) -> Self {
        let id = crate::netplay::digest(&bytes);
        Self {
            base: share_base(id, bytes),
            id,
            writes: BTreeMap::new(),
            read_only,
            carries_base: false,
        }
    }

    pub(super) fn read(&self, sector: u64, out: &mut [u8]) -> std::io::Result<()> {
        let offset = self.offset(sector)?;
        let data = self
            .writes
            .get(&sector)
            .map(Vec::as_slice)
            .unwrap_or(&self.base[offset..offset + super::SECTOR_SIZE]);
        out[..super::SECTOR_SIZE].copy_from_slice(data);
        Ok(())
    }

    pub(super) fn write(&mut self, sector: u64, data: &[u8]) -> std::io::Result<()> {
        let offset = self.offset(sector)?;
        if self.read_only {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "session disk is read-only",
            ));
        }
        let data = &data[..super::SECTOR_SIZE];
        if data == &self.base[offset..offset + super::SECTOR_SIZE] {
            self.writes.remove(&sector);
        } else {
            self.writes.insert(sector, data.to_vec());
        }
        Ok(())
    }

    fn offset(&self, sector: u64) -> std::io::Result<usize> {
        if sector >= (self.base.len() / super::SECTOR_SIZE) as u64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "sector outside session disk",
            ));
        }
        Ok(sector as usize * super::SECTOR_SIZE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_overlays_check_the_base_and_complete_payload() {
        let mut source = SessionImage::new(vec![0; 1024], false);
        source.write(1, &[7; 512]).unwrap();
        let bytes = source.overlay().unwrap();
        let mut other = SessionImage::new(vec![1; 1024], false);
        assert!(other.restore_overlay(&bytes).is_err());
        assert!(source.restore_overlay(&bytes[..bytes.len() - 1]).is_err());
        let mut restored = SessionImage::new(vec![0; 1024], false);
        restored.restore_overlay(&bytes).unwrap();
        let mut sector = [0; 512];
        restored.read(1, &mut sector).unwrap();
        assert_eq!(sector, [7; 512]);
    }

    #[test]
    fn checkpoint_restores_writes_without_copying_the_disk() {
        let mut disk = SessionImage::new(vec![0; 8 * 1024 * 1024], false);
        disk.write(3, &[7; 512]).unwrap();
        let checkpoint = bincode::serialize(&disk).unwrap();
        assert!(checkpoint.len() < 1024);
        disk.write(3, &[8; 512]).unwrap();
        let restored: SessionImage = bincode::deserialize(&checkpoint).unwrap();
        assert!(Arc::ptr_eq(&disk.base, &restored.base));
        let mut data = [0; 512];
        restored.read(3, &mut data).unwrap();
        assert_eq!(data, [7; 512]);
        disk.read(3, &mut data).unwrap();
        assert_eq!(data, [8; 512]);
        disk.write(3, &[0; 512]).unwrap();
        assert!(disk.writes.is_empty());
    }

    #[test]
    fn a_disk_that_carries_its_base_restores_without_it() {
        let encode = |disk: &SessionImage| {
            let mut bytes = Vec::new();
            crate::savestate::chunk::encode(disk, &mut bytes).unwrap();
            bytes
        };
        // Contents of its own: the registry of bases is process-wide.
        let mut disk = SessionImage::new([0xC4; 512].repeat(4), false);
        disk.write(1, &[7; 512]).unwrap();
        let without = encode(&disk);
        disk.carry_base();
        let with = encode(&disk);
        let overlay = disk.overlay().unwrap();
        assert!(overlay.len() < 1024, "an overlay is only the writes");
        drop(disk);

        let gone = crate::savestate::chunk::decode::<SessionImage>(&without);
        assert!(gone.is_err());
        let restored: SessionImage = crate::savestate::chunk::decode(&with).unwrap();
        let mut sector = [0; 512];
        restored.read(1, &mut sector).unwrap();
        assert_eq!(sector, [7; 512]);
        restored.read(2, &mut sector).unwrap();
        assert_eq!(sector, [0xC4; 512]);
        // It goes on carrying it: a state of the restored machine is whole.
        assert_eq!(encode(&restored), with);

        let mut damaged = with.clone();
        let at = damaged.iter().rposition(|&b| b == 0xC4).unwrap();
        damaged[at] ^= 1;
        assert!(crate::savestate::chunk::decode::<SessionImage>(&damaged).is_err());
    }

    #[test]
    fn disk_protection_and_bounds_survive_restore() {
        let disk = SessionImage::new(vec![1; 512], true);
        let mut restored: SessionImage =
            bincode::deserialize(&bincode::serialize(&disk).unwrap()).unwrap();
        assert!(restored.write(0, &[0; 512]).is_err());
        assert!(restored.read(u64::MAX, &mut [0; 512]).is_err());
        assert!(restored.write(u64::MAX, &[0; 512]).is_err());
    }
}
