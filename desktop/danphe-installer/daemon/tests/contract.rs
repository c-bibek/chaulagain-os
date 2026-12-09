// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The D-Bus contract with the installer's window, from the side of the
//! service: tests/dbus-contract.txt, which the window's C++ common writes,
//! read back by the Rust copy line by line. Each value must come out of the
//! Rust side exactly as the C++ side wrote it, and each map the window
//! sends must read as the C++ reading of it.

mod support;

use std::collections::BTreeMap;
use std::time::Duration;

use danphe_installer_common::installer::{
    self, Options, is_valid_host_name, is_valid_locale, is_valid_picture_name, is_valid_time_zone,
    is_valid_user_name, suggested_host_name, suggested_user_name,
};
use danphe_installer_common::partitioning::{self, DiskLayout, PartitionPlan, partition_type};
use danphe_installer_common::variant::{self, FromVariant, VariantMap};
use danphe_installer_service::InstallerService;
use support::{Parser, describe, parse, quote};
use zbus::zvariant::Value;

fn fixture() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/dbus-contract.txt");
    std::fs::read_to_string(path).expect("tests/dbus-contract.txt")
}

// "kind name: value", the name maybe quoted.
fn split(line: &str) -> (String, String, String) {
    let (kind, rest) = line.split_once(' ').unwrap();
    let (name, value) = if rest.starts_with('"') {
        let mut parser = Parser::new(rest);
        let name = String::from_utf8(parser.quoted()).unwrap();
        let used = quote(&name).len();
        (name, rest[used..].strip_prefix(": ").unwrap().to_owned())
    } else {
        let (name, value) = rest.split_once(": ").unwrap();
        (name.to_owned(), value.to_owned())
    };
    (kind.to_owned(), name, value)
}

fn map_of(text: &str) -> VariantMap {
    VariantMap::from_variant(&parse(text)).expect("an a{sv}")
}

fn describe_map(map: &VariantMap) -> String {
    describe(&variant::map_value(map))
}

fn describe_options(options: Option<Options>) -> String {
    let Some(options) = options else { return "none".into() };
    format!(
        "disk={} fullName={} userName={} password={} hostName={} timeZone={} language={} picture={} partitioning={}",
        quote(&options.disk),
        quote(&options.full_name),
        quote(&options.user_name),
        quote(&options.password),
        quote(&options.host_name),
        quote(&options.time_zone),
        quote(&options.language),
        quote(&options.picture),
        describe_map(&options.partitioning)
    )
}

fn describe_plan(plan: Option<PartitionPlan>) -> String {
    let Some(plan) = plan else { return "none".into() };
    let partitions: Vec<String> = plan
        .partitions()
        .iter()
        .map(|p| {
            format!(
                "{{number={} start={} size={} mountPoint={} format={} fsType={} path={} label={} existingFsType={} type={}}}",
                p.number,
                p.start,
                p.size,
                quote(&p.mount_point),
                p.format,
                quote(&p.fs_type),
                quote(&p.path),
                quote(&p.label),
                quote(&p.existing_fs_type),
                quote(&p.type_)
            )
        })
        .collect();
    let deleted: Vec<String> = plan.deleted().iter().map(i32::to_string).collect();
    let free: Vec<String> =
        plan.free_regions().iter().map(|r| format!("{{start={} size={}}}", r.start, r.size)).collect();
    let erased: Vec<String> = plan.erased_partitions().iter().map(|path| quote(path)).collect();
    format!(
        "newTable={} table={} deleted=[{}] partitions=[{}] free=[{}] erased=[{}] problem(uefi)={} problem(bios)={} map={}",
        plan.has_new_table(),
        quote(plan.table()),
        deleted.join(", "),
        partitions.join(", "),
        free.join(", "),
        erased.join(", "),
        quote(&plan.problem(true)),
        quote(&plan.problem(false)),
        describe_map(&plan.to_map())
    )
}

fn valid(is: bool) -> &'static str {
    if is { "valid" } else { "invalid" }
}

#[derive(Default)]
struct Check {
    checked: usize,
    failures: Vec<String>,
}

impl Check {
    fn count(&mut self) {
        self.checked += 1;
    }

    fn expect(&mut self, what: String, got: String, wanted: &str) {
        self.count();
        if got != wanted {
            self.failures.push(format!("{what}\n   rust: {got}\n    c++: {wanted}"));
        }
    }
}

#[test]
fn the_rust_side_reads_and_writes_what_the_cpp_side_does() {
    let text = fixture();
    let mut layouts: BTreeMap<String, DiskLayout> = BTreeMap::new();
    let mut plans: BTreeMap<String, (String, VariantMap)> = BTreeMap::new();
    let mut options: BTreeMap<String, VariantMap> = BTreeMap::new();
    let mut supported = None;
    let mut check = Check::default();

    for line in text.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let (kind, name, value) = split(line);
        let what = format!("{kind} {name}");
        match kind.as_str() {
            "name" => {
                let rust = match name.as_str() {
                    "service" => installer::SERVICE,
                    "path" => installer::PATH,
                    _ => installer::INTERFACE,
                };
                check.expect(what, rust.into(), &value);
            }
            "stages" => {
                let stages = [
                    installer::STAGE_PREPARE,
                    installer::STAGE_COPY,
                    installer::STAGE_CONFIGURE,
                    installer::STAGE_BOOTLOADER,
                    installer::STAGE_FINISH,
                ];
                check.expect(what, stages.join(", "), &value);
            }
            "mount-points" => check.expect(what, partitioning::MOUNT_POINTS.join(", "), &value),
            "file-systems" => check.expect(what, partitioning::FILE_SYSTEMS.join(", "), &value),
            "size" => {
                let size = match name.as_str() {
                    "mib" => partitioning::MIB,
                    "minimum-disk" => installer::MINIMUM_DISK_SIZE,
                    "minimum-root" => partitioning::MINIMUM_ROOT_SIZE,
                    "minimum-esp" => partitioning::MINIMUM_ESP_SIZE,
                    _ => partitioning::ESP_SIZE,
                };
                check.expect(what, size.to_string(), &value);
            }
            "partition-type" => check.expect(what, partition_type(&name).into(), &value),
            "layout" => {
                let layout = DiskLayout::from_map(&map_of(&value)).expect("a layout");
                check.expect(what, describe_map(&layout.to_map()), &value);
                layouts.insert(name, layout);
            }
            "layout-read" => {
                let beside = layouts["beside"].to_map();
                let got = match name.as_str() {
                    "size-as-u" => {
                        let mut map = beside.clone();
                        map.insert("size".into(), variant::owned(&Value::U32(1)));
                        if DiskLayout::from_map(&map).is_some() { "read".into() } else { "none".into() }
                    }
                    "without-sectorSize" => {
                        let mut map = beside.clone();
                        map.remove("sectorSize");
                        DiskLayout::from_map(&map).map_or("none".into(), |layout| describe_map(&layout.to_map()))
                    }
                    layout => {
                        let map = layouts[layout].to_map();
                        let same = DiskLayout::from_map(&map).is_some_and(|back| back.to_map() == map);
                        if same { "same".into() } else { "differs".into() }
                    }
                };
                check.expect(what, got, &value);
            }
            "erase" => {
                let (layout, firmware) = name.split_once(' ').unwrap();
                let plan = PartitionPlan::erase_disk(layouts[layout].clone(), firmware == "uefi");
                check.expect(what, describe_plan(Some(plan)), &value);
            }
            "plan" => {
                let (plan, layout) = name.split_once(" on ").unwrap();
                plans.insert(plan.into(), (layout.into(), map_of(&value)));
                check.count();
            }
            "replayed" => {
                let (layout, map) = &plans[&name];
                let plan = PartitionPlan::from_map(map, layouts[layout].clone());
                check.expect(what, describe_plan(plan), &value);
            }
            "options" => {
                options.insert(name, map_of(&value));
                check.count();
            }
            "parsed" => {
                let map = &options[&name];
                let parsed = Options::from_map(map);
                // What the window sends, the Rust side sends the same.
                if let Some(parsed) = &parsed {
                    if name == "erase" || name == "manual" {
                        check.expect(format!("{what} written again"), describe_map(&parsed.to_map()), &describe_map(map));
                    }
                }
                check.expect(what, describe_options(parsed), &value);
            }
            "user-name" => check.expect(what, valid(is_valid_user_name(&name)).into(), &value),
            "host-name" => check.expect(what, valid(is_valid_host_name(&name)).into(), &value),
            "suggested-user" => check.expect(what, quote(&suggested_user_name(&name)), &value),
            "suggested-host" => check.expect(what, quote(&suggested_host_name(&name)), &value),
            "picture-name" => check.expect(what, valid(is_valid_picture_name(&name)).into(), &value),
            "time-zone" => check.expect(what, valid(is_valid_time_zone(&name, installer::ZONEINFO)).into(), &value),
            "supported-locales" => {
                let directory = danphe_base::file::TemporaryDirectory::new(std::env::temp_dir(), "contract-").unwrap();
                let file = directory.path().join("SUPPORTED");
                let mut parser = Parser::new(&value);
                std::fs::write(&file, parser.quoted()).unwrap();
                supported = Some((directory, file));
                check.count();
            }
            "locale" => {
                let (_, file) = supported.as_ref().unwrap();
                check.expect(what, valid(is_valid_locale(&name, file)).into(), &value);
            }
            "reply" | "signal" | "property" => {
                // Checked against the service in the test below.
                check.count();
            }
            other => panic!("unknown line kind {other}"),
        }
    }
    let differ = check.failures.join("\n");
    assert!(check.failures.is_empty(), "{} of {} differ:\n{differ}", check.failures.len(), check.checked);
    assert!(check.checked > 200, "only {} lines", check.checked);
}

fn fixture_value(kind: &str, name: &str) -> String {
    let text = fixture();
    let prefix = format!("{kind} {name}: ");
    text.lines().find_map(|line| line.strip_prefix(&prefix)).unwrap().to_owned()
}

// The service's own answers and signals, as the window reads them.
#[test]
fn the_services_answers_have_the_types_the_window_reads() {
    // 13 GB in 512-byte sectors.
    let scratch = support::Scratch::new("loop7", 25_390_625);
    let runner = support::FakeRunner::new("/dev/loop7", scratch.root.path());
    let service = InstallerService::with_runner(
        scratch.settings("/dev/loop7"),
        runner,
        Duration::from_secs(60),
        Duration::from_secs(60),
    );
    async_io::block_on(async {
        let (_service_end, system) = support::connect(&service).await;
        let disks = support::call(&system.connection, "GetDisks", &()).await.unwrap();
        assert_eq!(support::raw_signature(&disks), "aa{sv}");
        let disks_body = disks.body();
        let list: Vec<VariantMap> = disks_body.deserialize().unwrap();
        assert_eq!(describe(&variant::maps_value(&list)), fixture_value("reply", "GetDisks"));

        let types = support::call(&system.connection, "GetFileSystems", &()).await.unwrap();
        assert_eq!(support::raw_signature(&types), "as");
        let all: Vec<&str> = partitioning::FILE_SYSTEMS.to_vec();
        assert_eq!(describe(&Value::from(all)), fixture_value("reply", "GetFileSystems"));

        let running = system
            .connection
            .call_method(Some(support::BUS_NAME), support::PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(
                support::INTERFACE,
                "Running",
            ))
            .await
            .unwrap();
        let value: zbus::zvariant::OwnedValue = running.body().deserialize().unwrap();
        assert_eq!(describe(&Value::Bool(true)), fixture_value("property", "Running"));
        assert_eq!(describe(&value), "b:false");
    });

    // The signals' bodies, marshalled as the service sends them.
    let progress = zbus::Message::signal(support::PATH, support::INTERFACE, "Progress")
        .unwrap()
        .build(&(installer::STAGE_COPY, 0.04 + 0.66 * 0.5))
        .unwrap();
    assert_eq!(support::raw_signature(&progress), "sd");
    let progress_body = progress.body();
    let fields: zbus::zvariant::Structure = progress_body.deserialize().unwrap();
    assert_eq!(describe(&Value::Structure(fields)), fixture_value("signal", "Progress"));
    let finished = zbus::Message::signal(support::PATH, support::INTERFACE, "Finished")
        .unwrap()
        .build(&(false, "The disk is too small"))
        .unwrap();
    assert_eq!(support::raw_signature(&finished), "bs");
    let finished_body = finished.body();
    let fields: zbus::zvariant::Structure = finished_body.deserialize().unwrap();
    assert_eq!(describe(&Value::Structure(fields)), fixture_value("signal", "Finished"));
}
