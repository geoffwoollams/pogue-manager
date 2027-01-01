//! Small files, written whole or not at all, that only their owner can read.
use serde::{de::DeserializeOwned, Serialize};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

const LARGEST: u64 = 4 * 1024 * 1024;

pub fn folder(dir: &Path) -> Result<(), String> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

pub fn write(file: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = file.with_extension("new");
    let go = || -> std::io::Result<()> {
        match std::fs::remove_file(&tmp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)?;
        // the new name has to survive a power cut too; when that can't be made sure the file is the new one all the same, and
        // whoever wrote it goes by it
        if let Some(Err(e)) = file.parent().map(|d| std::fs::File::open(d).and_then(|d| d.sync_all())) {
            crate::log(format_args!("{}: {e}", d_of(file)));
        }
        Ok(())
    };
    go().map_err(|e| {
        // what there is of it may take the last of the disk
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", file.display())
    })
}

fn d_of(file: &Path) -> std::path::Display<'_> {
    file.parent().unwrap_or(file).display()
}

/// Adds to the end of a file, and has it on the disk: for what changes too often to write the whole each time.
pub fn append(file: &Path, data: &[u8]) -> Result<(), String> {
    let go = || -> std::io::Result<()> {
        let (mut f, new) = match std::fs::OpenOptions::new().append(true).open(file) {
            Ok(f) => (f, false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(file)?, true),
            Err(e) => return Err(e),
        };
        f.write_all(data)?;
        f.sync_data()?;
        if let Some(d) = file.parent().filter(|_| new) {
            std::fs::File::open(d)?.sync_all()?;
        }
        Ok(())
    };
    go().map_err(|e| format!("{}: {e}", file.display()))
}

pub fn write_json<T: Serialize>(file: &Path, v: &T) -> Result<(), String> {
    write(file, &serde_json::to_vec(v).map_err(|e| e.to_string())?)
}

/// None when there is no such file; an error when it can't be read or isn't what it should be.
pub fn read(file: &Path) -> Result<Option<Vec<u8>>, String> {
    read_most(file, LARGEST)
}

fn read_most(file: &Path, most: u64) -> Result<Option<Vec<u8>>, String> {
    let f = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let mut b = Vec::new();
    f.take(most).read_to_end(&mut b).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(Some(b))
}

fn parse<T: DeserializeOwned>(file: &Path, b: Option<Vec<u8>>) -> Result<Option<T>, String> {
    b.map(|b| serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", file.display()))).transpose()
}

pub fn read_json<T: DeserializeOwned>(file: &Path) -> Result<Option<T>, String> {
    parse(file, read(file)?)
}

/// A file that this desk wrote itself, and that may have grown, as it is.
pub fn read_large_bytes(file: &Path) -> Result<Option<Vec<u8>>, String> {
    read_most(file, 64 * LARGEST)
}

/// The same for one that this desk wrote itself, and that may have grown.
pub fn read_large<T: DeserializeOwned>(file: &Path) -> Result<Option<T>, String> {
    parse(file, read_most(file, 64 * LARGEST)?)
}
