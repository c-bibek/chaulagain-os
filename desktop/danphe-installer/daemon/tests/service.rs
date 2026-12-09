// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Installer over a connection without a bus, with polkit and
//! logind of the test's own on the other end (taking the types the real
//! ones take), a scratch live system, and a disk the commands act on in
//! memory. Nothing here touches a real disk.

mod support;

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use danphe_installer_common::partitioning::{DiskLayout, MIB, PartitionPlan};
use danphe_installer_common::variant::{self, VariantMap};
use danphe_installer_common::Options;
use danphe_installer_service::InstallerService;
use futures_lite::FutureExt;
use support::{FakePartition, FakeRunner, PolkitAnswer, Scratch, System, call, until, within};
use zbus::zvariant::{OwnedValue, Value};

const DISK: &str = "/dev/loop7";
// 13 GB in 512-byte sectors: room for the system, as erased.
const SECTORS: u64 = 25_390_625;

fn sita() -> Options {
    Options {
        disk: DISK.into(),
        full_name: "Sita Rai".into(),
        user_name: "sita".into(),
        password: "secret".into(),
        host_name: "sita-pc".into(),
        time_zone: "Asia/Singapore".into(),
        ..Options::default()
    }
}

fn service(scratch: &Scratch, runner: &Arc<FakeRunner>, idle: Duration) -> InstallerService {
    InstallerService::with_runner(scratch.settings(DISK), runner.clone(), idle, Duration::from_secs(30))
}

// The service and the test's end, run until `test` is done.
fn run<T>(service: &InstallerService, test: impl AsyncFnOnce(&System) -> T) -> T {
    async_io::block_on(async {
        let (_service_end, system) = support::connect(service).await;
        let test = async { Some(test(&system).await) };
        let idle = async {
            service.run_until_idle().await;
            None
        };
        within(Duration::from_secs(30), test.or(idle)).await.expect("the service went idle during the test")
    })
}

async fn install(system: &System, options: &Options) -> Result<(), (String, String)> {
    call(&system.connection, "Install", &options.to_map()).await.map(|_| ())
}

async fn finished(system: &System) -> (bool, String) {
    assert!(until(|| system.log().iter().any(|entry| entry == "signal Finished")).await, "{:?}", system.log());
    let sent = system.sent();
    let message = &sent.iter().find(|sent| sent.member == "Finished").unwrap().message;
    message.body().deserialize::<(bool, String)>().unwrap()
}

fn progress(system: &System) -> Vec<(String, f64)> {
    system
        .sent()
        .iter()
        .filter(|sent| sent.member == "Progress")
        .map(|sent| sent.message.body().deserialize::<(String, f64)>().unwrap())
        .collect()
}

fn running_changes(system: &System) -> Vec<bool> {
    system
        .sent()
        .iter()
        .filter(|sent| sent.member == "PropertiesChanged")
        .map(|sent| {
            assert_eq!(sent.signature, "sa{sv}as");
            let (interface, changed, invalidated): (String, HashMap<String, OwnedValue>, Vec<String>) =
                sent.message.body().deserialize().unwrap();
            assert_eq!(interface, support::INTERFACE);
            assert!(invalidated.is_empty());
            bool::try_from(&changed["Running"]).unwrap()
        })
        .collect()
}

fn words(line: &[&str]) -> Vec<String> {
    line.iter().map(|word| word.to_string()).collect()
}

#[test]
fn lists_the_test_disk_and_reads_its_layout() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    {
        let mut state = runner.state.lock().unwrap();
        state.table = "gpt".into();
        state.partitions = vec![
            FakePartition { number: 1, start: 2048, size: 204800, type_: "U".into(), name: "EFI".into() },
            FakePartition { number: 2, start: 206848, size: 4194304, type_: "L".into(), name: String::new() },
        ];
        state.file_systems.insert("/dev/loop7p1".into(), ("vfat".into(), "".into(), "A".into()));
        state.file_systems.insert("/dev/loop7p2".into(), ("ext4".into(), "old".into(), "B".into()));
    }
    let service = service(&scratch, &runner, Duration::from_secs(60));
    run(&service, async |system| {
        let reply = call(&system.connection, "GetDisks", &()).await.unwrap();
        let disks: Vec<VariantMap> = reply.body().deserialize().unwrap();
        assert_eq!(disks.len(), 1);
        assert_eq!(variant::get::<String>(&disks[0], "path").as_deref(), Some(DISK));
        assert_eq!(variant::get::<String>(&disks[0], "model").as_deref(), Some("Test disk"));
        assert_eq!(variant::get::<u64>(&disks[0], "size"), Some(13_000_000_000));
        assert_eq!(variant::get::<bool>(&disks[0], "removable"), Some(false));

        let reply = call(&system.connection, "GetLayout", &(DISK,)).await.unwrap();
        assert_eq!(support::raw_signature(&reply), "a{sv}");
        let layout = DiskLayout::from_map(&reply.body().deserialize::<VariantMap>().unwrap()).unwrap();
        assert_eq!(layout.disk, DISK);
        assert_eq!(layout.size, 13_000_000_000);
        assert_eq!(layout.table, "gpt");
        assert_eq!(layout.partitions.len(), 2);
        assert_eq!(layout.partitions[0].type_, "c12a7328-f81f-11d2-ba4b-00a0c93ec93b");
        assert_eq!(layout.partitions[0].fs_type, "vfat");
        assert_eq!(layout.partitions[1].start, 206848 * 512);
        assert_eq!(layout.partitions[1].label, "old");

        assert_eq!(
            call(&system.connection, "GetLayout", &("/dev/sda",)).await.unwrap_err(),
            ("org.freedesktop.DBus.Error.InvalidArgs".into(), "Not a disk the system can be installed on: /dev/sda".into())
        );
        let types = call(&system.connection, "GetFileSystems", &()).await.unwrap();
        let types: Vec<String> = types.body().deserialize().unwrap();
        assert!(types.iter().all(|t| ["ext4", "btrfs", "xfs", "vfat", "swap"].contains(&t.as_str())));
    });
    assert_eq!(
        runner.commands(),
        ["sfdisk --json /dev/loop7", "lsblk --json --bytes --output PATH,FSTYPE,LABEL /dev/loop7"]
    );
}

#[test]
fn calls_out_of_shape_are_answered_as_before() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let service = service(&scratch, &runner, Duration::from_secs(60));
    run(&service, async |system| {
        let invalid = |text: &str| ("org.freedesktop.DBus.Error.InvalidArgs".to_owned(), text.to_owned());
        assert_eq!(
            call(&system.connection, "GetLayout", &()).await.unwrap_err(),
            invalid("Invalid arguments '' to call org.danphe.Installer.GetLayout(), expecting 's'.")
        );
        assert_eq!(
            call(&system.connection, "GetLayout", &((DISK,),)).await.unwrap_err(),
            invalid("Invalid arguments '(s)' to call org.danphe.Installer.GetLayout(), expecting 's'.")
        );
        assert_eq!(
            call(&system.connection, "GetDisks", &("x",)).await.unwrap_err(),
            invalid("Invalid arguments 's' to call org.danphe.Installer.GetDisks(), expecting ''.")
        );
        assert_eq!(
            call(&system.connection, "Install", &("x", 1u32)).await.unwrap_err(),
            invalid("Invalid arguments 'su' to call org.danphe.Installer.Install(), expecting 'a{sv}'.")
        );
        assert_eq!(
            call(&system.connection, "Frob", &()).await.unwrap_err(),
            (
                "org.freedesktop.DBus.Error.UnknownMethod".into(),
                "Unknown method Frob or interface org.danphe.Installer.".into()
            )
        );
        assert_eq!(
            call(&system.connection, "Install", &VariantMap::new()).await.unwrap_err(),
            invalid("Incomplete options")
        );

        let properties = |method: &'static str| {
            let connection = system.connection.clone();
            move |body: (&'static str, &'static str)| {
                let connection = connection.clone();
                async move {
                    connection
                        .call_method(Some(support::BUS_NAME), support::PATH, Some("org.freedesktop.DBus.Properties"), method, &body)
                        .await
                }
            }
        };
        let running = properties("Get")((support::INTERFACE, "Running")).await.unwrap();
        assert_eq!(support::raw_signature(&running), "v");
        assert_eq!(bool::try_from(running.body().deserialize::<OwnedValue>().unwrap()).unwrap(), false);
        match properties("Get")((support::INTERFACE, "Nope")).await {
            Err(zbus::Error::MethodError(name, text, _)) => {
                assert_eq!(name.as_str(), "org.freedesktop.DBus.Error.UnknownProperty");
                assert_eq!(text.as_deref(), Some("Unknown interface org.danphe.Installer or property Nope."));
            }
            other => panic!("{other:?}"),
        }
        let all = system
            .connection
            .call_method(Some(support::BUS_NAME), support::PATH, Some("org.freedesktop.DBus.Properties"), "GetAll", &(support::INTERFACE,))
            .await
            .unwrap();
        let all: HashMap<String, OwnedValue> = all.body().deserialize().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(bool::try_from(&all["Running"]).unwrap(), false);
        match system
            .connection
            .call_method(Some(support::BUS_NAME), support::PATH, Some("org.freedesktop.DBus.Properties"), "Set", &(
                support::INTERFACE,
                "Running",
                Value::Bool(true),
            ))
            .await
        {
            Err(zbus::Error::MethodError(name, text, _)) => {
                assert_eq!(name.as_str(), "org.freedesktop.DBus.Error.PropertyReadOnly");
                assert_eq!(text.as_deref(), Some("Property 'Running' is not writable."));
            }
            other => panic!("{other:?}"),
        }

        let xml: String = system
            .connection
            .call_method(Some(support::BUS_NAME), support::PATH, Some("org.freedesktop.DBus.Introspectable"), "Introspect", &())
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        for expected in [
            "<interface name=\"org.danphe.Installer\">",
            "<method name=\"GetDisks\">",
            "<arg name=\"disks\" type=\"aa{sv}\" direction=\"out\"/>",
            "<arg name=\"types\" type=\"as\" direction=\"out\"/>",
            "<arg name=\"disk\" type=\"s\" direction=\"in\"/>",
            "<arg name=\"layout\" type=\"a{sv}\" direction=\"out\"/>",
            "<arg name=\"options\" type=\"a{sv}\" direction=\"in\"/>",
            "<property name=\"Running\" type=\"b\" access=\"read\"/>",
            "<signal name=\"Progress\">",
            "<arg name=\"stage\" type=\"s\"/>",
            "<arg name=\"fraction\" type=\"d\"/>",
            "<arg name=\"success\" type=\"b\"/>",
            "<arg name=\"error\" type=\"s\"/>",
        ] {
            assert!(xml.contains(expected), "{expected} missing from {xml}");
        }
    });
    // Nothing was asked of polkit, logind or the disk.
    assert!(runner.ran().is_empty());
}

#[test]
fn refuses_options_it_cannot_install_without_asking_polkit() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let service = service(&scratch, &runner, Duration::from_secs(60));
    run(&service, async |system| {
        let refused = async |change: fn(&mut Options)| {
            let mut options = sita();
            change(&mut options);
            install(system, &options).await.unwrap_err()
        };
        let invalid = |text: &str| ("org.freedesktop.DBus.Error.InvalidArgs".to_owned(), text.to_owned());
        assert_eq!(refused(|o| o.disk = "/dev/sda".into()).await, invalid("Not a disk the system can be installed on: /dev/sda"));
        assert_eq!(refused(|o| o.user_name = "Sita".into()).await, invalid("Not a user name that can be used: Sita"));
        assert_eq!(refused(|o| o.user_name = "root".into()).await, invalid("Not a user name that can be used: root"));
        assert_eq!(refused(|o| o.password = String::new()).await, invalid("Not a password that can be set"));
        assert_eq!(refused(|o| o.password = "a:b".into()).await, invalid("Not a password that can be set"));
        assert_eq!(refused(|o| o.password = "a\nb".into()).await, invalid("Not a password that can be set"));
        assert_eq!(refused(|o| o.host_name = "my.pc".into()).await, invalid("Not a valid computer name: my.pc"));
        assert_eq!(refused(|o| o.time_zone = "Europe/Berlin".into()).await, invalid("Not a time zone: Europe/Berlin"));
        assert_eq!(refused(|o| o.language = "fr_FR.UTF-8".into()).await, invalid("Not a locale the system can use: fr_FR.UTF-8"));
        assert_eq!(refused(|o| o.picture = "../x.png".into()).await, invalid("Not an account picture: ../x.png"));
        // A plan made for another disk.
        assert_eq!(
            refused(|o| {
                let layout = DiskLayout { disk: DISK.into(), size: 13_000_000_000, table: "gpt".into(), ..DiskLayout::default() };
                let mut plan = PartitionPlan::new(layout);
                plan.add(MIB, 20 * MIB, "/", "ext4");
                o.partitioning = plan.to_map();
            })
            .await,
            invalid("The partitions on the disk changed; look at them again")
        );
        // A plan for this disk, which has no partition table.
        assert_eq!(
            refused(|o| o.partitioning = variant::map([("newTable", Value::Bool(false))])).await,
            invalid("The disk has no partition table. Create one first.")
        );
    });
    assert!(!runner.commands().iter().any(|command| !command.starts_with("sfdisk --json") && !command.starts_with("lsblk")));
}

#[test]
fn asks_polkit_with_its_types_and_stops_when_refused() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let service = service(&scratch, &runner, Duration::from_secs(60));
    run(&service, async |system| {
        system.set_polkit(PolkitAnswer::No, Duration::ZERO);
        let denied = ("org.freedesktop.DBus.Error.AccessDenied".to_owned(), "Not authorized to install".to_owned());
        assert_eq!(install(system, &sita()).await.unwrap_err(), denied);
        system.set_polkit(PolkitAnswer::Error, Duration::ZERO);
        assert_eq!(install(system, &sita()).await.unwrap_err(), denied);

        let checks: Vec<_> = system.sent().into_iter().filter(|sent| sent.member == "CheckAuthorization").collect();
        assert_eq!(checks.len(), 2);
        for check in checks {
            assert_eq!(check.signature, "(sa{sv})sa{ss}us");
            type Subject = (String, HashMap<String, OwnedValue>);
            let (subject, action, details, flags, cancellation): (Subject, String, HashMap<String, String>, u32, String) =
                check.message.body().deserialize().unwrap();
            assert_eq!(subject.0, "system-bus-name");
            assert_eq!(subject.1.len(), 1);
            // Without a bus the caller has no name; on one it is the
            // caller's unique name.
            assert_eq!(String::try_from(subject.1["name"].try_clone().unwrap()).unwrap(), "");
            assert_eq!(action, "org.danphe.installer.install");
            assert!(details.is_empty());
            assert_eq!(flags, 1);
            assert_eq!(cancellation, "");
        }
        assert!(!system.log().iter().any(|entry| entry.contains("Inhibit") || entry.contains("PropertiesChanged")));
    });
    assert!(!service.is_running());
}

fn expected_bios(scratch: &Scratch) -> Vec<(Vec<String>, String)> {
    let t = scratch.path("target").display().to_string();
    let s = scratch.path("medium/live/filesystem.squashfs").display().to_string();
    let query = "${db:Status-Abbrev} ${Package}\\n";
    let chroot = |rest: &[&str]| {
        let mut line = vec!["chroot".to_owned(), t.clone()];
        line.extend(rest.iter().map(|word| word.to_string()));
        line
    };
    let plain = |line: &[&str]| (words(line), String::new());
    let mut live = vec!["dpkg-query", "-W", "-f", query];
    live.extend([
        "live-boot",
        "live-boot-doc",
        "live-boot-initramfs-tools",
        "live-config",
        "live-config-doc",
        "live-config-systemd",
        "live-tools",
        "live-task-localisation",
        "live-task-recommended",
        "danphe-installer",
        "calamares",
        "calamares-settings-debian",
    ]);
    let layout = || vec![plain(&["sfdisk", "--json", DISK]), plain(&["lsblk", "--json", "--bytes", "--output", "PATH,FSTYPE,LABEL", DISK])];
    let mut expected = layout();
    expected.extend(layout());
    expected.extend([
        plain(&["wipefs", "--all", "--force", DISK]),
        (words(&["sfdisk", "--wipe", "always", DISK]), "label: gpt\n".into()),
        (
            words(&["sfdisk", "--append", "--wipe-partitions", "always", DISK]),
            "start=2048, size=2048, type=21686148-6449-6e6f-744e-656564454649, name=\"BIOS\"\n".into(),
        ),
        (
            words(&["sfdisk", "--append", "--wipe-partitions", "always", DISK]),
            "start=4096, size=25382912, type=L, name=\"Danphe\"\n".into(),
        ),
        plain(&["udevadm", "settle", "--timeout=10"]),
        plain(&["sfdisk", "--json", DISK]),
        plain(&["mkfs.ext4", "-F", "-q", "-L", "Danphe", "/dev/loop7p2"]),
        plain(&["mount", "/dev/loop7p2", &t]),
        plain(&["unsquashfs", "-f", "-percentage", "-d", &t, &s]),
        plain(&["mount", "-t", "proc", "proc", &format!("{t}/proc")]),
        plain(&["mount", "-t", "sysfs", "sysfs", &format!("{t}/sys")]),
        plain(&["mount", "--bind", "/dev", &format!("{t}/dev")]),
        plain(&["mount", "--bind", "/dev/pts", &format!("{t}/dev/pts")]),
        plain(&["mount", "-t", "tmpfs", "tmpfs", &format!("{t}/run")]),
        plain(&["mount", "--bind", "/run/udev", &format!("{t}/run/udev")]),
        plain(&["blkid", "--match-tag", "UUID", "--output", "value", "/dev/loop7p2"]),
        (chroot(&["locale-gen"]), String::new()),
        plain(&["systemd-machine-id-setup", &format!("--root={t}")]),
        (
            chroot(&["useradd", "--create-home", "--shell", "/bin/bash", "--comment", "Sita Rai", "--groups", "sudo,audio,netdev", "sita"]),
            String::new(),
        ),
        (chroot(&["chpasswd"]), "sita:secret\n".into()),
        (chroot(&live), String::new()),
        (chroot(&["apt-get", "--yes", "purge", "live-boot", "danphe-installer"]), String::new()),
        (chroot(&["dpkg-query", "-W", "-f", query, "grub-pc"]), String::new()),
        (chroot(&["grub-install", "--target=i386-pc", "--recheck", DISK]), String::new()),
        (chroot(&["update-grub"]), String::new()),
        (chroot(&["update-initramfs", "-u", "-k", "all"]), String::new()),
        plain(&["sync"]),
    ]);
    for mount_point in ["/run/udev", "/run", "/dev/pts", "/dev", "/sys", "/proc", ""] {
        expected.push(plain(&["umount", &format!("{t}{mount_point}")]));
    }
    expected
}

#[test]
fn installs_on_an_erased_disk_booted_by_a_bios_in_order() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let service = service(&scratch, &runner, Duration::from_secs(60));
    let mut options = sita();
    options.language = "de_DE.UTF-8".into();
    options.picture = "city-night.jpg".into();
    let inhibitors = run(&service, async |system| {
        install(system, &options).await.unwrap();
        assert_eq!(finished(system).await, (true, String::new()));
        // The installation's signals after Install's reply, and the machine
        // kept awake while it ran.
        assert_eq!(
            system.log(),
            [
                "call CheckAuthorization",
                "reply ",
                "call Inhibit",
                "signal PropertiesChanged",
                "signal Progress",
                "signal Progress",
                "signal Progress",
                "signal Progress",
                "signal Progress",
                "signal Progress",
                "signal Progress",
                "signal Progress",
                "signal Progress",
                "signal PropertiesChanged",
                "signal Finished"
            ]
        );
        assert_eq!(running_changes(system), [true, false]);
        let inhibit = system.sent().into_iter().find(|sent| sent.member == "Inhibit").unwrap();
        assert_eq!(
            inhibit.message.body().deserialize::<(String, String, String, String)>().unwrap(),
            ("sleep:idle:handle-lid-switch".into(), "Danphe Installer".into(), "Installing the system".into(), "block".into())
        );
        assert!(!service.is_running());
        assert!(!service.keep_awake().is_held());
        system.inhibitors.clone()
    });
    // Released when the installation ended.
    assert!(!support::held(&inhibitors.lock().unwrap()[0]));

    let ran: Vec<(Vec<String>, String)> = runner.ran().into_iter().map(|ran| (ran.command, ran.input)).collect();
    assert_eq!(ran, expected_bios(&scratch));

    let target = |path: &str| scratch.path("target").join(path.trim_start_matches('/'));
    let read = |path: &str| fs::read_to_string(target(path)).unwrap_or_else(|error| panic!("{path}: {error}"));
    assert_eq!(
        read("/etc/fstab"),
        "# <file system> <mount point> <type> <options> <dump> <pass>\nUUID=UUID-loop7p2 / ext4 defaults,noatime 0 1\n"
    );
    assert_eq!(read("/etc/hostname"), "sita-pc\n");
    assert!(read("/etc/hosts").contains("127.0.1.1\tsita-pc\n"));
    assert_eq!(fs::read_link(target("/etc/localtime")).unwrap().to_str(), Some("/usr/share/zoneinfo/Asia/Singapore"));
    assert_eq!(read("/etc/default/locale"), "LANG=de_DE.UTF-8\n");
    assert_eq!(read("/etc/locale.gen"), "de_DE.UTF-8 UTF-8\n");
    assert_eq!(read("/etc/default/keyboard"), "XKBLAYOUT=\"us\"\n");
    assert_eq!(fs::read_link(target("/var/lib/dbus/machine-id")).unwrap().to_str(), Some("/etc/machine-id"));
    assert_eq!(read("/var/lib/AccountsService/icons/sita"), "picture");
    assert_eq!(
        read("/var/lib/AccountsService/users/sita"),
        "[User]\nIcon=/var/lib/AccountsService/icons/sita\nSystemAccount=false\n"
    );
    let mode = |path: &str| fs::metadata(target(path)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("/var/lib/AccountsService/users"), 0o700);
    assert_eq!(mode("/var/lib/AccountsService/users/sita"), 0o600);
    assert_eq!(mode("/var/lib/AccountsService/icons/sita"), 0o644);
    assert_eq!(mode("/etc/fstab"), 0o644);
    assert_eq!(read("/etc/default/grub.d/danphe-installer.cfg"), "GRUB_DISABLE_OS_PROBER=false\n");
    assert!(!target("/usr/lib/live").exists());

    let log = fs::read_to_string(scratch.path("installer.log")).unwrap();
    assert!(log.starts_with("Installing on /dev/loop7 at "), "{log}");
    assert!(log.contains(&format!("$ chroot {} useradd --create-home --shell /bin/bash --comment 'Sita Rai' --groups sudo,audio,netdev sita\n", scratch.path("target").display())));
    assert!(log.contains("\n$ sfdisk --wipe always /dev/loop7\nChecking that no-one is using this disk right now ... OK\nCreated a new GPT disklabel.\n"));
    assert!(log.contains("The medium has no package pool; grub-pc stay uninstalled.\n"));
    assert!(log.ends_with("Installed.\n"));
    assert!(!log.contains("secret"));
    assert_eq!(fs::metadata(scratch.path("installer.log")).unwrap().permissions().mode() & 0o777, 0o600);
    // The log as it was before the last commands, kept in the system.
    let kept = read("/var/log/installer/danphe-installer.log");
    assert!(log.starts_with(&kept) && kept.contains("update-initramfs"));
    assert_eq!(mode("/var/log/installer/danphe-installer.log"), 0o600);
}

#[test]
fn progress_moves_through_the_stages() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let service = service(&scratch, &runner, Duration::from_secs(60));
    let stages = run(&service, async |system| {
        install(system, &sita()).await.unwrap();
        finished(system).await;
        progress(system)
    });
    let expected = [
        ("prepare", 0.0),
        ("copy", 0.04),
        ("copy", 0.04 + (0.70 - 0.04) * 0.0),
        ("copy", 0.04 + (0.70 - 0.04) * 0.25),
        ("copy", 0.04 + (0.70 - 0.04) * 1.0),
        ("configure", 0.70),
        ("bootloader", 0.82),
        ("finish", 0.92),
        ("finish", 1.0),
    ];
    let expected: Vec<(String, f64)> = expected.iter().map(|(stage, fraction)| (stage.to_string(), *fraction)).collect();
    assert_eq!(stages, expected);
}

#[test]
fn installs_beside_another_system_on_a_disk_booted_by_uefi() {
    let scratch = Scratch::new("loop7", 39_062_500);
    scratch.write("sys/firmware/efi/efivars/.keep", "");
    scratch.write("medium/dists/trixie/Release", "x");
    scratch.write("etc/NetworkManager/system-connections/Home.nmconnection", "[wifi]\npsk=x\n");
    let runner = FakeRunner::new(DISK, scratch.root.path());
    {
        let mut state = runner.state.lock().unwrap();
        state.table = "gpt".into();
        state.partitions = vec![
            FakePartition { number: 1, start: 2048, size: 204800, type_: "U".into(), name: "EFI".into() },
            FakePartition { number: 2, start: 206848, size: 4194304, type_: "L".into(), name: String::new() },
        ];
        state.file_systems.insert("/dev/loop7p1".into(), ("vfat".into(), "".into(), "UUID-loop7p1".into()));
        state.file_systems.insert("/dev/loop7p2".into(), ("ext4".into(), "old".into(), "UUID-old".into()));
        *runner.dpkg.lock().unwrap() = "un  live-boot\n".into();
    }
    // The nodes of the partitions there now, as udev made them.
    runner.make_node(1);
    runner.make_node(2);
    let service = service(&scratch, &runner, Duration::from_secs(60));
    let mut options = sita();
    let result = run(&service, async |system| {
        // The window's plan: the EFI system partition kept, the old system
        // deleted, the space for the new one.
        let reply = call(&system.connection, "GetLayout", &(DISK,)).await.unwrap();
        let layout = DiskLayout::from_map(&reply.body().deserialize::<VariantMap>().unwrap()).unwrap();
        let mut plan = PartitionPlan::new(layout);
        assert!(plan.assign(0, "/boot/efi", false, ""));
        assert!(plan.remove(1));
        let free = plan.free_regions()[0];
        assert!(plan.add(free.start, free.size, "/", "ext4"));
        assert_eq!(plan.problem(true), "");
        options.partitioning = plan.to_map();
        install(system, &options).await.unwrap();
        finished(system).await
    });
    assert_eq!(result, (true, String::new()));

    let t = scratch.path("target").display().to_string();
    let m = scratch.path("medium").display().to_string();
    let commands = runner.commands();
    let after = |command: &str| commands.iter().position(|c| c == command).unwrap_or_else(|| panic!("{command} not run: {commands:#?}"));
    // Partitioned as planned, the kept EFI system partition left alone.
    assert!(!commands.iter().any(|c| c.starts_with("wipefs") || c.starts_with("mkfs.vfat")));
    let delete = after("sfdisk --delete /dev/loop7 2");
    let append = after("sfdisk --append --wipe-partitions always /dev/loop7");
    assert!(delete < append);
    let appended = runner.ran().into_iter().find(|ran| ran.command.contains(&"--append".to_owned())).unwrap();
    assert_eq!(appended.input, "start=206848, size=38852608, type=L, name=\"Danphe\"\n");
    after("mkfs.ext4 -F -q -L Danphe /dev/loop7p2");
    assert!(after(&format!("mount /dev/loop7p2 {t}")) < after(&format!("mount /dev/loop7p1 {t}/boot/efi")));
    after(&format!("mount -t efivarfs efivarfs {t}/sys/firmware/efi/efivars"));
    assert!(after("blkid --match-tag UUID --output value /dev/loop7p1") < after("blkid --match-tag UUID --output value /dev/loop7p2"));
    // The boot loader's package from the medium, and the boot loader for
    // UEFI, without the removable path on a shared partition.
    after(&format!("mount --bind {m} {t}/run/live/medium"));
    after(&format!(
        "chroot {t} apt-get -o Dir::Etc::SourceList=/etc/apt/sources.list.d/danphe-installer-medium.list -o Dir::Etc::SourceParts=- -o APT::Get::List-Cleanup=0 update"
    ));
    after(&format!(
        "chroot {t} apt-get -o Dir::Etc::SourceList=/etc/apt/sources.list.d/danphe-installer-medium.list -o Dir::Etc::SourceParts=- -o APT::Get::List-Cleanup=0 --yes --no-install-recommends install grub-efi-amd64"
    ));
    after(&format!("chroot {t} grub-install --target=x86_64-efi --efi-directory=/boot/efi --bootloader-id=debian --recheck"));
    assert!(!commands.iter().any(|c| c.contains("purge")));
    let umounts: Vec<&String> = commands.iter().filter(|c| c.starts_with("umount")).collect();
    let expected: Vec<String> = [
        "/run/live/medium",
        "/sys/firmware/efi/efivars",
        "/run/udev",
        "/run",
        "/dev/pts",
        "/dev",
        "/sys",
        "/proc",
        "/boot/efi",
        "",
    ]
    .iter()
    .map(|mount_point| format!("umount {t}{mount_point}"))
    .collect();
    assert_eq!(umounts, expected.iter().collect::<Vec<_>>());

    let target = |path: &str| scratch.path("target").join(path.trim_start_matches('/'));
    assert_eq!(
        fs::read_to_string(target("/etc/fstab")).unwrap(),
        "# <file system> <mount point> <type> <options> <dump> <pass>\n\
         UUID=UUID-loop7p2 / ext4 defaults,noatime 0 1\n\
         UUID=UUID-loop7p1 /boot/efi vfat umask=0077 0 1\n"
    );
    // The networks joined while trying the system, private.
    let connection = target("/etc/NetworkManager/system-connections/Home.nmconnection");
    assert_eq!(fs::read_to_string(&connection).unwrap(), "[wifi]\npsk=x\n");
    assert_eq!(fs::metadata(&connection).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!target("/etc/apt/sources.list.d/danphe-installer-medium.list").exists());
    // The medium's package lists go; the others stay.
    assert!(!target("/var/lib/apt/lists/_run_live_medium_dists_trixie_InRelease").exists());
    assert!(target("/var/lib/apt/lists/deb.debian.org_debian_dists_trixie_InRelease").exists());
}

#[test]
fn without_nvram_and_with_a_fresh_esp_the_removable_path_is_written() {
    let scratch = Scratch::new("loop7", SECTORS);
    scratch.write("sys/firmware/efi/efivars/.keep", "");
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let mut settings = scratch.settings(DISK);
    settings.paths.nvram = false;
    let service = InstallerService::with_runner(settings, runner.clone(), Duration::from_secs(60), Duration::from_secs(30));
    let result = run(&service, async |system| {
        install(system, &sita()).await.unwrap();
        finished(system).await
    });
    assert_eq!(result, (true, String::new()));
    let t = scratch.path("target").display().to_string();
    let commands = runner.commands();
    assert!(commands.contains(&"mkfs.vfat -F 32 -n EFI /dev/loop7p1".to_owned()));
    assert!(commands.contains(&format!(
        "chroot {t} grub-install --target=x86_64-efi --efi-directory=/boot/efi --bootloader-id=debian --recheck --force-extra-removable --no-nvram"
    )));
    assert!(!commands.iter().any(|c| c.contains("efivarfs")));
    let appended: Vec<String> =
        runner.ran().into_iter().filter(|ran| ran.command.contains(&"--append".to_owned())).map(|ran| ran.input).collect();
    assert_eq!(
        appended,
        ["start=2048, size=1048576, type=U, name=\"EFI\"\n", "start=1050624, size=24336384, type=L, name=\"Danphe\"\n"]
    );
}

#[test]
fn a_failed_command_ends_the_installation_with_its_last_lines() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    *runner.failing.lock().unwrap() = vec![words(&["mkfs.ext4"])];
    let service = service(&scratch, &runner, Duration::from_secs(60));
    let (result, log) = run(&service, async |system| {
        install(system, &sita()).await.unwrap();
        (finished(system).await, system.log())
    });
    assert_eq!(result, (false, "mkfs.ext4 failed with exit code 1:\nline two\nline three\nline four\nline five".into()));
    assert_eq!(log.last().map(String::as_str), Some("signal Finished"));
    assert!(!service.is_running());
    assert!(!runner.commands().iter().any(|c| c.starts_with("mount") || c.starts_with("umount")));
    let log = fs::read_to_string(scratch.path("installer.log")).unwrap();
    assert!(log.ends_with("Failed: mkfs.ext4 failed with exit code 1:\nline two\nline three\nline four\nline five\n"), "{log}");
}

// As before: when unmounting fails after the installation failed, the
// failure reported is umount's, not that of the step that failed first.
// After a successful installation it is left out.
#[test]
fn unmounting_after_a_failure_reports_its_own_failure() {
    for failed_step in [true, false] {
        let scratch = Scratch::new("loop7", SECTORS);
        let runner = FakeRunner::new(DISK, scratch.root.path());
        let t = scratch.path("target").display().to_string();
        let mut failing = vec![words(&["umount"])];
        if failed_step {
            failing.push(words(&["chroot", &t, "update-grub"]));
        }
        *runner.failing.lock().unwrap() = failing;
        let service = service(&scratch, &runner, Duration::from_secs(60));
        let result = run(&service, async |system| {
            install(system, &sita()).await.unwrap();
            finished(system).await
        });
        let umount = "umount failed with exit code 1:\nline two\nline three\nline four\nline five";
        assert_eq!(result, if failed_step { (false, umount.into()) } else { (true, String::new()) });
        let commands = runner.commands();
        assert!(commands.ends_with(&[format!("umount {t}"), format!("umount --lazy {t}")]));
    }
}

#[test]
fn the_live_disk_is_released_first() {
    let scratch = Scratch::new("loop7", SECTORS);
    scratch.write("proc/swaps", "Filename\tType\tSize\tUsed\tPriority\n/dev/loop7p3 partition 100 0 -2\n/dev/loop70p1 partition 1 0 -3\n");
    scratch.write(
        "proc/self/mounts",
        "/dev/loop7p1 /media/live\\040disk ext4 rw 0 0\n/dev/loop7p2 /media/live\\040disk/inner vfat rw 0 0\n/dev/sda1 / ext4 rw 0 0\n",
    );
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let service = service(&scratch, &runner, Duration::from_secs(60));
    run(&service, async |system| {
        install(system, &sita()).await.unwrap();
        finished(system).await
    });
    let commands = runner.commands();
    let wipe = commands.iter().position(|c| c.starts_with("wipefs")).unwrap();
    assert_eq!(
        &commands[wipe - 3..wipe],
        ["swapoff /dev/loop7p3", "umount /media/live disk/inner", "umount /media/live disk"]
    );
}

#[test]
fn a_second_install_is_refused_while_the_first_waits_for_polkit() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let service = service(&scratch, &runner, Duration::from_secs(60));
    run(&service, async |system| {
        system.set_polkit(PolkitAnswer::Yes, Duration::from_millis(500));
        let options = sita();
        let first = install(system, &options);
        let second = async {
            async_io::Timer::after(Duration::from_millis(200)).await;
            install(system, &sita()).await
        };
        let (first, second) = futures_lite::future::zip(first, second).await;
        assert_eq!(first, Ok(()));
        assert_eq!(second, Err(("org.danphe.Installer.Error.Busy".into(), "An installation is running".into())));
        assert_eq!(finished(system).await, (true, String::new()));
        // Free again once finished.
        system.set_polkit(PolkitAnswer::No, Duration::ZERO);
        assert_eq!(
            install(system, &sita()).await.unwrap_err().0,
            "org.freedesktop.DBus.Error.AccessDenied"
        );
    });
}

#[test]
fn the_disk_is_checked_again_once_authorized() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    {
        let mut state = runner.state.lock().unwrap();
        state.table = "gpt".into();
        state.partitions = vec![FakePartition { number: 1, start: 2048, size: 204800, type_: "U".into(), name: String::new() }];
        state.file_systems.insert("/dev/loop7p1".into(), ("vfat".into(), "".into(), "U1".into()));
    }
    let service = service(&scratch, &runner, Duration::from_secs(60));
    let mut options = sita();
    run(&service, async |system| {
        let reply = call(&system.connection, "GetLayout", &(DISK,)).await.unwrap();
        let layout = DiskLayout::from_map(&reply.body().deserialize::<VariantMap>().unwrap()).unwrap();
        let mut plan = PartitionPlan::new(layout);
        plan.assign(0, "/boot/efi", false, "");
        plan.add(plan.free_regions()[0].start, MIB, "bios-boot", "");
        let free = plan.free_regions()[0];
        plan.add(free.start, free.size, "/", "ext4");
        assert_eq!(plan.problem(false), "");
        options.partitioning = plan.to_map();
        system.set_polkit(PolkitAnswer::Yes, Duration::from_millis(300));
        let installing = install(system, &options);
        let changing = async {
            async_io::Timer::after(Duration::from_millis(100)).await;
            runner.state.lock().unwrap().partitions[0].size = 409600;
        };
        let (installed, ()) = futures_lite::future::zip(installing, changing).await;
        // Install's reply came, then the refusal.
        assert_eq!(installed, Ok(()));
        assert_eq!(finished(system).await, (false, "The partitions on the disk changed; look at them again".into()));
        assert_eq!(system.log(), ["reply ", "call CheckAuthorization", "reply ", "signal Finished"]);
    });
    assert!(!service.is_running());
}

#[test]
fn stays_up_while_polkit_asks_and_leaves_when_idle() {
    let scratch = Scratch::new("loop7", SECTORS);
    let runner = FakeRunner::new(DISK, scratch.root.path());
    let service = service(&scratch, &runner, Duration::from_millis(200));
    async_io::block_on(async {
        let (_service_end, system) = support::connect(&service).await;
        system.set_polkit(PolkitAnswer::No, Duration::from_millis(800));
        let begun = std::time::Instant::now();
        let asking = async {
            let _ = install(&system, &sita()).await;
            std::future::pending::<()>().await
        };
        within(Duration::from_secs(10), service.run_until_idle().or(asking)).await;
        // 800 ms with polkit, then the idle time from its answer.
        assert!(begun.elapsed() >= Duration::from_millis(950), "{:?}", begun.elapsed());
    });
}
