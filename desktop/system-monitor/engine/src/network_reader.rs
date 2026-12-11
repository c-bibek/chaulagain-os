// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The network interfaces and their traffic, from /proc/net/dev; the
//! totals count the physical interfaces only.

use std::collections::HashMap;

use crate::fileutil::{byte_rate, file_exists, read_file, split, split_fields, to_unsigned, trimmed, valid_utf8};
use crate::metrics::{Metrics, NetworkInterface};

pub struct NetworkReader {
    proc_root: String,
    sys_root: String,
    previous: HashMap<String, (u64, u64)>,
}

impl NetworkReader {
    pub fn new(proc_root: &str, sys_root: &str) -> NetworkReader {
        NetworkReader { proc_root: proc_root.to_owned(), sys_root: sys_root.to_owned(), previous: HashMap::new() }
    }

    pub fn sample(&mut self, metrics: &mut Metrics, elapsed: f64) {
        let mut networks = HashMap::new();
        let mut interfaces = Vec::new();
        let (mut download, mut upload) = (0.0, 0.0);
        let (mut received, mut sent) = (0u64, 0u64);
        let devices = read_file(&format!("{}/net/dev", self.proc_root));
        for line in split(&devices, b'\n') {
            let Some(separator) = line.iter().position(|&c| c == b':') else { continue };
            let name = valid_utf8(trimmed(&line[..separator]));
            let values = split_fields(&line[separator + 1..]);
            if name == "lo" || values.len() < 16 {
                continue;
            }
            let rx = to_unsigned(values[0]);
            let tx = to_unsigned(values[8]);
            networks.insert(name.clone(), (rx, tx));
            let previous = self.previous.get(&name);
            let rx_rate = previous.map_or(0.0, |previous| byte_rate(rx, previous.0, elapsed));
            let tx_rate = previous.map_or(0.0, |previous| byte_rate(tx, previous.1, elapsed));
            let directory = format!("{}/class/net/{name}", self.sys_root);
            let physical = file_exists(&format!("{directory}/device"));
            if physical {
                download += rx_rate;
                upload += tx_rate;
                received = received.wrapping_add(rx);
                sent = sent.wrapping_add(tx);
            }
            interfaces.push(NetworkInterface {
                name,
                state: valid_utf8(trimmed(&read_file(&format!("{directory}/operstate")))),
                address: valid_utf8(trimmed(&read_file(&format!("{directory}/address")))),
                download: rx_rate,
                upload: tx_rate,
                received: rx,
                sent: tx,
                physical,
            });
        }
        metrics.download = download;
        metrics.upload = upload;
        metrics.received = received;
        metrics.sent = sent;
        metrics.interfaces = interfaces;
        self.previous = networks;
    }
}
