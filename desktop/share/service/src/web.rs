//! The QR page: for phones that can't see this computer directly, a small web
//! page the phone opens by pointing its camera at a QR code on this
//! computer's screen. On it, the phone sends photos and files here and saves
//! the ones this computer offers. Nothing to install on the phone.
//!
//! - It runs only while someone asked for it (the app's QR Code page) and
//!   stops by itself after a while with no requests.
//! - Every address carries a one-time key, new each time it starts; anything
//!   else gets "not found" and nothing more.
//! - It listens on one fixed port inside the range the firewall opens to the
//!   local network.
//! - Uploads come in pieces and are written straight to disk, then moved to
//!   their final name in the save folder once complete.

use std::collections::HashSet;
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::stream;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, header};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

/// The page's port, inside the firewall's range for Danphe Share
pub const PORT: u16 = 47128;
/// It stops by itself this long after the last request (or the start)
pub const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);
/// The largest file a phone may send
const MAX_UPLOAD: u64 = 32 * 1024 * 1024 * 1024;
/// The largest request head hyper reads
const MAX_HEAD: usize = 16 * 1024;
/// An upload never leaves less than this free on the save folder's disk...
const FREE_FLOOR: u64 = 1024 * 1024 * 1024;
/// ...nor less than this share of it
const FREE_SHARE: f64 = 0.05;
/// A piece that stops arriving for this long gives way to the phone's retry
const PIECE_IDLE: Duration = Duration::from_secs(15);

type Body = UnsyncBoxBody<Bytes, std::io::Error>;

/// A file this computer offers to the phone
#[derive(Clone, Debug)]
pub struct Offered {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

/// What the page tells the main loop
pub enum WebEvent {
    /// A request came in: the page is in use
    Activity,
    /// A phone sent a file, now saved here
    Received { name: String, path: PathBuf, size: u64 },
}

struct Shared {
    key: String,
    computer: String,
    folder: PathBuf,
    offered: Mutex<Vec<Offered>>,
    /// Unfinished uploads' part files, removed when the page stops
    parts: Mutex<HashSet<PathBuf>>,
    /// Uploads with a piece being written now: one piece at a time each
    writing: Mutex<HashSet<String>>,
    stopped: AtomicBool,
    events: mpsc::UnboundedSender<WebEvent>,
}

/// The running page
pub struct WebShare {
    pub url: String,
    /// The QR code of `url`, one string of '1' (dark) and '0' per row
    pub qr: Vec<String>,
    pub last_activity: Instant,
    /// Files received through it, newest last
    pub received: Vec<(String, PathBuf, u64)>,
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
}

impl WebShare {
    /// Starts the page on this computer's address on the local network
    pub async fn start(
        computer: String,
        folder: PathBuf,
        events: mpsc::UnboundedSender<WebEvent>,
    ) -> Result<WebShare, String> {
        let ip = local_ipv4().ok_or_else(|| "This computer isn't connected to a network.".to_owned())?;
        let listener = TcpListener::bind(("0.0.0.0", PORT))
            .await
            .map_err(|err| format!("Couldn't open the page's port: {err}"))?;
        let key: String = rand::random::<[u8; 16]>().iter().map(|byte| format!("{byte:02x}")).collect();
        let url = format!("http://{ip}:{PORT}/{key}/");
        let qr = qr_rows(&url).ok_or_else(|| "Couldn't make the QR code.".to_owned())?;
        let shared = Arc::new(Shared {
            key,
            computer,
            folder,
            offered: Mutex::new(Vec::new()),
            parts: Mutex::new(HashSet::new()),
            writing: Mutex::new(HashSet::new()),
            stopped: AtomicBool::new(false),
            events,
        });
        let (stop, stopped) = watch::channel(false);
        tokio::spawn(serve(listener, shared.clone(), stopped));
        info!("QR page on {ip}:{PORT}");
        Ok(WebShare { url, qr, last_activity: Instant::now(), received: Vec::new(), shared, stop })
    }

    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        let _ = self.stop.send(true);
        for part in lock(&self.shared.parts).drain() {
            let _ = std::fs::remove_file(part);
        }
        info!("QR page stopped");
    }

    /// Offers files to the phone; ones that aren't readable files are skipped
    pub fn offer(&self, paths: &[String]) {
        let mut offered = lock(&self.shared.offered);
        for path in paths {
            let path = PathBuf::from(path);
            let Ok(metadata) = std::fs::metadata(&path) else { continue };
            if !metadata.is_file() || offered.iter().any(|item| item.path == path) {
                continue;
            }
            let name = path.file_name().map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
            let id: String = rand::random::<[u8; 6]>().iter().map(|byte| format!("{byte:02x}")).collect();
            offered.push(Offered { id, name, path, size: metadata.len() });
        }
    }

    pub fn remove(&self, id: &str) {
        lock(&self.shared.offered).retain(|item| item.id != id);
    }

    pub fn offered(&self) -> Vec<Offered> {
        lock(&self.shared.offered).clone()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn serve(listener: TcpListener, shared: Arc<Shared>, mut stopped: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = stopped.changed() => break,
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { continue };
                let shared = shared.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request| handle(request, shared.clone()));
                    let connection = http1::Builder::new()
                        .max_buf_size(MAX_HEAD.max(8192))
                        .serve_connection(TokioIo::new(stream), service);
                    if let Err(err) = connection.await {
                        debug!("QR page: connection from {peer} ended: {err}");
                    }
                });
            }
        }
    }
}

async fn handle(request: Request<Incoming>, shared: Arc<Shared>) -> Result<Response<Body>, Infallible> {
    if shared.stopped.load(Ordering::SeqCst) {
        return Ok(not_found());
    }
    let path = request.uri().path().to_owned();
    let Some(rest) = after_key(&path, &shared.key) else {
        return Ok(not_found());
    };
    let _ = shared.events.send(WebEvent::Activity);
    let query = request.uri().query().unwrap_or("").to_owned();
    let response = match (request.method(), rest) {
        (&Method::GET, "") => redirect(&format!("/{}/", shared.key)),
        (&Method::GET, "/") => html(PAGE.replace("{{computer}}", &escape_html(&shared.computer))),
        (&Method::GET, "/state") => json(state_json(&shared)),
        (&Method::GET, file) if file.starts_with("/file/") => download(&shared, &file["/file/".len()..]).await,
        (&Method::POST, "/upload") => upload(request, &shared, &query).await,
        _ => not_found(),
    };
    Ok(response)
}

fn state_json(shared: &Shared) -> String {
    let offered: Vec<serde_json::Value> = lock(&shared.offered)
        .iter()
        .map(|item| serde_json::json!({ "id": item.id, "name": item.name, "size": item.size }))
        .collect();
    serde_json::json!({ "computer": shared.computer, "offered": offered }).to_string()
}

async fn download(shared: &Shared, id: &str) -> Response<Body> {
    let Some(item) = lock(&shared.offered).iter().find(|item| item.id == id).cloned() else {
        return not_found();
    };
    let Ok(file) = tokio::fs::File::open(&item.path).await else {
        return not_found();
    };
    let chunks = stream::unfold(file, |mut file| async move {
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok(Frame::data(Bytes::from(buffer))), file))
            }
            Err(err) => Some((Err(err), file)),
        }
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, item.size)
        .header(header::CONTENT_DISPOSITION, attachment(&item.name))
        .header(header::CACHE_CONTROL, "no-store")
        .body(BodyExt::boxed_unsync(StreamBody::new(chunks)))
        .unwrap_or_else(|_| not_found())
}

/// One piece of a file: `id` (the phone's own, letters and digits), `name`,
/// `offset` (where this piece goes) and `total` (the whole size). A piece
/// that doesn't start where the file so far ends gets 409 and that size, so
/// the phone carries on from there.
async fn upload(request: Request<Incoming>, shared: &Shared, query: &str) -> Response<Body> {
    let field = |name: &str| query_field(query, name);
    let (Some(id), Some(name), Some(offset), Some(total)) = (
        field("id").filter(|id| (8..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())),
        field("name").map(|name| safe_name(&name)),
        field("offset").and_then(|v| v.parse::<u64>().ok()),
        field("total").and_then(|v| v.parse::<u64>().ok()),
    ) else {
        return plain(StatusCode::BAD_REQUEST, "bad request");
    };
    if total > MAX_UPLOAD || offset > total {
        return plain(StatusCode::PAYLOAD_TOO_LARGE, "too large");
    }
    let part = shared.folder.join(format!(".danphe-share-{id}.part"));
    // One piece at a time per file: a second one waits for the phone to retry
    let Some(_writing) = WritingGuard::take(&shared.writing, &id) else {
        return plain(StatusCode::CONFLICT, "busy");
    };
    let have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    if offset != have {
        return plain(StatusCode::CONFLICT, &have.to_string());
    }
    if !room_for(&shared.folder, total - have) {
        return plain(StatusCode::INSUFFICIENT_STORAGE, "not enough free space");
    }
    let file = tokio::fs::OpenOptions::new().create(true).append(true).open(&part).await;
    let Ok(mut file) = file else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "can't write");
    };
    lock(&shared.parts).insert(part.clone());
    let mut written = have;
    let mut body = request.into_body();
    loop {
        let frame = match tokio::time::timeout(PIECE_IDLE, body.frame()).await {
            Ok(None) => break,
            Ok(Some(Ok(frame))) => frame,
            // The phone went away or went quiet mid-piece: what arrived stays,
            // and it resumes from there
            Ok(Some(Err(_))) | Err(_) => {
                let _ = file.flush().await;
                return plain(StatusCode::BAD_REQUEST, &written.to_string());
            }
        };
        if let Ok(data) = frame.into_data() {
            written += data.len() as u64;
            if written > total || file.write_all(&data).await.is_err() {
                drop(file);
                let _ = tokio::fs::remove_file(&part).await;
                lock(&shared.parts).remove(&part);
                return plain(StatusCode::BAD_REQUEST, "bad size");
            }
        }
    }
    if file.flush().await.is_err() {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "can't write");
    }
    drop(file);
    if written < total {
        return plain(StatusCode::OK, &written.to_string());
    }
    // Complete: under its own name in the save folder
    let target = unique_path(&shared.folder, &name);
    if let Err(err) = tokio::fs::rename(&part, &target).await {
        warn!("QR page: couldn't save {name}: {err}");
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "can't save");
    }
    lock(&shared.parts).remove(&part);
    info!("QR page: received a file ({total} bytes)");
    let saved = target.file_name().map_or(name, |n| n.to_string_lossy().into_owned());
    let _ = shared.events.send(WebEvent::Received { name: saved, path: target, size: total });
    plain(StatusCode::OK, &written.to_string())
}

/// Marks an upload as having a piece written, until dropped
struct WritingGuard<'a> {
    set: &'a Mutex<HashSet<String>>,
    id: String,
}

impl<'a> WritingGuard<'a> {
    fn take(set: &'a Mutex<HashSet<String>>, id: &str) -> Option<Self> {
        lock(set).insert(id.to_owned()).then(|| WritingGuard { set, id: id.to_owned() })
    }
}

impl Drop for WritingGuard<'_> {
    fn drop(&mut self) {
        lock(self.set).remove(&self.id);
    }
}

/// Whether `more` bytes fit on the folder's disk with the floor left free
fn room_for(folder: &Path, more: u64) -> bool {
    let Some((free, size)) = disk_space(folder) else { return true };
    let floor = FREE_FLOOR.max((size as f64 * FREE_SHARE) as u64);
    free >= more.saturating_add(floor)
}

/// Free and total bytes of the disk holding `folder`
fn disk_space(folder: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is a valid C string and `stats` a writable statvfs
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } != 0 {
        return None;
    }
    let block = stats.f_frsize as u64;
    Some((stats.f_bavail as u64 * block, stats.f_blocks as u64 * block))
}

/// The rest of the path after "/<key>", comparing the key in constant time
fn after_key<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    let rest = path.strip_prefix('/')?;
    let end = rest.find('/').unwrap_or(rest.len());
    let (given, after) = rest.split_at(end);
    if given.len() != key.len() {
        return None;
    }
    let difference = given.bytes().zip(key.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b));
    (difference == 0).then_some(after)
}

// ---- Responses ----

fn full(body: impl Into<Bytes>) -> Body {
    BodyExt::boxed_unsync(Full::new(body.into()).map_err(|never: Infallible| match never {}))
}

fn plain(status: StatusCode, text: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(full(text.to_owned()))
        .unwrap_or_else(|_| Response::new(full("")))
}

fn not_found() -> Response<Body> {
    plain(StatusCode::NOT_FOUND, "not found")
}

fn redirect(to: &str) -> Response<Body> {
    Response::builder()
        .status(StatusCode::PERMANENT_REDIRECT)
        .header(header::LOCATION, to)
        .body(full(""))
        .unwrap_or_else(|_| not_found())
}

fn html(page: String) -> Response<Body> {
    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header("Referrer-Policy", "no-referrer")
        .header(
            "Content-Security-Policy",
            "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:",
        )
        .body(full(page))
        .unwrap_or_else(|_| not_found())
}

fn json(text: String) -> Response<Body> {
    Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(full(text))
        .unwrap_or_else(|_| not_found())
}

/// Content-Disposition for a download, with the name kept exactly (RFC 6266)
fn attachment(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{}", percent_encode(name))
}

// ---- Helpers ----

/// This computer's address on the network it reaches others through
pub fn local_ipv4() -> Option<Ipv4Addr> {
    // Connecting a UDP socket sends nothing; it only picks the route
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// The QR code's modules, row by row
pub fn qr_rows(text: &str) -> Option<Vec<String>> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    Some(
        colors
            .chunks(width)
            .map(|row| row.iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect())
            .collect(),
    )
}

/// A file name from a phone, made safe to save: no folders, no hidden
/// names, no control characters, not too long
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    let mut cleaned: String = cleaned.chars().take(180).collect();
    if cleaned.is_empty() {
        cleaned = "file".into();
    }
    cleaned
}

/// `name` in `dir`, or "name (1).ext" and so on when it's taken
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let extension = path.extension().and_then(|e| e.to_str());
    for counter in 1..10_000 {
        let candidate = dir.join(match extension {
            Some(ext) => format!("{stem} ({counter}).{ext}"),
            None => format!("{stem} ({counter})"),
        });
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", rand::random::<u32>()))
}

fn query_field(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| percent_decode(value))
    })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The page the phone opens. Plain HTML and a little script, nothing loaded
/// from anywhere else.
const PAGE: &str = include_str!("page.html");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_phones_are_made_safe() {
        assert_eq!(safe_name("IMG_1.jpg"), "IMG_1.jpg");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\Users\\a\\photo.png"), "photo.png");
        assert_eq!(safe_name(".bashrc"), "bashrc");
        assert_eq!(safe_name("a\u{0}b\nc.txt"), "abc.txt");
        assert_eq!(safe_name(""), "file");
        assert_eq!(safe_name("..."), "file");
        assert!(safe_name(&"x".repeat(500)).chars().count() <= 180);
    }

    #[test]
    fn taken_names_get_a_number() {
        let dir = std::env::temp_dir().join(format!("danphe-share-web-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_path(&dir, "a.jpg"), dir.join("a.jpg"));
        std::fs::write(dir.join("a.jpg"), "").unwrap();
        assert_eq!(unique_path(&dir, "a.jpg"), dir.join("a (1).jpg"));
        std::fs::write(dir.join("a (1).jpg"), "").unwrap();
        assert_eq!(unique_path(&dir, "a.jpg"), dir.join("a (2).jpg"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn query_fields_are_decoded() {
        let query = "id=abc12345&name=My%20Photo%2B1.jpg&offset=0&total=12";
        assert_eq!(query_field(query, "name").as_deref(), Some("My Photo+1.jpg"));
        assert_eq!(query_field(query, "total").as_deref(), Some("12"));
        assert_eq!(query_field(query, "missing"), None);
        assert_eq!(percent_decode("bad%zz%"), "bad%zz%");
    }

    #[test]
    fn downloads_keep_their_names() {
        assert_eq!(
            attachment("Résumé \"final\".pdf"),
            "attachment; filename=\"R_sum_ _final_.pdf\"; filename*=UTF-8''R%C3%A9sum%C3%A9%20%22final%22.pdf"
        );
    }

    #[test]
    fn only_the_key_opens_the_page() {
        let key = "0123456789abcdef";
        assert_eq!(after_key("/0123456789abcdef/state", key), Some("/state"));
        assert_eq!(after_key("/0123456789abcdef", key), Some(""));
        assert_eq!(after_key("/0123456789abcdee/state", key), None);
        assert_eq!(after_key("/0123456789abcdef0/", key), None);
        assert_eq!(after_key("/", key), None);
        assert_eq!(after_key("", key), None);
    }

    #[test]
    fn one_piece_at_a_time_per_file() {
        let set = Mutex::new(HashSet::new());
        let first = WritingGuard::take(&set, "abc12345");
        assert!(first.is_some());
        assert!(WritingGuard::take(&set, "abc12345").is_none());
        assert!(WritingGuard::take(&set, "other123").is_some());
        drop(first);
        assert!(WritingGuard::take(&set, "abc12345").is_some());
    }

    #[test]
    fn a_huge_upload_doesnt_fit() {
        let dir = std::env::temp_dir();
        assert!(room_for(&dir, 1));
        assert!(!room_for(&dir, u64::MAX / 2));
    }

    #[test]
    fn the_qr_code_is_square() {
        let rows = qr_rows("http://192.168.1.2:47128/0123456789abcdef0123456789abcdef/").unwrap();
        assert!(rows.len() >= 21);
        assert!(rows.iter().all(|row| row.len() == rows.len()));
    }
}
