// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The C libraries the screen casts use, bound by hand for what they use
//! of them: PipeWire and SPA, GBM, and libwayland's connection.
//!
//! Every offset, size and constant here is checked against the headers,
//! and so are the PipeWire parameters the streams build: tests/headers.c
//! prints them from the C side, tests/headers.expected is what it printed
//! with Debian 13's headers, and the tests below compare both with what
//! the Rust side declares and builds.

pub mod gbm;
pub mod pipewire;
pub mod spa;
pub mod wayland;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fmt::Write;
    use std::mem::{offset_of, size_of};
    use std::path::Path;
    use std::process::Command;

    use super::gbm::*;
    use super::pipewire::*;
    use super::spa::*;
    use crate::stream::{FormatOffer, buffer_params, enum_formats};

    // Two tiled modifiers of one vendor, as drm_fourcc.h numbers them.
    const TILED_X: u64 = 1 << 56 | 1;
    const TILED_Y: u64 = 1 << 56 | 2;
    const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
    const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");

    fn words(text: &mut String, name: &str, pod: &[u8]) {
        let values: String =
            pod.chunks_exact(4).map(|word| format!(" {}", u32::from_ne_bytes(word.try_into().unwrap()))).collect();
        writeln!(text, "pod.{name}{values}").unwrap();
    }

    fn bytes_of(line: &str) -> Vec<u8> {
        line.split_whitespace().skip(1).flat_map(|word| word.parse::<u32>().unwrap().to_ne_bytes()).collect()
    }

    // What the stream reads from a Format: the parse, and the modifier.
    fn parsed(text: &mut String, name: &str, pod: &[u8]) {
        words(text, name, pod);
        let mut info = VideoInfoRaw::default();
        let result = format_video_raw_parse(pod, &mut info);
        writeln!(
            text,
            "parse.{name} {} format={} modifier={} size={}x{} framerate={}/{} max={}/{}",
            if result < 0 { -1 } else { 0 },
            info.format,
            info.modifier,
            info.size.0,
            info.size.1,
            info.framerate.0,
            info.framerate.1,
            info.max_framerate.0,
            info.max_framerate.1
        )
        .unwrap();
        let Some(modifier) = find_prop(pod, None, SPA_FORMAT_VIDEO_MODIFIER) else {
            writeln!(text, "modifier.{name} none").unwrap();
            return;
        };
        write!(text, "modifier.{name} flags={}", modifier.flags).unwrap();
        if let Some((choice, values)) = choice_longs(modifier.value) {
            write!(text, " choice={choice} count={}", values.len()).unwrap();
            for value in values {
                write!(text, " {}", value as u64).unwrap();
            }
        }
        writeln!(text).unwrap();
    }

    // The Formats a consumer may settle on, built as headers.c builds them.
    fn settled(text: &mut String) {
        let mut b = PodBuilder::new();
        b.push_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT);
        b.add_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        b.add_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        b.add_id(SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_BGRX);
        b.add_rectangle(SPA_FORMAT_VIDEO_SIZE, 1920, 1080);
        b.add_fraction(SPA_FORMAT_VIDEO_FRAMERATE, 0, 1);
        b.add_fraction(SPA_FORMAT_VIDEO_MAX_FRAMERATE, 30, 1);
        let at = b.pop();
        parsed(text, "shm", b.pod(at));

        b.push_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT);
        b.add_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        b.add_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        b.add_id(SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_BGRA);
        b.prop(SPA_FORMAT_VIDEO_MODIFIER, SPA_POD_PROP_FLAG_MANDATORY);
        b.long(TILED_X as i64);
        b.add_rectangle(SPA_FORMAT_VIDEO_SIZE, 1920, 1080);
        b.add_choice_fractions(SPA_FORMAT_VIDEO_MAX_FRAMERATE, SPA_CHOICE_RANGE, &[(60, 1), (30, 1), (60, 1)]);
        let at = b.pop();
        parsed(text, "fixed", b.pod(at));

        b.push_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT);
        b.add_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        b.add_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        b.add_id(SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_BGRX);
        b.prop(SPA_FORMAT_VIDEO_MODIFIER, SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE);
        b.push_choice(SPA_CHOICE_ENUM, 0);
        for modifier in [TILED_Y, TILED_Y, TILED_X, 0] {
            b.long(modifier as i64);
        }
        b.pop();
        b.prop(SPA_FORMAT_VIDEO_SIZE, 0);
        b.push_choice(SPA_CHOICE_NONE, 0);
        b.rectangle(1280, 720);
        b.pop();
        b.add_fraction(SPA_FORMAT_VIDEO_MAX_FRAMERATE, 60, 1);
        let at = b.pop();
        parsed(text, "choose", b.pod(at));

        b.push_object(SPA_TYPE_OBJECT_PARAM_META, SPA_PARAM_META);
        b.add_id(SPA_PARAM_META_TYPE, SPA_META_HEADER);
        let at = b.pop();
        parsed(text, "other", b.pod(at));
    }

    /// The lines tests/headers.c prints, from the declarations here.
    fn declared() -> String {
        let mut text = String::new();
        macro_rules! o {
            ($name:literal, $kind:ty, $($field:ident = $c:literal),+) => {
                $(writeln!(text, "{}.{} {}", $name, $c, offset_of!($kind, $field)).unwrap();)+
            };
        }
        macro_rules! s {
            ($name:literal, $kind:ty) => {
                writeln!(text, "sizeof.{} {}", $name, size_of::<$kind>()).unwrap();
            };
        }
        macro_rules! c {
            ($name:literal, $value:expr) => {
                writeln!(text, "const.{} {}", $name, $value as i64).unwrap();
            };
        }

        s!("struct spa_list", spa_list);
        o!("struct spa_hook", spa_hook, link = "link", cb = "cb", removed = "removed", private = "priv");
        s!("struct spa_hook", spa_hook);
        o!("struct pw_core_events", pw_core_events, error = "error");
        s!("struct pw_core_events", pw_core_events);
        c!("PW_VERSION_CORE_EVENTS", PW_VERSION_CORE_EVENTS);
        o!(
            "struct pw_stream_events",
            pw_stream_events,
            state_changed = "state_changed",
            param_changed = "param_changed",
            add_buffer = "add_buffer",
            remove_buffer = "remove_buffer",
            process = "process"
        );
        s!("struct pw_stream_events", pw_stream_events);
        c!("PW_VERSION_STREAM_EVENTS", PW_VERSION_STREAM_EVENTS);
        o!("struct pw_buffer", pw_buffer, buffer = "buffer", user_data = "user_data");
        o!("struct spa_buffer", spa_buffer, n_metas = "n_metas", n_datas = "n_datas", metas = "metas", datas = "datas");
        o!("struct spa_meta", spa_meta, kind = "type", size = "size", data = "data");
        s!("struct spa_meta", spa_meta);
        o!(
            "struct spa_data",
            spa_data,
            kind = "type",
            flags = "flags",
            fd = "fd",
            mapoffset = "mapoffset",
            maxsize = "maxsize",
            data = "data",
            chunk = "chunk"
        );
        s!("struct spa_data", spa_data);
        o!("struct spa_chunk", spa_chunk, offset = "offset", size = "size", stride = "stride", flags = "flags");
        o!(
            "struct spa_meta_header",
            spa_meta_header,
            flags = "flags",
            offset = "offset",
            pts = "pts",
            dts_offset = "dts_offset",
            seq = "seq"
        );
        s!("struct spa_meta_header", spa_meta_header);
        s!("struct spa_meta_videotransform", spa_meta_videotransform);
        s!("struct spa_meta_region", spa_meta_region);
        o!("struct spa_region", spa_region, position = "position", size = "size");

        c!("PW_DIRECTION_OUTPUT", PW_DIRECTION_OUTPUT);
        c!("PW_ID_ANY", PW_ID_ANY);
        c!("PW_ID_CORE", PW_ID_CORE);
        c!("PW_STREAM_FLAG_DRIVER", PW_STREAM_FLAG_DRIVER);
        c!("PW_STREAM_FLAG_ALLOC_BUFFERS", PW_STREAM_FLAG_ALLOC_BUFFERS);
        c!("PW_STREAM_STATE_ERROR", PW_STREAM_STATE_ERROR);
        c!("PW_STREAM_STATE_UNCONNECTED", PW_STREAM_STATE_UNCONNECTED);
        c!("PW_STREAM_STATE_CONNECTING", PW_STREAM_STATE_CONNECTING);
        c!("PW_STREAM_STATE_PAUSED", PW_STREAM_STATE_PAUSED);
        c!("PW_STREAM_STATE_STREAMING", PW_STREAM_STATE_STREAMING);
        c!("SPA_ID_INVALID", SPA_ID_INVALID);
        c!("SPA_PARAM_Format", SPA_PARAM_FORMAT);
        c!("SPA_DATA_MemFd", SPA_DATA_MEMFD);
        c!("SPA_DATA_DmaBuf", SPA_DATA_DMABUF);
        c!("SPA_DATA_FLAG_READABLE", SPA_DATA_FLAG_READABLE);
        c!("SPA_DATA_FLAG_MAPPABLE", SPA_DATA_FLAG_MAPPABLE);
        c!("SPA_DATA_FLAG_READWRITE", SPA_DATA_FLAG_READWRITE);
        c!("SPA_CHUNK_FLAG_NONE", SPA_CHUNK_FLAG_NONE);
        c!("SPA_META_Header", SPA_META_HEADER);
        c!("SPA_META_VideoDamage", SPA_META_VIDEO_DAMAGE);
        c!("SPA_META_VideoTransform", SPA_META_VIDEO_TRANSFORM);
        c!("SPA_TYPE_Choice", SPA_TYPE_CHOICE);
        c!("SPA_VIDEO_FORMAT_UNKNOWN", SPA_VIDEO_FORMAT_UNKNOWN);
        c!("SPA_VIDEO_FORMAT_BGRA", SPA_VIDEO_FORMAT_BGRA);
        c!("SPA_VIDEO_FORMAT_BGRx", SPA_VIDEO_FORMAT_BGRX);
        c!("SPA_FORMAT_VIDEO_modifier", SPA_FORMAT_VIDEO_MODIFIER);
        c!("SPA_POD_PROP_FLAG_DONT_FIXATE", SPA_POD_PROP_FLAG_DONT_FIXATE);
        for (name, value) in [
            ("PW_KEY_MEDIA_CLASS", PW_KEY_MEDIA_CLASS),
            ("PW_KEY_MEDIA_ROLE", PW_KEY_MEDIA_ROLE),
            ("PW_KEY_NODE_NAME", PW_KEY_NODE_NAME),
            ("PW_KEY_NODE_DESCRIPTION", PW_KEY_NODE_DESCRIPTION),
        ] {
            writeln!(text, "key.{name} {}", value.to_str().unwrap()).unwrap();
        }

        c!("GBM_BO_USE_RENDERING", GBM_BO_USE_RENDERING);
        c!("GBM_BO_USE_LINEAR", GBM_BO_USE_LINEAR);
        c!("DRM_FORMAT_ARGB8888", DRM_FORMAT_ARGB8888);
        c!("DRM_FORMAT_XRGB8888", DRM_FORMAT_XRGB8888);
        c!("DRM_FORMAT_INVALID", DRM_FORMAT_INVALID);
        c!("DRM_FORMAT_MOD_LINEAR", DRM_FORMAT_MOD_LINEAR);
        c!("DRM_FORMAT_MOD_INVALID", DRM_FORMAT_MOD_INVALID);
        c!("MFD_CLOEXEC", libc::MFD_CLOEXEC);
        c!("MFD_ALLOW_SEALING", libc::MFD_ALLOW_SEALING);
        c!("F_ADD_SEALS", libc::F_ADD_SEALS);
        c!("F_SEAL_SHRINK", libc::F_SEAL_SHRINK);
        c!("F_SEAL_SEAL", libc::F_SEAL_SEAL);

        // The parameters a 1366x768 output's stream offers, as headers.c
        // builds them.
        let offered: BTreeMap<u32, Vec<u64>> = [
            (DRM_FORMAT_ARGB8888, vec![TILED_X, DRM_FORMAT_MOD_LINEAR]),
            (DRM_FORMAT_XRGB8888, vec![DRM_FORMAT_MOD_LINEAR]),
            (DRM_FORMAT_NV12, vec![DRM_FORMAT_MOD_LINEAR]),
            (DRM_FORMAT_ABGR8888, vec![]),
        ]
        .into_iter()
        .collect();
        for (fixate, dmabuf) in [(false, false), (false, true), (true, true)] {
            writeln!(text, "formats fixate={} dmabuf={}", fixate as i32, dmabuf as i32).unwrap();
            let offer = FormatOffer {
                width: 1366,
                height: 768,
                max_framerate: 60,
                dmabuf_formats: dmabuf.then_some(&offered),
                fixate: fixate.then_some((DRM_FORMAT_XRGB8888, TILED_Y)),
            };
            let (builder, pods) = enum_formats(&offer);
            for at in pods {
                words(&mut text, "format", builder.pod(at));
            }
        }
        for (dmabuf, blocks, width, height) in [(false, 1, 1366, 768), (true, 2, 1920, 1080)] {
            writeln!(text, "buffers dmabuf={} blocks={blocks} size={width}x{height}", dmabuf as i32).unwrap();
            let (builder, pods) = buffer_params(dmabuf, blocks, width, height);
            for (index, at) in pods.into_iter().enumerate() {
                words(&mut text, if index == 0 { "buffers" } else { "meta" }, builder.pod(at));
            }
        }
        settled(&mut text);
        text
    }

    fn compare(declared: &str, theirs: &str) {
        for (line, (ours, theirs)) in declared.lines().zip(theirs.lines()).enumerate() {
            assert_eq!(ours, theirs, "line {}", line + 1);
        }
        assert_eq!(declared.lines().count(), theirs.lines().count());
    }

    #[test]
    fn declarations_match_debian_13s_headers() {
        compare(&declared(), include_str!("../tests/headers.expected"));
    }

    // The parser on the C builder's own bytes, not only on ours.
    #[test]
    fn the_parser_reads_what_spas_builder_wrote() {
        let expected = include_str!("../tests/headers.expected");
        for name in ["shm", "fixed", "choose", "other"] {
            let line = expected.lines().find(|line| line.starts_with(&format!("pod.{name} "))).unwrap();
            let mut text = String::new();
            parsed(&mut text, name, &bytes_of(line));
            for ours in text.lines() {
                assert!(expected.lines().any(|theirs| theirs == ours), "{ours}");
            }
        }
    }

    // The headers of the system at hand, where a C compiler and the
    // development packages are: on a later PipeWire or GBM this says which
    // declaration no longer fits.
    #[test]
    fn declarations_match_the_headers_installed() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/headers.c");
        let flags = Command::new("pkg-config").args(["--cflags", "libpipewire-0.3", "gbm", "libdrm"]).output();
        let Some(flags) = flags.ok().filter(|output| output.status.success()) else {
            eprintln!("skipped: no pkg-config or development packages");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("headers");
        let flags = String::from_utf8(flags.stdout).unwrap();
        let compiled = Command::new("cc").arg("-o").arg(&program).arg(&source).args(flags.split_whitespace()).status();
        match compiled {
            Err(_) => {
                eprintln!("skipped: no C compiler for the headers");
                return;
            }
            // With a compiler and the headers at hand, the program must build.
            Ok(status) => assert!(status.success(), "tests/headers.c does not build"),
        }
        let output = Command::new(&program).output().unwrap();
        compare(&declared(), &String::from_utf8(output.stdout).unwrap());
    }
}
