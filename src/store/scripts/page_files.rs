//! The script library's files in the browser build. A page has no file system, so the calls
//! `ScriptStore` makes of `std::fs` are answered here from memory, with std's names and errors;
//! `store::web` keeps the whole set beside the database in IndexedDB ([`image`], [`load`]).
//!
//! Only files are kept. A folder is there when something is in it, so making one does nothing and
//! listing one that is empty, or was never made, finds nothing.
//!
//! Compiled for native tests too; only the browser build uses it.

use degenview_market_core::lock::lock;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The type of a file's times, as `std::fs` hands them out (see `clock::file_time`).
#[cfg(target_arch = "wasm32")]
use std::real_time::{SystemTime, UNIX_EPOCH};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
struct Kept {
    created_ms: i64,
    modified_ms: i64,
    bytes: Vec<u8>,
}

struct Files {
    by_path: BTreeMap<PathBuf, Kept>,
    /// Counts every change, so the saver knows when there is something to save.
    changes: u64,
}

static FILES: Mutex<Files> = Mutex::new(Files {
    by_path: BTreeMap::new(),
    changes: 0,
});

fn not_found() -> Error {
    ErrorKind::NotFound.into()
}

pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    lock(&FILES)
        .by_path
        .get(path.as_ref())
        .map(|file| file.bytes.clone())
        .ok_or_else(not_found)
}

pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    let now = crate::clock::now_ms();
    let mut files = lock(&FILES);
    files.changes += 1;
    let file = files
        .by_path
        .entry(path.as_ref().to_owned())
        .or_insert(Kept {
            created_ms: now,
            modified_ms: now,
            bytes: Vec::new(),
        });
    file.modified_ms = now;
    file.bytes = bytes.as_ref().to_vec();
    Ok(())
}

/// Moves a file, replacing one already at `to`.
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<()> {
    let mut files = lock(&FILES);
    let file = files.by_path.remove(from.as_ref()).ok_or_else(not_found)?;
    files.by_path.insert(to.as_ref().to_owned(), file);
    files.changes += 1;
    Ok(())
}

pub fn remove_file(path: impl AsRef<Path>) -> Result<()> {
    let mut files = lock(&FILES);
    files.by_path.remove(path.as_ref()).ok_or_else(not_found)?;
    files.changes += 1;
    Ok(())
}

pub fn remove_dir_all(folder: impl AsRef<Path>) -> Result<()> {
    let folder = folder.as_ref();
    let mut files = lock(&FILES);
    let before = files.by_path.len();
    files.by_path.retain(|path, _| !path.starts_with(folder));
    if files.by_path.len() == before {
        return Err(not_found());
    }
    files.changes += 1;
    Ok(())
}

pub fn create_dir_all(_folder: impl AsRef<Path>) -> Result<()> {
    Ok(())
}

pub fn exists(path: impl AsRef<Path>) -> Result<bool> {
    let path = path.as_ref();
    Ok(lock(&FILES)
        .by_path
        .keys()
        .any(|kept| kept.starts_with(path)))
}

pub struct DirEntry(PathBuf);

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.0.clone()
    }

    pub fn file_name(&self) -> OsString {
        self.0.file_name().unwrap_or_default().to_owned()
    }
}

/// What lies directly in `folder`: its files and the folders that hold some.
pub fn read_dir(folder: impl AsRef<Path>) -> Result<impl Iterator<Item = Result<DirEntry>>> {
    let folder = folder.as_ref();
    let children: BTreeSet<PathBuf> = lock(&FILES)
        .by_path
        .keys()
        .filter_map(|path| path.strip_prefix(folder).ok()?.components().next())
        .map(|child| folder.join(child))
        .collect();
    Ok(children.into_iter().map(|path| Ok(DirEntry(path))))
}

pub struct Metadata {
    created_ms: i64,
    modified_ms: i64,
    len: u64,
}

fn file_time(ms: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64)
}

impl Metadata {
    pub fn created(&self) -> Result<SystemTime> {
        Ok(file_time(self.created_ms))
    }

    pub fn modified(&self) -> Result<SystemTime> {
        Ok(file_time(self.modified_ms))
    }

    // Beside `std`'s own `len`, which has no `is_empty` either.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> u64 {
        self.len
    }
}

pub fn metadata(path: impl AsRef<Path>) -> Result<Metadata> {
    lock(&FILES)
        .by_path
        .get(path.as_ref())
        .map(|file| Metadata {
            created_ms: file.created_ms,
            modified_ms: file.modified_ms,
            len: file.bytes.len() as u64,
        })
        .ok_or_else(not_found)
}

pub struct File;

impl File {
    /// Makes an empty file, refused when there is one.
    pub fn create_new(path: impl AsRef<Path>) -> Result<Self> {
        let now = crate::clock::now_ms();
        let path = path.as_ref();
        let mut files = lock(&FILES);
        if files.by_path.contains_key(path) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        files.by_path.insert(
            path.to_owned(),
            Kept {
                created_ms: now,
                modified_ms: now,
                bytes: Vec::new(),
            },
        );
        files.changes += 1;
        Ok(Self)
    }
}

// MARK: The image kept in IndexedDB

/// Opens every image, with the version of the layout that follows: for each file its path, its two
/// times (i64) and its bytes, path and bytes each behind their length (u32), all little-endian.
const HEADER: &[u8] = b"DVFILES1";

/// How many changes there have been, to compare with what was last saved.
pub fn change_count() -> u64 {
    lock(&FILES).changes
}

/// Every file as one image, and the change count it is of.
pub fn image() -> (u64, Vec<u8>) {
    let files = lock(&FILES);
    let mut out = HEADER.to_vec();
    let mut block = |bytes: &[u8]| {
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(bytes);
    };
    for (path, file) in &files.by_path {
        block(path.to_string_lossy().as_bytes());
        block(&file.created_ms.to_le_bytes());
        block(&file.modified_ms.to_le_bytes());
        block(&file.bytes);
    }
    (files.changes, out)
}

/// Puts the files of `image` in place of all there are. An image that cannot be read changes
/// nothing: taking it for an empty library would look to sync like every script was deleted.
pub fn load(image: &[u8]) -> Result<()> {
    let by_path = parse(image).ok_or(ErrorKind::InvalidData)?;
    lock(&FILES).by_path = by_path;
    Ok(())
}

fn parse(image: &[u8]) -> Option<BTreeMap<PathBuf, Kept>> {
    let mut rest = image.strip_prefix(HEADER)?;
    let mut block = || {
        let (len, after) = rest.split_first_chunk::<4>()?;
        let (bytes, after) = after.split_at_checked(u32::from_le_bytes(*len) as usize)?;
        rest = after;
        Some(bytes)
    };
    let mut files = BTreeMap::new();
    while let Some(path) = block() {
        let kept = Kept {
            created_ms: i64::from_le_bytes(block()?.try_into().ok()?),
            modified_ms: i64::from_le_bytes(block()?.try_into().ok()?),
            bytes: block()?.to_vec(),
        };
        files.insert(PathBuf::from(std::str::from_utf8(path).ok()?), kept);
    }
    rest.is_empty().then_some(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, because the files are one set for the whole process, as a disk is.
    #[test]
    fn the_files_behave_as_a_folder_does_and_survive_an_image() {
        let root = PathBuf::from("/library/Scripts");
        let (a, b) = (root.join("A.pine"), root.join("B.pine"));
        assert_eq!(read(&a).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(read_dir(&root).unwrap().count(), 0);

        File::create_new(&a).unwrap();
        let taken = File::create_new(&a).err().unwrap();
        assert_eq!(taken.kind(), ErrorKind::AlreadyExists);
        write(&a, "one").unwrap();
        write(root.join("deep/er.json"), "{}").unwrap();
        let mut names: Vec<_> = read_dir(&root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["A.pine", "deep"]);
        assert_eq!(metadata(&a).unwrap().len(), 3);
        assert!(exists(root.join("deep")).unwrap());

        write(&b, "two").unwrap();
        rename(&a, &b).unwrap();
        assert_eq!(read(&b).unwrap(), b"one", "a move replaces what was there");
        assert!(!exists(&a).unwrap());

        let (count, saved) = image();
        assert_eq!(count, change_count());
        remove_dir_all(&root).unwrap();
        assert!(change_count() > count);
        assert!(!exists(&b).unwrap());

        for broken in [&saved[..saved.len() - 1], b"", b"something else"] {
            assert!(load(broken).is_err());
        }
        load(&saved).unwrap();
        assert_eq!(read(&b).unwrap(), b"one");
        assert_eq!(image().1, saved);
        remove_file(&b).unwrap();
        assert_eq!(remove_file(&b).unwrap_err().kind(), ErrorKind::NotFound);
    }
}
