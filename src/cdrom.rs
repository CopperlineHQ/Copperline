// SPDX-License-Identifier: GPL-3.0-or-later

//! CD image backend: cue/bin, NRG, and CHD parsing and sector access.
//!
//! Supports single-file and multi-file cue layouts with MODE1/2048,
//! MODE1/2352, MODE2/2336, MODE2/2352, AUDIO, and CDG tracks, including INDEX 00 pregaps stored in
//! the files and PREGAP/POSTGAP gaps that are not (they read as zero
//! fill, like a CHD's unstored gaps). A `FILE` is `BINARY` (raw sector
//! bytes) or, for audio tracks, `WAVE` or `MP3` -- the packaged form a
//! disc's audio tracks often come in -- which the `audio` child module
//! decodes to CD-DA sectors on demand. INDEX times are file-relative
//! running time at 75 sectors per second regardless of each track's
//! sector size; the disc address space is the concatenation of all files
//! and gaps in cue order. A bare `.iso` image (2048-byte cooked data
//! sectors, no cue sheet) loads as a single-track data disc, and a `.chd`
//! loads through the compressed CHD backend in the `chd` child module. Nero
//! `.nrg` images use their footer's CUE/DAO or ETN layout to address the same
//! plain-file extent backend. A host CD/DVD drive (`D:`, `/dev/sr0`,
//! `/dev/disk4`) stands in for an image anywhere one is taken: the `host`
//! child module reads the disc in it.

use anyhow::{bail, Context, Result};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

mod audio;
mod chd;
pub mod host;
pub mod media;
#[cfg(feature = "cd-mp3")]
mod mp3;
mod nrg;
pub(crate) mod subcode;
mod wav;

pub use audio::FileFormat;
use media::MediaFile;
pub use subcode::SUBCODE_FRAME_BYTES;

pub const SECTORS_PER_SECOND: u32 = 75;
pub const DATA_SECTOR_BYTES: usize = 2048;
pub const MODE2_SECTOR_BYTES: usize = 2336;
pub const RAW_SECTOR_BYTES: usize = 2352;
/// Standard lead-in offset: LBA 0 is MSF 00:02:00 on a real disc.
pub const LEADIN_SECTORS: u32 = 150;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TrackKind {
    /// 2048-byte user-data sectors (cooked).
    Mode1_2048,
    /// 2352-byte raw sectors carrying 2048 bytes of user data at +16.
    Mode1_2352,
    /// 2352-byte CD-DA sectors.
    Audio,
    /// 2336-byte Mode 2 sectors, stored without sync and address header.
    Mode2_2336,
    /// Complete 2352-byte raw Mode 2 sectors.
    Mode2_2352,
}

impl TrackKind {
    pub fn sector_bytes(self) -> usize {
        match self {
            TrackKind::Mode1_2048 => DATA_SECTOR_BYTES,
            TrackKind::Mode2_2336 => MODE2_SECTOR_BYTES,
            TrackKind::Mode1_2352 | TrackKind::Mode2_2352 | TrackKind::Audio => RAW_SECTOR_BYTES,
        }
    }

    pub fn is_data(self) -> bool {
        !matches!(self, TrackKind::Audio)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CdTrack {
    pub number: u8,
    pub kind: TrackKind,
    /// Disc sector of the track's INDEX 01 (where the TOC points).
    pub start_sector: u32,
    /// Sectors from INDEX 01 to the end of the track's region.
    pub sector_count: u32,
}

/// A contiguous run of equally-sized sectors on the disc: one track's
/// stored region in one image file (including its in-file INDEX 00
/// pregap), or an unstored PREGAP/POSTGAP.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Extent {
    disc_start: u32,
    sector_count: u32,
    kind: TrackKind,
    storage: Storage,
}

/// Where an extent's sectors come from.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
enum Storage {
    /// `kind.sector_bytes()` per sector from `byte_offset` on in the
    /// source's byte space.
    Source { source: usize, byte_offset: u64 },
    /// A PREGAP/POSTGAP no file holds: zero fill.
    Gap,
    /// A cue sheet `CDG` track: each sector is its 2352 audio bytes
    /// followed by its 96 subcode bytes, one symbol per byte as the
    /// drive reads them.
    SourceWithSubcode { source: usize, byte_offset: u64 },
}

/// Bytes one sector of a `CDG` track takes in its file.
const CDG_SECTOR_BYTES: u64 = (RAW_SECTOR_BYTES + SUBCODE_FRAME_BYTES) as u64;

#[derive(Debug)]
pub struct CdImage {
    tracks: Vec<CdTrack>,
    total_sectors: u32,
    backend: Backend,
    /// `disk.fault.*`'s policy set (`docs/debugger/disk-fault.md`),
    /// including it -- part of `CdImageState` (`state.save`/
    /// `state.load`), see that enum's own `fault` field doc comment.
    /// Boxed (unlike `HardDriveImage::fault`): `CdImage` lives inside
    /// `ScsiTarget::CdRom`/`AtaDevice::Atapi`, whose sibling variants
    /// (`Disk(ScsiDisk)`/`Disk(IdeDrive)`) are already smaller, so an
    /// inline `FaultPolicySet` (`Stats`'s dozen-plus `u64` counters alone)
    /// pushed those enums' largest-variant gap past clippy's
    /// `large_enum_variant` threshold.
    pub fault: Box<crate::diskfault::FaultPolicySet>,
}

/// Sector storage behind a `CdImage`: cue sheet files (or a bare ISO)
/// addressed by extent, a compressed CHD hunk store, or the disc in a host
/// optical drive.
#[derive(Debug)]
enum Backend {
    Bin(BinBackend),
    Chd(Box<chd::ChdImage>),
    Host(std::sync::Arc<host::HostCd>),
}

/// The plain-file backend shared by cue sheets and bare ISO images.
#[derive(Debug)]
struct BinBackend {
    sources: Vec<Source>,
    extents: Vec<Extent>,
    /// The image file's stored subcode, when a `.sub` file sits beside it.
    subcode: Option<SubFile>,
}

/// A CloneCD-style `.sub` file: 96 bytes of subcode for every sector of
/// the image file it sits beside, in the image's own sector order, each
/// frame stored channel after channel (see [`subcode`]).
#[derive(Debug)]
struct SubFile {
    path: PathBuf,
    file: MediaFile,
    /// Sector size of the image file the frames are counted against.
    sector_bytes: u64,
}

impl SubFile {
    /// Open `path` as the subcode of an image of `sectors` sectors.
    fn open(path: &Path, sectors: u64, sector_bytes: u64) -> Result<Self> {
        let file =
            MediaFile::open(path).with_context(|| format!("opening subcode {}", path.display()))?;
        let len = file
            .len()
            .with_context(|| format!("stat {}", path.display()))?;
        if len != sectors * SUBCODE_FRAME_BYTES as u64 {
            bail!(
                "{}: {len} bytes is not 96 bytes of subcode for each of the image's \
                 {sectors} sectors",
                path.display()
            );
        }
        crate::hostbind::opened(crate::hostbind::Kind::Cd, path);
        Ok(Self {
            path: path.to_path_buf(),
            file,
            sector_bytes,
        })
    }

    fn read(&mut self, frame: u64) -> Result<[u8; SUBCODE_FRAME_BYTES]> {
        let mut stored = [0u8; SUBCODE_FRAME_BYTES];
        self.file
            .seek(SeekFrom::Start(frame * SUBCODE_FRAME_BYTES as u64))?;
        self.file.read_exact(&mut stored)?;
        Ok(subcode::from_channel_order(&stored))
    }
}

/// One `FILE` of a cue sheet (or the bare ISO itself) as sector storage.
#[derive(Debug)]
struct Source {
    /// Host path, kept so a save state can reattach the (read-only) file.
    path: PathBuf,
    format: FileFormat,
    /// Bytes the cue layout sees: the file size for BINARY, the decoded
    /// CD-DA length rounded up to whole sectors for an audio format.
    byte_len: u64,
    data: SourceData,
}

#[derive(Debug)]
enum SourceData {
    /// Raw sector bytes straight from the file.
    Binary(MediaFile),
    /// An audio file decoded to CD-DA sectors.
    Audio(Box<audio::AudioSource>),
}

impl Source {
    fn open(path: &Path, format: FileFormat) -> Result<Self> {
        let file = MediaFile::open(path)
            .with_context(|| format!("opening CD image {}", path.display()))?;
        let (data, byte_len) = match format {
            FileFormat::Binary => {
                let len = file
                    .len()
                    .with_context(|| format!("stat {}", path.display()))?;
                (SourceData::Binary(file), len)
            }
            FileFormat::Wave | FileFormat::Mp3 => {
                let audio = audio::AudioSource::open(file, path, format)?;
                let len = audio.byte_len();
                (SourceData::Audio(Box::new(audio)), len)
            }
        };
        crate::hostbind::opened(crate::hostbind::Kind::Cd, path);
        Ok(Self {
            path: path.to_path_buf(),
            format,
            byte_len,
            data,
        })
    }

    /// Read `buf.len()` bytes at `offset`. An audio source serves whole
    /// CD-DA sectors, so there `offset` is sector-aligned and `buf` one
    /// sector long (the cue layout only ever addresses it that way).
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        match &mut self.data {
            SourceData::Binary(file) => {
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(buf)?;
                Ok(())
            }
            SourceData::Audio(audio) => {
                debug_assert!(offset.is_multiple_of(RAW_SECTOR_BYTES as u64));
                let sector = u32::try_from(offset / RAW_SECTOR_BYTES as u64)
                    .with_context(|| format!("{}: sector offset {offset}", self.path.display()))?;
                audio.read_sector(sector, buf)
            }
        }
    }

    /// Have the `len` bytes [`Self::read_at`] would read from `offset` on
    /// ready; see [`CdImage::request`].
    fn request(&self, offset: u64, len: u64) -> bool {
        match &self.data {
            SourceData::Binary(file) => file.request(offset, len),
            SourceData::Audio(audio) => {
                let sector = offset / RAW_SECTOR_BYTES as u64;
                audio.request(sector, len.div_ceil(RAW_SECTOR_BYTES as u64))
            }
        }
    }

    fn spec(&self) -> Result<SourceSpec> {
        Ok(SourceSpec {
            path: state_path(&self.path, false)?,
            format: self.format,
            byte_len: self.byte_len,
        })
    }
}

/// Serde shadow of a `Source`: the file is read-only, so only its path
/// and format are stored and deserialization reopens it (re-indexing an
/// audio file), checking it still has the length the layout was built
/// on.
#[derive(serde::Serialize, serde::Deserialize)]
struct SourceSpec {
    path: PathBuf,
    format: FileFormat,
    byte_len: u64,
}

impl SourceSpec {
    fn reopen(&self) -> Result<Source> {
        let path = state_path(&self.path, true)?;
        crate::hostbind::restored(crate::hostbind::Kind::Cd, &path);
        let source = Source::open(&path, self.format)?;
        if source.byte_len != self.byte_len {
            bail!(
                "{} changed since the state was saved ({} bytes of sector data, was {})",
                self.path.display(),
                source.byte_len,
                self.byte_len
            );
        }
        Ok(source)
    }
}

/// Serde shadow of `CdImage`: the image files are read-only, so only
/// their paths are stored and deserialization reopens them (a CHD also
/// re-reads its header and track metadata). `fault` travels regardless
/// of backend -- `disk.fault.*`'s own requirement ("`state.save`
/// includes the held-write queues, rule counters and generator state"),
/// `#[serde(default)]` per variant so a state saved before this field
/// existed still loads, with no policies installed.
#[derive(serde::Serialize, serde::Deserialize)]
enum CdImageState {
    Bin {
        sources: Vec<SourceSpec>,
        tracks: Vec<CdTrack>,
        extents: Vec<Extent>,
        total_sectors: u32,
        #[serde(default)]
        fault: Box<crate::diskfault::FaultPolicySet>,
        /// The `.sub` file the image was loaded with, reopened like the
        /// sources so a resumed run reads the same subcode.
        #[serde(default)]
        subcode: Option<PathBuf>,
    },
    Chd {
        path: PathBuf,
        #[serde(default)]
        fault: Box<crate::diskfault::FaultPolicySet>,
    },
    /// A host drive is reopened by name, and the table of contents and
    /// fingerprint recorded here are what prove the disc in it now is the
    /// one the state was saved with. `released` is a drive the machine had
    /// let go (its emulated tray open): resuming opens it only when the
    /// guest reads it again, since the disc may be out of it.
    Host {
        drive: String,
        toc: host::Toc,
        fingerprint: Option<String>,
        released: bool,
        tracks: Vec<CdTrack>,
        total_sectors: u32,
        #[serde(default)]
        fault: Box<crate::diskfault::FaultPolicySet>,
    },
    /// Local snapshots only. A weak reference in the originating machine
    /// resolves this ID. Portable states always use Host above.
    HeldHost {
        id: u64,
        tracks: Vec<CdTrack>,
        total_sectors: u32,
        fault: Box<crate::diskfault::FaultPolicySet>,
    },
}

impl serde::Serialize for CdImage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.backend {
            Backend::Bin(bin) => CdImageState::Bin {
                sources: bin
                    .sources
                    .iter()
                    .map(Source::spec)
                    .collect::<Result<_>>()
                    .map_err(serde::ser::Error::custom)?,
                tracks: self.tracks.clone(),
                extents: bin.extents.clone(),
                total_sectors: self.total_sectors,
                fault: self.fault.clone(),
                subcode: bin
                    .subcode
                    .as_ref()
                    .map(|sub| state_path(&sub.path, false))
                    .transpose()
                    .map_err(serde::ser::Error::custom)?,
            },
            Backend::Chd(chd) => CdImageState::Chd {
                path: state_path(chd.path(), false).map_err(serde::ser::Error::custom)?,
                fault: self.fault.clone(),
            },
            Backend::Host(drive) => {
                if let Some(id) = drive.snapshot_id() {
                    CdImageState::HeldHost {
                        id,
                        tracks: self.tracks.clone(),
                        total_sectors: self.total_sectors,
                        fault: self.fault.clone(),
                    }
                } else {
                    CdImageState::Host {
                        drive: drive.name().to_string(),
                        toc: drive.toc().clone(),
                        fingerprint: drive.fingerprint().map(str::to_string),
                        released: drive.is_released(),
                        tracks: self.tracks.clone(),
                        total_sectors: self.total_sectors,
                        fault: self.fault.clone(),
                    }
                }
            }
        }
        .serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for CdImage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match CdImageState::deserialize(deserializer)? {
            CdImageState::Bin {
                sources,
                tracks,
                extents,
                total_sectors,
                fault,
                subcode,
            } => {
                let sources = sources
                    .iter()
                    .map(|spec| {
                        spec.reopen().map_err(|e| {
                            serde::de::Error::custom(format!(
                                "reopening CD image {}: {e:#}",
                                spec.path.display()
                            ))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut bin = BinBackend {
                    sources,
                    extents,
                    subcode: None,
                };
                if let Some(path) = subcode {
                    // Subcode is an extra: an image loads without its
                    // `.sub` file, with regenerated subcode, and so does a
                    // state whose `.sub` file has gone or no longer fits.
                    // Failing here would cost every save state of the disc
                    // for the sake of data most titles never read.
                    let reopened = state_path(&path, true).and_then(|local| {
                        crate::hostbind::restored(crate::hostbind::Kind::Cd, &local);
                        bin.open_subcode(&local)
                    });
                    if let Err(e) = reopened {
                        log::warn!(
                            "cd: the state's subcode file {} cannot be reopened ({e:#}); \
                             continuing with regenerated subcode",
                            path.display()
                        );
                    }
                }
                Ok(Self {
                    tracks,
                    total_sectors,
                    backend: Backend::Bin(bin),
                    fault,
                })
            }
            CdImageState::Chd { path, fault } => state_path(&path, true)
                .and_then(|p| {
                    crate::hostbind::restored(crate::hostbind::Kind::Cd, &p);
                    Self::load_chd(&p)
                })
                .map(|mut img| {
                    img.fault = fault;
                    img
                })
                .map_err(|e| {
                    serde::de::Error::custom(format!(
                        "reopening CD image {}: {e:#}",
                        path.display()
                    ))
                }),
            CdImageState::HeldHost {
                id,
                tracks,
                total_sectors,
                fault,
            } => {
                let drive = host::SnapshotDrives::held(id).map_err(serde::de::Error::custom)?;
                Ok(Self {
                    tracks,
                    total_sectors,
                    backend: Backend::Host(drive),
                    fault,
                })
            }
            CdImageState::Host {
                drive,
                toc,
                fingerprint,
                released,
                tracks,
                total_sectors,
                fault,
            } => {
                crate::hostbind::restored(crate::hostbind::Kind::Cd, Path::new(&drive));
                host::HostCd::restore(&drive, toc, fingerprint, &tracks, total_sectors, released)
                    .map(|backend| Self {
                        tracks,
                        total_sectors,
                        backend: Backend::Host(backend.into()),
                        fault,
                    })
                    .map_err(|e| {
                        serde::de::Error::custom(format!("reopening CD drive {drive}: {e:#}"))
                    })
            }
        }
    }
}

#[derive(Debug)]
struct RawTrack {
    number: u8,
    kind: TrackKind,
    /// A `CDG` track: audio sectors stored with their subcode.
    cdg: bool,
    /// File-relative sector of INDEX 00, when present (pregap start).
    index0: Option<u32>,
    /// File-relative sector of INDEX 01.
    index1: Option<u32>,
    /// Unstored gap sectors before the file region (PREGAP).
    pregap: u32,
    /// Unstored gap sectors after the file region (POSTGAP).
    postgap: u32,
    file_index: usize,
}

impl CdImage {
    /// Load a CD image: a cue sheet (with its BINARY/WAVE/MP3 files), a
    /// bare `.iso` data image, a Nero `.nrg`, or a `.chd` -- or the disc in
    /// the host optical drive `path` names (see [`host`]).
    pub fn load(path: &Path) -> Result<Self> {
        if !media::is_paged() {
            if let Some(drive) = host::drive_name(path) {
                return Self::load_host(&drive);
            }
            if host::names_a_device(path) {
                bail!(
                    "{} is not a CD or DVD drive with a disc in it \
                     (`copperline --list-cd-drives` lists the host's drives)",
                    path.display()
                );
            }
        }
        let ext = path.extension().and_then(|e| e.to_str());
        if ext.is_some_and(|e| e.eq_ignore_ascii_case("chd")) {
            Self::load_chd(path)
        } else if ext.is_some_and(|e| e.eq_ignore_ascii_case("nrg")) {
            nrg::load(path)
        } else if ext.is_some_and(|e| e.eq_ignore_ascii_case("iso")) {
            Self::load_iso(path)
        } else {
            Self::load_cue(path)
        }
    }

    /// Open the disc in the host optical drive `drive` (as
    /// [`host::drive_name`] gives it).
    fn load_host(drive: &str) -> Result<Self> {
        let (backend, tracks, total_sectors) = host::HostCd::open(drive)?;
        Ok(Self {
            tracks,
            total_sectors,
            backend: Backend::Host(backend.into()),
            fault: Box::new(crate::diskfault::FaultPolicySet::default()),
        })
    }

    /// Load a CHD (MAME "Compressed Hunks of Data") CD image.
    fn load_chd(path: &Path) -> Result<Self> {
        let (backend, tracks, total_sectors) = chd::ChdImage::load(path)?;
        crate::hostbind::opened(crate::hostbind::Kind::Cd, path);
        Ok(Self {
            tracks,
            total_sectors,
            backend: Backend::Chd(Box::new(backend)),
            fault: Box::new(crate::diskfault::FaultPolicySet::default()),
        })
    }

    /// Load a bare data image as one MODE1/2048 track.
    fn load_iso(path: &Path) -> Result<Self> {
        let source = Source::open(path, FileFormat::Binary)?;
        let len = source.byte_len;
        if len == 0 || !len.is_multiple_of(DATA_SECTOR_BYTES as u64) {
            bail!(
                "{}: {len} bytes is not a whole number of 2048-byte data sectors",
                path.display()
            );
        }
        let sectors = (len / DATA_SECTOR_BYTES as u64) as u32;
        let mut bin = BinBackend {
            sources: vec![source],
            extents: vec![Extent {
                disc_start: 0,
                sector_count: sectors,
                kind: TrackKind::Mode1_2048,
                storage: Storage::Source {
                    source: 0,
                    byte_offset: 0,
                },
            }],
            subcode: None,
        };
        bin.find_subcode();
        Ok(Self {
            tracks: vec![CdTrack {
                number: 1,
                kind: TrackKind::Mode1_2048,
                start_sector: 0,
                sector_count: sectors,
            }],
            total_sectors: sectors,
            fault: Box::new(crate::diskfault::FaultPolicySet::default()),
            backend: Backend::Bin(bin),
        })
    }

    /// Load a cue sheet and open its image file(s).
    fn load_cue(cue_path: &Path) -> Result<Self> {
        let text = media::read_cue(cue_path)
            .with_context(|| format!("reading cue sheet {}", cue_path.display()))?;
        let dir = cue_path.parent().unwrap_or_else(|| Path::new("."));
        // A byte order mark is not whitespace, so it would otherwise hide
        // the first line's keyword.
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);

        let mut files: Vec<(String, FileFormat)> = Vec::new();
        let mut raw_tracks: Vec<RawTrack> = Vec::new();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            match words.next() {
                Some("FILE") => {
                    let rest = line.trim_start().strip_prefix("FILE").unwrap_or("").trim();
                    // The type word, when present, ends the line; the
                    // name before it may be quoted (with spaces) or bare.
                    let (name, format) = match rest.rsplit_once(char::is_whitespace) {
                        Some((name, word)) if FileFormat::is_cue_type(word) => {
                            let Some(format) = FileFormat::from_cue_type(word) else {
                                bail!(
                                    "{}: FILE type {} is not supported (BINARY, WAVE, MP3)",
                                    cue_path.display(),
                                    word.to_ascii_uppercase()
                                );
                            };
                            (name.trim(), format)
                        }
                        _ => (rest, FileFormat::Binary),
                    };
                    let name = name.trim_matches('"');
                    if name.is_empty() {
                        bail!("{}: FILE line has no file name", cue_path.display());
                    }
                    files.push((name.to_string(), format));
                }
                Some("TRACK") => {
                    let number: u8 = words
                        .next()
                        .and_then(|s| s.parse().ok())
                        .with_context(|| format!("{}: bad TRACK line", cue_path.display()))?;
                    let type_name = words.next();
                    let kind = match type_name {
                        Some("MODE1/2048") => TrackKind::Mode1_2048,
                        Some("MODE1/2352") => TrackKind::Mode1_2352,
                        Some("MODE2/2336") => TrackKind::Mode2_2336,
                        Some("MODE2/2352") => TrackKind::Mode2_2352,
                        // CDG is an audio track whose sectors are stored
                        // with their 96 bytes of subcode (2448 in all).
                        Some("AUDIO" | "CDG") => TrackKind::Audio,
                        other => bail!(
                            "{}: track {} type {:?} is not supported (MODE1/2048, \
                             MODE1/2352, MODE2/2336, MODE2/2352, AUDIO, CDG)",
                            cue_path.display(),
                            number,
                            other
                        ),
                    };
                    let cdg = type_name == Some("CDG");
                    let Some((file_name, format)) = files.last() else {
                        bail!("{}: TRACK before FILE", cue_path.display());
                    };
                    if kind.is_data() && *format != FileFormat::Binary {
                        bail!(
                            "{}: track {} is a data track, but {} is a {} file; \
                             data tracks need a BINARY file",
                            cue_path.display(),
                            number,
                            file_name,
                            format.cue_type()
                        );
                    }
                    if cdg && *format != FileFormat::Binary {
                        bail!(
                            "{}: track {} is a CDG track, but {} is a {} file; \
                             CDG tracks need a BINARY file",
                            cue_path.display(),
                            number,
                            file_name,
                            format.cue_type()
                        );
                    }
                    raw_tracks.push(RawTrack {
                        number,
                        kind,
                        cdg,
                        index0: None,
                        index1: None,
                        pregap: 0,
                        postgap: 0,
                        file_index: files.len() - 1,
                    });
                }
                Some("INDEX") => {
                    let idx: u8 = words.next().and_then(|s| s.parse().ok()).unwrap_or(0xFF);
                    let msf = words
                        .next()
                        .with_context(|| format!("{}: INDEX without time", cue_path.display()))?;
                    let sector = parse_msf(msf)
                        .with_context(|| format!("{}: bad INDEX time {msf}", cue_path.display()))?;
                    let last = raw_tracks
                        .last_mut()
                        .with_context(|| format!("{}: INDEX before TRACK", cue_path.display()))?;
                    match idx {
                        0 => last.index0 = Some(sector),
                        1 => last.index1 = Some(sector),
                        _ => {}
                    }
                }
                Some(word @ ("PREGAP" | "POSTGAP")) => {
                    let msf = words
                        .next()
                        .with_context(|| format!("{}: {word} without time", cue_path.display()))?;
                    let sectors = parse_msf(msf).with_context(|| {
                        format!("{}: bad {word} time {msf}", cue_path.display())
                    })?;
                    let last = raw_tracks
                        .last_mut()
                        .with_context(|| format!("{}: {word} before TRACK", cue_path.display()))?;
                    if word == "PREGAP" {
                        last.pregap = sectors;
                    } else {
                        last.postgap = sectors;
                    }
                }
                // CATALOG / PERFORMER / TITLE / REM etc. are ignored.
                _ => {}
            }
        }
        if raw_tracks.is_empty() {
            bail!("{}: no tracks", cue_path.display());
        }
        for track in &raw_tracks {
            if track.index1.is_none() {
                bail!(
                    "{}: track {} has no INDEX 01",
                    cue_path.display(),
                    track.number
                );
            }
        }

        let paths: Vec<PathBuf> = files.iter().map(|(name, _)| dir.join(name)).collect();
        if let Some(path) = media::mistaken_path(&paths) {
            bail!(
                "opening CD image {}: not among the files supplied for the disc",
                path.display()
            );
        }
        let mut sources = Vec::with_capacity(files.len());
        for (path, (_, format)) in paths.iter().zip(&files) {
            sources.push(Source::open(path, *format)?);
        }

        // Lay the files out back to back on the disc. Within one file,
        // each track's region runs from its INDEX 00 (or INDEX 01) to
        // the next track's region start or the file's end; sector sizes
        // may differ per track, so byte offsets accumulate region by
        // region and the file size must come out exact. PREGAP/POSTGAP
        // sectors occupy disc addresses around a region without file
        // bytes behind them.
        let mut tracks = Vec::with_capacity(raw_tracks.len());
        let mut extents: Vec<Extent> = Vec::with_capacity(raw_tracks.len());
        let mut disc = 0u32;
        let advance = |disc: &mut u32, sectors: u32| -> Result<()> {
            *disc = disc.checked_add(sectors).with_context(|| {
                format!(
                    "{}: cue layout exceeds the disc address space",
                    cue_path.display()
                )
            })?;
            Ok(())
        };
        let mut i = 0usize;
        while i < raw_tracks.len() {
            let file_index = raw_tracks[i].file_index;
            let mut in_file = i;
            while in_file < raw_tracks.len() && raw_tracks[in_file].file_index == file_index {
                in_file += 1;
            }
            let file_tracks = &raw_tracks[i..in_file];
            let file_len = sources[file_index].byte_len;
            let mut byte_offset = 0u64;
            for (j, track) in file_tracks.iter().enumerate() {
                // Bytes a sector of this track takes in the file.
                let stride = match track.cdg {
                    true => CDG_SECTOR_BYTES,
                    false => track.kind.sector_bytes() as u64,
                };
                if track.pregap > 0 {
                    extents.push(Extent {
                        disc_start: disc,
                        sector_count: track.pregap,
                        kind: track.kind,
                        storage: Storage::Gap,
                    });
                    advance(&mut disc, track.pregap)?;
                }
                let first_index = track.index0.unwrap_or_else(|| track.index1.unwrap());
                let index1 = track.index1.unwrap();
                if index1 < first_index {
                    bail!(
                        "{}: track {} INDEX 01 before INDEX 00",
                        cue_path.display(),
                        track.number
                    );
                }
                // INDEX times are positions within the file, and the file
                // is laid out whole. Its first track therefore owns the
                // file from byte 0: sectors ahead of that track's first
                // index are its pregap, not skipped, or every later track
                // in the file would land that many sectors early.
                let region_start = if j == 0 { 0 } else { first_index };
                let region_end_sector = match file_tracks.get(j + 1) {
                    Some(next) => next.index0.unwrap_or_else(|| next.index1.unwrap()),
                    None => {
                        // Earlier tracks' INDEX values come straight from
                        // the (untrusted) cue sheet; a corrupt/crafted one
                        // can claim more bytes than the file actually has,
                        // which would underflow this subtraction.
                        let Some(remaining) = file_len.checked_sub(byte_offset) else {
                            bail!(
                                "{}: track {} starts {} bytes past the end of {}",
                                cue_path.display(),
                                track.number,
                                byte_offset.saturating_sub(file_len),
                                files[file_index].0,
                            );
                        };
                        if !remaining.is_multiple_of(stride) {
                            bail!(
                                "{}: track {} does not end on a sector boundary",
                                cue_path.display(),
                                track.number
                            );
                        }
                        let sectors = u32::try_from(remaining / stride)
                            .ok()
                            .and_then(|s| region_start.checked_add(s))
                            .with_context(|| {
                                format!(
                                    "{}: cue layout exceeds the disc address space",
                                    cue_path.display()
                                )
                            })?;
                        sectors
                    }
                };
                if region_end_sector < index1 {
                    bail!(
                        "{}: track {} INDEX times are not monotonic",
                        cue_path.display(),
                        track.number
                    );
                }
                let region_sectors = region_end_sector - region_start;
                extents.push(Extent {
                    disc_start: disc,
                    sector_count: region_sectors,
                    kind: track.kind,
                    storage: match track.cdg {
                        true => Storage::SourceWithSubcode {
                            source: file_index,
                            byte_offset,
                        },
                        false => Storage::Source {
                            source: file_index,
                            byte_offset,
                        },
                    },
                });
                let index1_offset = index1 - region_start;
                let region_start_disc = disc;
                advance(&mut disc, region_sectors)?;
                // The region fits the address space, so INDEX 01 (inside
                // it) does too; the track's length still has to absorb
                // its postgap, which the cue sheet sizes freely.
                let sector_count = (region_sectors - index1_offset)
                    .checked_add(track.postgap)
                    .with_context(|| {
                        format!(
                            "{}: cue layout exceeds the disc address space",
                            cue_path.display()
                        )
                    })?;
                tracks.push(CdTrack {
                    number: track.number,
                    kind: track.kind,
                    start_sector: region_start_disc + index1_offset,
                    sector_count,
                });
                byte_offset += u64::from(region_sectors) * stride;
                if track.postgap > 0 {
                    extents.push(Extent {
                        disc_start: disc,
                        sector_count: track.postgap,
                        kind: track.kind,
                        storage: Storage::Gap,
                    });
                    advance(&mut disc, track.postgap)?;
                }
            }
            if byte_offset != file_len {
                bail!(
                    "{}: cue layout covers {} bytes of {} but the file is {} bytes",
                    cue_path.display(),
                    byte_offset,
                    files[file_index].0,
                    file_len
                );
            }
            i = in_file;
        }
        // Sector headers and the lead-out are addressed LEADIN_SECTORS past
        // the logical block.
        if disc.checked_add(LEADIN_SECTORS).is_none() {
            bail!(
                "{}: cue layout exceeds the disc address space",
                cue_path.display()
            );
        }

        let mut bin = BinBackend {
            sources,
            extents,
            subcode: None,
        };
        bin.find_subcode();
        Ok(Self {
            tracks,
            total_sectors: disc,
            backend: Backend::Bin(bin),
            fault: Box::new(crate::diskfault::FaultPolicySet::default()),
        })
    }

    pub fn tracks(&self) -> &[CdTrack] {
        &self.tracks
    }

    /// Total size of the disc in sectors.
    pub fn total_sectors(&self) -> u32 {
        self.total_sectors
    }

    /// Have everything a read of the `count` sectors from `first` on needs
    /// ready, their stored subcode included. True when it is, which it
    /// always is for an image in host files; for one in
    /// [`media::PagedMedia`], false means the missing blocks are now on its
    /// request list and a read of those sectors would fail. Sectors off the
    /// disc need nothing.
    pub fn request(&self, first: u32, count: u32) -> bool {
        match &self.backend {
            Backend::Bin(bin) => bin.request(first, count),
            Backend::Chd(chd) => chd.request(first, count),
            Backend::Host(_) => true,
        }
    }

    /// The track kind covering `sector`, if it is on the disc.
    fn sector_kind(&self, sector: u32) -> Option<TrackKind> {
        match &self.backend {
            Backend::Bin(bin) => bin.extent_for_sector(sector).map(|e| e.kind),
            Backend::Chd(chd) => chd.sector_kind(sector),
            Backend::Host(drive) => drive.sector_kind(sector),
        }
    }

    /// Read the stored payload of `sector`: `buf` must be the track
    /// kind's `sector_bytes()` long, and comes back in disc byte order.
    fn read_payload(&mut self, sector: u32, buf: &mut [u8]) -> Result<()> {
        match &mut self.backend {
            Backend::Bin(bin) => bin.read_payload(sector, buf),
            Backend::Chd(chd) => chd.read_payload(sector, buf),
            Backend::Host(drive) => drive.read_payload(sector, buf),
        }
    }

    /// Read the 2048 bytes of user data in a data sector. Fails on audio
    /// tracks. Faulted exactly like `HardDriveImage::read_sector`: the real
    /// read happens first (a read has no write-ordering hazard to guard),
    /// then the policy set may corrupt/fail the result -- CD is read-only
    /// medium, so only the read-side actions (`corrupt`/`error`/`delay`/
    /// `cut`) ever reach this path; nothing calls `on_write` for a CD
    /// target at all, so a policy rule selecting `op: write` against one
    /// is schema-valid but unreachable rather than specially rejected --
    /// `stale` in particular can never arm here either, since arming is
    /// `on_write`'s doing (`FaultPolicySet::on_write`'s `Action::Stale`
    /// arm) and nothing ever writes to a CD target to trigger it.
    pub fn read_data_sector(
        &mut self,
        sector: u32,
        buf: &mut [u8; DATA_SECTOR_BYTES],
    ) -> Result<()> {
        self.read_data_sector_real(sector, buf)?;
        self.apply_read_fault(sector, buf)
    }

    /// Applies the fault policy set to bytes a real read already put in
    /// `buf`, in place -- shared by `read_data_sector`/`read_audio_sector`/
    /// `read_raw_sector` so CDDA playback and SCSI raw-mode reads are
    /// faulted exactly like cooked data reads, not silently exempt from
    /// `disk.fault.set`'s read-side actions.
    fn apply_read_fault(&mut self, sector: u32, buf: &mut [u8]) -> Result<()> {
        if self.fault.is_empty() {
            return Ok(());
        }
        let len = buf.len();
        match self.fault.on_read(u64::from(sector), buf, len) {
            crate::diskfault::Outcome::Proceed | crate::diskfault::Outcome::DoneOk => Ok(()),
            crate::diskfault::Outcome::ProceedWith(data) => {
                let n = data.len().min(buf.len());
                buf[..n].copy_from_slice(&data[..n]);
                Ok(())
            }
            // Not `bail!`: a plain string error can't be told apart from
            // any other read failure, so a caller wanting the exact code
            // (`crate::diskfault::fault_error_code_anyhow`, used by the
            // SCSI CD target to pick a sense key) needs the typed error
            // itself, not just its message.
            crate::diskfault::Outcome::Fail(code) => {
                Err(crate::diskfault::FaultIoError(code).into())
            }
        }
    }

    fn read_data_sector_real(
        &mut self,
        sector: u32,
        buf: &mut [u8; DATA_SECTOR_BYTES],
    ) -> Result<()> {
        let kind = self
            .sector_kind(sector)
            .with_context(|| format!("sector {sector} beyond end of disc"))?;
        match kind {
            TrackKind::Mode1_2048 => self.read_payload(sector, buf),
            TrackKind::Mode1_2352 => {
                let mut raw = [0u8; RAW_SECTOR_BYTES];
                self.read_payload(sector, &mut raw)?;
                buf.copy_from_slice(&raw[16..16 + DATA_SECTOR_BYTES]);
                Ok(())
            }
            TrackKind::Mode2_2336 => {
                let mut mode2 = [0u8; MODE2_SECTOR_BYTES];
                self.read_payload(sector, &mut mode2)?;
                // CD-ROM XA repeats an eight-byte subheader before the
                // Form 1/2 user-data field. Cooked callers always request
                // 2048 bytes; sustained Form 2 streams use read_raw_sector.
                buf.copy_from_slice(&mode2[8..8 + DATA_SECTOR_BYTES]);
                Ok(())
            }
            TrackKind::Mode2_2352 => {
                let mut raw = [0u8; RAW_SECTOR_BYTES];
                self.read_payload(sector, &mut raw)?;
                buf.copy_from_slice(&raw[24..24 + DATA_SECTOR_BYTES]);
                Ok(())
            }
            TrackKind::Audio => bail!("sector {sector} is in an audio track"),
        }
    }

    /// Read one 2352-byte raw sector from an audio track.
    pub fn read_audio_sector(
        &mut self,
        sector: u32,
        buf: &mut [u8; RAW_SECTOR_BYTES],
    ) -> Result<()> {
        let kind = self
            .sector_kind(sector)
            .with_context(|| format!("sector {sector} beyond end of disc"))?;
        if kind.is_data() {
            bail!("sector {sector} is in a data track");
        }
        self.read_payload(sector, buf)?;
        self.apply_read_fault(sector, buf)
    }

    /// Read one full 2352-byte raw frame at `sector`, whatever the track
    /// type: raw images are copied through; cooked (2048-byte) data
    /// sectors get a complete Mode 1 frame with sync, BCD MSF header,
    /// EDC, and P/Q error-correction parity.
    pub fn read_raw_sector(&mut self, sector: u32, buf: &mut [u8; RAW_SECTOR_BYTES]) -> Result<()> {
        let kind = self
            .sector_kind(sector)
            .with_context(|| format!("sector {sector} beyond end of disc"))?;
        match kind {
            TrackKind::Mode1_2352 | TrackKind::Mode2_2352 | TrackKind::Audio => {
                self.read_payload(sector, buf)?;
            }
            TrackKind::Mode1_2048 => {
                let mut data = [0u8; DATA_SECTOR_BYTES];
                self.read_payload(sector, &mut data)?;
                synthesize_mode1_sector(sector, &data, buf);
            }
            TrackKind::Mode2_2336 => {
                let mut data = [0u8; MODE2_SECTOR_BYTES];
                self.read_payload(sector, &mut data)?;
                synthesize_mode2_sector(sector, &data, buf);
            }
        }
        self.apply_read_fault(sector, buf)
    }

    /// The subcode frame the pickup reads with `sector`, one symbol per
    /// byte (P in bit 7 ... W in bit 0). R-W come from the image when it
    /// stored them (a `.sub` file, a CHD with raw subcode) and are blank
    /// otherwise; Q is the image's when its CRC checks, and otherwise the
    /// position regenerated from the track layout. See [`subcode`].
    pub fn subcode_frame(&mut self, sector: u32) -> [u8; SUBCODE_FRAME_BYTES] {
        let stored = match &mut self.backend {
            Backend::Bin(bin) => bin.read_subcode(sector),
            Backend::Chd(chd) => chd.read_subcode(sector),
            // Not read from the drive: Q is regenerated from the TOC, which
            // is what the drive's own Q says anyway, and R-W is blank.
            Backend::Host(_) => None,
        };
        match stored {
            Some(frame) => subcode::with_position(frame, &self.tracks, sector),
            None => subcode::regenerated_frame(&self.tracks, sector),
        }
    }

    /// Whether the image stores subcode of its own (R-W content).
    pub fn has_stored_subcode(&self) -> bool {
        match &self.backend {
            Backend::Bin(bin) => {
                bin.subcode.is_some()
                    || bin
                        .extents
                        .iter()
                        .any(|e| matches!(e.storage, Storage::SourceWithSubcode { .. }))
            }
            Backend::Chd(chd) => chd.has_raw_subcode(),
            Backend::Host(_) => false,
        }
    }

    /// Whether `sector` falls inside an audio track region.
    pub fn is_audio_sector(&self, sector: u32) -> bool {
        self.sector_kind(sector).is_some_and(|k| !k.is_data())
    }

    /// One-line TOC summary for the log.
    pub fn describe(&self) -> String {
        let data = self.tracks.iter().filter(|t| t.kind.is_data()).count();
        let audio = self.tracks.len() - data;
        format!(
            "{} tracks ({} data, {} audio), {} sectors",
            self.tracks.len(),
            data,
            audio,
            self.total_sectors()
        )
    }
}

impl BinBackend {
    /// The one sector size every stored extent uses, if the image is a
    /// single plain file laid out that uniformly -- the only shape a
    /// `.sub` file's frame count can be matched against.
    fn uniform_sector_bytes(&self) -> Option<u64> {
        let [source] = self.sources.as_slice() else {
            return None;
        };
        if !matches!(source.data, SourceData::Binary(_)) {
            return None;
        }
        // A CDG track carries its own subcode and does not have the
        // image's plain sector size: no `.sub` file can be laid against it.
        if self
            .extents
            .iter()
            .any(|e| matches!(e.storage, Storage::SourceWithSubcode { .. }))
        {
            return None;
        }
        let mut sizes = self
            .extents
            .iter()
            .filter(|e| matches!(e.storage, Storage::Source { .. }))
            .map(|e| e.kind.sector_bytes() as u64);
        let first = sizes.next()?;
        sizes.all(|size| size == first).then_some(first)
    }

    /// Attach the subcode file at `path`.
    fn open_subcode(&mut self, path: &Path) -> Result<()> {
        let sector_bytes = self
            .uniform_sector_bytes()
            .context("subcode needs an image stored in one file with one sector size")?;
        let sectors = self.sources[0].byte_len / sector_bytes;
        self.subcode = Some(SubFile::open(path, sectors, sector_bytes)?);
        Ok(())
    }

    /// Look for `<image>.sub` beside the image file and attach it. A file
    /// that is there but does not fit the image is reported and ignored:
    /// the disc still loads, with regenerated subcode.
    fn find_subcode(&mut self) {
        let Some(source) = self.sources.first() else {
            return;
        };
        let path = source.path.with_extension("sub");
        if !media::is_file(&path) || self.uniform_sector_bytes().is_none() {
            return;
        }
        match self.open_subcode(&path) {
            Ok(()) => log::info!("cd: subcode from {}", path.display()),
            Err(e) => log::warn!("cd: ignoring subcode file: {e:#}"),
        }
    }

    /// The stored subcode frame of `sector`, if the image has one for it.
    fn read_subcode(&mut self, sector: u32) -> Option<[u8; SUBCODE_FRAME_BYTES]> {
        let extent = self.extent_for_sector(sector)?;
        let in_extent = u64::from(sector - extent.disc_start);
        match extent.storage {
            Storage::Gap => None,
            Storage::Source { byte_offset, .. } => {
                let sub = self.subcode.as_mut()?;
                sub.read(byte_offset / sub.sector_bytes + in_extent).ok()
            }
            // The subcode follows the sector's audio in the file, already
            // one symbol per byte.
            Storage::SourceWithSubcode {
                source,
                byte_offset,
            } => {
                let mut frame = [0u8; SUBCODE_FRAME_BYTES];
                self.sources[source]
                    .read_at(
                        byte_offset + in_extent * CDG_SECTOR_BYTES + RAW_SECTOR_BYTES as u64,
                        &mut frame,
                    )
                    .ok()?;
                Some(frame)
            }
        }
    }

    fn request(&self, first: u32, count: u32) -> bool {
        let mut ready = true;
        for extent in &self.extents {
            let Some((skip, count)) = overlap(extent.disc_start, extent.sector_count, first, count)
            else {
                continue;
            };
            let sector_bytes = extent.kind.sector_bytes() as u64;
            ready &= match extent.storage {
                Storage::Gap => true,
                Storage::Source {
                    source,
                    byte_offset,
                } => {
                    let payload = self.sources[source]
                        .request(byte_offset + skip * sector_bytes, count * sector_bytes);
                    let subcode = self.subcode.as_ref().is_none_or(|sub| {
                        sub.file.request(
                            (byte_offset / sub.sector_bytes + skip) * SUBCODE_FRAME_BYTES as u64,
                            count * SUBCODE_FRAME_BYTES as u64,
                        )
                    });
                    payload && subcode
                }
                Storage::SourceWithSubcode {
                    source,
                    byte_offset,
                } => self.sources[source].request(
                    byte_offset + skip * CDG_SECTOR_BYTES,
                    count * CDG_SECTOR_BYTES,
                ),
            };
        }
        ready
    }

    fn extent_for_sector(&self, sector: u32) -> Option<&Extent> {
        self.extents
            .iter()
            .find(|e| sector >= e.disc_start && sector < e.disc_start + e.sector_count)
    }

    fn read_payload(&mut self, sector: u32, buf: &mut [u8]) -> Result<()> {
        let extent = self
            .extent_for_sector(sector)
            .with_context(|| format!("sector {sector} beyond end of disc"))?;
        let in_extent = u64::from(sector - extent.disc_start);
        let sector_bytes = extent.kind.sector_bytes() as u64;
        match extent.storage {
            Storage::Gap => {
                buf.fill(0);
                Ok(())
            }
            Storage::Source {
                source,
                byte_offset,
            } => self.sources[source].read_at(byte_offset + in_extent * sector_bytes, buf),
            // The audio is the first 2352 bytes of each 2448-byte slot.
            Storage::SourceWithSubcode {
                source,
                byte_offset,
            } => self.sources[source].read_at(byte_offset + in_extent * CDG_SECTOR_BYTES, buf),
        }
    }
}

/// The part of the `count` sectors from `first` on that lies in a run of
/// `run_count` sectors starting at `run_start`: how far into the run it
/// begins, and its length.
fn overlap(run_start: u32, run_count: u32, first: u32, count: u32) -> Option<(u64, u64)> {
    let start = first.max(run_start);
    let end = first
        .saturating_add(count)
        .min(run_start.saturating_add(run_count));
    (start < end).then(|| (u64::from(start - run_start), u64::from(end - start)))
}

pub(crate) fn to_bcd(v: u8) -> u8 {
    ((v / 10) << 4) | (v % 10)
}

// Mode 1 sector layout after the 2048-byte user-data field. EDC is the
// little-endian CD-ROM CRC, followed by eight reserved zero bytes and the
// two interleaved Reed-Solomon parity fields. A bare ISO stores none of
// these bytes, but CD controllers return them on a raw-sector read; Akiko
// clients such as CDXL players consume the complete 2352-byte frame.
const MODE1_EDC_OFFSET: usize = 16 + DATA_SECTOR_BYTES;
const MODE1_ECC_P_OFFSET: usize = MODE1_EDC_OFFSET + 4 + 8;
const MODE1_ECC_Q_OFFSET: usize = MODE1_ECC_P_OFFSET + 172;

const fn build_edc_lut() -> [u32; 256] {
    let mut lut = [0u32; 256];
    let mut i = 0usize;
    while i < lut.len() {
        let mut value = i as u32;
        let mut bit = 0;
        while bit < 8 {
            value = (value >> 1) ^ if value & 1 != 0 { 0xD801_8001 } else { 0 };
            bit += 1;
        }
        lut[i] = value;
        i += 1;
    }
    lut
}

const fn build_ecc_luts() -> ([u8; 256], [u8; 256]) {
    let mut forward = [0u8; 256];
    let mut backward = [0u8; 256];
    let mut i = 0usize;
    while i < forward.len() {
        let doubled = (i << 1) ^ if i & 0x80 != 0 { 0x11D } else { 0 };
        forward[i] = doubled as u8;
        backward[i ^ doubled] = i as u8;
        i += 1;
    }
    (forward, backward)
}

const EDC_LUT: [u32; 256] = build_edc_lut();
const ECC_LUTS: ([u8; 256], [u8; 256]) = build_ecc_luts();

fn mode1_edc(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0u32, |edc, &byte| {
        (edc >> 8) ^ EDC_LUT[((edc ^ u32::from(byte)) & 0xFF) as usize]
    })
}

/// Generate one half of the Mode 1 P/Q parity field. The geometry values
/// are the standard CD-ROM product-code interleave: 86x24 for P, then
/// 52x43 for Q after P has been added to the source area.
fn mode1_ecc(
    source: &[u8],
    major_count: usize,
    minor_count: usize,
    major_mult: usize,
    minor_inc: usize,
    dest: &mut [u8],
) {
    let size = major_count * minor_count;
    debug_assert!(source.len() >= size);
    debug_assert!(dest.len() >= major_count * 2);
    for major in 0..major_count {
        let mut index = (major >> 1) * major_mult + (major & 1);
        let mut a = 0u8;
        let mut b = 0u8;
        for _ in 0..minor_count {
            let byte = source[index];
            index += minor_inc;
            if index >= size {
                index -= size;
            }
            a ^= byte;
            b ^= byte;
            a = ECC_LUTS.0[usize::from(a)];
        }
        a = ECC_LUTS.1[usize::from(ECC_LUTS.0[usize::from(a)] ^ b)];
        dest[major] = a;
        dest[major + major_count] = a ^ b;
    }
}

/// Promote a cooked ISO sector to the exact 2352-byte Mode 1 frame a CD
/// drive places on its raw-data path.
fn synthesize_mode1_sector(
    sector: u32,
    data: &[u8; DATA_SECTOR_BYTES],
    raw: &mut [u8; RAW_SECTOR_BYTES],
) {
    raw.fill(0);
    raw[1..11].fill(0xFF);
    let msf = sector + LEADIN_SECTORS;
    raw[12] = to_bcd((msf / (60 * SECTORS_PER_SECOND)) as u8);
    raw[13] = to_bcd(((msf / SECTORS_PER_SECOND) % 60) as u8);
    raw[14] = to_bcd((msf % SECTORS_PER_SECOND) as u8);
    raw[15] = 1;
    raw[16..MODE1_EDC_OFFSET].copy_from_slice(data);

    let edc = mode1_edc(&raw[..MODE1_EDC_OFFSET]);
    raw[MODE1_EDC_OFFSET..MODE1_EDC_OFFSET + 4].copy_from_slice(&edc.to_le_bytes());

    let (prefix, parity) = raw.split_at_mut(MODE1_ECC_P_OFFSET);
    mode1_ecc(&prefix[12..], 86, 24, 2, 86, &mut parity[..172]);
    let (prefix, parity) = raw.split_at_mut(MODE1_ECC_Q_OFFSET);
    mode1_ecc(&prefix[12..], 52, 43, 86, 88, &mut parity[..104]);
}

/// The 2336 bytes after the header of a Mode 2 Form 1 sector carrying
/// `data`: a data subheader (submode `$08`, both copies), the user data,
/// its EDC over subheader and data, and P/Q parity computed with the
/// address bytes zeroed, as Form 1 defines it. For a host drive that gives
/// a Form 1 sector's user data but not its raw bytes
/// (`host::read_mode2_by_form`); the subheader's file, channel and coding
/// bytes are zero rather than the disc's, which a reader of Form 1 data
/// does not consult.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn mode2_form1_payload(data: &[u8; DATA_SECTOR_BYTES]) -> [u8; MODE2_SECTOR_BYTES] {
    const SUBMODE_DATA: u8 = 0x08;
    const EDC_AT: usize = 24 + DATA_SECTOR_BYTES;
    let mut raw = [0u8; RAW_SECTOR_BYTES];
    raw[16..24].copy_from_slice(&[0, 0, SUBMODE_DATA, 0, 0, 0, SUBMODE_DATA, 0]);
    raw[24..EDC_AT].copy_from_slice(data);
    let edc = mode1_edc(&raw[16..EDC_AT]);
    raw[EDC_AT..EDC_AT + 4].copy_from_slice(&edc.to_le_bytes());
    let (prefix, parity) = raw.split_at_mut(MODE1_ECC_P_OFFSET);
    mode1_ecc(&prefix[12..], 86, 24, 2, 86, &mut parity[..172]);
    let (prefix, parity) = raw.split_at_mut(MODE1_ECC_Q_OFFSET);
    mode1_ecc(&prefix[12..], 52, 43, 86, 88, &mut parity[..104]);
    let mut out = [0u8; MODE2_SECTOR_BYTES];
    out.copy_from_slice(&raw[16..]);
    out
}

/// Add the sync/address header omitted by a MODE2/2336 image. The stored
/// bytes already contain the duplicated XA subheader, user data, EDC and
/// (for Form 1) ECC, so no payload bytes are regenerated here.
fn synthesize_mode2_sector(
    sector: u32,
    data: &[u8; MODE2_SECTOR_BYTES],
    raw: &mut [u8; RAW_SECTOR_BYTES],
) {
    raw.fill(0);
    raw[1..11].fill(0xFF);
    let msf = sector + LEADIN_SECTORS;
    raw[12] = to_bcd((msf / (60 * SECTORS_PER_SECOND)) as u8);
    raw[13] = to_bcd(((msf / SECTORS_PER_SECOND) % 60) as u8);
    raw[14] = to_bcd((msf % SECTORS_PER_SECOND) as u8);
    raw[15] = 2;
    raw[16..].copy_from_slice(data);
}

/// Parse a cue MM:SS:FF time to a sector number.
fn parse_msf(s: &str) -> Result<u32> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 {
        bail!("expected MM:SS:FF");
    }
    let mm: u32 = parts[0].parse()?;
    let ss: u32 = parts[1].parse()?;
    let ff: u32 = parts[2].parse()?;
    if ss >= 60 || ff >= SECTORS_PER_SECOND {
        bail!("out-of-range MSF field");
    }
    mm.checked_mul(60)
        .and_then(|m| m.checked_add(ss))
        .and_then(|s| s.checked_mul(SECTORS_PER_SECOND))
        .and_then(|s| s.checked_add(ff))
        .context("MSF time too large")
}

/// Files backing a disc are immutable. A frontend may assign portable names
/// while serializing, then resolve those names to its own verified media.
/// Ordinary desktop saves continue to record the original paths.
#[derive(Clone, Default)]
pub struct StatePaths(Vec<(PathBuf, PathBuf)>);

thread_local! {
    static STATE_PATHS: std::cell::RefCell<Option<StatePaths>> = const { std::cell::RefCell::new(None) };
}

impl StatePaths {
    pub fn insert(&mut self, local: PathBuf, portable: PathBuf) -> Result<()> {
        if let Some((_, old)) = self.0.iter().find(|(a, _)| a == &local) {
            anyhow::ensure!(old == &portable, "conflicting CD source mapping");
            return Ok(());
        }
        self.0.push((local, portable));
        Ok(())
    }

    /// The mapping is confined to this thread and restored even on panic.
    pub fn scope<T>(&self, operation: impl FnOnce() -> T) -> T {
        struct Restore(Option<StatePaths>);
        impl Drop for Restore {
            fn drop(&mut self) {
                STATE_PATHS.with(|slot| *slot.borrow_mut() = self.0.take());
            }
        }
        let _restore = Restore(STATE_PATHS.with(|slot| slot.replace(Some(self.clone()))));
        operation()
    }
}

fn state_path(path: &Path, reading: bool) -> Result<PathBuf> {
    STATE_PATHS.with(|slot| match slot.borrow().as_ref() {
        None => Ok(path.to_path_buf()),
        Some(paths) => paths
            .0
            .iter()
            .find_map(|(local, portable)| {
                let (source, destination) = if reading {
                    (portable, local)
                } else {
                    (local, portable)
                };
                (source == path).then(|| destination.clone())
            })
            .with_context(|| format!("CD source is not registered: {}", path.display())),
    })
}

impl CdImage {
    pub fn source_paths(&self) -> Vec<PathBuf> {
        match &self.backend {
            // The subcode file is a source like the image it belongs to:
            // a frontend that maps or verifies media sees it too.
            Backend::Bin(bin) => bin
                .sources
                .iter()
                .map(|s| s.path.clone())
                .chain(bin.subcode.iter().map(|sub| sub.path.clone()))
                .collect(),
            Backend::Chd(chd) => vec![chd.path().to_path_buf()],
            Backend::Host(drive) => vec![PathBuf::from(drive.name())],
        }
    }

    /// The host drive this disc is in, when it is a real disc rather than an
    /// image.
    pub fn host_drive(&self) -> Option<&str> {
        match &self.backend {
            Backend::Host(drive) => Some(drive.name()),
            Backend::Bin(_) | Backend::Chd(_) => None,
        }
    }

    /// The emulated drive's tray has opened: a disc in a host drive lets the
    /// drive go, so the host can eject it, and is opened again (the same
    /// disc, or an error) only if it is read again. An image holds nothing
    /// anybody else wants.
    pub fn release_host_drive(&self) {
        if let Backend::Host(drive) = &self.backend {
            drive.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        static UNIQUE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = UNIQUE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "copperline-cd-{}-{unique}-{name}",
            std::process::id()
        ))
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        let mut f = File::create(path).unwrap();
        f.write_all(bytes).unwrap();
    }

    #[test]
    fn parses_msf_times() {
        assert_eq!(parse_msf("00:00:00").unwrap(), 0);
        assert_eq!(parse_msf("00:32:49").unwrap(), 32 * 75 + 49);
        assert_eq!(parse_msf("62:03:74").unwrap(), (62 * 60 + 3) * 75 + 74);
        assert!(parse_msf("00:60:00").is_err());
        assert!(parse_msf("00:00:75").is_err());
    }

    #[test]
    fn a_rebuilt_form1_sector_carries_its_data_and_edc() {
        let data: [u8; DATA_SECTOR_BYTES] = std::array::from_fn(|i| (i * 7) as u8);
        let payload = mode2_form1_payload(&data);
        // Both copies of the subheader say data (submode bit 3).
        assert_eq!(&payload[..8], &[0, 0, 0x08, 0, 0, 0, 0x08, 0]);
        assert_eq!(&payload[8..8 + DATA_SECTOR_BYTES], &data[..]);
        // The EDC covers subheader and data, little-endian, as in Mode 1.
        let edc_at = 8 + DATA_SECTOR_BYTES;
        assert_eq!(
            &payload[edc_at..edc_at + 4],
            &mode1_edc(&payload[..edc_at]).to_le_bytes()
        );
        assert!(payload[edc_at + 4..].iter().any(|&b| b != 0), "P/Q parity");
        // Read back through a Mode 2 image's path, the cooked data is intact.
        let mut raw = [0u8; RAW_SECTOR_BYTES];
        synthesize_mode2_sector(20, &payload, &mut raw);
        assert_eq!(raw[15], 2);
        assert_eq!(&raw[24..24 + DATA_SECTOR_BYTES], &data[..]);
    }

    #[test]
    fn cooked_mode1_synthesis_matches_mastered_raw_sector() {
        // Sector 0 from a mastered CD32 MODE1/2352 image has a zeroed
        // payload. Its golden hash still covers the sync/header,
        // little-endian EDC, reserved bytes, and both P/Q parity fields.
        let data = [0u8; DATA_SECTOR_BYTES];
        let mut raw = [0u8; RAW_SECTOR_BYTES];
        synthesize_mode1_sector(0, &data, &mut raw);
        assert_eq!(
            crate::hash::sha256_hex(&raw),
            "b4f18ab66709c9b3fdef2721cc323e031b6728f3ca6c57b7c435c96189222250"
        );
    }

    #[test]
    fn single_file_mixed_mode_layout_round_trips() {
        let cue = temp_path("mixed.cue");
        let bin = temp_path("mixed.bin");
        // 4 data sectors at 2048 bytes, then 2 audio sectors at 2352.
        let mut bytes = Vec::new();
        for s in 0..4u8 {
            bytes.extend(std::iter::repeat_n(s, DATA_SECTOR_BYTES));
        }
        for s in 0..2u8 {
            bytes.extend(std::iter::repeat_n(0xA0 + s, RAW_SECTOR_BYTES));
        }
        write_file(&bin, &bytes);
        std::fs::write(
            &cue,
            format!(
                "FILE \"{}\" BINARY\n  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 00:00:04\n",
                bin.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(image.tracks().len(), 2);
        assert_eq!(image.total_sectors(), 6);
        assert_eq!(image.tracks()[1].start_sector, 4);

        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(3, &mut data).unwrap();
        assert!(data.iter().all(|&b| b == 3));
        assert!(image.read_data_sector(4, &mut data).is_err());

        let mut audio = [0u8; RAW_SECTOR_BYTES];
        image.read_audio_sector(5, &mut audio).unwrap();
        assert!(audio.iter().all(|&b| b == 0xA1));
        assert!(image.is_audio_sector(5));
        assert!(!image.is_audio_sector(2));

        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    /// A two-track raw image (one MODE1/2352 sector, three audio sectors)
    /// with its cue sheet; returns (cue, bin).
    fn write_raw_disc(name: &str) -> (PathBuf, PathBuf) {
        let cue = temp_path(&format!("{name}.cue"));
        let bin = cue.with_extension("bin");
        let mut bytes = vec![0u8; RAW_SECTOR_BYTES];
        for s in 0..3u8 {
            bytes.extend(std::iter::repeat_n(0xA0 + s, RAW_SECTOR_BYTES));
        }
        write_file(&bin, &bytes);
        write_file(
            &cue,
            format!(
                "FILE \"{}\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n  \
                 TRACK 02 AUDIO\n    INDEX 01 00:00:01\n",
                bin.file_name().unwrap().to_string_lossy()
            )
            .as_bytes(),
        );
        (cue, bin)
    }

    /// A `.sub` file for `sectors` sectors: P and Q blank, and each of
    /// R-W holding `sector + channel` in its twelve bytes.
    fn sub_file_bytes(sectors: u8) -> Vec<u8> {
        let mut out = Vec::new();
        for sector in 0..sectors {
            out.extend_from_slice(&[0u8; 24]);
            for channel in 2..8u8 {
                out.extend_from_slice(&[sector + channel; 12]);
            }
        }
        out
    }

    /// Channel `channel` (0 = P ... 7 = W) of a symbol-per-byte frame.
    fn channel_of(frame: &[u8; SUBCODE_FRAME_BYTES], channel: u8) -> [u8; 12] {
        let mut out = [0u8; 12];
        for (i, symbol) in frame.iter().enumerate() {
            if symbol & (0x80 >> channel) != 0 {
                out[i / 8] |= 0x80 >> (i % 8);
            }
        }
        out
    }

    #[test]
    fn an_image_without_stored_subcode_gets_the_position_in_q_and_blank_r_to_w() {
        let (cue, bin) = write_raw_disc("nosub");
        let mut image = CdImage::load(&cue).unwrap();
        assert!(!image.has_stored_subcode());
        let frame = image.subcode_frame(2);
        assert_eq!(
            channel_of(&frame, 1),
            subcode::q_channel_position(image.tracks(), 2)
        );
        assert!(frame.iter().all(|&symbol| symbol & !0x40 == 0));
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn a_sub_file_beside_the_image_supplies_r_to_w() {
        let (cue, bin) = write_raw_disc("withsub");
        let sub = bin.with_extension("sub");
        write_file(&sub, &sub_file_bytes(4));
        let mut image = CdImage::load(&cue).unwrap();
        assert!(image.has_stored_subcode());
        assert_eq!(image.source_paths(), vec![bin.clone(), sub.clone()]);
        for sector in 0..4u8 {
            let frame = image.subcode_frame(u32::from(sector));
            for channel in 2..8u8 {
                assert_eq!(
                    channel_of(&frame, channel),
                    [sector + channel; 12],
                    "sector {sector} channel {channel}"
                );
            }
            // The file's Q was blank, so the position is regenerated.
            assert_eq!(
                channel_of(&frame, 1),
                subcode::q_channel_position(image.tracks(), u32::from(sector))
            );
            assert_eq!(channel_of(&frame, 0), [0u8; 12]);
        }

        // A save state reopens the subcode file with the image.
        let encoded = bincode::serialize(&image).unwrap();
        let mut restored: CdImage = bincode::deserialize(&encoded).unwrap();
        assert!(restored.has_stored_subcode());
        assert_eq!(restored.subcode_frame(3), image.subcode_frame(3));
        // Without the file the state still loads, as the image itself
        // would: the disc is there, its subcode is the regenerated one.
        drop(restored);
        std::fs::remove_file(&sub).unwrap();
        let mut restored: CdImage = bincode::deserialize(&encoded).unwrap();
        assert!(!restored.has_stored_subcode());
        let frame = restored.subcode_frame(3);
        assert_eq!(
            channel_of(&frame, 1),
            subcode::q_channel_position(restored.tracks(), 3)
        );
        assert!(frame.iter().all(|&symbol| symbol & !0x40 == 0));
        // The same for a file that no longer fits the image.
        write_file(&sub, &sub_file_bytes(3));
        let restored: CdImage = bincode::deserialize(&encoded).unwrap();
        assert!(!restored.has_stored_subcode());
        let _ = std::fs::remove_file(&sub);
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn a_sub_file_keeps_a_valid_stored_q() {
        let (cue, bin) = write_raw_disc("subq");
        let sub = bin.with_extension("sub");
        // Sector 1 carries a valid position packet for some other
        // address; the image's word is taken for it.
        let foreign = subcode::q_channel_position(
            &[CdTrack {
                number: 7,
                kind: TrackKind::Audio,
                start_sector: 0,
                sector_count: 100,
            }],
            40,
        );
        let mut bytes = sub_file_bytes(4);
        bytes[SUBCODE_FRAME_BYTES + 12..SUBCODE_FRAME_BYTES + 24].copy_from_slice(&foreign);
        write_file(&sub, &bytes);
        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(channel_of(&image.subcode_frame(1), 1), foreign);
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
        let _ = std::fs::remove_file(&sub);
    }

    #[test]
    fn a_cdg_track_serves_its_audio_and_the_subcode_stored_with_it() {
        // Track 1 plain audio (2352-byte sectors), track 2 CDG: three
        // sectors of 2352 audio bytes then 96 subcode bytes each.
        let cue = temp_path("cdg.cue");
        let bin = cue.with_extension("bin");
        let mut bytes = vec![0x11u8; 2 * RAW_SECTOR_BYTES];
        for s in 0..3u8 {
            bytes.extend(std::iter::repeat_n(0xA0 + s, RAW_SECTOR_BYTES));
            // R-W symbols 0x21 + s; P and Q blank.
            bytes.extend(std::iter::repeat_n(0x21 + s, SUBCODE_FRAME_BYTES));
        }
        write_file(&bin, &bytes);
        write_file(
            &cue,
            format!(
                "FILE \"{}\" BINARY\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  \
                 TRACK 02 CDG\n    INDEX 01 00:00:02\n",
                bin.file_name().unwrap().to_string_lossy()
            )
            .as_bytes(),
        );
        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(image.total_sectors(), 5);
        assert_eq!(image.tracks()[1].kind, TrackKind::Audio);
        assert_eq!(image.tracks()[1].sector_count, 3);
        assert!(image.has_stored_subcode());
        let mut audio = [0u8; RAW_SECTOR_BYTES];
        for s in 0..3u8 {
            let sector = 2 + u32::from(s);
            // The audio is the audio: no subcode bytes leak into it.
            image.read_audio_sector(sector, &mut audio).unwrap();
            assert!(audio.iter().all(|&b| b == 0xA0 + s), "sector {sector}");
            let frame = image.subcode_frame(sector);
            assert!(frame.iter().all(|&symbol| symbol & 0x3F == 0x21 + s));
            // The stored Q was blank: the position is regenerated.
            assert_eq!(
                channel_of(&frame, 1),
                subcode::q_channel_position(image.tracks(), sector)
            );
        }
        // The plain audio track before it has no stored subcode.
        assert!(image.subcode_frame(1).iter().all(|&s| s & !0x40 == 0));
        image.read_audio_sector(1, &mut audio).unwrap();
        assert!(audio.iter().all(|&b| b == 0x11));

        // The layout survives a save state.
        let encoded = bincode::serialize(&image).unwrap();
        let mut restored: CdImage = bincode::deserialize(&encoded).unwrap();
        assert_eq!(restored.subcode_frame(4), image.subcode_frame(4));

        // A file that is not whole 2448-byte sectors is refused.
        write_file(&bin, &bytes[..bytes.len() - 96]);
        assert!(CdImage::load(&cue).is_err());
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn a_sub_file_of_the_wrong_size_is_ignored() {
        let (cue, bin) = write_raw_disc("badsub");
        let sub = bin.with_extension("sub");
        write_file(&sub, &sub_file_bytes(3));
        let mut image = CdImage::load(&cue).unwrap();
        assert!(!image.has_stored_subcode());
        assert!(image.subcode_frame(1).iter().all(|&s| s & !0x40 == 0));
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
        let _ = std::fs::remove_file(&sub);
    }

    #[test]
    fn serde_reopens_image_files_and_serves_same_sectors() {
        let cue = temp_path("serde.cue");
        let bin = temp_path("serde.bin");
        let mut bytes = Vec::new();
        for s in 0..4u8 {
            bytes.extend(std::iter::repeat_n(s, DATA_SECTOR_BYTES));
        }
        write_file(&bin, &bytes);
        std::fs::write(
            &cue,
            format!(
                "FILE \"{}\" BINARY\n  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n",
                bin.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();

        let encoded = bincode::serialize(&image).unwrap();
        let mut restored: CdImage = bincode::deserialize(&encoded).unwrap();
        assert_eq!(restored.total_sectors(), image.total_sectors());
        assert_eq!(restored.tracks().len(), image.tracks().len());
        let mut a = [0u8; DATA_SECTOR_BYTES];
        let mut b = [0u8; DATA_SECTOR_BYTES];
        for sector in 0..4 {
            image.read_data_sector(sector, &mut a).unwrap();
            restored.read_data_sector(sector, &mut b).unwrap();
            assert_eq!(a, b, "sector {sector}");
        }

        // A missing image file must fail the load with the path named,
        // not deserialize into an image that panics on first read.
        let _ = std::fs::remove_file(&bin);
        let err = bincode::deserialize::<CdImage>(&encoded)
            .expect_err("deserializing with the image file gone must fail");
        assert!(err.to_string().contains("reopening CD image"));

        let _ = std::fs::remove_file(&cue);
    }

    #[test]
    fn raw_data_track_skips_sector_header() {
        let cue = temp_path("raw.cue");
        let bin = temp_path("raw.bin");
        let mut sector = vec![0u8; RAW_SECTOR_BYTES];
        for (i, b) in sector.iter_mut().enumerate() {
            *b = if i < 16 { 0xEE } else { 0x42 };
        }
        write_file(&bin, &sector);
        std::fs::write(
            &cue,
            format!(
                "FILE \"{}\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n",
                bin.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(0, &mut data).unwrap();
        assert!(data.iter().all(|&b| b == 0x42));
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn mode2_2336_is_promoted_to_a_complete_raw_sector() {
        let cue = temp_path("mode2-2336.cue");
        let bin = temp_path("mode2-2336.bin");
        let mut stored = [0u8; MODE2_SECTOR_BYTES];
        stored[..8].copy_from_slice(&[1, 2, 0x20, 4, 1, 2, 0x20, 4]);
        stored[8..8 + DATA_SECTOR_BYTES].fill(0x5A);
        write_file(&bin, &stored);
        std::fs::write(
            &cue,
            format!(
                "FILE \"{}\" BINARY\n  TRACK 01 MODE2/2336\n    INDEX 01 00:00:00\n",
                bin.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();

        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(image.tracks()[0].kind, TrackKind::Mode2_2336);
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(0, &mut data).unwrap();
        assert!(data.iter().all(|&byte| byte == 0x5A));

        let mut raw = [0u8; RAW_SECTOR_BYTES];
        image.read_raw_sector(0, &mut raw).unwrap();
        assert_eq!(
            &raw[..16],
            &[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 2, 0, 2]
        );
        assert_eq!(&raw[16..], &stored);

        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn mode2_2352_exposes_xa_user_data_and_preserves_raw_frame() {
        let cue = temp_path("mode2-2352.cue");
        let bin = temp_path("mode2-2352.bin");
        let mut raw = [0xEE; RAW_SECTOR_BYTES];
        raw[15] = 2;
        raw[16..24].copy_from_slice(&[1, 2, 0x20, 4, 1, 2, 0x20, 4]);
        raw[24..24 + DATA_SECTOR_BYTES].fill(0xA6);
        write_file(&bin, &raw);
        std::fs::write(
            &cue,
            format!(
                "FILE \"{}\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n",
                bin.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();

        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(image.tracks()[0].kind, TrackKind::Mode2_2352);
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(0, &mut data).unwrap();
        assert!(data.iter().all(|&byte| byte == 0xA6));
        let mut actual = [0u8; RAW_SECTOR_BYTES];
        image.read_raw_sector(0, &mut actual).unwrap();
        assert_eq!(actual, raw);

        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn multi_file_cue_with_pregap_lays_out_disc_addresses() {
        // Track 1: data, 3 raw sectors in its own file. Track 2: audio
        // with a 2-sector in-file pregap (INDEX 00) plus 4 sectors of
        // content. Track 3: audio, 2 sectors.
        let cue = temp_path("multi.cue");
        let bin1 = temp_path("t1.bin");
        let bin2 = temp_path("t2.bin");
        let bin3 = temp_path("t3.bin");
        write_file(&bin1, &vec![0x11u8; 3 * RAW_SECTOR_BYTES]);
        write_file(&bin2, &vec![0x22u8; 6 * RAW_SECTOR_BYTES]);
        write_file(&bin3, &vec![0x33u8; 2 * RAW_SECTOR_BYTES]);
        std::fs::write(
            &cue,
            format!(
                concat!(
                    "CATALOG 0000000000000\n",
                    "FILE \"{}\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n",
                    "FILE \"{}\" BINARY\n  TRACK 02 AUDIO\n    INDEX 00 00:00:00\n    INDEX 01 00:00:02\n",
                    "FILE \"{}\" BINARY\n  TRACK 03 AUDIO\n    INDEX 01 00:00:00\n",
                ),
                bin1.file_name().unwrap().to_string_lossy(),
                bin2.file_name().unwrap().to_string_lossy(),
                bin3.file_name().unwrap().to_string_lossy(),
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(image.total_sectors(), 3 + 6 + 2);
        let tracks = image.tracks();
        assert_eq!(tracks[0].start_sector, 0);
        assert_eq!(tracks[0].sector_count, 3);
        // Track 2's INDEX 01 lands after the 2-sector pregap.
        assert_eq!(tracks[1].start_sector, 5);
        assert_eq!(tracks[1].sector_count, 4);
        assert_eq!(tracks[2].start_sector, 9);
        assert_eq!(tracks[2].sector_count, 2);

        // Reads address the disc across files; the pregap is readable
        // as part of track 2's region.
        let mut audio = [0u8; RAW_SECTOR_BYTES];
        image.read_audio_sector(3, &mut audio).unwrap(); // pregap
        assert!(audio.iter().all(|&b| b == 0x22));
        image.read_audio_sector(9, &mut audio).unwrap();
        assert!(audio.iter().all(|&b| b == 0x33));
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(2, &mut data).unwrap();
        assert!(data.iter().all(|&b| b == 0x11));

        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin1);
        let _ = std::fs::remove_file(&bin2);
        let _ = std::fs::remove_file(&bin3);
    }

    #[test]
    fn track_index_claiming_more_than_the_file_holds_is_rejected_not_a_panic() {
        // Track 1's INDEX 01 (used as track 2's region start, i.e. track
        // 1's region end) claims a sector far beyond what the shared file
        // actually contains. That inflates `byte_offset` past `file_len`
        // by the time the last track computes its remaining-bytes span,
        // which must be rejected as a malformed cue sheet instead of
        // underflowing the subtraction.
        let cue = temp_path("overrun.cue");
        let bin = temp_path("overrun.bin");
        write_file(&bin, &vec![0u8; 2 * RAW_SECTOR_BYTES]);
        std::fs::write(
            &cue,
            format!(
                concat!(
                    "FILE \"{}\" BINARY\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
                    "  TRACK 02 AUDIO\n    INDEX 01 00:10:00\n",
                ),
                bin.file_name().unwrap().to_string_lossy(),
            ),
        )
        .unwrap();
        let err = CdImage::load(&cue).expect_err("overrunning cue sheet must be rejected");
        assert!(
            err.to_string().contains("past the end of"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn bare_iso_loads_as_single_data_track() {
        let iso = temp_path("plain.iso");
        let mut bytes = Vec::new();
        for s in 0..3u8 {
            bytes.extend(std::iter::repeat_n(s, DATA_SECTOR_BYTES));
        }
        write_file(&iso, &bytes);
        let mut image = CdImage::load(&iso).unwrap();
        assert_eq!(image.tracks().len(), 1);
        assert_eq!(image.tracks()[0].kind, TrackKind::Mode1_2048);
        assert_eq!(image.total_sectors(), 3);
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(2, &mut data).unwrap();
        assert!(data.iter().all(|&b| b == 2));
        assert!(!image.is_audio_sector(0));
        let _ = std::fs::remove_file(&iso);
    }

    #[test]
    fn iso_with_partial_sector_is_rejected() {
        let iso = temp_path("ragged.iso");
        write_file(&iso, &vec![0u8; DATA_SECTOR_BYTES + 100]);
        let err = CdImage::load(&iso).unwrap_err();
        assert!(err.to_string().contains("2048-byte"), "{err:#}");
        let _ = std::fs::remove_file(&iso);
    }

    #[test]
    fn size_mismatch_is_rejected() {
        let cue = temp_path("short.cue");
        let bin = temp_path("short.bin");
        write_file(&bin, &vec![0u8; DATA_SECTOR_BYTES + 7]);
        std::fs::write(
            &cue,
            format!(
                "FILE \"{}\" BINARY\n  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n",
                bin.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        let err = CdImage::load(&cue).unwrap_err();
        assert!(err.to_string().contains("sector boundary"), "{err:#}");
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    // ---- WAVE / MP3 files and PREGAP/POSTGAP ----

    /// Write a WAV of 16-bit stereo `samples` at `rate` Hz.
    fn write_wav16(path: &Path, rate: u32, samples: &[(i16, i16)]) {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for &(l, r) in samples {
            w.write_sample(l).unwrap();
            w.write_sample(r).unwrap();
        }
        w.finalize().unwrap();
    }

    fn file_line(path: &Path, cue_type: &str) -> String {
        format!(
            "FILE \"{}\" {cue_type}\n",
            path.file_name().unwrap().to_string_lossy()
        )
    }

    /// A cue sheet next to `media` holding it as one AUDIO track.
    fn single_audio_track_cue(media: &Path, cue_type: &str) -> PathBuf {
        let cue = media.with_extension("cue");
        std::fs::write(
            &cue,
            format!(
                "{}  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
                file_line(media, cue_type)
            ),
        )
        .unwrap();
        cue
    }

    /// A CD-DA sector as (left, right) sample pairs.
    fn pairs(sector: &[u8; RAW_SECTOR_BYTES]) -> Vec<(i16, i16)> {
        sector
            .chunks_exact(4)
            .map(|c| {
                (
                    i16::from_le_bytes([c[0], c[1]]),
                    i16::from_le_bytes([c[2], c[3]]),
                )
            })
            .collect()
    }

    fn audio_sector(image: &mut CdImage, sector: u32) -> Vec<(i16, i16)> {
        let mut raw = [0u8; RAW_SECTOR_BYTES];
        image.read_audio_sector(sector, &mut raw).unwrap();
        pairs(&raw)
    }

    fn zero_crossings(samples: &[i16]) -> usize {
        samples
            .windows(2)
            .filter(|w| (w[0] < 0) != (w[1] < 0))
            .count()
    }

    #[test]
    fn wave_file_serves_cdda_sectors_padded_to_whole_sectors() {
        let cue = temp_path("wave.cue");
        let bin = temp_path("wave.bin");
        // A name with a space: the FILE line's type word must not be
        // mistaken for part of it, nor the name's last word for a type.
        let wav = temp_path("audio track.wav");
        let mut data = Vec::new();
        data.extend(std::iter::repeat_n(0x11u8, DATA_SECTOR_BYTES));
        data.extend(std::iter::repeat_n(0x22u8, DATA_SECTOR_BYTES));
        write_file(&bin, &data);
        let samples: Vec<(i16, i16)> = (0..1000i16).map(|i| (i * 3, -(i * 3))).collect();
        write_wav16(&wav, 44_100, &samples);
        std::fs::write(
            &cue,
            format!(
                "{}  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n\
                 {}  TRACK 02 AUDIO\n    INDEX 01 00:00:00\n",
                file_line(&bin, "BINARY"),
                file_line(&wav, "WAVE")
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();

        // 1000 frames is one full sector and a 412-frame remainder.
        assert_eq!(image.total_sectors(), 4);
        assert_eq!(image.tracks()[1].kind, TrackKind::Audio);
        assert_eq!(image.tracks()[1].start_sector, 2);
        assert_eq!(image.tracks()[1].sector_count, 2);
        assert!(!image.is_audio_sector(1));
        assert!(image.is_audio_sector(2));
        assert!(image.is_audio_sector(3));
        assert_eq!(audio_sector(&mut image, 2), samples[..588]);
        let last = audio_sector(&mut image, 3);
        assert_eq!(last[..412], samples[588..]);
        assert!(last[412..].iter().all(|&s| s == (0, 0)), "tail zero-padded");
        // Reading out of order is plain random access for a WAV.
        assert_eq!(audio_sector(&mut image, 2), samples[..588]);
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(1, &mut data).unwrap();
        assert!(data.iter().all(|&b| b == 0x22));

        for p in [&cue, &bin, &wav] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn wave_sample_formats_scale_to_16_bit_stereo() {
        // 8-bit mono plays on both channels at 16-bit scale.
        let wav8 = temp_path("mono8.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 8,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&wav8, spec).unwrap();
        for v in [-128i8, -1, 0, 1, 127] {
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
        let cue = single_audio_track_cue(&wav8, "WAVE");
        let mut image = CdImage::load(&cue).unwrap();
        let got = audio_sector(&mut image, 0);
        assert_eq!(
            got[..5],
            [
                (-32768, -32768),
                (-256, -256),
                (0, 0),
                (256, 256),
                (32512, 32512)
            ]
        );
        assert!(got[5..].iter().all(|&s| s == (0, 0)));

        // 24-bit stereo keeps the top 16 bits.
        let wav24 = temp_path("st24.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 24,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&wav24, spec).unwrap();
        for v in [0x7F_FFFFi32, -0x80_0000, 0x12_3456, -0x12_3456] {
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
        let cue24 = single_audio_track_cue(&wav24, "WAVE");
        let mut image = CdImage::load(&cue24).unwrap();
        let got = audio_sector(&mut image, 0);
        assert_eq!(got[..2], [(0x7FFF, -0x8000), (0x1234, -0x1235)]);

        // 32-bit float is scaled and clamped.
        let wavf = temp_path("float.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut w = hound::WavWriter::create(&wavf, spec).unwrap();
        for v in [0.5f32, -1.0, 2.0, -2.0] {
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
        let cuef = single_audio_track_cue(&wavf, "WAVE");
        let mut image = CdImage::load(&cuef).unwrap();
        let got = audio_sector(&mut image, 0);
        assert_eq!(got[..2], [(16384, -32767), (32767, -32767)]);

        for p in [&wav8, &cue, &wav24, &cue24, &wavf, &cuef] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn wave_at_48_khz_resamples_to_cdda_length_and_values() {
        // A linear ramp resamples to the interpolation formula exactly,
        // so every output frame can be checked, not just the length.
        let wav = temp_path("48k.wav");
        let samples: Vec<(i16, i16)> = (0..4800i16).map(|i| (i * 5, -(i * 5))).collect();
        write_wav16(&wav, 48_000, &samples);
        let cue = single_audio_track_cue(&wav, "WAVE");
        let mut image = CdImage::load(&cue).unwrap();
        // 4800 frames at 48 kHz are 4410 at 44.1 kHz: 7.5 sectors.
        assert_eq!(image.total_sectors(), 8);
        let mut got = Vec::new();
        for sector in 0..8 {
            got.extend(audio_sector(&mut image, sector));
        }
        for (f, &(l, r)) in got.iter().enumerate().take(4410) {
            let pos = f as u64 * 48_000;
            let i = (pos / 44_100) as i64;
            let frac = (pos % 44_100) as i64;
            let expect = (5 * i + 5 * frac / 44_100) as i16;
            assert_eq!((l, r), (expect, -expect), "frame {f}");
        }
        assert!(got[4410..].iter().all(|&s| s == (0, 0)));
        let _ = std::fs::remove_file(&wav);
        let _ = std::fs::remove_file(&cue);
    }

    #[test]
    fn resampled_padding_past_the_declared_length_is_silent() {
        // Two frames at 48 kHz are one frame at 44.1 kHz: output frame 1
        // would interpolate between the last real sample and the zero
        // fill, but it lies past the declared length and must be silent.
        let wav = temp_path("48k-tail.wav");
        write_wav16(&wav, 48_000, &[(20_000, -20_000), (20_000, -20_000)]);
        let cue = single_audio_track_cue(&wav, "WAVE");
        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(image.total_sectors(), 1);
        let got = audio_sector(&mut image, 0);
        assert_eq!(got[0], (20_000, -20_000));
        assert!(got[1..].iter().all(|&s| s == (0, 0)), "{:?}", &got[..3]);
        let _ = std::fs::remove_file(&wav);
        let _ = std::fs::remove_file(&cue);
    }

    #[test]
    fn pregap_and_postgap_occupy_zero_filled_disc_sectors() {
        let cue = temp_path("gaps.cue");
        let bin = temp_path("gaps.bin");
        let wav = temp_path("gaps.wav");
        write_file(&bin, &[0x5Au8; 2 * DATA_SECTOR_BYTES]);
        let samples: Vec<(i16, i16)> = (0..600i16).map(|i| (i, i + 1)).collect();
        write_wav16(&wav, 44_100, &samples);
        std::fs::write(
            &cue,
            format!(
                "{}  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n\
                 {}  TRACK 02 AUDIO\n    PREGAP 00:02:00\n    INDEX 01 00:00:00\n    POSTGAP 00:00:02\n",
                file_line(&bin, "BINARY"),
                file_line(&wav, "WAVE")
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();

        // 2 data + 150 pregap + 2 audio + 2 postgap sectors.
        assert_eq!(image.total_sectors(), 156);
        let track = &image.tracks()[1];
        assert_eq!(track.start_sector, 152, "INDEX 01 follows the pregap");
        assert_eq!(track.sector_count, 4, "postgap belongs to the track");
        assert!(image.is_audio_sector(2), "the pregap is audio");
        assert!(audio_sector(&mut image, 2).iter().all(|&s| s == (0, 0)));
        assert!(audio_sector(&mut image, 151).iter().all(|&s| s == (0, 0)));
        assert_eq!(audio_sector(&mut image, 152), samples[..588]);
        assert!(audio_sector(&mut image, 155).iter().all(|&s| s == (0, 0)));
        let mut raw = [0u8; RAW_SECTOR_BYTES];
        assert!(image.read_audio_sector(156, &mut raw).is_err());

        for p in [&cue, &bin, &wav] {
            let _ = std::fs::remove_file(p);
        }
    }

    /// Four audio sectors, each filled with its own position in the file.
    fn numbered_audio_bin(path: &Path) {
        let mut bytes = Vec::new();
        for sector in 0..4u8 {
            bytes.extend(std::iter::repeat_n(sector, RAW_SECTOR_BYTES));
        }
        write_file(path, &bytes);
    }

    /// INDEX times are positions within the FILE. When the first index in a
    /// file is not at its start, the bytes before it still occupy the disc
    /// (as the first track's pregap), so later tracks keep their positions.
    #[test]
    fn a_file_whose_first_index_is_not_at_its_start_keeps_later_tracks_in_place() {
        let cue = temp_path("lead.cue");
        let bin = temp_path("lead.bin");
        numbered_audio_bin(&bin);
        std::fs::write(
            &cue,
            format!(
                "{}  TRACK 01 AUDIO\n    INDEX 01 00:00:01\n  \
                 TRACK 02 AUDIO\n    INDEX 01 00:00:03\n",
                file_line(&bin, "BINARY")
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(image.total_sectors(), 4);
        let starts: Vec<u32> = image.tracks().iter().map(|t| t.start_sector).collect();
        assert_eq!(starts, [1, 3]);
        let mut raw = [0u8; RAW_SECTOR_BYTES];
        for sector in 0..4u32 {
            image.read_audio_sector(sector, &mut raw).unwrap();
            assert!(raw.iter().all(|&b| b == sector as u8), "sector {sector}");
        }
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    /// Editors on Windows save cue sheets with a UTF-8 byte order mark.
    #[test]
    fn a_cue_sheet_may_start_with_a_byte_order_mark() {
        let cue = temp_path("bom.cue");
        let bin = temp_path("bom.bin");
        write_file(&bin, &[0x33u8; DATA_SECTOR_BYTES]);
        std::fs::write(
            &cue,
            format!(
                "{}{}  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n",
                '\u{FEFF}',
                file_line(&bin, "BINARY")
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(0, &mut data).unwrap();
        assert!(data.iter().all(|&b| b == 0x33));
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    /// Every sector's header and the lead-out are addressed 150 sectors
    /// past the logical block, so a layout has to leave room for that.
    #[test]
    fn a_cue_layout_too_long_to_address_past_the_lead_in_is_refused() {
        let cue = temp_path("huge.cue");
        let bin = temp_path("huge.bin");
        write_file(&bin, &[0u8; DATA_SECTOR_BYTES]);
        std::fs::write(
            &cue,
            format!(
                "{}  TRACK 01 MODE1/2048\n    PREGAP 954437:08:46\n    INDEX 01 00:00:00\n",
                file_line(&bin, "BINARY")
            ),
        )
        .unwrap();
        let Err(err) = CdImage::load(&cue) else {
            panic!("the layout must be refused");
        };
        assert!(format!("{err:#}").contains("disc address space"), "{err:#}");
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    /// Each sector read gathers the source frames it resamples from, so a
    /// header claiming an absurd sample rate turns every read into a large
    /// allocation. No audio file has such a rate.
    #[test]
    fn a_wave_file_with_an_absurd_sample_rate_is_refused() {
        let wav = temp_path("fast.wav");
        // Long enough to hold audio at that rate, so that only the rate
        // stands between this file and a load.
        write_wav16(&wav, 100_000_000, &[(0, 0); 8192]);
        let cue = single_audio_track_cue(&wav, "WAVE");
        let Err(err) = CdImage::load(&cue) else {
            panic!("the rate must be refused");
        };
        assert!(format!("{err:#}").contains("Hz"), "{err:#}");
        // The highest rate in real use still loads.
        write_wav16(&wav, 768_000, &[(0, 0); 588]);
        CdImage::load(&cue).unwrap();
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&wav);
    }

    #[test]
    fn file_line_without_a_type_is_binary() {
        let cue = temp_path("notype.cue");
        let bin = temp_path("notype.bin");
        write_file(&bin, &[0x33u8; DATA_SECTOR_BYTES]);
        std::fs::write(
            &cue,
            format!(
                "FILE \"{}\"\n  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n",
                bin.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(0, &mut data).unwrap();
        assert!(data.iter().all(|&b| b == 0x33));
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn data_tracks_and_unsupported_file_types_are_rejected() {
        let wav = temp_path("data.wav");
        write_wav16(&wav, 44_100, &[(0, 0); 588]);
        let cue = temp_path("data.cue");
        std::fs::write(
            &cue,
            format!(
                "{}  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n",
                file_line(&wav, "WAVE")
            ),
        )
        .unwrap();
        let err = CdImage::load(&cue).unwrap_err().to_string();
        assert!(err.contains("data tracks need a BINARY file"), "{err}");

        for cue_type in ["MOTOROLA", "AIFF"] {
            std::fs::write(
                &cue,
                format!(
                    "{}  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
                    file_line(&wav, cue_type)
                ),
            )
            .unwrap();
            let err = CdImage::load(&cue).unwrap_err().to_string();
            assert!(
                err.contains(&format!("FILE type {cue_type} is not supported")),
                "{err}"
            );
        }
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&wav);
    }

    #[test]
    fn gaps_that_overflow_the_disc_address_space_are_rejected_not_a_panic() {
        // An 800-sector audio file with a POSTGAP sized so that the
        // track's sector count (region + postgap) passes u32::MAX, and a
        // PREGAP that pushes INDEX 01 of the region past it.
        let cue = temp_path("bigap.cue");
        let bin = temp_path("biggap.bin");
        write_file(&bin, &vec![0u8; 800 * RAW_SECTOR_BYTES]);
        for (name, lines) in [
            (
                "postgap",
                "    INDEX 01 00:00:00\n    POSTGAP 954437:00:00\n",
            ),
            (
                "pregap",
                "    PREGAP 954437:00:00\n    INDEX 00 00:00:00\n    INDEX 01 00:10:46\n",
            ),
        ] {
            std::fs::write(
                &cue,
                format!("{}  TRACK 01 AUDIO\n{lines}", file_line(&bin, "BINARY")),
            )
            .unwrap();
            let err = CdImage::load(&cue).unwrap_err().to_string();
            assert!(
                err.contains("exceeds the disc address space"),
                "{name}: {err}"
            );
        }
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&bin);
    }

    #[test]
    fn msf_times_that_overflow_are_rejected_not_a_panic() {
        assert!(parse_msf("99999999:00:00").is_err());
        assert!(parse_msf("4294967295:59:74").is_err());
    }

    /// Six tenths of a second of stereo tones -- 440 Hz left, 1320 Hz
    /// right, at half scale (ffmpeg's `sine` source is an eighth of full
    /// scale) -- encoded with ffmpeg's libmp3lame at 64 kbps CBR,
    /// carrying an ID3v2 tag and a LAME Info frame the way a packaged
    /// track does:
    ///
    /// ```text
    /// ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=0.6" \
    ///   -f lavfi -i "sine=frequency=1320:sample_rate=44100:duration=0.6" \
    ///   -filter_complex "[0:a][1:a]join=inputs=2:channel_layout=stereo,volume=4[a]" \
    ///   -map "[a]" -ar 44100 -c:a libmp3lame -b:a 64k \
    ///   tests/data/cdrom/stereo_440l_1320r_cbr64.mp3
    /// ```
    #[cfg(feature = "cd-mp3")]
    const STEREO_TONES_MP3: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/cdrom/stereo_440l_1320r_cbr64.mp3"
    );

    /// The MHI board's 3-second mono VBR fixture: a second stream shape
    /// (VBR, mono, Xing frame) for the seek-consistency check.
    #[cfg(feature = "cd-mp3")]
    const MONO_VBR_MP3: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/mhi/vbr_sweep.mp3");

    /// Three seconds of stereo tones (440 Hz left, 660 Hz right) at the
    /// bottom of the MPEG-2 range: 8 kbps CBR at 16 kHz and at 24 kHz,
    /// stereo, CRC-protected. A 16 kHz frame is 36 bytes with 13 bytes of
    /// main data; a 24 kHz frame is 24 bytes with a single main-data
    /// byte, so `main_data_begin` can reach back hundreds of frames --
    /// the seek warm-up has to be sized in reservoir bytes, not frames.
    ///
    /// ```text
    /// ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=16000:duration=3" \
    ///   -f lavfi -i "sine=frequency=660:sample_rate=16000:duration=3" \
    ///   -filter_complex "[0:a][1:a]join=inputs=2:channel_layout=stereo,volume=4[a]" \
    ///   -map "[a]" tones.wav
    /// lame -b 8 --resample 16 -m s -p tones.wav stereo_440l_660r_mpeg2_16k_cbr8_crc.mp3
    /// lame -b 8 --resample 24 -m s -p tones.wav stereo_440l_660r_mpeg2_24k_cbr8_crc.mp3
    /// ```
    #[cfg(feature = "cd-mp3")]
    const LOW_RATE_16K_MP3: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/cdrom/stereo_440l_660r_mpeg2_16k_cbr8_crc.mp3"
    );
    #[cfg(feature = "cd-mp3")]
    const LOW_RATE_24K_MP3: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/cdrom/stereo_440l_660r_mpeg2_24k_cbr8_crc.mp3"
    );

    /// A cue sheet in the temp dir naming `media` by absolute path as one
    /// AUDIO track (a FILE path may be absolute).
    #[cfg(feature = "cd-mp3")]
    fn absolute_media_cue(name: &str, media: &str, cue_type: &str) -> PathBuf {
        let cue = temp_path(name);
        std::fs::write(
            &cue,
            format!("FILE \"{media}\" {cue_type}\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n"),
        )
        .unwrap();
        cue
    }

    #[cfg(feature = "cd-mp3")]
    #[test]
    fn mp3_track_decodes_to_stereo_cdda_of_the_encoded_length() {
        let cue = absolute_media_cue("mp3.cue", STEREO_TONES_MP3, "MP3");
        let mut image = CdImage::load(&cue).unwrap();
        // 0.6 s is 26460 frames, exactly 45 sectors, once the Info frame
        // is dropped and the LAME encoder delay/padding trimmed.
        assert_eq!(image.total_sectors(), 45);
        assert_eq!(image.tracks()[0].kind, TrackKind::Audio);
        let mut frames = Vec::new();
        for sector in 0..45 {
            frames.extend(audio_sector(&mut image, sector));
        }
        let left: Vec<i16> = frames.iter().map(|s| s.0).collect();
        let right: Vec<i16> = frames.iter().map(|s| s.1).collect();
        // Two zero crossings per cycle: 528 for 440 Hz, 1584 for 1320 Hz.
        let zl = zero_crossings(&left);
        let zr = zero_crossings(&right);
        assert!((500..=556).contains(&zl), "left zero crossings {zl}");
        assert!((1500..=1668).contains(&zr), "right zero crossings {zr}");
        let peak = |s: &[i16]| s.iter().map(|v| i32::from(*v).abs()).max().unwrap();
        assert!(
            (12_000..=20_000).contains(&peak(&left)),
            "left peak {}",
            peak(&left)
        );
        assert!(
            (12_000..=20_000).contains(&peak(&right)),
            "right peak {}",
            peak(&right)
        );
        let _ = std::fs::remove_file(&cue);
    }

    /// The samples a sector decodes to must not depend on how the decode
    /// cursor reached it: a run resumed from a save state mid-track has
    /// to produce the bytes an uninterrupted run did.
    #[cfg(feature = "cd-mp3")]
    #[test]
    fn mp3_seek_decode_matches_linear_decode() {
        // The LAME-tagged fixtures are sample-exact (0.6 s and 3 s); the
        // 8 kbps ones carry no gapless tag, so only their playback is
        // checked.
        for (name, media, sectors) in [
            ("lin-stereo.cue", STEREO_TONES_MP3, Some(45)),
            ("lin-mono.cue", MONO_VBR_MP3, Some(225)),
            ("lin-16k.cue", LOW_RATE_16K_MP3, None),
            ("lin-24k.cue", LOW_RATE_24K_MP3, None),
        ] {
            let cue = absolute_media_cue(name, media, "MP3");
            let mut linear = CdImage::load(&cue).unwrap();
            if let Some(sectors) = sectors {
                assert_eq!(linear.total_sectors(), sectors, "{media}");
            }
            let sectors = linear.total_sectors();
            let reference: Vec<Vec<(i16, i16)>> =
                (0..sectors).map(|s| audio_sector(&mut linear, s)).collect();
            assert!(
                reference.iter().flatten().any(|&s| s != (0, 0)),
                "{media}: decoded to silence"
            );

            // Backwards, then in strides: every read but the first
            // continuation is a seek.
            let mut scrambled = CdImage::load(&cue).unwrap();
            let order: Vec<u32> = (0..sectors)
                .rev()
                .chain((0..sectors).step_by(7))
                .chain((3..sectors).step_by(11))
                .collect();
            for s in order {
                assert_eq!(
                    audio_sector(&mut scrambled, s),
                    reference[s as usize],
                    "{media}: sector {s}"
                );
            }
            // A fresh image whose very first read lands mid-track.
            let mut cold = CdImage::load(&cue).unwrap();
            let mid = sectors / 2;
            assert_eq!(
                audio_sector(&mut cold, mid),
                reference[mid as usize],
                "{media}"
            );
            let _ = std::fs::remove_file(&cue);
        }
    }

    /// `media` over and over until it is several blocks long.
    #[cfg(feature = "cd-mp3")]
    fn long_mp3(media: &str) -> Vec<u8> {
        let once = std::fs::read(media).unwrap();
        once.repeat((5 * media::BLOCK_BYTES).div_ceil(once.len()))
    }

    #[cfg(feature = "cd-mp3")]
    fn mp3_cue(names: &[&str]) -> String {
        let track = |(n, name): (usize, &&str)| {
            format!(
                "FILE \"{name}\" MP3\n  TRACK {:02} AUDIO\n    INDEX 01 00:00:00\n",
                n + 1
            )
        };
        names.iter().enumerate().map(track).collect()
    }

    /// A sector of an MP3 track in paged media is ready once `request`
    /// says so, wherever in the track it is, and reads as it does from a
    /// host file: the frames the decoder warms up on are asked for too.
    #[cfg(feature = "cd-mp3")]
    #[test]
    fn paged_mp3_sectors_decode_as_a_host_files_do_once_requested() {
        for (name, media) in [
            ("paged-stereo.mp3", STEREO_TONES_MP3),
            ("paged-vbr.mp3", MONO_VBR_MP3),
            ("paged-24k.mp3", LOW_RATE_24K_MP3),
        ] {
            let mp3 = long_mp3(media);
            let host_mp3 = temp_path(name);
            write_file(&host_mp3, &mp3);
            let host_cue = absolute_media_cue(
                &format!("{name}.cue"),
                &host_mp3.display().to_string().replace('\\', "/"),
                "MP3",
            );
            let mut host = CdImage::load(&host_cue).unwrap();

            let cue = mp3_cue(&["track.mp3"]);
            let files: [(&str, &[u8]); 2] = [("game.cue", cue.as_bytes()), ("track.mp3", &mp3)];
            let mut page = media::testing::Page::new(&files);
            let mut paged = page.load("game.cue").unwrap();
            assert_eq!(paged.total_sectors(), host.total_sectors(), "{name}");
            assert_eq!(page.fetched, cue.len() + mp3.len(), "{name}: read once");

            let sectors = host.total_sectors();
            let strided = (0..sectors).rev().step_by(sectors as usize / 97);
            for sector in strided.chain(0..40) {
                page.forget();
                let mut buf = [0u8; RAW_SECTOR_BYTES];
                assert!(paged.read_audio_sector(sector, &mut buf).is_err());
                while !paged.request(sector, 1) {
                    page.fetch();
                }
                assert_eq!(
                    audio_sector(&mut paged, sector),
                    audio_sector(&mut host, sector),
                    "{name}: sector {sector}"
                );
            }
            // Past the end of the track there is nothing to wait for.
            page.forget();
            assert!(paged.request(sectors, 1));

            let _ = std::fs::remove_file(&host_cue);
            let _ = std::fs::remove_file(&host_mp3);
        }
    }

    /// Opening a disc goes through each MP3 file once, however much more
    /// audio there is than the block cache holds, and opening it again
    /// (as a save state does) goes through none.
    #[cfg(feature = "cd-mp3")]
    #[test]
    fn a_paged_disc_with_more_mp3_than_the_cache_holds_opens() {
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x40]);
        let mp3 = frame.repeat(9 * 1024 * 1024 / frame.len());
        let cue = mp3_cue(&["a.mp3", "b.mp3", "c.mp3"]);
        let mut page = media::testing::Page::new(&[
            ("game.cue", cue.as_bytes()),
            ("a.mp3", &mp3),
            ("b.mp3", &mp3),
            ("c.mp3", &mp3),
        ]);
        let image = page.load("game.cue").unwrap();
        assert_eq!(image.tracks().len(), 3);
        assert_eq!(page.fetched, cue.len() + 3 * mp3.len());
        assert!(page.media.cached_bytes() < 3 * mp3.len());

        let state = bincode::serialize(&image).unwrap();
        page.forget();
        let restored: CdImage = page.media.scope(|| bincode::deserialize(&state).unwrap());
        assert_eq!(restored.total_sectors(), image.total_sectors());
        assert!(!page.media.is_waiting());
    }

    /// A file that turns out not to be MP3 is an error, not a wait.
    #[cfg(feature = "cd-mp3")]
    #[test]
    fn paged_junk_named_mp3_is_refused() {
        let cue = mp3_cue(&["track.mp3"]);
        let junk = vec![0x11u8; 3 * media::BLOCK_BYTES];
        let files: [(&str, &[u8]); 2] = [("game.cue", cue.as_bytes()), ("track.mp3", &junk)];
        let error = format!(
            "{:#}",
            media::testing::Page::new(&files)
                .load("game.cue")
                .unwrap_err()
        );
        assert!(
            error.contains("track.mp3: not an MP3 stream: no MPEG Layer III"),
            "{error}"
        );
    }

    #[cfg(feature = "cd-mp3")]
    #[test]
    fn serde_reopens_decoded_audio_files_and_rejects_changed_ones() {
        let cue = temp_path("audio-serde.cue");
        let wav = temp_path("audio-serde.wav");
        let samples: Vec<(i16, i16)> = (0..700i16).map(|i| (i * 7, i * -7)).collect();
        write_wav16(&wav, 44_100, &samples);
        std::fs::write(
            &cue,
            format!(
                "FILE \"{STEREO_TONES_MP3}\" MP3\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n\
                 {}  TRACK 02 AUDIO\n    PREGAP 00:00:01\n    INDEX 01 00:00:00\n",
                file_line(&wav, "WAVE")
            ),
        )
        .unwrap();
        let mut image = CdImage::load(&cue).unwrap();
        assert_eq!(image.total_sectors(), 45 + 1 + 2);

        let encoded = bincode::serialize(&image).unwrap();
        let mut restored: CdImage = bincode::deserialize(&encoded).unwrap();
        assert_eq!(restored.total_sectors(), image.total_sectors());
        for sector in [0, 20, 44, 45, 46, 47] {
            assert_eq!(
                audio_sector(&mut restored, sector),
                audio_sector(&mut image, sector),
                "sector {sector}"
            );
        }

        // A WAV that changed length since the save cannot back the
        // layout the state recorded.
        write_wav16(&wav, 44_100, &samples[..100]);
        let err = bincode::deserialize::<CdImage>(&encoded)
            .expect_err("a changed audio file must fail the reopen");
        assert!(
            err.to_string()
                .contains("changed since the state was saved"),
            "{err}"
        );

        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&wav);
    }

    #[cfg(not(feature = "cd-mp3"))]
    #[test]
    fn mp3_tracks_need_the_cd_mp3_feature() {
        let cue = temp_path("nomp3.cue");
        let mp3 = temp_path("nomp3.mp3");
        write_file(&mp3, &[0u8; 16]);
        std::fs::write(
            &cue,
            format!(
                "{}  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
                file_line(&mp3, "MP3")
            ),
        )
        .unwrap();
        let err = CdImage::load(&cue).unwrap_err().to_string();
        assert!(err.contains("cd-mp3"), "{err}");
        let _ = std::fs::remove_file(&cue);
        let _ = std::fs::remove_file(&mp3);
    }
}
