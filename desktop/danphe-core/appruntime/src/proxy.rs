// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's proxy as variables for an application, read from where
//! every proxy client writes it: the system/proxy settings of GLib's
//! settings store.
//!
//! The session runs that store with its keyfile backend: settings at /a/b/
//! live in group [a/b] of ~/.config/glib-2.0/settings/keyfile, each value
//! written as GVariant text, and a missing key means the default.

use std::collections::BTreeMap;
use std::ffi::OsStr;

use danphe_base::paths;

use crate::environment::Environment;

const PROXY_GROUP: &str = "system/proxy";

type Group = BTreeMap<String, String>;

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

fn trimmed(text: &[u8]) -> &[u8] {
    let start = text.iter().position(|&c| !is_space(c)).unwrap_or(text.len());
    let end = text.iter().rposition(|&c| !is_space(c)).map_or(start, |end| end + 1);
    &text[start..end.max(start)]
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The raw text after '=' for every key, by group.
fn read_keyfile(path: &str) -> BTreeMap<String, Group> {
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let contents = std::fs::read(path).unwrap_or_default();
    let mut current: Option<String> = None;
    for raw in contents.split(|&c| c == b'\n') {
        let line = trimmed(raw);
        if line.first() == Some(&b'[') {
            current = match line.iter().position(|&c| c == b']') {
                Some(end) if end > 0 => {
                    let name = text(&line[1..end]);
                    groups.entry(name.clone()).or_default();
                    Some(name)
                }
                _ => None,
            };
            continue;
        }
        let Some(group) = &current else { continue };
        if line.starts_with(b"#") || line.starts_with(b";") {
            continue;
        }
        if let Some(equals) = line.iter().position(|&c| c == b'=').filter(|&at| at > 0) {
            let key = text(trimmed(&line[..equals]));
            let value = text(trimmed(&line[equals + 1..]));
            groups.entry(group.clone()).or_default().insert(key, value);
        }
    }
    groups
}

fn append_utf8(out: &mut Vec<u8>, code: u32) {
    match char::from_u32(code) {
        Some(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        None => out.extend_from_slice("\u{fffd}".as_bytes()),
    }
}

// strtoul(3) in base 16 over the whole text.
fn hex_number(text: &[u8]) -> Option<u64> {
    let mut at = text.iter().position(|&c| !is_space(c)).unwrap_or(text.len());
    let negative = text.get(at) == Some(&b'-');
    if matches!(text.get(at), Some(b'+' | b'-')) {
        at += 1;
    }
    if text.len() > at + 2 && text[at] == b'0' && text[at + 1] | 0x20 == b'x' && text[at + 2].is_ascii_hexdigit() {
        at += 2;
    }
    let digits = &text[at..];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let value = digits.iter().try_fold(0u64, |value, &c| {
        value.checked_mul(16)?.checked_add(u64::from((c as char).to_digit(16)?))
    });
    // An overflow reads as the largest number.
    let value = value.unwrap_or(u64::MAX);
    Some(if negative { value.wrapping_neg() } else { value })
}

// One quoted GVariant string at text[*at], *at moving past it.
fn parse_string(text: &[u8], at: &mut usize) -> Option<Vec<u8>> {
    let quote = *text.get(*at)?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    let mut result = Vec::new();
    *at += 1;
    while *at < text.len() {
        let c = text[*at];
        if c == quote {
            *at += 1;
            return Some(result);
        }
        if c != b'\\' {
            result.push(c);
            *at += 1;
            continue;
        }
        *at += 1;
        let escaped = *text.get(*at)?;
        match escaped {
            b'n' => result.push(b'\n'),
            b't' => result.push(b'\t'),
            b'r' => result.push(b'\r'),
            b'b' => result.push(0x08),
            b'f' => result.push(0x0c),
            b'v' => result.push(0x0b),
            b'a' => result.push(0x07),
            b'u' | b'U' => {
                let digits = if escaped == b'u' { 4 } else { 8 };
                let hex = text.get(*at + 1..(*at + 1 + digits).min(text.len()))?;
                if hex.len() != digits {
                    return None;
                }
                append_utf8(&mut result, hex_number(hex)? as u32);
                *at += digits;
            }
            other => result.push(other),
        }
        *at += 1;
    }
    None
}

fn skip_spaces(text: &[u8], at: &mut usize) {
    while *at < text.len() && is_space(text[*at]) {
        *at += 1;
    }
}

fn to_string(value: &str) -> String {
    let mut at = 0;
    parse_string(value.as_bytes(), &mut at).map(|bytes| text(&bytes)).unwrap_or_default()
}

// strtol(3) in base 10, which has to read the whole number; other writers
// may annotate the type, as in "uint32 8080".
fn to_int(value: &str, fallback: i32) -> i32 {
    let number = value.rfind(' ').map_or(value, |space| &value[space + 1..]).as_bytes();
    if number.is_empty() {
        return fallback;
    }
    let mut at = number.iter().position(|&c| !is_space(c)).unwrap_or(number.len());
    let negative = number.get(at) == Some(&b'-');
    if matches!(number.get(at), Some(b'+' | b'-')) {
        at += 1;
    }
    let digits = &number[at..];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return fallback;
    }
    let magnitude = digits.iter().try_fold(0i128, |value, &c| Some(value * 10 + i128::from(c - b'0')).filter(|v| *v < 1 << 70));
    let value = magnitude.map_or(if negative { i64::MIN } else { i64::MAX }, |magnitude| {
        let signed = if negative { -magnitude } else { magnitude };
        signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    });
    value as i32
}

fn to_bool(value: &str, fallback: bool) -> bool {
    match value {
        "true" => true,
        "false" => false,
        _ => fallback,
    }
}

fn to_string_list(value: &str, fallback: &[String]) -> Vec<String> {
    let mut list = value.as_bytes();
    let annotated;
    if let Some(rest) = list.strip_prefix(b"@as") {
        annotated = trimmed(rest).to_vec();
        list = &annotated;
    }
    if list.first() != Some(&b'[') {
        return fallback.to_vec();
    }
    let mut result = Vec::new();
    let mut at = 1;
    skip_spaces(list, &mut at);
    if list.get(at) == Some(&b']') {
        return result;
    }
    while at < list.len() {
        let Some(item) = parse_string(list, &mut at) else { return fallback.to_vec() };
        result.push(text(&item));
        skip_spaces(list, &mut at);
        match list.get(at) {
            Some(b']') => return result,
            Some(b',') => {
                at += 1;
                skip_spaces(list, &mut at);
            }
            _ => return fallback.to_vec(),
        }
    }
    fallback.to_vec()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Server {
    host: String,
    port: i32,
}

impl Server {
    fn is_valid(&self) -> bool {
        !self.host.is_empty() && self.port > 0 && self.port < 65536
    }

    fn host_port(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    None,
    Auto,
    Manual,
}

/// The proxy settings, as far as variables can express them.
#[derive(Debug)]
pub struct ProxySettings {
    mode: Mode,
    ignore_hosts: Vec<String>,
    http: Server,
    https: Server,
    ftp: Server,
    socks: Server,
    http_use_authentication: bool,
    http_user: String,
    http_password: String,
}

/// Where the session's settings library keeps its settings.
pub fn keyfile_path() -> String {
    format!("{}/glib-2.0/settings/keyfile", paths::config_home())
}

impl ProxySettings {
    pub fn load() -> Self {
        Self::from_keyfile(&keyfile_path())
    }

    pub fn from_keyfile(path: &str) -> Self {
        let groups = read_keyfile(path);
        let empty = Group::new();
        let group = |name: &str| groups.get(name).unwrap_or(&empty);
        let value = |group: &Group, key: &str| group.get(key).cloned().unwrap_or_default();
        let server = |group: &Group, port: i32| Server {
            host: to_string(&value(group, "host")),
            port: to_int(&value(group, "port"), port),
        };
        let proxy = group(PROXY_GROUP);
        let http = group("system/proxy/http");
        let defaults = ["localhost", "127.0.0.0/8", "::1"].map(str::to_owned);
        ProxySettings {
            mode: match to_string(&value(proxy, "mode")).as_str() {
                "auto" => Mode::Auto,
                "manual" => Mode::Manual,
                _ => Mode::None,
            },
            ignore_hosts: to_string_list(&value(proxy, "ignore-hosts"), &defaults),
            http: server(http, 8080),
            http_use_authentication: to_bool(&value(http, "use-authentication"), false),
            http_user: to_string(&value(http, "authentication-user")),
            http_password: to_string(&value(http, "authentication-password")),
            https: server(group("system/proxy/https"), 0),
            ftp: server(group("system/proxy/ftp"), 0),
            socks: server(group("system/proxy/socks"), 0),
        }
    }

    // HTTPS falls back to the HTTP proxy, as the settings library reads the
    // schema.
    fn effective_https(&self) -> &Server {
        if self.https.host.is_empty() { &self.http } else { &self.https }
    }

    /// Every variable it sets, in lower and upper case.
    pub fn variables(&self) -> BTreeMap<String, String> {
        let mut lower: BTreeMap<&str, String> = BTreeMap::new();
        // A PAC script cannot be expressed as variables, so auto mode
        // starts applications direct.
        if self.mode != Mode::Manual {
            return BTreeMap::new();
        }

        let mut credentials = String::new();
        if self.http_use_authentication && !self.http_user.is_empty() {
            credentials = percent_encoded(&self.http_user);
            if !self.http_password.is_empty() {
                credentials.push(':');
                credentials.push_str(&percent_encoded(&self.http_password));
            }
            credentials.push('@');
        }

        if self.http.is_valid() {
            lower.insert("http_proxy", format!("http://{credentials}{}", self.http.host_port()));
        }
        let https = self.effective_https();
        if https.is_valid() {
            let https_credentials = if *https == self.http { credentials.as_str() } else { "" };
            lower.insert("https_proxy", format!("http://{https_credentials}{}", https.host_port()));
        }
        if self.ftp.is_valid() {
            lower.insert("ftp_proxy", format!("http://{}", self.ftp.host_port()));
        }
        // curl reads a bare socks:// as SOCKS4; proxy clients all speak SOCKS5.
        if self.socks.is_valid() {
            lower.insert("all_proxy", format!("socks5://{}", self.socks.host_port()));
        }
        if lower.is_empty() {
            return BTreeMap::new();
        }

        if !self.ignore_hosts.is_empty() {
            // "*.example.com" is ".example.com" to curl and Go.
            let hosts: Vec<&str> =
                self.ignore_hosts.iter().map(|host| if host.starts_with("*.") { &host[1..] } else { host }).collect();
            lower.insert("no_proxy", hosts.join(","));
        }

        let mut result = BTreeMap::new();
        for (name, value) in lower {
            result.insert(name.to_ascii_uppercase(), value.clone());
            result.insert(name.to_owned(), value);
        }
        result
    }
}

fn percent_encoded(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for &c in text.as_bytes() {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
            result.push(c as char);
        } else {
            result.push_str(&format!("%{c:02X}"));
        }
    }
    result
}

/// Every variable the proxy owns; a launch drops the ones the current mode
/// does not set.
const NAMES: [&str; 5] = ["http_proxy", "https_proxy", "ftp_proxy", "all_proxy", "no_proxy"];

/// The proxy variables for `settings`, the old ones gone.
pub fn apply_settings(environment: &mut Environment, settings: &ProxySettings) {
    for name in NAMES {
        environment.remove(OsStr::new(name));
        environment.remove(OsStr::new(&name.to_ascii_uppercase()));
    }
    for (name, value) in settings.variables() {
        environment.insert(name.into(), value.into());
    }
}

/// The session proxy's variables.
pub fn apply(environment: &mut Environment) {
    apply_settings(environment, &ProxySettings::load());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(contents: &str) -> ProxySettings {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("keyfile");
        std::fs::write(&path, contents).unwrap();
        ProxySettings::from_keyfile(path.to_str().unwrap())
    }

    #[test]
    fn manual_proxies_become_variables() {
        let proxy = settings(
            "[system/proxy]\nmode='manual'\nignore-hosts=['localhost', '*.example.com']\n\n\
             [system/proxy/http]\nhost='proxy.example.com'\nport=3128\nuse-authentication=true\n\
             authentication-user='me@home'\nauthentication-password='p:w'\n\
             [system/proxy/socks]\nhost='::1'\nport=uint32 1080\n",
        );
        let variables = proxy.variables();
        assert_eq!(variables["http_proxy"], "http://me%40home:p%3Aw@proxy.example.com:3128");
        assert_eq!(variables["HTTPS_PROXY"], "http://me%40home:p%3Aw@proxy.example.com:3128");
        assert_eq!(variables["all_proxy"], "socks5://[::1]:1080");
        assert_eq!(variables["NO_PROXY"], "localhost,.example.com");
        assert!(!variables.contains_key("ftp_proxy"));
        assert_eq!(variables.len(), 8);
    }

    #[test]
    fn other_modes_set_nothing_and_clear_the_old() {
        let mut environment = Environment::new();
        environment.insert("HTTP_PROXY".into(), "http://old:1".into());
        environment.insert("PATH".into(), "/bin".into());
        apply_settings(&mut environment, &settings("[system/proxy]\nmode='auto'\n"));
        assert_eq!(environment.len(), 1);
        assert!(settings("").variables().is_empty());
        // Manual without a valid server sets nothing either.
        assert!(settings("[system/proxy]\nmode='manual'\n[system/proxy/http]\nport=0\n").variables().is_empty());
    }

    #[test]
    fn reads_gvariant_text() {
        assert_eq!(to_string("'it\\'s \\u00e9'"), "it's \u{e9}");
        assert_eq!(to_string("\"a\\tb\" trailing"), "a\tb");
        assert_eq!(to_string("bare"), "");
        assert_eq!(to_int("uint32 8080", 1), 8080);
        assert_eq!(to_int("-5", 1), -5);
        assert_eq!(to_int("x", 1), 1);
        assert_eq!(to_int("", 1), 1);
        assert_eq!(to_string_list("@as []", &[]), Vec::<String>::new());
        assert_eq!(to_string_list("['a',\"b\" ]", &[]), ["a", "b"]);
        assert_eq!(to_string_list("['a' 'b']", &["f".into()]), ["f"]);
        assert!(to_bool("true", false));
        assert!(!to_bool("True", false));
    }
}
