// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#![cfg(feature = "thumbnails")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use danphe_base::geometry::Size;
use danphe_framework::files::internal;
use danphe_framework::files::{ThumbnailCache, Url, mime};
use danphe_ui::bitmap::{Bitmap, Format};

static LOCK: Mutex<()> = Mutex::new(());

struct Fixture {
    _guard: MutexGuard<'static, ()>,
    _tools: tempfile::TempDir,
    files: tempfile::TempDir,
    data: tempfile::TempDir,
    tools_path: String,
    files_path: String,
    thumbnailers_path: String,
    cache_path: String,
}

impl Fixture {
    fn new() -> Fixture {
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tools = tempfile::tempdir().unwrap();
        let files = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();

        let tools_path = tools.path().to_string_lossy().into_owned();
        let files_path = files.path().to_string_lossy().into_owned();
        let data_path = data.path().to_string_lossy().into_owned();
        let thumbnailers_path = format!("{data_path}/thumbnailers");
        let cache_path = format!("{data_path}/cache/thumbnails");
        fs::create_dir_all(&thumbnailers_path).unwrap();

        internal::set_user_data_directory(&data_path);
        internal::set_thumbnail_cache_root(&cache_path);

        save_png(&format!("{tools_path}/source.png"), 300, 150, 0xff_ff0000);

        let script = format!("{tools_path}/thumbnail.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {tools_path}/arguments\nfor last; do :; done\ncp {tools_path}/source.png \"$last\"\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

        install_thumbnailer(
            &thumbnailers_path,
            "record.thumbnailer",
            &format!("TryExec={script}\nExec={script} -s %s %u literal%% %o\nMimeType=text/plain;\n"),
        );
        install_thumbnailer(
            &thumbnailers_path,
            "bundle.thumbnailer",
            &format!("Exec={script} %i %o\nMimeType=application/x-apple-app;\n"),
        );
        install_thumbnailer(&thumbnailers_path, "fail.thumbnailer", "Exec=false %i %o\nMimeType=text/csv;\n");
        install_thumbnailer(
            &thumbnailers_path,
            "hang.thumbnailer",
            "Exec=sh -c \"sleep 63\" sh %i %o\nMimeType=text/x-csrc;\n",
        );
        install_thumbnailer(
            &thumbnailers_path,
            "missing.thumbnailer",
            "TryExec=/nonexistent/thumbnailer\nExec=/nonexistent/thumbnailer %i %o\nMimeType=application/json;\n",
        );

        Fixture {
            _guard: guard,
            _tools: tools,
            files,
            data,
            tools_path,
            files_path,
            thumbnailers_path,
            cache_path,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        internal::set_user_data_directory("");
        internal::set_thumbnail_cache_root("");
    }
}

fn install_thumbnailer(dir: &str, name: &str, body: &str) {
    fs::write(format!("{dir}/{name}"), format!("[Thumbnailer Entry]\n{body}")).unwrap();
}

fn save_png(path: &str, width: i32, height: i32, argb: u32) {
    let mut image = Bitmap::new(width, height, Format::Argb32Premultiplied);
    image.fill(argb);
    assert!(image.save_png(path));
}

fn local_url(path: &str) -> String {
    Url::from_local_file(path).to_string()
}

#[test]
fn md5_keys_match_reference() {
    assert_eq!(internal::md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(internal::md5_hex(b"The quick brown fox jumps over the lazy dog"), "9e107d9d372bb6826bd81d3542a419d6");
    let uri = Url::from_local_file("/tmp/danphe-toolkit-thumbnail-test/a b[1].png").to_string();
    assert_eq!(uri, "file:///tmp/danphe-toolkit-thumbnail-test/a%20b[1].png");
    assert_eq!(internal::md5_hex(uri.as_bytes()), "19c35f0baef10211bb23073896dbf33f");
}

#[test]
fn runs_installed_thumbnailer() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    assert!(cache.can_thumbnail("text/plain"));

    let note = format!("{}/a note.txt", f.files_path);
    fs::write(&note, "text").unwrap();
    let thumbnail = cache.request_thumbnail(&local_url(&note), Size::new(64, 64));

    assert_eq!(thumbnail.image.width(), 128);
    assert_eq!(thumbnail.image.height(), 64);
    assert!(thumbnail.path.starts_with(&format!("{}/normal/", f.cache_path)));
    assert!(Path::new(&thumbnail.path).exists());

    let args_path = format!("{}/arguments", f.tools_path);
    let arguments: Vec<String> =
        fs::read_to_string(&args_path).unwrap().lines().filter(|l| !l.is_empty()).map(str::to_owned).collect();
    assert_eq!(arguments.len(), 5);
    assert_eq!(arguments[0], "-s");
    assert_eq!(arguments[1], "128");
    assert_eq!(arguments[2], format!("file://{}/a%20note.txt", f.files_path));
    assert_eq!(arguments[3], "literal%");
    assert!(arguments[4].ends_with("/thumbnail.png"));
    assert!(!arguments[4].starts_with(&f.cache_path));

    let _ = fs::remove_file(&args_path);
    let cached = cache.request_thumbnail(&local_url(&note), Size::new(64, 64));
    assert_eq!(cached.path, thumbnail.path);
    assert_eq!(cached.image.width(), 128);
    assert!(!Path::new(&args_path).exists());
}

#[test]
fn application_bundles_go_to_their_thumbnailer() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    assert!(cache.can_thumbnail("application/x-apple-app"));

    let bundle = format!("{}/Editor.app", f.files_path);
    fs::create_dir_all(format!("{bundle}/Contents")).unwrap();
    fs::write(format!("{bundle}/Contents/Info.plist"), "<plist><dict/></plist>").unwrap();
    let thumbnail = cache.request_thumbnail(&local_url(&bundle), Size::new(256, 256));
    assert_eq!(thumbnail.image.width(), 256);
    assert!(thumbnail.path.starts_with(&format!("{}/large/", f.cache_path)));
    let arguments: Vec<String> = fs::read_to_string(format!("{}/arguments", f.tools_path))
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(arguments.len(), 2);
    assert_eq!(arguments[0], bundle);

    let folder = format!("{}/Folder", f.files_path);
    fs::create_dir_all(&folder).unwrap();
    assert!(cache.request_thumbnail(&local_url(&folder), Size::new(256, 256)).image.is_null());
}

#[test]
fn images_stay_in_process() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    assert!(cache.can_thumbnail("image/png"));

    let image = format!("{}/image.png", f.files_path);
    save_png(&image, 40, 20, 0xff_0000ff);

    let args_path = format!("{}/arguments", f.tools_path);
    let _ = fs::remove_file(&args_path);
    let thumbnail = cache.request_thumbnail(&local_url(&image), Size::new(64, 64));
    assert_eq!(thumbnail.image.width(), 128);
    assert_eq!(thumbnail.image.height(), 64);
    assert!(!Path::new(&args_path).exists());
}

#[test]
fn fonts_get_a_page_with_their_letters() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    let font = "/usr/share/fonts/opentype/inter/Inter-Regular.otf";
    if !Path::new(font).exists() {
        eprintln!("skipped: {font} is not installed");
        return;
    }
    assert!(cache.can_thumbnail("font/otf"));
    assert!(cache.can_thumbnail("font/ttf"));
    assert!(cache.can_thumbnail("font/collection"));

    let copy = format!("{}/Sample.otf", f.files_path);
    fs::copy(font, &copy).unwrap();
    let thumbnail = cache.request_thumbnail(&local_url(&copy), Size::new(256, 256));
    let page = &thumbnail.image;
    assert_eq!(page.height(), 256);
    assert_eq!(page.width(), 205);
    assert!(!thumbnail.path.is_empty());
    assert_eq!(page.pixel(0, 0), 0xff_f4f4f6);
    assert_eq!(page.pixel(204, 255), 0xff_f4f4f6);

    let (mut left, mut top, mut right, mut bottom) = (page.width(), page.height(), -1, -1);
    let mut solid = false;
    for y in 0..page.height() {
        for x in 0..page.width() {
            let px = page.pixel(x, y);
            if px == 0xff_f4f4f6 {
                continue;
            }
            solid = solid || px == 0xff_1d1d1f;
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
        }
    }
    assert!(solid);
    assert!((left - (page.width() - 1 - right)).abs() <= 2);
    assert!((top - (page.height() - 1 - bottom)).abs() <= 2);
    let ink_width = right - left + 1;
    let ink_height = bottom - top + 1;
    assert!(ink_width <= 132);
    assert!(ink_height <= 93);
    assert!(ink_width >= 124 || ink_height >= 86, "{ink_width} x {ink_height}");

    let arabic = "/usr/share/fonts/truetype/noto/NotoNaskhArabic-Regular.ttf";
    if Path::new(arabic).exists() {
        let arabic_copy = format!("{}/Arabic.ttf", f.files_path);
        fs::copy(arabic, &arabic_copy).unwrap();
        let letters = cache.request_thumbnail(&local_url(&arabic_copy), Size::new(256, 256)).image;
        assert_eq!(letters.height(), 256);
        let mut inked = 0;
        for y in 0..letters.height() {
            for x in 0..letters.width() {
                if letters.pixel(x, y) == 0xff_1d1d1f {
                    inked += 1;
                }
            }
        }
        assert!(inked > 400);
    }

    let fake = format!("{}/Fake.ttf", f.files_path);
    fs::write(&fake, "Not a font.\n").unwrap();
    assert!(cache.request_thumbnail(&local_url(&fake), Size::new(256, 256)).image.is_null());
}

#[test]
fn cached_thumbnails_are_read_without_generating() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    let image = format!("{}/served.png", f.files_path);
    save_png(&image, 40, 20, 0xff_ff0000);

    let id = format!("{}?mtime=1", local_url(&image));
    assert!(!cache.has_cached_thumbnail(&id, Size::new(96, 96)));
    assert!(cache.cached_thumbnail(&id, Size::new(96, 96)).image.is_null());

    assert!(!cache.request_thumbnail(&local_url(&image), Size::new(96, 96)).image.is_null());
    assert!(cache.has_cached_thumbnail(&id, Size::new(96, 96)));
    assert!(!cache.has_cached_thumbnail(&id, Size::new(200, 200)));
    let served = cache.cached_thumbnail(&id, Size::new(120, 100));
    assert_eq!(served.image.width(), 128);
    assert_eq!(served.image.height(), 64);
    assert_eq!(served.image.pixel(0, 0), 0xff_ff0000);

    let meta = fs::metadata(&image).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&image).unwrap();
    file.set_len(meta.len() + 1).unwrap();
    assert!(cache.cached_thumbnail(&id, Size::new(96, 96)).image.is_null());

    let future = SystemTime::now() + Duration::from_secs(60);
    file.set_modified(future).unwrap();
    assert!(!cache.has_cached_thumbnail(&id, Size::new(96, 96)));
}

#[test]
fn truncated_cache_entry_is_not_served() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    let image = format!("{}/truncated.png", f.files_path);
    save_png(&image, 40, 20, 0xff_00ff00);
    assert!(!cache.request_thumbnail(&local_url(&image), Size::new(96, 96)).image.is_null());

    let entry = format!("{}/normal/{}.png", f.cache_path, internal::md5_hex(local_url(&image).as_bytes()));
    let contents = fs::read(&entry).unwrap();
    let pos = contents.windows(4).position(|w| w == b"IDAT").unwrap();
    let file = fs::OpenOptions::new().write(true).open(&entry).unwrap();
    file.set_len((pos + 8) as u64).unwrap();

    assert!(cache.cached_thumbnail(&local_url(&image), Size::new(96, 96)).image.is_null());
}

#[test]
fn failure_is_remembered() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    assert!(cache.can_thumbnail("text/csv"));

    let table = format!("{}/table.csv", f.files_path);
    fs::write(&table, "a,b\n").unwrap();
    if mime::type_for_file(&table) != "text/csv" {
        eprintln!("skipped: shared-mime-info is not installed");
        return;
    }
    let thumbnail = cache.request_thumbnail(&local_url(&table), Size::new(64, 64));
    assert!(thumbnail.image.is_null());

    let name = internal::md5_hex(local_url(&table).as_bytes());
    assert!(Path::new(&format!("{}/fail/danphe/{name}.png", f.cache_path)).exists());
}

fn has_sleep_63(uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = fs::read_dir("/proc") else { return false };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let path = entry.path();
        if fs::metadata(&path).is_ok_and(|m| m.uid() == uid)
            && fs::read(path.join("cmdline")).is_ok_and(|cmd| cmd == b"sleep\063\0")
        {
            return true;
        }
    }
    false
}

#[test]
fn hanging_thumbnailer_is_stopped() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    let script = format!("{}/source.c", f.files_path);
    fs::write(&script, "int x;\n").unwrap();
    if mime::type_for_file(&script) != "text/x-csrc" {
        eprintln!("skipped: shared-mime-info is not installed");
        return;
    }

    let start = Instant::now();
    let thumbnail = cache.request_thumbnail(&local_url(&script), Size::new(64, 64));
    let elapsed = start.elapsed().as_millis();
    assert!(thumbnail.image.is_null());
    assert!(elapsed >= 9000, "elapsed={elapsed}");
    assert!(elapsed < 15000, "elapsed={elapsed}");

    // SAFETY: plain syscall.
    let uid = unsafe { libc::getuid() };
    let mut gone = false;
    for _ in 0..50 {
        if !has_sleep_63(uid) {
            gone = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(gone);
}

#[test]
fn skips_missing_programs() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    assert!(!cache.can_thumbnail("application/json"));
    assert!(!cache.can_thumbnail("application/x-danphe-unknown"));
    let _ = &f.files;
    let _ = &f.data;
}

#[test]
fn picks_up_new_thumbnailers() {
    let f = Fixture::new();
    let cache = ThumbnailCache::instance();
    assert!(!cache.can_thumbnail("text/markdown"));
    thread::sleep(Duration::from_millis(20));
    install_thumbnailer(&f.thumbnailers_path, "markdown.thumbnailer", "Exec=true %i %o\nMimeType=text/markdown;\n");

    let mut found = false;
    for _ in 0..60 {
        if cache.can_thumbnail("text/markdown") {
            found = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(found);
}
