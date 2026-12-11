// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! URLs as the file operations take them: the scheme in lower case and the
//! other parts decoded to the bytes they stand for, so the path of
//! "file:///a%20b" is "/a b", and a file name that is not UTF-8 goes
//! through unchanged. Writing one percent-encodes it again.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use danphe_base::url::percent_encoded;

// RFC 3986's path characters and the brackets, written without escapes.
const PATH_KEEP: &str = "!$&'()*+,;=:@/[]";
const QUERY_KEEP: &str = "!$&'()*+,;=:@/?[]";

/// "%41" and the like decoded; a malformed escape stays as it is.
pub(crate) fn percent_decoded(text: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'%' && i + 2 < text.len() {
            let high = (text[i + 1] as char).to_digit(16);
            let low = (text[i + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                result.push((high << 4 | low) as u8);
                i += 3;
                continue;
            }
        }
        result.push(text[i]);
        i += 1;
    }
    result
}

fn is_scheme_character(c: u8, first: bool) -> bool {
    c.is_ascii_alphabetic() || (!first && (c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.')))
}

/// A URL: a scheme, an authority, a path, a query and a fragment, each
/// decoded. One without a scheme is a relative URL holding a path.
#[derive(Clone, Debug)]
pub struct Url {
    scheme: String,
    user_info: OsString,
    host: OsString,
    path: OsString,
    query: OsString,
    fragment: OsString,
    port: i32,
    has_authority: bool,
    has_query: bool,
    has_fragment: bool,
    valid: bool,
}

impl Default for Url {
    fn default() -> Self {
        Url {
            scheme: String::new(),
            user_info: OsString::new(),
            host: OsString::new(),
            path: OsString::new(),
            query: OsString::new(),
            fragment: OsString::new(),
            port: -1,
            has_authority: false,
            has_query: false,
            has_fragment: false,
            valid: false,
        }
    }
}

impl Url {
    /// Parses an encoded URL, such as "file:///tmp/a%20b" or "trash:/home/a";
    /// without a scheme it is a relative URL holding only a path. Empty text
    /// gives an empty URL, which is not valid, and so does a port that is no
    /// number from 0 to 65535.
    pub fn new(text: impl AsRef<[u8]>) -> Url {
        let mut url = Url::default();
        let mut text = text.as_ref();
        if text.is_empty() {
            return url;
        }

        let mut colon = 0;
        while colon < text.len() && is_scheme_character(text[colon], colon == 0) {
            colon += 1;
        }
        if colon > 0 && colon < text.len() && text[colon] == b':' {
            url.scheme = String::from_utf8_lossy(&text[..colon]).to_ascii_lowercase();
            text = &text[colon + 1..];
        }

        if let Some(hash) = text.iter().position(|&c| c == b'#') {
            url.has_fragment = true;
            url.fragment = OsString::from_vec(percent_decoded(&text[hash + 1..]));
            text = &text[..hash];
        }

        if let Some(question) = text.iter().position(|&c| c == b'?') {
            url.has_query = true;
            url.query = OsString::from_vec(percent_decoded(&text[question + 1..]));
            text = &text[..question];
        }

        if let Some(rest) = text.strip_prefix(b"//") {
            url.has_authority = true;
            let slash = rest.iter().position(|&c| c == b'/');
            let mut authority = &rest[..slash.unwrap_or(rest.len())];
            text = match slash {
                Some(slash) => &rest[slash..],
                None => &[],
            };

            if let Some(at) = authority.iter().rposition(|&c| c == b'@') {
                url.user_info = OsString::from_vec(percent_decoded(&authority[..at]));
                authority = &authority[at + 1..];
            }

            // A port follows the last colon, unless that is inside an IPv6 literal.
            if let Some(port_colon) = authority.iter().rposition(|&c| c == b':') {
                if !authority[port_colon..].contains(&b']') {
                    let digits = &authority[port_colon + 1..];
                    if !digits.is_empty() {
                        let port = std::str::from_utf8(digits)
                            .ok()
                            .and_then(|digits| danphe_base::strings::to_number::<i32>(digits, 10));
                        match port {
                            Some(port) if (0..=65535).contains(&port) => url.port = port,
                            _ => {
                                url.port = -1;
                                url.valid = false;
                                return url;
                            }
                        }
                    }
                    authority = &authority[..port_colon];
                }
            }

            url.host = OsString::from_vec(percent_decoded(authority).to_ascii_lowercase());
        }

        url.path = OsString::from_vec(percent_decoded(text));
        url.valid = true;
        url
    }

    /// A file: URL for a path, taken as it is.
    pub fn from_local_file(path: impl AsRef<OsStr>) -> Url {
        Url {
            scheme: "file".to_owned(),
            has_authority: true,
            path: path.as_ref().to_owned(),
            valid: true,
            ..Url::default()
        }
    }

    /// An empty URL is not valid.
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// No scheme, authority, path, query or fragment.
    pub fn is_empty(&self) -> bool {
        self.scheme.is_empty() && !self.has_authority && self.path.is_empty() && !self.has_query && !self.has_fragment
    }

    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    pub fn user_info(&self) -> &OsStr {
        &self.user_info
    }

    pub fn host(&self) -> &OsStr {
        &self.host
    }

    /// -1 when none is given.
    pub fn port(&self) -> i32 {
        self.port
    }

    pub fn path(&self) -> &OsStr {
        &self.path
    }

    pub fn has_query(&self) -> bool {
        self.has_query
    }

    pub fn query(&self) -> &OsStr {
        &self.query
    }

    pub fn has_fragment(&self) -> bool {
        self.has_fragment
    }

    pub fn fragment(&self) -> &OsStr {
        &self.fragment
    }

    pub fn set_scheme(&mut self, scheme: &str) {
        self.scheme = scheme.to_ascii_lowercase();
        self.valid = true;
    }

    /// Taken as it is, already decoded.
    pub fn set_path(&mut self, path: impl Into<OsString>) {
        self.path = path.into();
        self.valid = true;
    }

    pub fn is_local_file(&self) -> bool {
        self.scheme == "file"
    }

    /// The path of a file: URL, with "//host" before it for a remote host;
    /// empty for another scheme.
    pub fn to_local_file(&self) -> PathBuf {
        if !self.is_local_file() {
            return PathBuf::new();
        }
        if !self.host.is_empty() && self.host != "localhost" {
            let mut path = b"//".to_vec();
            path.extend_from_slice(self.host.as_bytes());
            path.extend_from_slice(self.path.as_bytes());
            return PathBuf::from(OsString::from_vec(path));
        }
        PathBuf::from(&self.path)
    }

    /// What follows the path's last slash.
    pub fn file_name(&self) -> &OsStr {
        let path = self.path.as_bytes();
        OsStr::from_bytes(match path.iter().rposition(|&c| c == b'/') {
            Some(slash) => &path[slash + 1..],
            None => path,
        })
    }

    /// The URL with the path's trailing slashes removed, "/" kept.
    pub fn stripped_trailing_slash(&self) -> Url {
        let mut result = self.clone();
        let mut path = result.path.into_vec();
        while path.len() > 1 && path.last() == Some(&b'/') {
            path.pop();
        }
        result.path = OsString::from_vec(path);
        result
    }

    /// The folder the URL's file is in: the path up to its last slash,
    /// without trailing slashes.
    pub fn folder(&self) -> Url {
        let mut result = self.clone();
        let mut path = result.path.into_vec();
        match path.iter().rposition(|&c| c == b'/') {
            Some(slash) => path.truncate(slash + 1),
            None => path.clear(),
        }
        result.path = OsString::from_vec(path);
        result.stripped_trailing_slash()
    }

    // Percent-encoded; empty for a URL that is not valid.
    fn encoded(&self) -> String {
        if !self.valid {
            return String::new();
        }
        let mut result = String::new();
        if !self.scheme.is_empty() {
            result.push_str(&self.scheme);
            result.push(':');
        }
        if self.has_authority {
            result.push_str("//");
            if !self.user_info.is_empty() {
                result.push_str(&percent_encoded(self.user_info.as_bytes(), "!$&'()*+,;=:"));
                result.push('@');
            }
            result.push_str(&percent_encoded(self.host.as_bytes(), "!$&'()*+,;=:[]"));
            if self.port >= 0 {
                result.push(':');
                result.push_str(&self.port.to_string());
            }
        }
        result.push_str(&percent_encoded(self.path.as_bytes(), PATH_KEEP));
        if self.has_query {
            result.push('?');
            result.push_str(&percent_encoded(self.query.as_bytes(), QUERY_KEEP));
        }
        if self.has_fragment {
            result.push('#');
            result.push_str(&percent_encoded(self.fragment.as_bytes(), QUERY_KEEP));
        }
        result
    }
}

/// Percent-encoded, as `to_string()` writes it; empty for a URL that is
/// not valid.
impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.encoded())
    }
}

/// Every part but whether an empty authority was written.
impl PartialEq for Url {
    fn eq(&self, other: &Self) -> bool {
        self.valid == other.valid
            && self.scheme == other.scheme
            && self.user_info == other.user_info
            && self.host == other.host
            && self.port == other.port
            && self.path == other.path
            && self.has_query == other.has_query
            && self.query == other.query
            && self.has_fragment == other.has_fragment
            && self.fragment == other.fragment
    }
}

impl Eq for Url {}

/// By the encoded text.
impl PartialOrd for Url {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.encoded().cmp(&other.encoded()))
    }
}

/// By the path, scheme and host, which equal URLs share.
impl Hash for Url {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.path.hash(state);
        self.scheme.hash(state);
        self.host.hash(state);
    }
}

/// The parent folder's URL: "." for a relative path without a slash.
pub fn up_url(url: &Url) -> Url {
    let mut result = url.stripped_trailing_slash();
    let path = result.path().as_bytes().to_vec();
    match path.iter().rposition(|&c| c == b'/') {
        None => result.set_path("."),
        Some(0) => result.set_path("/"),
        Some(slash) => result.set_path(OsString::from_vec(path[..slash].to_vec())),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_writes_the_parts() {
        let url = Url::new("smb://User%20Name@Server.Example:445/share/a%20b?x=1%202#frag");
        assert_eq!(url.scheme(), "smb");
        assert_eq!(url.user_info(), "User Name");
        assert_eq!(url.host(), "server.example");
        assert_eq!(url.port(), 445);
        assert_eq!(url.path(), "/share/a b");
        assert_eq!(url.query(), "x=1 2");
        assert_eq!(url.fragment(), "frag");
        assert_eq!(url.to_string(), "smb://User%20Name@server.example:445/share/a%20b?x=1%202#frag");

        assert!(!Url::new("http://host:99999/").is_valid());
        assert!(!Url::new("http://host:x/").is_valid());
        assert_eq!(Url::new("http://[::1]/a").host(), "[::1]");
        assert_eq!(Url::new("http://[::1]:8/a").port(), 8);
        assert_eq!(Url::new("relative/path").scheme(), "");
        assert_eq!(Url::new("relative/path").to_string(), "relative/path");
        assert_eq!(up_url(&Url::new("name")).path(), ".");
        assert_eq!(up_url(&Url::from_local_file("/a")).path(), "/");
        assert_eq!(Url::from_local_file("/a").folder().path(), "/");
        assert_eq!(Url::new("file://remote/tmp").to_local_file(), PathBuf::from("//remote/tmp"));
        assert_eq!(Url::new("trash:/x").to_local_file(), PathBuf::new());
        // Bytes that are not UTF-8 go through.
        assert_eq!(Url::new("file:///a%FF").path().as_bytes(), b"/a\xff");
        assert_eq!(Url::new("file:///a%FF").to_string(), "file:///a%FF");
    }
}
