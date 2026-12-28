//! Lecture de fichiers : seules les méthodes `*_file` et `*_directory` des
//! registres et du chargeur touchent au disque.

use std::path::{Path, PathBuf};

use crate::error::{Error, ErrorKind, Result};

fn failure(path: &Path, source: std::io::Error) -> Error {
    Error::new(ErrorKind::Io, format!("{}: {source}", path.display())).with_source(source)
}

/// Texte UTF-8 d'un fichier, sans son éventuelle marque d'ordre des octets.
pub(crate) fn read(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path).map_err(|e| failure(path, e))?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_owned(),
        None => text,
    })
}

/// Fichiers d'un répertoire, triés par nom.
pub(crate) fn files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(|e| failure(directory, e))? {
        let path = entry.map_err(|e| failure(directory, e))?.path();
        if path.is_file() {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Nom du fichier sans son extension.
pub(crate) fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}
