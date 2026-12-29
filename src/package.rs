// SPDX-License-Identifier: GPL-3.0-or-later

//! What a WHDLoad game arrives as, and how to get at it.
//!
//! Three shapes, and a person should not have to care which they have:
//!
//! - **`.lha`**, which is what the packagers publish and what an Amiga
//!   would have read natively.
//! - **`.zip`**, which is what a browser hands you when you download a
//!   folder, and what somebody who has unpacked and repacked one ends up
//!   with.
//! - **a plain folder**, which is what you get when you unpack either.
//!
//! The `.slave` is what makes any of them a game. Where it sits varies:
//! straight in the archive root for a published `.lha`, a folder or two
//! down for a zip made from an unpacked one. Nothing here cares -- the
//! slave is searched for, not assumed.
//!
//! Two kinds of rubbish are ignored throughout. macOS writes `__MACOSX/`
//! and `._name` AppleDouble stubs into any zip it makes, and one of those
//! stubs is called `._Something.Slave`: left in, it would be found by the
//! slave search, sort before the real one, and be booted instead. `.DS_Store`
//! is harmless but there is no reason to stage it onto a mounted volume.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::archive::{Budget, Limits};
use crate::lha;

/// Which of the three a path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Lha,
    Zip,
    Folder,
}

/// The extensions a package file may carry, lower case.
///
/// A closed list, checked case-insensitively, rather than "whatever
/// follows the last dot". Amiga titles are full of dots -- `S.W.I.V`,
/// `R.B.I. 2 Baseball`, `Dr.Plummet` -- so treating the tail as an
/// extension mangles the name of anything that has one and no extension,
/// which is every game that arrives as a plain folder. Every launcher that
/// scans a library does it this way for the same reason.
pub const EXTENSIONS: [&str; 3] = ["lha", "lzh", "zip"];

/// What a slave file is called. `.slav` as well as `.slave`, because a
/// package that has been through a filesystem with a short name limit
/// comes out that way and is still a game.
pub const SLAVE_EXTENSIONS: [&str; 2] = ["slave", "slav"];

/// Directory names never worth walking into: version control, and the two
/// Copperline itself writes inside a library.
const SKIP_DIRS: [&str; 5] = [".git", "__MACOSX", "Cache", "Save States", "Saves"];

impl Kind {
    /// What `path` looks like, by extension for a file and by being one
    /// for a directory. `None` for anything else, which is how a folder of
    /// games tells a game from a text file.
    pub fn of(path: &Path) -> Option<Kind> {
        if path.is_dir() {
            return Some(Kind::Folder);
        }
        Kind::of_name(path.file_name()?.to_str()?)
    }

    /// The same from a name alone, for deciding what to list without
    /// asking the filesystem twice. Never answers `Folder`: a name does
    /// not say whether it is one.
    pub fn of_name(name: &str) -> Option<Kind> {
        match extension_of(name)? {
            "lha" | "lzh" => Some(Kind::Lha),
            "zip" => Some(Kind::Zip),
            _ => None,
        }
    }
}

/// The package extension a name ends in, lower case, or `None`.
///
/// Only the ones in [`EXTENSIONS`]: `Aladdin_v1` has no extension, and
/// `S.W.I.V` has a dot but no extension either.
fn extension_of(name: &str) -> Option<&'static str> {
    let (_, tail) = name.rsplit_once('.')?;
    EXTENSIONS
        .iter()
        .find(|ext| tail.eq_ignore_ascii_case(ext))
        .copied()
}

/// A package's name without its extension, if it has one this recognises.
///
/// `GoldenAxe_v1.5_0017.lha` loses the `.lha`; `S.W.I.V` and `Aladdin_v1`
/// keep every character, because neither ends in an extension.
pub fn stem_of(name: &str) -> &str {
    match extension_of(name) {
        Some(ext) => &name[..name.len() - ext.len() - 1],
        None => name,
    }
}

/// A stored relative path resolved under `folder`.
///
/// The store writes `/` whatever the host uses, so a library scanned on
/// one machine still matches on another. Windows takes `/` in a path
/// happily enough, but joining a component at a time says so outright
/// rather than relying on it, and what comes out carries the host's own
/// separator for everything downstream.
pub fn under(folder: &Path, relative: &str) -> PathBuf {
    let mut at = folder.to_path_buf();
    at.extend(relative.split('/').filter(|part| !part.is_empty()));
    at
}

/// Whether a name is a WHDLoad slave.
pub fn is_slave_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, tail)| {
        SLAVE_EXTENSIONS
            .iter()
            .any(|e| tail.eq_ignore_ascii_case(e))
    })
}

/// Whether a directory is worth walking into while looking for games.
pub fn worth_walking(name: &str) -> bool {
    !SKIP_DIRS.contains(&name) && !name.starts_with('.')
}

/// Whether a member path is rubbish an archiver added rather than part of
/// the game.
///
/// `__MACOSX/._Foo.Slave` is the one that matters: it ends in `.Slave`, so
/// a slave search finds it, and it sorts before the real one often enough
/// to be booted instead. It is not a slave -- it is a few hundred bytes of
/// resource fork -- so the game would fail to start with nothing obvious
/// to blame.
pub fn is_rubbish(path: &Path) -> bool {
    path.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name == "__MACOSX" || name == ".DS_Store" || name.starts_with("._")
    })
}

/// Unpack an archive into `dest`, answering how many files it wrote.
///
/// Only for the two archive kinds; a folder is already unpacked and the
/// caller uses it where it is.
pub fn extract_to_dir(archive: &Path, dest: &Path) -> Result<usize> {
    extract_to_dir_with_limits(archive, dest, Limits::default())
}

/// [`extract_to_dir`] with an explicit decompression and entry budget.
pub fn extract_to_dir_with_limits(archive: &Path, dest: &Path, limits: Limits) -> Result<usize> {
    match Kind::of(archive) {
        Some(Kind::Lha) => lha::extract_to_dir_with_limits(archive, dest, limits),
        Some(Kind::Zip) => extract_zip(archive, dest, limits),
        Some(Kind::Folder) => bail!("{} is a directory, not an archive", archive.display()),
        None => bail!(
            "{} is not a WHDLoad package (.lha, .zip or a folder)",
            archive.display()
        ),
    }
}

/// The relative paths of the members of an archive, or of the files in a
/// folder, with the rubbish left out.
pub fn list(path: &Path) -> Result<Vec<PathBuf>> {
    list_with_limits(path, Limits::default())
}

/// [`list`] with an explicit header/file count limit. Archive payloads are
/// not decompressed by this operation.
pub fn list_with_limits(path: &Path, limits: Limits) -> Result<Vec<PathBuf>> {
    let all = match Kind::of(path) {
        Some(Kind::Lha) => lha::list_files_with_limits(path, limits)?,
        Some(Kind::Zip) => zip_names(path, limits)?,
        Some(Kind::Folder) => walk(path, limits.entries)?,
        None => bail!("{} is not a WHDLoad package", path.display()),
    };
    Ok(all.into_iter().filter(|p| !is_rubbish(p)).collect())
}

/// Read one member out of an archive or folder, by a path `list` returned.
pub fn read(path: &Path, member: &Path) -> Result<Vec<u8>> {
    read_with_limits(path, member, Limits::default())
}

/// [`read`] with an explicit output and entry budget.
pub fn read_with_limits(path: &Path, member: &Path, limits: Limits) -> Result<Vec<u8>> {
    match Kind::of(path) {
        Some(Kind::Lha) => lha::read_member_with_limits(path, member, limits),
        Some(Kind::Zip) => read_zip_member(path, member, limits),
        Some(Kind::Folder) => read_folder_member(&path.join(member), limits),
        None => bail!("{} is not a WHDLoad package", path.display()),
    }
}

fn read_folder_member(path: &Path, limits: Limits) -> Result<Vec<u8>> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let size = file.metadata()?.len();
    Budget::new(limits)
        .read(&mut file, size)
        .with_context(|| format!("reading {}", path.display()))
}

/// The first member whose path satisfies `want`, reading only that one.
/// The library scan supplies [`Limits::SLAVE`] through the variant below.
pub fn read_first(path: &Path, want: impl Fn(&Path) -> bool) -> Result<Option<Vec<u8>>> {
    read_first_with_limits(path, want, Limits::default())
}

/// [`read_first`] with an explicit budget. Unselected archive payloads do
/// not count towards the byte limit and are not decompressed.
pub fn read_first_with_limits(
    path: &Path,
    want: impl Fn(&Path) -> bool,
    limits: Limits,
) -> Result<Option<Vec<u8>>> {
    let wanted = |p: &Path| !is_rubbish(p) && want(p);
    match Kind::of(path) {
        Some(Kind::Lha) => Ok(lha::read_first_with_limits(path, wanted, limits)?.map(|e| e.data)),
        Some(Kind::Zip) => {
            let mut zip = open_zip(path, limits)?;
            for i in 0..zip.len() {
                // A member that cannot be opened (an unsupported method, a
                // damaged local header) is skipped unless it is the one
                // wanted; only the selected member's read can fail the call.
                let Ok(mut file) = zip.by_index(i) else {
                    continue;
                };
                let Some(member) = zip_member_path(&file) else {
                    continue;
                };
                if !file.is_dir() && wanted(&member) {
                    let size = file.size();
                    let data = Budget::new(limits).read(&mut file, size).with_context(|| {
                        format!("decompressing {} in {}", member.display(), path.display())
                    })?;
                    return Ok(Some(data));
                }
            }
            Ok(None)
        }
        Some(Kind::Folder) => {
            for member in walk(path, limits.entries)? {
                if wanted(&member) {
                    return Ok(Some(read_folder_member(&path.join(&member), limits)?));
                }
            }
            Ok(None)
        }
        None => Ok(None),
    }
}

/// Whether a directory is one game rather than a shelf of them.
///
/// This is the test a scan applies to the *children* of the library, and
/// never to the library itself, which of course has slaves somewhere under
/// it. The trouble is that so does everything in between: a collection
/// filed by letter answers "there is a slave down there" for `A/` just as
/// `Aladdin_v1/` does, and taking the first yes for a game swallowed a
/// whole shelf as one entry.
///
/// So the question is asked in two parts. A `.slave` directly inside makes
/// it a game outright -- the shape an unpacked game has, and what stops a
/// game's own data directories being games of their own. Without one, it
/// is a game only as a *wrapper*: exactly one subdirectory with a slave
/// under it, no packages of its own, and that subdirectory itself one
/// game, which is what an unpacked `.lha` looks like --
/// `Aladdin_v1/Aladdin/Aladdin.Slave` beside an icon. Anything else --
/// several slave-holding subdirectories, packages mixed in beside them,
/// or a sole subdirectory that is itself a shelf, as a genre folder over
/// one letter is -- is a shelf, and the scan walks into it.
///
/// A shelf holding a single game is genuinely indistinguishable from a
/// wrapper and is taken for one; it still lists and still boots, under the
/// shelf's name.
pub fn one_game(dir: &Path) -> bool {
    one_game_within(dir, 0)
}

/// How many wrappers may sit around a game before the search calls the
/// whole stack a shelf and walks in instead. Real packages wrap once;
/// walking in is the safe answer for anything stranger, since the walk is
/// bounded and lists whatever games it reaches.
const WRAPPER_DEPTH: usize = 3;

fn one_game_within(dir: &Path, depth: usize) -> bool {
    if depth > WRAPPER_DEPTH {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut subdirs = Vec::new();
    let mut packages = false;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("._") {
            continue;
        }
        if kind.is_dir() {
            if worth_walking(&name) {
                subdirs.push(entry.path());
            }
        } else if is_slave_name(&name) {
            return true;
        } else if Kind::of_name(&name).is_some() {
            packages = true;
        }
    }
    if packages {
        return false;
    }
    let mut sole = None;
    for sub in subdirs {
        if holds_a_slave(&sub) {
            if sole.is_some() {
                return false;
            }
            sole = Some(sub);
        }
    }
    // A sole slave-holding subdirectory makes a wrapper only if it is
    // itself one game. Reduced to "has a slave somewhere", a genre folder
    // over a single letter of games would be a wrapper too, and the shelf
    // under it would be swallowed whole.
    match sole {
        Some(sub) => one_game_within(&sub, depth + 1),
        None => false,
    }
}

/// Whether a `.slave` sits anywhere within `dir`, within a few levels.
///
/// What [`one_game`] asks of a wrapper's subdirectories. The depth limit
/// is what stops the question from reading somebody's whole home
/// directory when the answer is no.
pub fn holds_a_slave(dir: &Path) -> bool {
    fn look(dir: &Path, depth: usize) -> bool {
        if depth > FOLDER_SLAVE_DEPTH {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("._") {
                continue;
            }
            if kind.is_dir() {
                if !worth_walking(&name) {
                    continue;
                }
                subdirs.push(entry.path());
            } else if is_slave_name(&name) {
                return true;
            }
        }
        subdirs.iter().any(|sub| look(sub, depth + 1))
    }
    look(dir, 0)
}

/// How far under a directory a slave may be for the directory to count as
/// the game. Two is what the real layouts need -- `Game_v1/Game/Game.slave`
/// -- and a third is slack for anyone who nested one deeper.
const FOLDER_SLAVE_DEPTH: usize = 3;

fn open_zip(
    path: &Path,
    limits: Limits,
) -> Result<zip::ZipArchive<std::io::BufReader<std::fs::File>>> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("opening ZIP archive {}", path.display()))?;
    let zip = zip::ZipArchive::new(std::io::BufReader::new(file))
        .with_context(|| format!("reading ZIP archive {}", path.display()))?;
    limits.check_entries(zip.len())?;
    Ok(zip)
}

/// Every file and directory of a package held in memory, a directory with
/// no data. Which kind of archive it is comes from the contents: a page is
/// given files by name only, and a name proves nothing.
pub fn read_entries(archive: Vec<u8>, limits: Limits) -> Result<Vec<(PathBuf, Option<Vec<u8>>)>> {
    // All of a ZIP's signature: an LHA archive starts with the length and the
    // checksum of its first header, which can spell "PK" as well.
    if !archive.starts_with(b"PK\x03\x04") {
        return lha::read_entries_from_bytes(archive, limits);
    }
    let mut zip =
        zip::ZipArchive::new(std::io::Cursor::new(archive)).context("reading ZIP archive")?;
    limits.check_entries(zip.len())?;
    let mut budget = Budget::new(limits);
    let mut entries = Vec::new();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).context("reading a member of the ZIP")?;
        let Some(member) = zip_member_path(&file) else {
            log::warn!(
                "whdload: the ZIP has a member named {:?}, which is not a relative path; skipped",
                zip_raw_name(&file)
            );
            continue;
        };
        if is_rubbish(&member) {
            continue;
        }
        let data = if file.is_dir() {
            None
        } else {
            let size = file.size();
            Some(
                budget
                    .read(&mut file, size)
                    .with_context(|| format!("decompressing {}", member.display()))?,
            )
        };
        entries.push((member, data));
    }
    Ok(entries)
}

/// A member name as a relative path, or `None` if it tries to leave the
/// archive.
///
/// A ZIP stores whatever string the writer chose, which may be absolute or
/// full of `..`. Unpacking one of those writes outside the destination,
/// which is the oldest bug in archive handling and still worth not having.
fn member_path(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            part if part.contains(':') => return None,
            part => out.push(part),
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// A ZIP member's path, or `None` if its name does not decode (a member
/// flagged UTF-8 whose bytes are not) or does not pass `member_path`.
fn zip_member_path<R: Read + ?Sized>(file: &zip::read::ZipFile<'_, R>) -> Option<PathBuf> {
    member_path(&file.name().ok()?)
}

/// A ZIP member's raw name, lossily decoded, for a warning.
fn zip_raw_name<R: Read + ?Sized>(file: &zip::read::ZipFile<'_, R>) -> String {
    String::from_utf8_lossy(file.name_raw()).into_owned()
}

fn zip_names(path: &Path, limits: Limits) -> Result<Vec<PathBuf>> {
    let mut zip = open_zip(path, limits)?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let file = zip
            .by_index(i)
            .with_context(|| format!("reading a member of {}", path.display()))?;
        if file.is_dir() {
            continue;
        }
        match zip_member_path(&file) {
            Some(member) => out.push(member),
            None => log::warn!(
                "whdload: {} has a member named {:?}, which is not a relative path; skipped",
                path.display(),
                zip_raw_name(&file)
            ),
        }
    }
    Ok(out)
}

fn read_zip_member(path: &Path, member: &Path, limits: Limits) -> Result<Vec<u8>> {
    let mut zip = open_zip(path, limits)?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        if zip_member_path(&file).as_deref() == Some(member) {
            let size = file.size();
            return Budget::new(limits).read(&mut file, size).with_context(|| {
                format!("decompressing {} in {}", member.display(), path.display())
            });
        }
    }
    bail!("{} has no member {}", path.display(), member.display())
}

fn extract_zip(archive: &Path, dest: &Path, limits: Limits) -> Result<usize> {
    let mut zip = open_zip(archive, limits)?;
    let mut written = 0usize;
    let mut budget = Budget::new(limits);
    for i in 0..zip.len() {
        let mut file = zip
            .by_index(i)
            .with_context(|| format!("reading a member of {}", archive.display()))?;
        if file.is_dir() {
            continue;
        }
        let Some(member) = zip_member_path(&file) else {
            log::warn!(
                "whdload: {} has a member named {:?}, which is not a relative path; skipped",
                archive.display(),
                zip_raw_name(&file)
            );
            continue;
        };
        if is_rubbish(&member) {
            continue;
        }
        let size = file.size();
        budget
            .allowance(size)
            .with_context(|| format!("extracting {}", member.display()))?;
        let at = dest.join(&member);
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let mut out =
            std::fs::File::create(&at).with_context(|| format!("writing {}", at.display()))?;
        let result = budget.copy(&mut file, &mut out, size);
        drop(out);
        if let Err(error) = result {
            let _ = std::fs::remove_file(&at);
            return Err(error).with_context(|| format!("extracting {}", member.display()));
        }
        written += 1;
    }
    Ok(written)
}

/// Every file under a directory, relative to it, links not followed.
///
/// Ordered shallowest first and then by name, which is the order
/// `whdload::find_slaves` prefers a slave in -- and, more to the point,
/// an order at all: a directory is read in whatever order the filesystem
/// feels like, so an unsorted walk would hash a different slave on
/// different runs and the digest that identifies a package would move
/// under it.
fn walk(root: &Path, max_files: usize) -> Result<Vec<PathBuf>> {
    fn step(root: &Path, dir: &Path, out: &mut Vec<PathBuf>, max_files: usize) -> Result<()> {
        let entries =
            std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
        for entry in entries.flatten() {
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                step(root, &path, out, max_files)?;
            } else if let Ok(rel) = path.strip_prefix(root) {
                if out.len() >= max_files {
                    bail!("package exceeds the {max_files} file limit");
                }
                out.push(rel.to_path_buf());
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    step(root, root, &mut out, max_files)?;
    out.sort_by_key(|p| (p.components().count(), p.to_string_lossy().to_lowercase()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const SMALL: Limits = Limits {
        member_bytes: 4,
        total_bytes: 6,
        entries: 2,
    };

    /// The first two bytes of an LHA archive are a length and a checksum, so
    /// they can be a ZIP's, as here.
    #[test]
    fn an_lha_archive_that_starts_with_pk_is_not_a_zip() {
        // 58 letters make the length, and which ones they are the checksum.
        let archive = (0..57 * 26)
            .map(|n| {
                let (zs, last) = (n / 26, char::from(b'a' + (n % 26) as u8));
                let name = format!("{}{}{last}", "z".repeat(zs), "a".repeat(57 - zs));
                lha::tests::build_lha(&[(&name, b"data".as_slice())])
            })
            .find(|archive| archive.starts_with(b"PK"))
            .unwrap();
        let entries = read_entries(archive, Limits::default()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1.as_deref(), Some(b"data".as_slice()));
    }

    fn write_zip(path: &Path, members: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in members {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn zip_output_and_entry_limits_cover_every_read_path() {
        let dir = crate::lha::tests::temp_dir("zip-limits");
        let path = dir.join("game.zip");
        write_zip(&path, &[("one", b"1234"), ("two", b"56")]);
        assert_eq!(list_with_limits(&path, SMALL).unwrap().len(), 2);
        assert_eq!(
            read_with_limits(&path, Path::new("one"), SMALL).unwrap(),
            b"1234"
        );
        assert_eq!(
            read_first_with_limits(&path, |_| true, SMALL)
                .unwrap()
                .unwrap(),
            b"1234"
        );
        assert_eq!(
            extract_to_dir_with_limits(&path, &dir.join("exact"), SMALL).unwrap(),
            2
        );
        for limits in [
            Limits {
                member_bytes: 3,
                ..SMALL
            },
            Limits {
                total_bytes: 3,
                ..SMALL
            },
            Limits {
                entries: 1,
                ..SMALL
            },
        ] {
            assert!(read_with_limits(&path, Path::new("one"), limits).is_err());
            assert!(read_first_with_limits(&path, |_| true, limits).is_err());
            assert!(extract_to_dir_with_limits(&path, &dir.join("limited"), limits).is_err());
        }
        let out = dir.join("aggregate");
        assert!(extract_to_dir_with_limits(
            &path,
            &out,
            Limits {
                total_bytes: 5,
                ..SMALL
            }
        )
        .is_err());
        assert!(!out.join("two").exists());
        assert!(list_with_limits(
            &path,
            Limits {
                entries: 1,
                ..SMALL
            }
        )
        .is_err());
    }

    #[test]
    fn zip_lying_sizes_cannot_bypass_the_output_limit() {
        let dir = crate::lha::tests::temp_dir("zip-lying-size");
        let path = dir.join("game.zip");
        write_zip(&path, &[("data", &[0; 4096])]);
        let mut bytes = std::fs::read(&path).unwrap();
        // Keep the compressed size intact but lie about the decoded size
        // in both headers, getting past the early declared-size check.
        bytes[22..26].copy_from_slice(&1u32.to_le_bytes());
        let central = bytes.windows(4).position(|p| p == b"PK\x01\x02").unwrap();
        bytes[central + 24..central + 28].copy_from_slice(&1u32.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        assert!(read_with_limits(&path, Path::new("data"), SMALL).is_err());
        assert!(read_first_with_limits(&path, |_| true, SMALL).is_err());
        let out = dir.join("out");
        assert!(extract_to_dir_with_limits(&path, &out, SMALL).is_err());
        assert!(!out.join("data").exists());
    }

    #[test]
    fn selective_zip_reads_and_folder_scans_use_their_own_budget() {
        let dir = crate::lha::tests::temp_dir("slave-limits");
        let path = dir.join("game.zip");
        write_zip(&path, &[("data", b"oversize"), ("loader.slave", b"ok")]);
        let want = |p: &Path| p.extension().is_some_and(|e| e == "slave");
        assert_eq!(
            read_first_with_limits(&path, want, SMALL).unwrap().unwrap(),
            b"ok"
        );
        let folder = dir.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("loader.slave"), b"oversize").unwrap();
        assert!(read_first_with_limits(&folder, want, SMALL).is_err());
        assert!(read_with_limits(&folder, Path::new("loader.slave"), SMALL).is_err());
    }

    #[test]
    fn zip_read_first_skips_unselected_members_it_cannot_open() {
        let dir = crate::lha::tests::temp_dir("zip-unsupported-method");
        let path = dir.join("game.zip");
        write_zip(&path, &[("data", b"payload"), ("loader.slave", b"ok")]);
        let mut bytes = std::fs::read(&path).unwrap();
        // Give the first member an unassigned compression method in both
        // its local and central headers, so opening it fails.
        bytes[8..10].copy_from_slice(&0x5au16.to_le_bytes());
        let central = bytes.windows(4).position(|p| p == b"PK\x01\x02").unwrap();
        bytes[central + 10..central + 12].copy_from_slice(&0x5au16.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        let want = |p: &Path| p.extension().is_some_and(|e| e == "slave");
        assert_eq!(
            read_first_with_limits(&path, want, SMALL).unwrap().unwrap(),
            b"ok"
        );
        assert!(read_with_limits(&path, Path::new("data"), SMALL).is_err());
    }

    #[test]
    fn what_a_package_looks_like() {
        assert_eq!(Kind::of_name("Zool_v1.0.lha"), Some(Kind::Lha));
        assert_eq!(Kind::of_name("Zool_v1.0.LHA"), Some(Kind::Lha));
        assert_eq!(Kind::of_name("Zool_v1.zip"), Some(Kind::Zip));
        assert_eq!(Kind::of_name("Zool_v1.ZIP"), Some(Kind::Zip));
        assert_eq!(Kind::of_name("notes.txt"), None);
        assert_eq!(Kind::of_name("noextension"), None);
    }

    #[test]
    fn a_resource_fork_is_not_a_slave() {
        // The one that matters: macOS puts `._Foo.Slave` in every zip it
        // makes, it ends in `.Slave`, and it sorts before the real one. A
        // game booted from one starts and immediately fails.
        assert!(is_rubbish(Path::new("__MACOSX/Aladdin/._AladdinAGA.Slave")));
        assert!(is_rubbish(Path::new("Aladdin/._AladdinAGA.Slave")));
        assert!(is_rubbish(Path::new("Aladdin/.DS_Store")));
        assert!(is_rubbish(Path::new("__MACOSX/anything")));
        assert!(!is_rubbish(Path::new("Aladdin/AladdinAGA.Slave")));
        assert!(!is_rubbish(Path::new("Aladdin/data/_notes")));
    }

    #[test]
    fn a_stored_path_resolves_under_the_folder() {
        // The store keeps `/` whatever the host wrote it on.
        let at = under(Path::new("/games"), "A/Zool_v1.0.lha");
        assert_eq!(at, Path::new("/games").join("A").join("Zool_v1.0.lha"));
        assert_eq!(
            under(Path::new("/games"), "Zool.lha"),
            Path::new("/games").join("Zool.lha")
        );
        // Nothing odd from an empty or slash-heavy relative.
        assert_eq!(under(Path::new("/games"), ""), Path::new("/games"));
        assert_eq!(
            under(Path::new("/games"), "A//B.lha"),
            Path::new("/games").join("A").join("B.lha")
        );
    }

    #[test]
    fn a_member_never_leaves_the_archive() {
        // A ZIP stores whatever string the writer chose.
        assert_eq!(
            member_path("Game/Game.slave").as_deref(),
            Some(Path::new("Game/Game.slave"))
        );
        assert_eq!(
            member_path("Game\\Game.slave").as_deref(),
            Some(Path::new("Game/Game.slave"))
        );
        assert_eq!(
            member_path("./Game/./Game.slave").as_deref(),
            Some(Path::new("Game/Game.slave"))
        );
        // Absolute, traversing, or an AmigaDOS device name.
        assert_eq!(member_path("../../etc/passwd"), None);
        assert_eq!(member_path("Game/../../etc/passwd"), None);
        assert_eq!(member_path("DH0:Game/Game.slave"), None);
        assert_eq!(member_path(""), None);
        assert_eq!(member_path("/"), None);
        // A leading slash is just an empty first part, which is skipped --
        // the result is still relative.
        assert_eq!(
            member_path("/Game/Game.slave").as_deref(),
            Some(Path::new("Game/Game.slave"))
        );
    }

    #[test]
    fn a_folder_is_read_in_a_settled_order() {
        // A directory is read in whatever order the filesystem feels
        // like. The digest that identifies a package is taken from the
        // first slave found, so an unsettled order would move it between
        // runs and a rename would stop being recognisable.
        let dir = std::env::temp_dir().join(format!("copperline-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data/deep")).unwrap();
        for at in ["data/deep/Zzz.slave", "data/Bbb.slave", "Aaa.slave"] {
            std::fs::write(dir.join(at), b"x").unwrap();
        }
        // Compared as paths, not as text: `display()` uses the host's
        // separator, so a string comparison here would pass on Unix and
        // fail on Windows for no reason anybody cares about.
        let listed = walk(&dir, Limits::default().entries).unwrap();
        assert_eq!(
            listed,
            ["Aaa.slave", "data/Bbb.slave", "data/deep/Zzz.slave"].map(PathBuf::from)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_game_tells_a_game_from_a_shelf_of_them() {
        let dir = std::env::temp_dir().join(format!("copperline-onegame-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // An unpacked game: the slave sits at its root.
        std::fs::create_dir_all(dir.join("AlienBreed/data")).unwrap();
        std::fs::write(dir.join("AlienBreed/AlienBreed.slave"), b"x").unwrap();
        assert!(one_game(&dir.join("AlienBreed")));

        // A wrapper, which is what unpacking an .lha leaves: one
        // subdirectory with the slave, an icon beside it.
        std::fs::create_dir_all(dir.join("Aladdin_v1/Aladdin")).unwrap();
        std::fs::write(dir.join("Aladdin_v1/Aladdin/Aladdin.Slave"), b"x").unwrap();
        std::fs::write(dir.join("Aladdin_v1/Aladdin.info"), b"x").unwrap();
        assert!(one_game(&dir.join("Aladdin_v1")));

        // A letter folder holding two unpacked games is a shelf, not a
        // game -- the bug that swallowed a collection filed by letter.
        std::fs::create_dir_all(dir.join("a/AnotherWorld")).unwrap();
        std::fs::write(dir.join("a/AnotherWorld/AnotherWorld.slave"), b"x").unwrap();
        std::fs::create_dir_all(dir.join("a/Agony")).unwrap();
        std::fs::write(dir.join("a/Agony/Agony.slave"), b"x").unwrap();
        assert!(!one_game(&dir.join("a")));

        // So is one mixing an archive in beside an unpacked game: taken
        // for a game, the archive would never be listed.
        std::fs::create_dir_all(dir.join("b/Barbarian")).unwrap();
        std::fs::write(dir.join("b/Barbarian/Barbarian.slave"), b"x").unwrap();
        std::fs::write(dir.join("b/Benefactor_v1.0.lha"), b"x").unwrap();
        assert!(!one_game(&dir.join("b")));

        // A genre folder over a single letter of games has one
        // slave-holding subdirectory, like a wrapper -- but that
        // subdirectory is a shelf, so the genre folder is one too.
        std::fs::create_dir_all(dir.join("Action/A/Agony")).unwrap();
        std::fs::write(dir.join("Action/A/Agony/Agony.slave"), b"x").unwrap();
        std::fs::create_dir_all(dir.join("Action/A/AlienBreed2")).unwrap();
        std::fs::write(dir.join("Action/A/AlienBreed2/AlienBreed2.slave"), b"x").unwrap();
        assert!(!one_game(&dir.join("Action")));
        assert!(!one_game(&dir.join("Action/A")));

        // A folder with no slave anywhere under it is nothing at all.
        std::fs::create_dir_all(dir.join("Screenshots")).unwrap();
        std::fs::write(dir.join("Screenshots/one.png"), b"x").unwrap();
        assert!(!one_game(&dir.join("Screenshots")));

        // And a resource fork still does not make one.
        std::fs::create_dir_all(dir.join("Junk")).unwrap();
        std::fs::write(dir.join("Junk/._Game.Slave"), b"x").unwrap();
        assert!(!one_game(&dir.join("Junk")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_game_folder_is_picked_out_of_a_library() {
        let dir = std::env::temp_dir().join(format!("copperline-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // The real layout: the library holds game folders, and the slave is
        // two levels below the game folder.
        std::fs::create_dir_all(dir.join("Aladdin_v1/AladdinAGA")).unwrap();
        std::fs::write(dir.join("Aladdin_v1/AladdinAGA/AladdinAGA.Slave"), b"x").unwrap();
        // The library says yes as well -- which is why it is asked of the
        // children and the walk stops at the first that agrees.
        assert!(holds_a_slave(&dir.join("Aladdin_v1")));
        assert!(holds_a_slave(&dir.join("Aladdin_v1/AladdinAGA")));

        // A folder with no slave under it at all is not a game.
        std::fs::create_dir_all(dir.join("Screenshots")).unwrap();
        std::fs::write(dir.join("Screenshots/one.png"), b"x").unwrap();
        assert!(!holds_a_slave(&dir.join("Screenshots")));

        // A resource fork does not make one, either.
        std::fs::create_dir_all(dir.join("Junk/__MACOSX")).unwrap();
        std::fs::write(dir.join("Junk/__MACOSX/._Game.Slave"), b"x").unwrap();
        assert!(!holds_a_slave(&dir.join("Junk")));

        // Nor does one buried far deeper than a package ever puts it.
        std::fs::create_dir_all(dir.join("Deep/a/b/c/d")).unwrap();
        std::fs::write(dir.join("Deep/a/b/c/d/Game.slave"), b"x").unwrap();
        assert!(!holds_a_slave(&dir.join("Deep")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
