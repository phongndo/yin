//! One review session: an HTTP server for the page, resolved when the reviewer
//! submits or leaves. It listens on loopback and, when the machine is on a
//! tailnet, on the same port at its Tailscale address. Then every request
//! carries a pass in a cookie, which the review's link trades for it and which
//! works only from the address that traded it; where the machine has an owner,
//! only the owner's own devices (`tailscale whois`) may trade it from the
//! tailnet, so the link alone lets no one else in. Without a tailnet, loopback
//! needs nothing.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Extension;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde::Serialize;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::git::{self, Ref, Review};
use crate::moment::Moment;
use crate::paths::review_paths;
use crate::presence::{Ends, Graces, Presence, Seen};
use crate::protocol::{
    ChangedPaths, CommitsResponse, GrepMatch, Mode, PullRequestsResponse, ReviewResponse, Scope, ScopesResponse, Submission,
};
use crate::tailnet::{self, Account};
use crate::{forge, github, history, protocol};

/// One file of the page as a release build embeds it: compressed where Vite left
/// compressed copies (build.rs), else as it is.
struct Asset {
    name: &'static str,
    raw: Option<&'static [u8]>,
    br: Option<&'static [u8]>,
    gz: Option<&'static [u8]>,
}

/// Sorted by name. Empty in a development build, which reads the page from disk.
static PAGE: &[Asset] = include!(concat!(env!("OUT_DIR"), "/page.rs"));

fn embedded(name: &str) -> Option<&'static Asset> {
    PAGE.binary_search_by(|asset| asset.name.cmp(name)).ok().map(|at| &PAGE[at])
}

/// How long after its tab closed a review ends: no time for the reader, enough
/// for messages that pass each other.
const CLOSE_GRACE: Duration = Duration::from_millis(500);
/// The same with comments unsent, so a tab reopened at once still has its review.
const UNSENT_GRACE: Duration = Duration::from_secs(8);
/// How long a page may take from being asked for to connecting. A page that
/// leaves while another is coming was reloaded, not closed.
const LOAD_GRACE: Duration = Duration::from_secs(60);
/// A page that vanished without a word (a sleeping laptop, a suspended tab, a
/// crash) is waited for, and its harness ends the review with the session. This
/// is for a review whose harness died too.
const SILENT_GRACE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A page opened this recently is still on its way and not opened again.
const OPENING: Duration = Duration::from_secs(10);
/// Browsers keep a cookie per host, whatever the port: each review names its
/// own by its port, so two open at once on one device keep theirs.
const COOKIE: &str = "yin_session";
/// How often an open page's repository is checked for changes.
const WATCH_EVERY: Duration = Duration::from_secs(3);
/// How many times as long as a look at a large repository took passes before the next one, while
/// the system says nothing in it changed.
const REST: u32 = 100;

/// The tests of a development build don't sit through the waits. A release
/// build keeps them, and its tests do.
fn paced(wait: Duration) -> Duration {
    let hurry = cfg!(debug_assertions) && std::env::var_os("YIN_TEST_HURRY").is_some();
    if hurry { wait / 10 } else { wait }
}

pub enum Outcome {
    Submitted(Submission),
    Closed,
    /// Nobody opened the page in time.
    Unopened,
}

/// The account whose devices alone may open the link, and the `tailscale`
/// command that names a device's account.
pub struct Owner {
    pub account: u64,
    pub cli: PathBuf,
}

/// The page's second address, on the machine's tailnet.
pub struct Tailnet {
    pub ip: Ipv4Addr,
    /// Host names the page answers to there, without the port.
    pub hosts: Vec<String>,
    /// In the link, which trades it for a pass: this review's alone.
    pub secret: String,
    /// None on a machine without a person's account, a tagged server.
    pub owner: Option<Owner>,
}

/// The listener a request came in on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Loopback,
    Tailnet,
}

pub struct Options {
    pub root: PathBuf,
    pub scope: Scope,
    /// The port to listen on; 0 picks one.
    pub port: u16,
    pub tailnet: Option<Tailnet>,
    /// Serve the page from this folder instead of the copy built in.
    pub dev: Option<PathBuf>,
    /// How long to wait for the page to be opened at all; None waits forever.
    pub unopened: Option<Duration>,
    /// Whether this review opens the browser itself, and so may again.
    pub opens: bool,
    /// Whether large answers over loopback are compressed: the browser may be
    /// behind a forwarded port. Over loopback alone, compressing takes longer
    /// than sending. Answers over the tailnet always are.
    pub compress: bool,
}

/// The review's pages (presence.rs), and the one timer on when it ends without them.
#[derive(Default)]
struct Live {
    presence: Presence,
    timer: Option<JoinHandle<()>>,
    /// Counts the timers set: one that woke as another replaced it (too late to be aborted)
    /// finds it is not the newest, and does nothing.
    armed: u64,
}

/// The waits, as fast as this build's tests take them.
fn graces() -> Graces {
    Graces { close: CLOSE_GRACE, unsent: paced(UNSENT_GRACE), load: paced(LOAD_GRACE), silent: SILENT_GRACE }
}

struct App {
    options: Options,
    /// Host headers answered on loopback and on the tailnet, with the port.
    loopback_hosts: Vec<String>,
    tailnet_hosts: Vec<String>,
    /// Names this run to its page, which keeps the comments until they are sent.
    session: String,
    /// The cookie a device gets for the link, and its name.
    pass: String,
    cookie: String,
    /// The addresses that got it, from which alone it works.
    holders: Mutex<HashSet<IpAddr>>,
    /// Each review read, by scope.
    reviews: Mutex<HashMap<String, Arc<Loaded>>>,
    /// Counts reviews read, so what was made for an older read of a scope is never taken for a newer one.
    reads: std::sync::atomic::AtomicU64,
    /// The files each review leaves alone, by path, with their blobs; read once it is asked for.
    unchanged: Mutex<HashMap<String, Arc<Catalog>>>,
    live: Mutex<Live>,
    started: Instant,
    outcome: Mutex<Option<oneshot::Sender<Outcome>>>,
    gzip: Mutex<HashMap<String, Bytes>>,
    /// Bumped when the repository changes, so open pages can offer a refresh: the repository's
    /// version, of this run.
    changes: tokio::sync::watch::Sender<u64>,
    /// What the repository was when last looked at, by the watch or by a read; held while it is
    /// looked at again, so two looks never cross.
    fingerprint: tokio::sync::Mutex<Option<Arc<git::Fingerprint>>>,
    /// When that look began, and how long it took.
    looked: Mutex<Option<(Instant, Duration)>>,
    /// What the system tells of the repository's changes, once it was asked to.
    heard: tokio::sync::OnceCell<Heard>,
    /// The review read as Yin started, until the page asks for one.
    early: Mutex<Option<Early>>,
    /// The index of HEAD's history that searches read, once one has asked.
    history: Mutex<Vec<history::Shared>>,
    /// `owner/name` on GitHub, once found.
    repository: Mutex<Option<String>>,
    /// The page of pull requests after the last one sent, asked for ahead: by its search and cursor.
    next_pulls: Mutex<Option<NextPulls>>,
    /// Each page's newest save of the settings written, held while one is written: saves are
    /// written one at a time, and one older than what its page saved already is not.
    saves: tokio::sync::Mutex<HashMap<String, u64>>,
}

type PullsPage = Result<(protocol::Forge, Vec<protocol::PullRequest>, Option<String>), String>;
type NextPulls = ((String, Option<String>), tokio::sync::watch::Receiver<Option<PullsPage>>);

pub struct Session {
    /// One port for both addresses, so a link to either names the other.
    pub port: u16,
    pub outcome: oneshot::Receiver<Outcome>,
}

/// An XDG folder, when it is set to an absolute path. A relative one is ignored, as the spec says:
/// it would name a folder wherever Yin runs, such as the repository under review.
fn xdg(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute())
}

/// Where the reviewer's settings live, shared by every review on this machine.
pub fn settings_path() -> PathBuf {
    xdg("XDG_CONFIG_HOME").unwrap_or_else(|| crate::install::home_dir().join(".config")).join("yin/settings.json")
}

/// The saved settings as a JSON object, or an empty one.
fn read_settings() -> serde_json::Value {
    std::fs::read(settings_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}))
}

/// Puts the settings into the page itself, so its first paint already uses them.
fn with_settings(html: &[u8], page: &str) -> Vec<u8> {
    let settings = read_settings().to_string().replace('<', "\\u003c");
    let script = format!("<meta name=\"yin-page\" content=\"{page}\"><script>window.__YIN_SETTINGS__={settings}</script></head>");
    String::from_utf8_lossy(html).replacen("</head>", &script, 1).into_bytes()
}

pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME").unwrap_or_else(|| crate::install::home_dir().join(".local/state")).join("yin")
}

/// The first port free on both addresses, from the range the user's previews
/// use when none is asked for.
async fn listen(port: u16, tailnet: Option<Ipv4Addr>) -> Result<(Vec<(Side, tokio::net::TcpListener)>, u16), String> {
    use tokio::net::TcpListener;
    let loopback = Ipv4Addr::LOCALHOST;
    let Some(ip) = tailnet else {
        let listener =
            TcpListener::bind((loopback, port)).await.map_err(|error| format!("Could not listen on port {port}: {error}"))?;
        let port = listener.local_addr().map_err(|error| error.to_string())?.port();
        return Ok((vec![(Side::Loopback, listener)], port));
    };
    let tries: Vec<u16> = if port == 0 { (8766..=8799).chain([0; 8]).collect() } else { vec![port] };
    for port in tries {
        let Ok(outer) = TcpListener::bind((ip, port)).await else { continue };
        let port = outer.local_addr().map_err(|error| error.to_string())?.port();
        if let Ok(inner) = TcpListener::bind((loopback, port)).await {
            return Ok((vec![(Side::Loopback, inner), (Side::Tailnet, outer)], port));
        }
    }
    Err(if port == 0 { "Could not find a free port.".into() } else { format!("Could not listen on port {port}.") })
}

pub async fn start(options: Options) -> Result<Session, String> {
    let (listeners, port) = listen(options.port, options.tailnet.as_ref().map(|tailnet| tailnet.ip)).await?;
    let with_port = |hosts: &[String]| hosts.iter().map(|host| format!("{host}:{port}")).collect::<Vec<_>>();
    let loopback_hosts = with_port(&["127.0.0.1".into(), "localhost".into()]);
    let tailnet_hosts = options.tailnet.as_ref().map(|tailnet| with_port(&tailnet.hosts)).unwrap_or_default();

    let (app, receiver) = new_app(options, loopback_hosts, tailnet_hosts, port);
    read_early(&app);
    tokio::spawn(watch_repository(app.clone()));
    if let Some(grace) = app.options.unopened {
        see(&app, Seen::Started(grace));
    }
    let router = Router::new().fallback(handle).with_state(app.clone());
    for (side, listener) in listeners {
        let service = router.clone().layer(Extension(side)).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, service).await;
        });
    }
    Ok(Session { port, outcome: receiver })
}

fn new_app(
    options: Options,
    loopback_hosts: Vec<String>,
    tailnet_hosts: Vec<String>,
    port: u16,
) -> (Arc<App>, oneshot::Receiver<Outcome>) {
    let (sender, receiver) = oneshot::channel();
    let app = Arc::new(App {
        options,
        loopback_hosts,
        tailnet_hosts,
        session: crate::random_token(24),
        pass: crate::random_token(24),
        cookie: format!("{COOKIE}_{port}"),
        holders: Mutex::default(),
        reviews: Mutex::new(HashMap::new()),
        reads: std::sync::atomic::AtomicU64::new(0),
        unchanged: Mutex::new(HashMap::new()),
        live: Mutex::default(),
        started: Instant::now(),
        outcome: Mutex::new(Some(sender)),
        gzip: Mutex::new(HashMap::new()),
        changes: tokio::sync::watch::channel(0).0,
        fingerprint: tokio::sync::Mutex::default(),
        looked: Mutex::default(),
        heard: Default::default(),
        early: Mutex::default(),
        history: Mutex::default(),
        repository: Mutex::default(),
        next_pulls: Mutex::default(),
        saves: tokio::sync::Mutex::default(),
    });
    (app, receiver)
}

/// Checks the repository while a page is open and tells it when anything moved. A look through a
/// large one takes a while: once one has, the next waits until the system says something changed
/// (changes.rs), or for a while in case it missed it.
async fn watch_repository(app: Arc<App>) {
    loop {
        tokio::time::sleep(paced(WATCH_EVERY)).await;
        // Known before the first look here: the review on screen was read with one.
        let looked = *app.looked.lock().unwrap();
        if let Some((began, took)) = looked
            && took * REST > WATCH_EVERY
        {
            let heard = heard(&app).await;
            // What changed between a look and the system being asked is found by another look.
            if let Some(changes) = heard.changes.filter(|_| began > heard.since) {
                rest_until(&app, changes, began + took * (REST + 1)).await;
            }
        }
        if app.live.lock().unwrap().presence.connected() {
            look(&app, &Moment::new(&app.options.root)).await;
        }
    }
}

/// The system's word of what changes in the repository, where it gives it.
struct Heard {
    /// Nothing that changed from here on goes unheard.
    since: Instant,
    changes: Option<&'static tokio::sync::Notify>,
}

/// Asks the system to tell of changes, once.
async fn heard(app: &App) -> &Heard {
    let ask = || async {
        let folders = git::folders(&app.options.root).await;
        // Another program answers: off the server's one thread.
        let changes = tokio::task::spawn_blocking(move || crate::changes::heard(&folders)).await;
        Heard { since: Instant::now(), changes: changes.ok().flatten() }
    };
    app.heard.get_or_init(ask).await
}

/// Waits while a page is open and nothing is heard to change, no longer than `until`. The files
/// that had changed are checked as often as ever: one being written to, and not closed, is not heard.
async fn rest_until(app: &App, heard: &tokio::sync::Notify, until: Instant) {
    while Instant::now() < until && app.live.lock().unwrap().presence.connected() {
        let last = app.fingerprint.lock().await.clone();
        let root = app.options.root.clone();
        let stands = tokio::task::spawn_blocking(move || last.is_some_and(|last| last.stands(&root))).await;
        if !stands.unwrap_or(false) || tokio::time::timeout(paced(WATCH_EVERY), heard.notified()).await.is_ok() {
            return;
        }
    }
}

/// Looks at the repository, and tells `moment` what it saw: its version, a newer one if it moved
/// since it was last looked at.
async fn look(app: &App, moment: &Moment) -> u64 {
    let mut last = app.fingerprint.lock().await;
    let began = Instant::now();
    let (now, status) = git::look(&app.options.root).await;
    *app.looked.lock().unwrap() = Some((began, began.elapsed()));
    if last.as_ref().is_some_and(|last| **last != now) {
        app.changes.send_modify(|version| *version += 1);
    }
    *last = Some(Arc::new(now));
    if let Some(status) = status {
        moment.saw(status);
    }
    *app.changes.borrow()
}

/// Ends the review; false when it had already ended.
fn settle(app: &App, outcome: Outcome) -> bool {
    app.outcome.lock().unwrap().take().is_some_and(|sender| sender.send(outcome).is_ok())
}

/// An answer of the API: never cached, never sniffed for another type, and never loaded by
/// another site's page (a `<script>` of a file's text, say).
fn api_response(status: StatusCode, content_type: &'static str) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    response
}

/// How hard an answer is compressed while the page waits for it: more than the least, which takes
/// half as long and leaves code a third larger; the levels after take longer than they save.
const QUICK: u32 = 3;

const JSON: &str = "application/json; charset=utf-8";

fn json<T: Serialize>(status: StatusCode, value: &T) -> Response {
    let mut response = api_response(status, JSON);
    *response.body_mut() = Body::from(serde_json::to_vec(value).unwrap_or_default());
    response
}

/// JSON that may be large, compressed as `compressed` says.
fn json_bytes<T: Serialize>(compress: bool, headers: &HeaderMap, value: &T) -> Response {
    compressed(compress, headers, api_response(StatusCode::OK, JSON), serde_json::to_vec(value).unwrap_or_default())
}

/// The same answer written as it is sent, by a thread of its own: a large review's JSON is never
/// held whole beside its patch, and is compressed while what came before it crosses the network.
fn json_stream<T: Serialize + Send + 'static>(compress: bool, headers: &HeaderMap, value: T) -> Response {
    let mut response = api_response(StatusCode::OK, JSON);
    let gzip = compress && accepts(headers, "gzip");
    if gzip {
        says_gzip(&mut response);
    }
    let (sender, mut pieces) = tokio::sync::mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let mut out = std::io::BufWriter::with_capacity(64 * 1024, Pieces(sender));
        // It fails only once the page has gone.
        let _ = if gzip {
            let mut encoder = flate2::write::GzEncoder::new(out, flate2::Compression::new(QUICK));
            serde_json::to_writer(&mut encoder, &value).map_err(Into::into).and_then(|()| encoder.finish()?.flush())
        } else {
            serde_json::to_writer(&mut out, &value).map_err(Into::into).and_then(|()| out.flush())
        };
    });
    *response.body_mut() = Body::from_stream(futures_util::stream::poll_fn(move |context| pieces.poll_recv(context)));
    response
}

/// Sends what is written to it as the pieces of a body, waiting while the page is behind.
struct Pieces(tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>);

impl Write for Pieces {
    fn write(&mut self, piece: &[u8]) -> std::io::Result<usize> {
        let piece = &piece[..piece.len().min(256 * 1024)];
        let sent = self.0.blocking_send(Ok(Bytes::copy_from_slice(piece)));
        sent.map(|()| piece.len()).map_err(|_| std::io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    json(status, &serde_json::json!({ "error": message }))
}

/// Whether the browser takes `coding`, and has not turned it down with q=0.
fn accepts(headers: &HeaderMap, coding: &str) -> bool {
    headers.get(header::ACCEPT_ENCODING).and_then(|value| value.to_str().ok()).is_some_and(|value| {
        value.split(',').any(|part| {
            let mut parts = part.split(';');
            parts.next().is_some_and(|name| name.trim().eq_ignore_ascii_case(coding))
                && !parts.any(|param| param.trim().strip_prefix("q=").and_then(|q| q.trim().parse::<f32>().ok()) == Some(0.0))
        })
    })
}

fn gzip(bytes: &[u8], level: u32) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(level));
    let _ = encoder.write_all(bytes);
    encoder.finish().unwrap_or_default()
}

/// Compresses a large JSON or text answer when it may cross a network and the
/// browser accepts gzip.
fn compressed(compress: bool, headers: &HeaderMap, mut response: Response, bytes: Vec<u8>) -> Response {
    if compress && bytes.len() > 8 * 1024 && accepts(headers, "gzip") {
        *response.body_mut() = Body::from(gzip(&bytes, QUICK));
        says_gzip(&mut response);
    } else {
        *response.body_mut() = Body::from(bytes);
    }
    response
}

fn says_gzip(response: &mut Response) {
    response.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    response.headers_mut().insert(header::VARY, HeaderValue::from_static("accept-encoding"));
}

fn cookie_secret<'a>(headers: &'a HeaderMap, cookie: &str) -> Option<&'a str> {
    headers.get(header::COOKIE)?.to_str().ok()?.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == cookie).then_some(value)
    })
}

/// Whether the device at a tailnet address may take the link's secret: any,
/// unless the machine has an owner, whose devices alone may.
async fn may_take(tailnet: &Tailnet, peer: Option<IpAddr>) -> bool {
    match (&tailnet.owner, peer) {
        (None, _) => true,
        (Some(owner), Some(ip)) => tailnet::account(&owner.cli, ip).await == Some(Account::Person(owner.account)),
        (Some(_), None) => false,
    }
}

/// The exact host, the same origin, and JSON for writes.
fn trusted(hosts: &[String], method: &Method, headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    if !hosts.iter().any(|allowed| allowed == host) {
        return false;
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok())
        && origin != format!("http://{host}")
    {
        return false;
    }
    // Another site's page (or another port's: the same site) may load a URL here with no Origin,
    // as a script or an image, or frame the page under a decoy. Only following a link, or typing
    // it, comes from elsewhere: a navigation of the whole tab.
    let fetch = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    if fetch("sec-fetch-site").is_some_and(|site| !matches!(site, "same-origin" | "none"))
        && (fetch("sec-fetch-mode") != Some("navigate") || fetch("sec-fetch-dest").is_some_and(|dest| dest != "document"))
    {
        return false;
    }
    // A write (anything but GET or HEAD, which only read) must be JSON.
    if method != Method::GET && method != Method::HEAD {
        let json = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.split(';').next() == Some("application/json"));
        if !json {
            return false;
        }
    }
    true
}

fn parse_scope(params: &HashMap<String, String>, fallback: &Scope) -> Result<Scope, String> {
    let get = |name: &str| params.get(name).filter(|value| !value.is_empty()).cloned();
    match params.get("scope").map(String::as_str) {
        Some("commits") => {
            let from = get("from").unwrap_or_default();
            let to = get("to").unwrap_or_else(|| from.clone());
            Ok(Scope::Commits { from, to })
        }
        Some("changes") => {
            let from = get("from").unwrap_or_default();
            let to = get("to").unwrap_or_else(|| from.clone());
            Ok(Scope::Changes { from, to, base: get("base") })
        }
        Some("pr") => {
            let number: u64 = get("pr").and_then(|value| value.parse().ok()).filter(|n| *n > 0).ok_or("Unknown pull request.")?;
            Ok(Scope::Pr { number })
        }
        Some(kind) => match Mode::parse(kind) {
            Some(mode) => {
                let fallback_base = match (mode, fallback) {
                    (Mode::All, Scope::All { base }) => base.clone(),
                    _ => None,
                };
                Ok(Scope::view(mode, get("base").or(fallback_base)))
            }
            None => Ok(fallback.clone()),
        },
        None => Ok(fallback.clone()),
    }
}

async fn review(moment: &Moment, scope: &Scope) -> Result<Review, String> {
    let root = moment.root();
    let (label, old, new, (patch, files), forge) = match scope {
        Scope::Pr { number } => {
            let (forge, pr) = forge::read_pull_request(root, *number).await?;
            (forge::label(forge, pr.number, &pr.title), pr.base_sha, pr.head_sha, (pr.patch, pr.files), Some(forge))
        }
        _ => {
            let Some(commits) = git::commits_of(root, scope).await? else { return git::read_review(moment, scope).await };
            if !commits.lacking {
                return git::read_commits(moment, scope, &commits).await;
            }
            // Commits whose contents this partial clone lacks are read from its forge, which has them.
            let read = forge::read_commits(root, &commits.parent, &commits.first, &commits.to).await;
            let read = read.map_err(|why| format!("{} Nor could its forge give them: {why}", commits.lacking_message()))?;
            (commits.label, commits.parent, commits.to, read, None)
        }
    };
    let branch = git::current_branch(moment).await;
    // GitHub's names for each file, taken only when they are one for one with the patch's files;
    // otherwise none are, and its images are not served.
    let in_patch = patch.lines().filter(|line| line.starts_with("diff --git ")).count();
    let side = |path: Option<String>| path.map(|path| git::Side { path, mode: String::new(), oid: String::new() });
    let changes = (files.len() == in_patch)
        .then(|| files.into_iter().map(|(old, new)| git::Change { old: side(old), new: side(new) }).collect());
    Ok(Review {
        repository: git::repository_name(root),
        branch,
        scope: scope.clone(),
        label,
        base: None,
        old: Ref::Commit(old),
        new: Ref::Commit(new),
        patch: git::checked(patch.into())?,
        changes,
        remote: true,
        forge,
    })
}

/// The stack around what is under review: in Jujutsu its line of changes, in Git the branch's
/// commits. Only what the page shows beside the review: where none can be read, the review goes
/// without.
async fn stack(app: &App, moment: &Moment, scope: &Scope) -> Option<protocol::Stack> {
    let base_of = |scope: &Scope| match scope {
        Scope::All { base } | Scope::Uncommitted { base } | Scope::Staged { base } | Scope::Changes { base, .. } => base.clone(),
        Scope::Commits { .. } | Scope::Pr { .. } => None,
    };
    let requested = base_of(scope).or_else(|| base_of(&app.options.scope));
    let base = moment.base(requested.as_deref()).await.ok()?;
    crate::stack::read(moment, scope, base).await.ok()
}

/// A file at a commit of a review read from GitHub: from the repository when it has it, else
/// from GitHub. A partial clone may have the commit but not the file's contents.
async fn read_remote_side(
    root: &Path,
    sha: &str,
    path: &str,
    local: Result<Vec<u8>, String>,
    limit: u64,
) -> Result<Vec<u8>, String> {
    match local {
        // Too large, or no file at that commit, is so on the forge too; anything else may be
        // contents this partial clone lacks.
        Err(message) if message != git::TOO_LARGE && message != git::NOT_FILE => {
            forge::read_remote_bytes(root, sha, path, limit).await
        }
        local => local,
    }
}

/// A page of pull requests. Only a GitHub search names the repository; listing them finds it out
/// meanwhile, for the search to come.
async fn pulls(app: &Arc<App>, query: &str, after: Option<&str>) -> PullsPage {
    let root = &app.options.root;
    if query.is_empty() && forge::of(root).await? == protocol::Forge::Github {
        let warm = app.clone();
        tokio::spawn(async move { repository(&warm).await });
    }
    forge::list(root, async || repository(app).await, query, after).await
}

/// `owner/name` on GitHub, asked of `gh` once.
async fn repository(app: &App) -> Result<String, String> {
    if let Some(name) = app.repository.lock().unwrap().clone() {
        return Ok(name);
    }
    let name = github::repository(&app.options.root).await?;
    *app.repository.lock().unwrap() = Some(name.clone());
    Ok(name)
}

/// `/api/commits`: a page of HEAD's history and the lines of work beside it, or of what a search
/// finds there. The first page pins what they go back from in its cursor (`history::Place`), so
/// the pages after it list the same history.
async fn commits(app: &App, params: &HashMap<String, String>) -> Result<CommitsResponse, String> {
    let root = &app.options.root;
    let mut found = find_commits(app, params).await?;
    let query = params.get("q").map_or("", |query| query.trim());
    if crate::jj::of(root).is_some()
        && params.get("after").is_none_or(String::is_empty)
        && let Some(id) = crate::jj::commit_named(root, query).await
        && !found.commits.iter().any(|commit| commit.sha == id)
    {
        let root = root.clone();
        let named = tokio::task::spawn_blocking(move || history::exact(&root, &id)).await.ok().flatten();
        found.commits.splice(0..0, named);
    }
    // Where that can't be said, they go by their commit ids alone.
    let ids: Vec<String> = found.commits.iter().map(|commit| commit.sha.clone()).collect();
    let mut names = crate::stack::names(root, &ids).await.unwrap_or_default();
    for commit in &mut found.commits {
        let Some(named) = names.remove(&commit.sha) else { continue };
        commit.change = Some(named.change);
        (commit.parents, commit.bookmarks, commit.tags) = (named.parents, named.bookmarks, named.tags);
    }
    Ok(found)
}

async fn find_commits(app: &App, params: &HashMap<String, String>) -> Result<CommitsResponse, String> {
    let root = app.options.root.clone();
    let query = params.get("q").map(|query| query.trim().to_string()).unwrap_or_default();
    let blocking = async |work: Box<dyn FnOnce() -> Result<CommitsResponse, String> + Send>| {
        tokio::task::spawn_blocking(work).await.map_err(|error| error.to_string())?
    };
    let (place, settled) = match params.get("after").filter(|after| !after.is_empty()) {
        Some(after) => (history::Place::read(after).ok_or("Not a page of commits.")?, Vec::new()),
        None => {
            // A Jujutsu workspace's history is its working copy's parent's, which Git can't name.
            let Some(head) = git::head_and_branch(&root, None).await?.commit.filter(|tip| history::is_id(tip)) else {
                return Ok(CommitsResponse::default());
            };
            let base = params.get("base").filter(|base| !base.is_empty()).map(String::as_str);
            let (others, settled) = crate::stack::beside(&root, &head, base).await;
            (history::Place::start(head, others), settled)
        }
    };
    let first = place.at == 0;
    let head = place.head.clone();
    if query.is_empty() {
        let page = {
            let root = root.clone();
            blocking(Box::new(move || {
                let (commits, next) = history::browse(&root, &place)?;
                Ok(CommitsResponse { commits, next: next.map(|next| next.to_string()), settled })
            }))
        };
        let search = async {
            if first {
                history::begin(&app.history, &root, &head).await;
            }
        };
        return tokio::join!(page, search).0;
    }
    // A commit named by its id is all that is wanted: found at once, without reading the history.
    if first {
        let (root, query) = (root.clone(), query.clone());
        let exact = tokio::task::spawn_blocking(move || history::exact(&root, &query)).await.ok().flatten();
        if let Some(exact) = exact {
            return Ok(CommitsResponse { commits: vec![exact], settled, ..CommitsResponse::default() });
        }
    }
    let index = history::index(&app.history, &root, &head).await?;
    blocking(Box::new(move || {
        let (commits, next) = index.beside(&root, &head, &place.others)?.search(&query, place.at);
        let next = next.map(|at| place.moved(at).to_string());
        Ok(CommitsResponse { commits, next, settled })
    }))
    .await
}

/// What a read of a review keeps for the files the page opens after it, without the diff
/// itself: its sides, the paths its diff has text for, every path it touches, and which read
/// it was.
struct Loaded {
    old: Ref,
    new: Ref,
    files: HashSet<String>,
    changed: HashSet<String>,
    /// Each changed file's sides, as Git recorded them with the patch; none for a pull request.
    changes: Option<Vec<git::Change>>,
    /// Read from GitHub: its files are read from GitHub when the repository lacks them.
    remote: bool,
    /// Names the patch, so a read that finds the same keeps the same number.
    digest: [u8; 32],
    read: u64,
}

/// What one read of a review lets the page open beyond its diff: the files it leaves alone,
/// by path with their blobs and the tree they are read from, and its changed files as they
/// are now, all from the same read.
struct Catalog {
    read: u64,
    tree: String,
    files: HashMap<String, String>,
    new: Ref,
    changed: Vec<String>,
    /// Whether every file the tree has is here; a partial clone may lack some, which a search of
    /// the tree would wait on.
    complete: bool,
}

/// The files a review leaves alone, which the page may open for context.
async fn unchanged(app: &App, key: &str) -> Result<Arc<Catalog>, String> {
    let Some(review) = app.reviews.lock().unwrap().get(key).cloned() else {
        return Err("Unknown review.".into());
    };
    // Commits are read as reviewed. A working tree or index is not a tree to read, but
    // what it leaves alone is as its base has it.
    let ((Ref::Commit(tree), _) | (_, Ref::Commit(tree))) = (&review.new, &review.old) else {
        return Err("Unknown review.".into());
    };
    let (tree, read) = (tree.clone(), review.read);
    if let Some(catalog) = app.unchanged.lock().unwrap().get(key).filter(|catalog| catalog.read == read) {
        return Ok(catalog.clone());
    }
    let root = &app.options.root;
    if !git::is_empty_tree(&tree) && !git::has_commit(root, &tree).await {
        return Err("Fetch this pull request to open the files it leaves alone.".into());
    }
    // A partial clone may lack some of them: those it has can be opened.
    let (files, complete) = git::unchanged_files(root, &tree, &review.changed).await?;
    // A path with U+FFFD in it may name another file than the diff's: it is not searched.
    let mut changed: Vec<String> = review.changed.iter().filter(|path| !path.contains('\u{FFFD}')).cloned().collect();
    changed.sort();
    let catalog = Arc::new(Catalog { read, tree, files, new: review.new.clone(), changed, complete });
    // Kept only while it is still the scope's latest read; a newer one makes its own.
    let latest = app.reviews.lock().unwrap().get(key).is_some_and(|now| now.read == read);
    if latest {
        app.unchanged.lock().unwrap().insert(key.to_string(), catalog.clone());
    }
    Ok(catalog)
}

fn text(compress: bool, headers: &HeaderMap, text: String) -> Response {
    compressed(compress, headers, api_response(StatusCode::OK, "text/plain; charset=utf-8"), text.into_bytes())
}

/// Tells the review's pages what was seen, and keeps its timer on when it ends without them.
fn see(app: &Arc<App>, seen: Seen) {
    let mut live = app.live.lock().unwrap();
    live.presence.see(seen, Instant::now(), &graces());
    arm(app, &mut live);
}

/// One timer, on the ending there is now, if any. When it comes, the review ends, or waits on.
fn arm(app: &Arc<App>, live: &mut Live) {
    if let Some(timer) = live.timer.take() {
        timer.abort();
    }
    live.armed += 1;
    let Some(ending) = live.presence.ending() else { return };
    let (app, armed) = (app.clone(), live.armed);
    live.timer = Some(tokio::spawn(async move {
        tokio::time::sleep_until(ending.at.into()).await;
        let mut live = app.live.lock().unwrap();
        if live.armed != armed {
            return; // Replaced while it waited for the lock: the newer one is the timer.
        }
        live.timer = None; // This one, which is ending.
        match live.presence.due(Instant::now(), &graces()) {
            Some(ends) => {
                drop(live);
                settle(
                    &app,
                    match ends {
                        Ends::Closed => Outcome::Closed,
                        Ends::Unopened => Outcome::Unopened,
                    },
                );
            }
            None => arm(&app, &mut live),
        }
    }));
}

/// Counts an open page while its event stream lives.
struct Connection(Arc<App>, String);

impl Drop for Connection {
    fn drop(&mut self) {
        see(&self.0, Seen::Disconnected(&self.1));
    }
}

fn live_stream(app: Arc<App>, page: String) -> Response {
    see(&app, Seen::Connected(&page));
    let changes = app.changes.subscribe();
    // Which run this is: a page drawn by an earlier one on this port must read its review again.
    let session = app.session.clone();
    let guard = Connection(app, page);
    // Then the repository's version, now and as it moves: one a page missed while away is not lost.
    let first = futures_util::stream::iter([
        Event::default().retry(Duration::from_secs(1)).event("session").data(session),
        Event::default().event("changed").data(changes.borrow().to_string()),
    ]);
    let changed = futures_util::stream::unfold(changes, |mut changes| async move {
        changes.changed().await.ok()?;
        let version = *changes.borrow_and_update();
        Some((Event::default().event("changed").data(version.to_string()), changes))
    });
    let stream = first.chain(changed).chain(futures_util::stream::pending()).map(move |event| {
        let _keep = &guard;
        Ok::<_, std::convert::Infallible>(event)
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))).into_response()
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("svg") => "image/svg+xml; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("wasm") => "application/wasm",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// The images the page previews, which every browser draws itself. `web/media.ts` has the same list.
fn image_type(path: &str) -> Option<&'static str> {
    let (_, ext) = path.rsplit_once('.')?;
    Some(match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

/// `/api/media`: one side of a changed image, as it is. Only a side the diff gives the file is
/// read, from the read of the review the page drew (`read`): a later one may differ. A local
/// review's side is read as Git recorded it (git::read_change); a pull request's by its path at
/// its commit. An SVG opened on its own runs nothing and loads nothing (the CSP), and the page
/// draws it only in an `<img>`, which never does. HEAD answers the same without the bytes, so the
/// page can say why an image did not draw.
async fn media(app: &App, params: &HashMap<String, String>, headers: &HeaderMap, compress: bool) -> Response {
    let unknown = || error(StatusCode::NOT_FOUND, "Unknown file.");
    let key = params.get("key").map(String::as_str).unwrap_or_default();
    let path = params.get("path").map(String::as_str).unwrap_or_default();
    let Some(kind) = image_type(path) else { return unknown() };
    let Some(current) = app.reviews.lock().unwrap().get(key).cloned() else { return unknown() };
    if params.get("read").and_then(|read| read.parse::<u64>().ok()) != Some(current.read) {
        return error(StatusCode::CONFLICT, "The review was read again since. Refresh to see it.");
    }
    let old = match params.get("side").map(String::as_str) {
        Some("old") => true,
        Some("new") => false,
        _ => return unknown(),
    };
    let reference = if old { &current.old } else { &current.new };
    let root = &app.options.root;
    // Only a side Git (or, for a pull request, GitHub) recorded for the change is read.
    let Some(changes) = &current.changes else { return unknown() };
    let side = changes.iter().filter_map(|change| if old { change.old.as_ref() } else { change.new.as_ref() });
    let Some(side) = side.into_iter().find(|side| side.path == path) else { return unknown() };
    let read = match (current.remote, reference) {
        // A side read from GitHub, by its path at its commit: here if the repository has it.
        (true, Ref::Commit(sha)) => {
            // A path at a commit is the same for good: one the browser has is not downloaded again.
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(format!("{sha}\0{path}").as_bytes());
            let tag: String = digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
            if has_tag(headers, &tag) {
                return not_modified(&tag);
            }
            let local = git::read_at_commit(root, sha, path, git::MEDIA_LIMIT).await;
            read_remote_side(root, sha, path, local, git::MEDIA_LIMIT).await.map(|bytes| (bytes, tag))
        }
        _ => {
            // A side read by its id is the same for good: one the browser has needs no reading.
            if !matches!(reference, Ref::Worktree) && has_tag(headers, &side.oid) {
                return not_modified(&side.oid);
            }
            git::read_change(root, reference, side, git::MEDIA_LIMIT).await.map(|bytes| (bytes, side.oid.clone()))
        }
    };
    let (bytes, tag) = match read {
        Ok(read) => read,
        Err(message) if message == git::TOO_LARGE => return error(StatusCode::PAYLOAD_TOO_LARGE, &message),
        Err(message) if message == git::CHANGED => {
            return error(StatusCode::CONFLICT, "This file changed since the review was read. Refresh to see it.");
        }
        Err(_) => return unknown(),
    };
    // The URL stays while a working tree file changes, so the browser asks each time, and is told
    // when it already has it.
    if has_tag(headers, &tag) {
        return not_modified(&tag);
    }
    let mut response = not_modified(&tag);
    *response.status_mut() = StatusCode::OK;
    let out = response.headers_mut();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    out.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    out.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; img-src data:; style-src 'unsafe-inline'; sandbox"),
    );
    out.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    // Only an SVG is text; the rest are compressed already.
    if kind == "image/svg+xml" {
        out.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
    compressed(compress && kind == "image/svg+xml", headers, response, bytes)
}

/// Whether the browser already has what `tag` names.
fn has_tag(headers: &HeaderMap, tag: &str) -> bool {
    let tag = format!("\"{tag}\"");
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(',').any(|given| given.trim().trim_start_matches("W/") == tag))
}

/// 304, named by `tag`, which the browser asks again for each time.
fn not_modified(tag: &str) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NOT_MODIFIED;
    let out = response.headers_mut();
    out.insert(header::ETAG, HeaderValue::from_str(&format!("\"{tag}\"")).unwrap());
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    response
}

fn compressible(path: &str) -> bool {
    [".js", ".css", ".html", ".svg", ".json", ".wasm"].iter().any(|ext| path.ends_with(ext))
}

/// A file of the page: from disk in development, else as built in.
enum Source {
    Disk(std::borrow::Cow<'static, [u8]>),
    Embedded(&'static Asset),
}

async fn source(app: &App, name: &str) -> Option<Source> {
    let dir = match &app.options.dev {
        Some(dir) => Some(dir.as_path()),
        None if PAGE.is_empty() => Some(Path::new(env!("YIN_WEB_DIST"))),
        None => None,
    };
    match dir {
        Some(dir) if git::safe_path(name) => {
            // Nothing outside the folder, through a link in it either.
            let (Ok(dir), Ok(file)) = (tokio::fs::canonicalize(dir).await, tokio::fs::canonicalize(dir.join(name)).await) else {
                return None;
            };
            if !file.starts_with(&dir) {
                return None;
            }
            tokio::fs::read(file).await.ok().map(|bytes| Source::Disk(bytes.into()))
        }
        Some(_) => None,
        None => embedded(name).map(Source::Embedded),
    }
}

async fn asset(app: &Arc<App>, headers: &HeaderMap, path: &str, method: &Method) -> Response {
    let path = if path == "/" { "/index.html" } else { path };
    let name = path.trim_start_matches('/');
    // Only page routes fall back to the page; a missing asset is a 404, never
    // HTML cached forever under the asset's name.
    let (path, found) = match source(app, name).await {
        Some(found) => (path, found),
        None if Path::new(name).extension().is_none() => match source(app, "index.html").await {
            Some(found) => ("/index.html", found),
            None => return (StatusCode::NOT_FOUND, "Not found").into_response(),
        },
        None => return (StatusCode::NOT_FOUND, "Not found").into_response(),
    };
    let immutable = path.starts_with("/a/");
    let mut response = Response::new(Body::empty());
    let out = response.headers_mut();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(path)));
    out.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // No other page may frame this one, where a click it lures could press Finish.
    out.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("frame-ancestors 'none'"));
    out.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if immutable { "public, max-age=31536000, immutable" } else { "no-cache" }),
    );
    if compressible(path) {
        out.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
    let bytes: std::borrow::Cow<'static, [u8]> = match found {
        Source::Embedded(asset) => {
            if let Some(br) = asset.br.filter(|_| accepts(headers, "br")) {
                out.insert(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
                *response.body_mut() = Body::from(br);
                return response;
            }
            if let Some(gz) = asset.gz {
                if accepts(headers, "gzip") {
                    out.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                    *response.body_mut() = Body::from(gz);
                    return response;
                }
                // A browser that takes neither, if there is one.
                let mut raw = Vec::new();
                let _ = std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(gz), &mut raw);
                *response.body_mut() = Body::from(raw);
                return response;
            }
            asset.raw.unwrap_or_default().into()
        }
        Source::Disk(bytes) => bytes,
    };
    let bytes: std::borrow::Cow<'static, [u8]> = if path == "/index.html" {
        // A page on its way; only a GET brings one.
        let page = if method == Method::GET {
            app.live.lock().unwrap().presence.asked(&app.session, Instant::now(), &graces())
        } else {
            String::new()
        };
        with_settings(&bytes, &page).into()
    } else {
        bytes
    };
    if compressible(path) && bytes.len() > 1024 && accepts(headers, "gzip") {
        let cached = immutable && app.options.dev.is_none();
        let packed = match cached.then(|| app.gzip.lock().unwrap().get(path).cloned()).flatten() {
            Some(packed) => packed,
            None => {
                let packed = Bytes::from(gzip(&bytes, 6));
                if cached {
                    app.gzip.lock().unwrap().insert(path.to_string(), packed.clone());
                }
                packed
            }
        };
        out.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        *response.body_mut() = Body::from(packed);
    } else {
        *response.body_mut() = Body::from(bytes);
    }
    response
}

async fn handle(State(app): State<Arc<App>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_string();
    let params: HashMap<String, String> = Query::try_from_uri(&parts.uri).map(|Query(q)| q).unwrap_or_default();
    let headers = parts.headers;
    let method = parts.method;
    let via = parts.extensions.get::<Side>().copied().unwrap_or(Side::Tailnet);
    let hosts = if via == Side::Tailnet { &app.tailnet_hosts } else { &app.loopback_hosts };
    let compress = via == Side::Tailnet || app.options.compress;
    let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|ConnectInfo(addr)| addr.ip());

    // The link carries the secret once; it then lives in a cookie. While the
    // page is on a tailnet, loopback takes the link too: a shared machine's
    // other users reach loopback as well.
    if let Some(tailnet) = &app.options.tailnet
        && let Some(peer) = peer
        && params.get("t") == Some(&tailnet.secret)
        && method == Method::GET
    {
        // The exact host and, when it says, the same origin, as for any request.
        let host_ok = trusted(hosts, &method, &headers);
        if host_ok && via == Side::Tailnet && !may_take(tailnet, Some(peer)).await {
            let why = "This review opens only on devices signed in to the Tailscale account that started it.";
            return (StatusCode::FORBIDDEN, why).into_response();
        }
        if host_ok {
            app.holders.lock().unwrap().insert(peer);
            // Lax, not Strict: a link followed from another site's page must
            // still bring it to `/`. Writes need JSON and the same origin anyway.
            let pass = &app.pass;
            let mut response = (StatusCode::SEE_OTHER, "").into_response();
            response.headers_mut().insert(header::LOCATION, HeaderValue::from_static("/"));
            response.headers_mut().insert(
                header::SET_COOKIE,
                HeaderValue::from_str(&format!("{}={pass}; HttpOnly; SameSite=Lax; Path=/", app.cookie)).unwrap(),
            );
            return response;
        }
    }
    // The pass works only from where it was handed over. Whether to open the
    // page again tells nothing, and `yin hook reopen` has no cookie.
    let passed = match &app.options.tailnet {
        None => via == Side::Loopback,
        Some(_) if via == Side::Loopback && method == Method::GET && path == "/api/reopen" => true,
        Some(_) => {
            cookie_secret(&headers, &app.cookie) == Some(app.pass.as_str())
                && peer.is_some_and(|peer| app.holders.lock().unwrap().contains(&peer))
        }
    };
    if !passed || !trusted(hosts, &method, &headers) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let body = || async { axum::body::to_bytes(body, 32 * 1024 * 1024).await.unwrap_or_else(|_| Bytes::new()) };

    let page = params.get("page").cloned().unwrap_or_default();

    match (method.clone(), path.as_str()) {
        (Method::GET, "/api/review") => match read_review(&app, &params).await {
            Ok(response) => json_stream(compress, &headers, response),
            Err(message) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
        },
        (Method::GET, "/api/scopes") => scopes(&app, &params).await,
        (Method::GET, "/api/commits") => match commits(&app, &params).await {
            Ok(page) => json_bytes(compress, &headers, &page),
            Err(message) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
        },
        (Method::GET, "/api/changes") => match crate::jj::log(&app.options.root).await {
            Ok(changes) => json_bytes(compress, &headers, &changes),
            Err(message) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
        },
        (Method::GET, "/api/prs") => pull_requests(&app, &params).await,
        (Method::GET, "/api/file") => file(&app, &params, &headers, compress).await,
        (Method::GET | Method::HEAD, "/api/media") => media(&app, &params, &headers, compress).await,
        (Method::GET, "/api/unchanged") => match unchanged(&app, params.get("key").map_or("", String::as_str)).await {
            Ok(catalog) => {
                let mut paths: Vec<&String> = catalog.files.keys().collect();
                paths.sort();
                json_bytes(compress, &headers, &paths)
            }
            Err(message) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
        },
        (Method::GET, "/api/grep") => match grep(&app, &params).await {
            Ok(matches) => json_bytes(compress, &headers, &matches),
            Err(message) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
        },
        (Method::GET, "/api/unchanged/file") => {
            let key = params.get("key").map_or("", String::as_str);
            let path = params.get("path").map_or("", String::as_str);
            let blob = unchanged(&app, key).await.ok().and_then(|catalog| catalog.files.get(path).cloned());
            let Some(blob) = blob else {
                return error(StatusCode::NOT_FOUND, "Unknown file.");
            };
            match git::read_text(&app.options.root, &blob).await {
                Ok(contents) => text(compress, &headers, contents),
                Err(message) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
            }
        }
        (Method::POST, "/api/submit") => {
            let Ok(submission) = serde_json::from_slice::<Submission>(&body().await) else {
                return error(StatusCode::BAD_REQUEST, "Not a review.");
            };
            // Written on a page another run drew, on this port before: its comments are about that review.
            if submission.session.as_ref().is_some_and(|session| *session != app.session) {
                return error(StatusCode::CONFLICT, "These comments are about another review.");
            }
            if settle(&app, Outcome::Submitted(submission)) {
                ok()
            } else {
                error(StatusCode::CONFLICT, "This review has already ended.")
            }
        }
        (Method::GET, "/api/settings") => json(StatusCode::OK, &read_settings()),
        (Method::PUT, "/api/settings") => {
            let save = params.get("save").and_then(|save| save.parse().ok());
            save_settings(&app, &page, save, &body().await).await
        }
        (Method::POST, "/api/leave") => {
            see(&app, Seen::Left { page: &page, unsent: params.contains_key("unsent") });
            ok()
        }
        (Method::GET, "/api/live") => live_stream(app.clone(), page),
        (Method::GET, "/api/reopen") => {
            let live = app.live.lock().unwrap();
            let presence = &live.presence;
            let lost =
                !presence.connected() && !presence.expected(Instant::now(), &graces()) && app.started.elapsed() > paced(OPENING);
            json(StatusCode::OK, &serde_json::json!({ "reopen": app.options.opens && lost }))
        }
        (Method::GET | Method::HEAD, _) => asset(&app, &headers, &path, &method).await,
        _ => (StatusCode::METHOD_NOT_ALLOWED, "Method not allowed").into_response(),
    }
}

fn ok() -> Response {
    json(StatusCode::OK, &serde_json::json!({ "ok": true }))
}

/// A review read ahead of the page, while its browser still opens.
struct Early {
    /// How the repository stood before it was read.
    before: oneshot::Receiver<Standing>,
    read: tokio::task::JoinHandle<Result<ReviewResponse, String>>,
}

impl Drop for Early {
    fn drop(&mut self) {
        self.read.abort();
    }
}

/// How long the page has to ask for it. How long ago each commit was made is said as of the read.
const EARLY: Duration = Duration::from_secs(10);

/// What a review is read from: the repository's version, and its branches and tags, unless Git
/// could not say how it stands.
#[derive(PartialEq)]
struct Standing {
    version: u64,
    refs: Option<String>,
}

/// How the repository stands; `then` is called once its branches are read, before its files are.
async fn standing(app: &App, moment: &Moment, then: impl FnOnce(Option<&String>)) -> Standing {
    let refs = async {
        let refs = git::refs(&app.options.root).await;
        then(refs.as_ref().ok());
        refs
    };
    let (version, refs) = tokio::join!(look(app, moment), refs);
    Standing { version, refs: refs.ok().filter(|_| moment.status().is_some()) }
}

/// Reads what Yin was opened with at once, where that asks nothing of a forge.
fn read_early(app: &Arc<App>) {
    if !matches!(app.options.scope, Scope::All { .. } | Scope::Uncommitted { .. } | Scope::Staged { .. }) {
        return;
    }
    let (sender, before) = oneshot::channel();
    let reader = app.clone();
    let read = tokio::spawn(async move {
        let moment = Moment::new(&reader.options.root);
        // The base is found meanwhile, but once the branches are read: one that moves after is seen.
        let (branches, read) = oneshot::channel();
        let base = async {
            if let (Scope::All { base }, Ok(())) = (&reader.options.scope, read.await) {
                let _ = moment.base(base.as_deref()).await;
            }
        };
        let read = async {
            let then = |refs: Option<&String>| {
                refs.into_iter().for_each(|refs| moment.has(refs.clone()));
                let _ = branches.send(());
            };
            // In a large repository the system is asked to tell of changes meanwhile: the look the
            // page's own read begins with is then one the watch can rest on.
            let prepare = async {
                git::prepare(&reader.options.root).await;
                if git::is_large(&reader.options.root).await {
                    heard(&reader).await;
                }
            };
            let (stands, ()) = tokio::join!(standing(&reader, &moment, then), prepare);
            let version = stands.version;
            let _ = sender.send(stands);
            read_from(&reader, &reader.options.scope, &moment, version).await
        };
        tokio::join!(base, read).1
    });
    *app.early.lock().unwrap() = Some(Early { before, read });
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(EARLY).await;
        app.early.lock().unwrap().take();
    });
}

/// `/api/review`: the review the page asks for, read now and kept by its scope, for the files,
/// images and searches the page asks for after it.
async fn read_review(app: &App, params: &HashMap<String, String>) -> Result<ReviewResponse, String> {
    // A reloaded tab asks for what it had under review, which only the run it was read in can say:
    // another on this port starts from what it was opened with.
    let elsewhere = params.get("session").is_some_and(|session| *session != app.session);
    let scope = if elsewhere { app.options.scope.clone() } else { parse_scope(params, &app.options.scope)? };
    // Looked at before it is read, so whatever moves after is newer than what the page is shown.
    let moment = Moment::new(&app.options.root);
    // The review read early is the one asked for if the repository stands as it did before that.
    let early = app.early.lock().unwrap().take().filter(|_| scope == app.options.scope);
    if let Some(mut early) = early {
        let now = standing(app, &moment, |_| {}).await;
        if now.refs.is_some()
            && (&mut early.before).await.is_ok_and(|before| before == now)
            && let Ok(Ok(read)) = (&mut early.read).await
        {
            return Ok(read);
        }
        return read_from(app, &scope, &moment, now.version).await;
    }
    // The base is found meanwhile, and where Git keeps things: the look says nothing of either, so
    // none need come first.
    let base = async {
        if let Scope::All { base } = &scope {
            let _ = moment.base(base.as_deref()).await;
        }
    };
    let (version, (), ()) = tokio::join!(look(app, &moment), base, git::prepare(&app.options.root));
    read_from(app, &scope, &moment, version).await
}

/// Reads a review of the repository as `moment` has it, looked at as `version`.
async fn read_from(app: &App, scope: &Scope, moment: &Moment, version: u64) -> Result<ReviewResponse, String> {
    let (current, mut stack) = tokio::join!(review(moment, scope), stack(app, moment, scope));
    let current = current?;
    // A base the review could not be compared with is none of its stack's either.
    if matches!(scope, Scope::All { .. }) && current.base.is_none() && stack.as_ref().is_some_and(|stack| stack.base.is_some()) {
        stack = crate::stack::read(moment, scope, None).await.ok();
    }
    let scope_key = serde_json::to_string(&current.scope).unwrap_or_default();
    // A large patch takes a while to read the paths of and hash: off the server's one thread.
    let (current, paths, digest) = tokio::task::spawn_blocking(move || {
        let paths = review_paths(current.patch.lines());
        // A read that finds what the last one did is the same read: what a page drew from it
        // (images, asked for by its number) stays good, so another tab, or a glance at the review
        // from a script, changes nothing. "The same" is the patch, the commits on each side, and
        // every side's path, mode and id: a change of mode alone shows no id in its patch.
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        for piece in current.patch.pieces() {
            hasher.update(piece.as_bytes());
        }
        hasher.update(format!("{:?}{:?}{:?}", current.old, current.new, current.changes).as_bytes());
        let digest: [u8; 32] = hasher.finalize().into();
        (current, paths, digest)
    })
    .await
    .map_err(|error| error.to_string())?;
    // A path with a character Git's bytes could not be read as (U+FFFD) may name another file
    // than the diff's: nothing is read by it.
    let files = current.changes.as_ref().map(|changes| {
        let path = |side: &Option<git::Side>| side.as_ref().map(|side| side.path.clone());
        changes.iter().map(|change| ChangedPaths { old: path(&change.old), new: path(&change.new) }).collect()
    });
    // Numbered and kept at once, so two reads at the same moment agree.
    let read = {
        let mut reviews = app.reviews.lock().unwrap();
        let same = reviews.get(&scope_key).filter(|last| last.digest == digest).map(|last| last.read);
        let read = same.unwrap_or_else(|| app.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let loaded = Loaded {
            old: current.old,
            new: current.new,
            files: paths.texts.into_iter().filter(|path| !path.contains('\u{FFFD}')).collect(),
            changed: paths.changed,
            changes: current.changes,
            remote: current.remote,
            digest,
            read,
        };
        reviews.insert(scope_key.clone(), Arc::new(loaded));
        read
    };
    // The same read keeps its catalog, unless a partial clone lacked files for it: those may be
    // here now (fetched by the user; Yin never fetches), so it is read again.
    app.unchanged.lock().unwrap().retain(|key, catalog| *key != scope_key || catalog.complete);
    Ok(ReviewResponse {
        repository: current.repository,
        branch: current.branch,
        scope: current.scope,
        scope_key,
        label: current.label,
        base: current.base,
        vcs: if crate::jj::of(&app.options.root).is_some() { protocol::Vcs::Jj } else { protocol::Vcs::Git },
        forge: current.forge,
        patch: current.patch,
        session: app.session.clone(),
        read,
        version,
        files,
        stack,
    })
}

/// `/api/scopes`: what else the page may review, and the base it compares against.
async fn scopes(app: &App, params: &HashMap<String, String>) -> Response {
    let root = &app.options.root;
    let requested = params.get("base").filter(|b| !b.is_empty()).map(String::as_str).or(match &app.options.scope {
        Scope::All { base } => base.as_deref(),
        _ => None,
    });
    let moment = Moment::new(root);
    let (found, head, branches, forge) =
        tokio::join!(moment.base(requested), git::head_and_branch(root, None), git::list_branches(root), forge::named(root));
    // The base the review compares with, decided as the review decides it: one it would leave out
    // is not offered, and one asked for is offered as asked, the review saying why if it can't be.
    let base = match head {
        Ok(head) => match git::compare(&moment, requested, found, &head).await {
            Ok(compared) => compared.base,
            Err(_) => requested.map(String::from),
        },
        Err(_) => requested.map(String::from),
    };
    match branches {
        Ok(branches) => json(StatusCode::OK, &ScopesResponse { base, branches, forge }),
        Err(message) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
    }
}

/// `/api/prs`: a page of pull requests, and the next one asked for ahead.
async fn pull_requests(app: &Arc<App>, params: &HashMap<String, String>) -> Response {
    let query = params.get("q").map(|query| query.trim().to_string()).unwrap_or_default();
    let after = params.get("after").filter(|after| !after.is_empty()).cloned();
    let fetched = app.next_pulls.lock().unwrap().take().filter(|(key, _)| *key == (query.clone(), after.clone()));
    let ahead = match fetched {
        Some((_, mut ready)) => ready.wait_for(Option::is_some).await.ok().and_then(|done| done.clone()),
        None => None,
    };
    let listed = match ahead {
        Some(listed) => listed,
        None => pulls(app, &query, after.as_deref()).await,
    };
    match listed {
        Ok((forge, pulls, next)) => {
            // The next page is asked for now, so it is likely here when the list reaches its end.
            if let Some(next) = &next {
                let (send, ready) = tokio::sync::watch::channel(None);
                *app.next_pulls.lock().unwrap() = Some(((query.clone(), Some(next.clone())), ready));
                let (ahead, next) = (app.clone(), next.clone());
                tokio::spawn(async move {
                    let _ = send.send(Some(self::pulls(&ahead, &query, Some(&next)).await));
                });
            }
            json(StatusCode::OK, &PullRequestsResponse { forge, pulls, next })
        }
        Err(message) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
    }
}

/// `/api/file`: one side of a file the review's diff has text for.
async fn file(app: &App, params: &HashMap<String, String>, headers: &HeaderMap, compress: bool) -> Response {
    let unknown = || error(StatusCode::NOT_FOUND, "Unknown file.");
    let key = params.get("key").map_or("", String::as_str);
    let file = params.get("path").map_or("", String::as_str);
    let Some(current) = app.reviews.lock().unwrap().get(key).cloned() else { return unknown() };
    let reference = match params.get("side").map(String::as_str) {
        Some("old") => &current.old,
        Some("new") => &current.new,
        _ => return unknown(),
    };
    if !current.files.contains(file) {
        return unknown();
    }
    let root = &app.options.root;
    // `max` bounds the read itself, for a preview that would not use more.
    let max = params.get("max").and_then(|max| max.parse::<u64>().ok());
    let read = match (reference, max) {
        // A review read from GitHub may name commits, or contents, the repository lacks.
        (Ref::Commit(sha), max) if current.remote => {
            let limit = max.unwrap_or(git::TEXT_LIMIT);
            let local = git::read_side_bytes(root, reference, file, limit).await;
            read_remote_side(root, sha, file, local, limit).await.map(git::lossy)
        }
        (_, Some(max)) => git::read_side_bytes(root, reference, file, max).await.map(git::lossy),
        (_, None) => git::read_side(root, reference, file).await,
    };
    match read {
        Ok(contents) => text(compress, headers, contents),
        Err(message) if message == git::TOO_LARGE => error(StatusCode::PAYLOAD_TOO_LARGE, &message),
        Err(_) => (StatusCode::NOT_FOUND, "").into_response(),
    }
}

/// `/api/grep`: lines with the text in what the page may open: the changed files as the review
/// has them now, which /api/file reads, then the files the review leaves alone, as reviewed.
async fn grep(app: &App, params: &HashMap<String, String>) -> Result<Vec<GrepMatch>, String> {
    let key = params.get("key").map_or("", String::as_str);
    let text = params.get("q").map_or("", String::as_str);
    if text.trim().chars().count() < 2 {
        return Ok(Vec::new());
    }
    let catalog = unchanged(app, key).await?;
    // Git would look for the missing files in every object it has, minutes in a large one.
    if !catalog.complete {
        return Err("This partial clone lacks some of the files to search.".into());
    }
    let root = &app.options.root;
    let mut found = Vec::new();
    // One at a time: each may be as large as the text limit, and only one is ever held.
    for path in &catalog.changed {
        if found.len() >= git::GREP_LIMIT {
            break;
        }
        if let Ok(contents) = git::read_side(root, &catalog.new, path).await {
            git::grep_text(path, &contents, text, &mut found);
        }
    }
    git::grep(root, &catalog.tree, text, |path| catalog.files.contains_key(path), &mut found).await?;
    Ok(found.into_iter().map(|(file, line, text)| GrepMatch { file, line, text }).collect())
}

/// The most pages whose newest save is held: past it, only those still open, and the one that
/// just saved, are.
const SAVES_KEPT: usize = 4096;

fn bound_saves(saves: &mut HashMap<String, u64>, page: &str, holds: impl Fn(&str) -> bool) {
    if saves.len() > SAVES_KEPT {
        saves.retain(|other, _| other == page || holds(other));
    }
}

/// `PUT /api/settings`: the reviewer's settings, kept for every review on this machine.
/// `save` numbers a page's saves: requests land in any order (one sent as the page goes does not
/// wait for those on their way), and the newest it sent is what stays.
async fn save_settings(app: &App, page: &str, save: Option<u64>, bytes: &[u8]) -> Response {
    let valid =
        bytes.len() <= 64 * 1024 && serde_json::from_slice::<serde_json::Value>(bytes).is_ok_and(|value| value.is_object());
    if !valid {
        return error(StatusCode::BAD_REQUEST, "Settings must be a JSON object.");
    }
    let mut saves = app.saves.lock().await;
    if let Some(save) = save
        && saves.get(page).is_some_and(|newest| *newest >= save)
    {
        return ok(); // Older than what this page saved already.
    }
    let path = settings_path();
    // Named for this save alone: two at once must not write into one file.
    let temporary = path.with_extension(format!("{}.tmp", crate::random_token(12)));
    let saved = match path.parent() {
        Some(dir) => tokio::fs::create_dir_all(dir).await.is_ok(),
        None => false,
    } && tokio::fs::write(&temporary, bytes).await.is_ok()
        && tokio::fs::rename(&temporary, &path).await.is_ok();
    if saved {
        if let Some(save) = save {
            saves.insert(page.to_string(), save);
            let live = app.live.lock().unwrap();
            bound_saves(&mut saves, page, |other| live.presence.holds(other));
        }
        ok()
    } else {
        let _ = tokio::fs::remove_file(&temporary).await;
        error(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the settings.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saves_held_are_bounded_but_never_those_of_an_open_page() {
        let mut saves: HashMap<String, u64> = (0..=SAVES_KEPT).map(|page| (page.to_string(), 1)).collect();
        // At the bound, nothing is let go.
        let mut at = saves.clone();
        at.remove("0");
        bound_saves(&mut at, "1", |_| false);
        assert_eq!(at.len(), SAVES_KEPT);
        // Past it, the pages gone are, but not one still open, nor the one that just saved.
        bound_saves(&mut saves, "7", |page| page == "3");
        let mut kept: Vec<_> = saves.into_keys().collect();
        kept.sort();
        assert_eq!(kept, ["3", "7"]);
    }

    #[tokio::test]
    async fn a_page_nobody_opens_ends_its_review() {
        let options = Options {
            root: std::env::temp_dir(),
            scope: Scope::All { base: None },
            port: 0,
            tailnet: None,
            dev: None,
            unopened: Some(Duration::from_millis(20)),
            opens: false,
            compress: false,
        };
        let mut session = start(options).await.unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(5), &mut session.outcome).await.unwrap();
        assert!(matches!(outcome, Ok(Outcome::Unopened)));
    }

    #[tokio::test]
    async fn a_timer_replaced_as_it_woke_leaves_the_new_one_alone() {
        let options = Options {
            root: std::env::temp_dir(),
            scope: Scope::All { base: None },
            port: 0,
            tailnet: None,
            dev: None,
            unopened: None,
            opens: false,
            compress: false,
        };
        let (app, mut outcome) = new_app(options, vec![], vec![], 0);
        {
            let mut live = app.live.lock().unwrap();
            live.presence.see(Seen::Started(Duration::ZERO), Instant::now(), &graces());
            arm(&app, &mut live);
        }
        // Another thread holds the lock as the timer wakes, so it waits for it, too late to be
        // aborted; meanwhile a page comes and goes quiet, and the review ends much later.
        let (locked, held) = std::sync::mpsc::channel();
        let runtime = tokio::runtime::Handle::current();
        let other = {
            let app = app.clone();
            std::thread::spawn(move || {
                let _in = runtime.enter();
                let mut live = app.live.lock().unwrap();
                locked.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(100));
                live.presence.see(Seen::Connected("a"), Instant::now(), &graces());
                live.presence.see(Seen::Disconnected("a"), Instant::now(), &graces());
                arm(&app, &mut live);
                live.timer.as_ref().unwrap().id()
            })
        };
        held.recv().unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let newest = other.join().unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        // The one that woke did nothing: the timer held is the newest, which can still be aborted.
        assert_eq!(app.live.lock().unwrap().timer.as_ref().map(JoinHandle::id), Some(newest));
        assert!(outcome.try_recv().is_err());
    }

    fn params(query: &str) -> HashMap<String, String> {
        query.split('&').filter_map(|pair| pair.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn scopes_parse_and_keep_the_session_base() {
        let fallback = Scope::All { base: Some("develop".into()) };
        assert_eq!(parse_scope(&params("scope=all"), &fallback), Ok(Scope::All { base: Some("develop".into()) }));
        assert_eq!(parse_scope(&params("scope=staged"), &fallback), Ok(Scope::Staged { base: None }));
        assert_eq!(
            parse_scope(&params("scope=commits&from=abc1234"), &fallback),
            Ok(Scope::Commits { from: "abc1234".into(), to: "abc1234".into() })
        );
        assert_eq!(parse_scope(&params("scope=pr&pr=12"), &fallback), Ok(Scope::Pr { number: 12 }));
        assert!(parse_scope(&params("scope=pr&pr=x"), &fallback).is_err());
        assert_eq!(parse_scope(&params(""), &fallback), Ok(fallback.clone()));
    }

    #[test]
    fn scope_keys_match_the_page() {
        assert_eq!(serde_json::to_string(&Scope::Pr { number: 1 }).unwrap(), r#"{"kind":"pr","number":1}"#);
        assert_eq!(serde_json::to_string(&Scope::Staged { base: None }).unwrap(), r#"{"kind":"staged"}"#);
    }
}
