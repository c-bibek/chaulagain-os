// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The inhibitor that keeps the machine awake, from a logind of the test's
//! own: it hands out the write end of a pipe, and the read end tells
//! whether anyone still holds it. keepawake_test.cpp's one test.

mod support;

use std::time::Duration;

use danphe_installer_service::InstallerService;
use danphe_installer_service::keep_awake::KeepAwake;
use support::{held, until, within};

#[test]
fn holds_sleep_idle_and_the_lid_until_released() {
    let scratch = support::Scratch::new("loop7", 1000);
    let runner = support::FakeRunner::new("/dev/loop7", scratch.root.path());
    let service =
        InstallerService::with_runner(scratch.settings("/dev/loop7"), runner, Duration::from_secs(60), Duration::from_secs(60));
    async_io::block_on(within(Duration::from_secs(20), async {
        let (connection, logind) = support::connect(&service).await;
        let inhibitors = logind.inhibitors.clone();
        let keep_awake = KeepAwake::default();

        keep_awake.hold(&connection).await;
        assert!(until(|| keep_awake.is_held()).await);
        let inhibit = logind.sent().into_iter().find(|sent| sent.member == "Inhibit").unwrap();
        assert_eq!(inhibit.signature, "ssss");
        assert_eq!(
            inhibit.message.body().deserialize::<(String, String, String, String)>().unwrap(),
            ("sleep:idle:handle-lid-switch".into(), "Danphe Installer".into(), "Installing the system".into(), "block".into())
        );
        assert!(held(&inhibitors.lock().unwrap()[0]));
        keep_awake.hold(&connection).await;
        async_io::Timer::after(Duration::from_millis(100)).await;
        assert_eq!(inhibitors.lock().unwrap().len(), 1);

        keep_awake.release();
        assert!(!keep_awake.is_held());
        assert!(until(|| !held(&inhibitors.lock().unwrap()[0])).await);

        // Released before logind answered: the inhibitor it hands out is
        // dropped.
        keep_awake.hold(&connection).await;
        keep_awake.release();
        assert!(until(|| inhibitors.lock().unwrap().len() == 2 && !held(&inhibitors.lock().unwrap()[1])).await);
        assert!(!keep_awake.is_held());

        // Held again after that: a new inhibitor.
        keep_awake.hold(&connection).await;
        assert!(until(|| keep_awake.is_held()).await);
        assert_eq!(inhibitors.lock().unwrap().len(), 3);
        assert!(held(&inhibitors.lock().unwrap()[2]));
        drop(keep_awake);
        assert!(until(|| !held(&inhibitors.lock().unwrap()[2])).await);
    }));
}
