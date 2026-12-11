// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The URLs the local file system serves.

use std::path::PathBuf;

use super::error::{Error, Result};
use super::path_utils::{bytes, concat, os};
use super::trash_directory::{home_trash_root, trash_directory};
use super::url::Url;

/// A URL the local file system serves: file:// paths, and trash:/, which
/// lists every trash. trash:/<id>/<name> is an item at the top of one: id
/// is "home" for the home trash, else it names a mounted volume's trash.
#[derive(Clone, Debug)]
pub struct FileSystemUrl {
    url: Url,
}

impl FileSystemUrl {
    /// ENOTSUP for a URL of anything else, EINVAL for a malformed trash URL.
    pub fn new(url: Url) -> Result<FileSystemUrl> {
        let path = bytes(url.path());
        if !url.is_valid()
            || url.has_query()
            || url.has_fragment()
            || !url.user_info().is_empty()
            || url.port() != -1
            || (!url.host().is_empty() && url.host() != "localhost")
            || (!url.is_local_file() && url.scheme() != "trash")
            || path.first() != Some(&b'/')
            || path.contains(&0)
        {
            return Err(Error::new(libc::ENOTSUP, url.to_string()));
        }
        if url.scheme() == "trash" {
            if path.split(|&c| c == b'/').any(|part| part == b".." || part == b".") {
                return Err(Error::new(libc::EINVAL, url.to_string()));
            }
            if path != b"/" {
                trash_directory(&url)?;
            }
        }
        Ok(FileSystemUrl { url })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    /// The file the URL stands for.
    pub fn local_path(&self) -> PathBuf {
        PathBuf::from(os(self.local_bytes()))
    }

    pub(crate) fn local_bytes(&self) -> Vec<u8> {
        if self.url.is_local_file() {
            return bytes(self.url.path()).to_vec();
        }
        if bytes(self.url.path()) == b"/" {
            return concat(&home_trash_root(), b"/files");
        }
        // Checked when made.
        let (trash, inside) = trash_directory(&self.url).unwrap_or_default();
        let mut path = concat(&trash.path, b"/files");
        if !inside.is_empty() {
            path.push(b'/');
            path.extend_from_slice(&inside);
        }
        path
    }

    /// ~/.local/share/Trash.
    pub fn trash_root() -> PathBuf {
        PathBuf::from(os(home_trash_root()))
    }
}

/// The local path of a URL the local file system serves.
pub(crate) fn local_path_of(url: &Url) -> Result<Vec<u8>> {
    Ok(FileSystemUrl::new(url.clone())?.local_bytes())
}
