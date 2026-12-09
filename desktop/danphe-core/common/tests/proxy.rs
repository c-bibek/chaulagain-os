// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The proxy's variables, and the settings keyfile they are read from and
//! written to.

use std::collections::BTreeMap;

use danphe_core_common::Environment;
use danphe_core_common::gsettings_keyfile::{Group, gsettings, keyfile};
use danphe_core_common::proxy::{self, Mode, ProxySettings, Server};

fn group(pairs: &[(&str, String)]) -> Group {
    pairs.iter().map(|(key, value)| (key.to_string(), value.clone())).collect()
}

#[test]
fn manual_mode_sets_every_variable() {
    let mut settings = ProxySettings {
        mode: Mode::Manual,
        http: Server::new("proxy.example.com", 3128),
        http_use_authentication: true,
        http_user: "user name".into(),
        http_password: "p@ss".into(),
        socks: Server::new("::1", 1080),
        ignore_hosts: vec!["localhost".into(), "*.example.com".into()],
        ..ProxySettings::default()
    };

    let variables = proxy::variables(&settings);
    assert_eq!(variables["http_proxy"], "http://user%20name:p%40ss@proxy.example.com:3128");
    // HTTPS falls back to the HTTP proxy, credentials included.
    assert_eq!(variables["HTTPS_PROXY"], "http://user%20name:p%40ss@proxy.example.com:3128");
    assert_eq!(variables["all_proxy"], "socks5://[::1]:1080");
    assert_eq!(variables["NO_PROXY"], "localhost,.example.com");
    assert!(!variables.contains_key("ftp_proxy"));

    let mut environment = Environment::new();
    environment.insert("ftp_proxy".into(), "http://stale:1".into());
    environment.insert("PATH".into(), "/usr/bin".into());
    proxy::apply_settings(&mut environment, &settings);
    assert!(!environment.contains_key(std::ffi::OsStr::new("ftp_proxy")));
    assert_eq!(environment[std::ffi::OsStr::new("http_proxy")], variables["http_proxy"].as_str());
    assert_eq!(environment[std::ffi::OsStr::new("PATH")], "/usr/bin");

    settings.mode = Mode::Auto;
    assert!(proxy::variables(&settings).is_empty());
}

#[test]
fn the_names_come_in_both_cases() {
    assert_eq!(
        proxy::names(),
        [
            "http_proxy",
            "HTTP_PROXY",
            "https_proxy",
            "HTTPS_PROXY",
            "ftp_proxy",
            "FTP_PROXY",
            "all_proxy",
            "ALL_PROXY",
            "no_proxy",
            "NO_PROXY"
        ]
    );
}

#[test]
fn untouched_lines_stay() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("keyfile").to_string_lossy().into_owned();
    std::fs::write(
        &path,
        "# comment\n[system/proxy]\nmode='manual'\nother = 'kept'\n\n[org/example/other]\ntheme='kept'\n",
    )
    .unwrap();

    assert!(keyfile::write_group(&path, "system/proxy", &group(&[("mode", gsettings::string_value("none"))])));
    assert!(keyfile::write_group(
        &path,
        "system/proxy/http",
        &group(&[("host", gsettings::string_value("it's")), ("port", gsettings::int_value(8080))])
    ));
    assert!(!keyfile::write_group(&path, "system/proxy/http", &group(&[("port", gsettings::int_value(8080))])));

    let groups = keyfile::read(&path);
    assert_eq!(gsettings::to_string(&groups["system/proxy"]["mode"], ""), "none");
    assert_eq!(groups["system/proxy"]["other"], "'kept'");
    assert_eq!(gsettings::to_string(&groups["system/proxy/http"]["host"], ""), "it's");
    assert_eq!(gsettings::to_int(&groups["system/proxy/http"]["port"], 0), 8080);
    assert_eq!(gsettings::to_string_list(&gsettings::string_list_value(&["a".into(), "b'c".into()]), &[]), ["a", "b'c"]);
    assert!(gsettings::to_bool(&gsettings::bool_value(true), false));

    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(contents.starts_with("# comment\n[system/proxy]\n"));
    assert!(contents.contains("other = 'kept'\n"));
    assert!(contents.contains("theme='kept'\n"));
}

#[test]
fn keys_added_to_a_group_go_before_the_blank_line_and_the_next_group() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("keyfile").to_string_lossy().into_owned();
    std::fs::write(&path, "[a]\nx=1\n\n[b]\ny=2\n").unwrap();
    assert!(keyfile::write_group(&path, "a", &group(&[("z", "3".into())])));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[a]\nx=1\nz=3\n\n[b]\ny=2\n");
    // A group that isn't there is appended, after a blank line.
    assert!(keyfile::write_group(&path, "c", &group(&[("w", "4".into())])));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[a]\nx=1\nz=3\n\n[b]\ny=2\n\n[c]\nw=4\n");
}

#[test]
fn settings_written_read_back() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("keyfile").to_string_lossy().into_owned();
    std::fs::write(&path, "[system/proxy]\nignore-hosts=['example.org']\n").unwrap();
    let settings = ProxySettings {
        mode: Mode::Manual,
        autoconfig_url: "http://wpad/wpad.dat".into(),
        http: Server::new("proxy", 3128),
        https: Server::new("secure", 3129),
        ftp: Server::new("files", 21),
        socks: Server::new("socks", 1080),
        ..ProxySettings::default()
    };
    settings.save_to(&path);
    let read = ProxySettings::from_keyfile(&path);
    // What save() leaves alone keeps what the file had.
    assert_eq!(read.ignore_hosts, ["example.org"]);
    assert_eq!(read, ProxySettings { ignore_hosts: vec!["example.org".into()], ..settings });
    // The mode comes last, after the servers it points at.
    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(contents.find("[system/proxy/socks]").unwrap() > contents.find("[system/proxy/http]").unwrap());
    assert!(contents.contains("mode='manual'"));

    // Another writer's typed values read too.
    let values: BTreeMap<String, gsettings::Value> = [
        ("flag".to_owned(), gsettings::Value::Bool(true)),
        ("number".to_owned(), gsettings::Value::Int(7)),
        ("text".to_owned(), gsettings::Value::String("a'b".into())),
        ("list".to_owned(), gsettings::Value::StringList(vec!["x".into()])),
    ]
    .into();
    assert!(gsettings::write_group_at(&path, "org/example", &values));
    let groups = keyfile::read(&path);
    assert_eq!(groups["org/example"]["flag"], "true");
    assert_eq!(groups["org/example"]["number"], "7");
    assert_eq!(groups["org/example"]["text"], "'a\\'b'");
    assert_eq!(groups["org/example"]["list"], "['x']");
}
