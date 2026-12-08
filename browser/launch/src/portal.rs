//! The file chooser portal (`org.freedesktop.portal.FileChooser`) on the browser's session bus: Chromium asks it for
//! files, and it asks the person holding control, through the display (`easi_files_v1.open_chooser`).
//!
//! The launcher owns the portal's name before Chromium starts, without allowing replacement, and the bus policy lets
//! only the browser's uid own or call it. Because the DevTools agent runs as that uid too, every caller must also be a
//! process of Chromium's: the bus attests the caller with a process descriptor, which pins its identity while the
//! launcher walks its parents up to the Chromium it started. `OpenFile` of files asks the person; `SaveFile`
//! (Chromium's "Save as", which its PDF viewer always uses) is answered at once with a new name in the download
//! directory, reserved there exclusively, so what Chromium saves (as a download, renamed into place) reaches the
//! person. A page's own "Save as" is answered with its single-file kind (MHTML) whenever Chromium offers it: the whole
//! page in one file, which reaches the person once whole (see `downloads`), where its complete kind's folder of parts
//! would not. Choosing a directory and saving several files are refused. An answer goes to the caller that asked, on its
//! own request object, and `Close` on that object cancels it.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Mutex, OnceLock};

use display_protocol::browser::DOWNLOAD_DIR;
use wayland_client::Connection as Wayland;
use zbus::message::Header;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::files::protocol::easi_files_v1::EasiFilesV1;

const NAME: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
/// Choosers open at once (each waits for the person).
const MAX_OPEN: usize = 4;

/// A chooser waiting for the person: who asked, the request object to answer on, and the paths chosen so far.
struct Pending {
    caller: String,
    handle: String,
    paths: Vec<String>,
}

/// The Chromium running now: its process, and which one it is (a relaunch starts the next).
#[derive(Clone, Copy, Default)]
struct Browser {
    pid: Option<u32>,
    generation: u64,
}

/// What the portal and the files thread share.
pub struct Shared {
    files: EasiFilesV1,
    wayland: Wayland,
    /// What the portal's thread is to do on the bus for the others (see [`Work`]).
    work: OnceLock<zruntime::mpmc::Sender<Work>>,
    /// The Chromium process the launcher started last; callers must descend from it.
    browser: Mutex<Browser>,
    pending: Mutex<HashMap<u32, Pending>>,
    next: Mutex<u32>,
    /// Answers to send right after their call returns, in turn: (caller, request object, the file's URI, its filter).
    answers: OnceLock<zruntime::mpmc::Sender<Answer>>,
    /// Names handed out for saves, with when, until the file arrives (see [`reserve_name`]).
    pub saves: Mutex<HashMap<String, std::time::Instant>>,
}

impl Shared {
    pub fn new(files: EasiFilesV1, wayland: Wayland) -> Arc<Shared> {
        Arc::new(Shared {
            files,
            wayland,
            work: OnceLock::new(),
            browser: Mutex::new(Browser::default()),
            pending: Mutex::new(HashMap::new()),
            next: Mutex::new(0),
            answers: OnceLock::new(),
            saves: Mutex::new(HashMap::new()),
        })
    }

    /// A new Chromium runs as `pid`: callers must now descend from it, and the choosers the previous one opened are
    /// closed (the display stops asking the person; nobody is left to answer).
    pub fn started(&self, pid: u32) {
        let mut browser = self.browser.lock().unwrap();
        browser.pid = Some(pid);
        browser.generation += 1;
        let stale: Vec<(u32, Pending)> = self.pending.lock().unwrap().drain().collect();
        drop(browser);
        // The display learns the browser's process at each launch (see easi_files_v1 browser_started).
        self.files.browser_started(pid);
        let _ = self.wayland.flush();
        if stale.is_empty() {
            return;
        }
        for (chooser, _) in &stale {
            self.files.close_chooser(*chooser);
        }
        let _ = self.wayland.flush();
        for (_, pending) in stale {
            self.send(Work::Remove(pending.handle));
        }
    }

    /// Has the portal's thread do `work` on the bus; nothing before the portal serves.
    fn send(&self, work: Work) {
        if let Some(sender) = self.work.get() {
            let _ = sender.try_send(work);
        }
    }

    /// The display sent a path the person chose for `chooser`.
    pub fn chosen(&self, chooser: u32, path: String) {
        if let Some(pending) = self.pending.lock().unwrap().get_mut(&chooser) {
            pending.paths.push(path);
        }
    }

    /// The display finished the chooser: answer with the chosen files, or cancelled.
    pub fn finish(&self, chooser: u32, done: bool) {
        let Some(pending) = self.pending.lock().unwrap().remove(&chooser) else { return };
        let uris =
            if done { pending.paths.iter().map(|p| display_protocol::file_uri(p)).collect() } else { Vec::new() };
        self.send(Work::Finish { caller: pending.caller, handle: pending.handle, uris });
    }
}

/// What the other threads have the portal's do on the bus, which only it drives (zbus runs a connection's work on the
/// thread that awaits it).
enum Work {
    /// Answer a chooser's caller with the files chosen (cancelled when none), then remove its request object.
    Finish { caller: String, handle: String, uris: Vec<String> },
    /// Remove a request object whose chooser is gone.
    Remove(String),
}

/// A save's answer: who asked, its request object, the file's URI, and the filter it was saved as.
type Answer = (String, String, String, Option<OwnedVariant>);

/// The extension of a page saved as one file (MHTML), and the pattern Chromium's filter for it lists.
pub const SINGLE_FILE: &str = ".mhtml";

/// The extension a glob names, lowercase: Chromium spells each letter of one as a pair, `*.[mM][hH][tT][mM][lL]`.
fn glob_extension(glob: &str) -> Option<String> {
    let rest = glob.strip_prefix("*.")?;
    let mut extension = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '[' {
            let (lower, upper, close) = (chars.next()?, chars.next()?, chars.next()?);
            (close == ']' && lower.to_ascii_uppercase() == upper).then_some(())?;
            extension.push(lower.to_ascii_lowercase());
        } else {
            extension.push(c.to_ascii_lowercase());
        }
    }
    Some(extension)
}

/// Chromium's filter for a page saved as one file, among the `filters` it offers (`a(sa(us))`: a name, then
/// (kind, pattern) pairs, kind 0 a glob); none unless one's glob names the extension `mhtml`.
fn single_file_filter(options: &HashMap<&str, Variant<'_>>) -> Option<OwnedVariant> {
    let Some(Variant::Array(filters)) = options.get("filters") else { return None };
    filters.iter().find_map(|filter| {
        let Variant::Structure(fields) = filter else { return None };
        let [_, Variant::Array(patterns)] = fields.fields() else { return None };
        let single = patterns.iter().any(|pattern| match pattern {
            Variant::Structure(p) => matches!(p.fields(), [Variant::U32(0), Variant::Str(glob)]
                if glob_extension(glob.as_str()).as_deref() == Some(&SINGLE_FILE[1..])),
            _ => false,
        });
        single.then(|| filter.try_to_owned().ok()).flatten()
    })
}

/// `name` with its extension (if it has one) made [`SINGLE_FILE`]; a stem of only dots and spaces, which a reserved
/// name would lose with the extension's dot, is `download`.
fn single_file_name(name: &str) -> String {
    let stem = match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    };
    let stem = if stem.chars().all(|c| c == '.' || c.is_whitespace()) { "download" } else { stem };
    format!("{stem}{SINGLE_FILE}")
}

/// Answers `caller`'s request at `handle`: with `uris` (and the filter chosen, if any), or cancelled when there are none.
async fn respond(bus: &zbus::Connection, caller: &str, handle: &str, uris: Vec<String>, filter: Option<OwnedVariant>) {
    let mut results: HashMap<&str, Variant<'_>> = HashMap::new();
    let code: u32 = if uris.is_empty() {
        1
    } else {
        results.insert("uris", Variant::from(uris));
        if let Some(filter) = filter {
            results.insert("current_filter", Variant::from(filter));
        }
        0
    };
    let _ = bus.emit_signal(Some(caller), handle, "org.freedesktop.portal.Request", "Response", &(code, results)).await;
}

/// Serves the portal on the session bus at `address`, from a thread of its own, once its name is owned.
pub fn serve(shared: Arc<Shared>, address: &str) -> Result<(), String> {
    let (work, working) = zruntime::mpmc::unbounded::<Work>();
    // Save answers go out a few calls at most behind; a full queue refuses the save instead.
    let (answers, answering) = zruntime::mpmc::bounded::<Answer>(std::num::NonZeroUsize::new(MAX_SAVES).unwrap());
    let _ = shared.work.set(work);
    let _ = shared.answers.set(answers);
    let (ready, serving) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    let address = address.to_owned();
    std::thread::Builder::new()
        .name("portal".into())
        .spawn(move || {
            zbus::block_on(async move {
                let built = zbus::connection::Builder::address(address.as_str())
                    .serve_at(PATH, Portal { shared: shared.clone() })
                    .name(NAME)
                    .allow_name_replacements(false)
                    .replace_existing_names(false)
                    .build();
                let bus = match built.await {
                    Ok(bus) => bus,
                    Err(e) => {
                        let _ = ready.send(Err(format!("file chooser portal: {e}")));
                        return;
                    }
                };
                let _ = ready.send(Ok(()));
                let saving = bus.clone();
                zruntime::spawn(async move {
                    while let Ok((caller, handle, uri, filter)) = answering.recv().await {
                        // After the reply to its call, which Chromium waits for before it listens for the answer.
                        sleep(std::time::Duration::from_millis(20)).await;
                        respond(&saving, &caller, &handle, vec![uri], filter).await;
                    }
                })
                .detach();
                while let Ok(work) = working.recv().await {
                    let handle = match work {
                        Work::Finish { caller, handle, uris } => {
                            respond(&bus, &caller, &handle, uris, None).await;
                            handle
                        }
                        Work::Remove(handle) => handle,
                    };
                    let _ = bus.object_server().remove::<Request, _>(handle.as_str()).await;
                }
            })
        })
        .map_err(|e| format!("file chooser portal: {e}"))?;
    serving.recv().map_err(|_| "file chooser portal: its thread ended".to_owned())?
}

/// Waits `duration` on the runtime of the thread awaiting it.
async fn sleep(duration: std::time::Duration) {
    if let Some(runtime) = zruntime::SharedRuntime::running() {
        runtime.sleep(duration).await;
    }
}

struct Portal {
    shared: Arc<Shared>,
}

/// The request object a caller waits on; `Close` from that caller, and only that caller, cancels its chooser.
struct Request {
    shared: Arc<Shared>,
    chooser: u32,
    caller: String,
}

#[zbus::interface(name = "org.freedesktop.portal.Request")]
impl Request {
    fn close(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        if header.sender().map(|s| s.as_str()) != Some(self.caller.as_str()) {
            return Err(refused("only the caller that asked may close its request"));
        }
        let Some(pending) = self.shared.pending.lock().unwrap().remove(&self.chooser) else { return Ok(()) };
        // The display stops asking the person.
        self.shared.files.close_chooser(self.chooser);
        let _ = self.shared.wayland.flush();
        // An object cannot remove itself while it answers a call: the portal's loop does, right after.
        self.shared.send(Work::Remove(pending.handle));
        Ok(())
    }
}

fn refused(why: &str) -> zbus::fdo::Error {
    zbus::fdo::Error::AccessDenied(why.to_owned())
}

/// The caller's unique name, its request object's path, and the Chromium generation it was admitted under, once the
/// bus attested the caller to be the running Chromium's.
async fn admitted(
    shared: &Shared,
    header: &Header<'_>,
    connection: &zbus::Connection,
    options: &HashMap<&str, Variant<'_>>,
) -> zbus::fdo::Result<(String, String, u64)> {
    let caller = header.sender().ok_or_else(|| refused("no sender"))?.to_owned();
    let credentials =
        zbus::fdo::DBusProxy::new(connection).await?.get_connection_credentials(caller.clone().into()).await?;
    let process = credentials
        .process_fd()
        .and_then(|fd| std::os::fd::AsFd::as_fd(fd).try_clone_to_owned().ok())
        .ok_or_else(|| refused("the bus attested no process"))?;
    let browser = *shared.browser.lock().unwrap();
    let chromium = browser.pid.ok_or_else(|| refused("Chromium has not started"))?;
    if !descends_from(&process, chromium) {
        return Err(refused("only Chromium may ask for files"));
    }
    let token = match options.get("handle_token") {
        Some(Variant::Str(token))
            if token.len() <= 64 && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
        {
            token.to_string()
        }
        _ => "chooser".to_owned(),
    };
    let handle = format!("{PATH}/request/{}/{token}", caller.trim_start_matches(':').replace('.', "_"));
    Ok((caller.to_string(), handle, browser.generation))
}

/// Longest saved name, in bytes, before a " (n)" that makes it new (the filesystem allows 255).
const MAX_SAVED_NAME: usize = 240;
/// The longest extension a saved name keeps whole, dot included.
const MAX_EXTENSION: usize = 32;

/// Names handed out for saves at once; the oldest is forgotten first.
const MAX_SAVES: usize = 64;
/// A save not finished within this long is forgotten.
pub const SAVE_FOR: std::time::Duration = std::time::Duration::from_secs(600);

/// Picks a name for a file Chromium saves in `dir`: the suggested one without path separators or control characters, at
/// most [`MAX_SAVED_NAME`] bytes of UTF-8 (a long one loses the end of its stem, never its extension), numbered if a file
/// or another pending save has it. It is created empty and
/// exclusively (Chromium's own save dialogs expect the chosen file to exist) and remembered in `saves` until the saved
/// file arrives; none while [`MAX_SAVES`] are pending.
fn reserve_name(dir: &str, suggested: &str, saves: &mut HashMap<String, std::time::Instant>) -> Option<String> {
    let clean: String = suggested.chars().map(|c| if c == '/' || c.is_control() { '_' } else { c }).collect();
    let clean = clean.trim().trim_start_matches('.').to_owned();
    let clean = if clean.is_empty() { "download".to_owned() } else { clean };
    // A short extension stays whole; the stem is cut to leave room for it and a counter.
    let (stem, extension) = match clean.rfind('.') {
        Some(dot) if dot > 0 && clean.len() - dot <= MAX_EXTENSION => clean.split_at(dot),
        _ => (clean.as_str(), ""),
    };
    let room = MAX_SAVED_NAME - extension.len() - " (999)".len();
    let mut cut = String::new();
    for c in stem.chars() {
        if cut.len() + c.len_utf8() > room {
            break;
        }
        cut.push(c);
    }
    let stem = cut.as_str();
    // Saves that never arrived are forgotten. Their empty reservation stays: nothing could remove it without racing a
    // finished save renamed over it, and it costs no bytes in the session's own tmpfs, which ends with the session.
    saves.retain(|_, at| at.elapsed() < SAVE_FOR);
    if saves.len() >= MAX_SAVES {
        return None;
    }
    let create = |name: &str| crate::create_new(format!("{dir}/{name}"));
    let name = (0..1000)
        .map(|n| if n == 0 { format!("{stem}{extension}") } else { format!("{stem} ({n}){extension}") })
        .find(|name| !saves.contains_key(name) && create(name).is_ok())?;
    saves.insert(name.clone(), std::time::Instant::now());
    Some(name)
}

#[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
impl Portal {
    /// The portal's version, a lowercase property as the portal specification names it.
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        4
    }

    async fn open_file(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        _parent_window: &str,
        _title: &str,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let flag = |name: &str| matches!(options.get(name), Some(Variant::Bool(true)));
        if flag("directory") {
            return Err(zbus::fdo::Error::NotSupported("choosing a directory".into()));
        }
        let (caller, handle, generation) = admitted(&self.shared, &header, connection, &options).await?;
        let chooser = {
            // Admitted under a Chromium that has since been relaunched: nobody would answer.
            let browser = self.shared.browser.lock().unwrap();
            if browser.generation != generation {
                return Err(refused("Chromium was relaunched"));
            }
            let mut pending = self.shared.pending.lock().unwrap();
            if pending.len() >= MAX_OPEN {
                return Err(refused("too many choosers open"));
            }
            let mut next = self.shared.next.lock().unwrap();
            *next = next.wrapping_add(1).max(1);
            pending.insert(*next, Pending { caller: caller.clone(), handle: handle.clone(), paths: Vec::new() });
            *next
        };
        let request = Request { shared: self.shared.clone(), chooser, caller };
        connection.object_server().at(handle.as_str(), request).await?;
        // Opened under the pending lock, which a relaunch takes to drop it: either the person is asked and the relaunch
        // then closes it, or it was dropped already and nobody is asked.
        let asked = {
            let pending = self.shared.pending.lock().unwrap();
            let still = pending.contains_key(&chooser);
            if still {
                self.shared.files.open_chooser(chooser, u32::from(flag("multiple")));
            }
            still
        };
        if !asked {
            let _ = connection.object_server().remove::<Request, _>(handle.as_str()).await;
            return Err(refused("Chromium was relaunched"));
        }
        let _ = self.shared.wayland.flush();
        OwnedObjectPath::try_from(handle).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn save_file(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        _parent_window: &str,
        _title: &str,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let (caller, handle, _) = admitted(&self.shared, &header, connection, &options).await?;
        let suggested = match options.get("current_name") {
            Some(Variant::Str(name)) => name.to_string(),
            _ => String::new(),
        };
        let filter = single_file_filter(&options);
        let suggested = if filter.is_some() { single_file_name(&suggested) } else { suggested };
        let name = reserve_name(DOWNLOAD_DIR, &suggested, &mut self.shared.saves.lock().unwrap())
            .ok_or_else(|| zbus::fdo::Error::Failed("no free name".into()))?;
        let uri = display_protocol::file_uri(&format!("{DOWNLOAD_DIR}/{name}"));
        // Answered right away (Chromium listens on the request object before it calls): no one is asked.
        let queued = match self.shared.answers.get() {
            Some(answers) => answers.try_send((caller, handle.clone(), uri, filter)).is_ok(),
            None => false,
        };
        if !queued {
            self.shared.saves.lock().unwrap().remove(&name);
            let _ = std::fs::remove_file(format!("{DOWNLOAD_DIR}/{name}"));
            return Err(zbus::fdo::Error::LimitsExceeded("too many saves at once".into()));
        }
        OwnedObjectPath::try_from(handle).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn save_files(
        &self,
        _parent_window: &str,
        _title: &str,
        _options: HashMap<&str, Variant<'_>>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        Err(zbus::fdo::Error::NotSupported("saving goes through downloads".into()))
    }
}

/// The process of `pidfd` is `ancestor` or one of its descendants, and was alive throughout the check (the descriptor
/// pins its identity, so a reused number cannot pass for it).
fn descends_from(pidfd: &OwnedFd, ancestor: u32) -> bool {
    let Some(pid) = pid_of(pidfd) else { return false };
    let mut current = pid;
    let mut found = false;
    for _ in 0..32 {
        if current == ancestor {
            found = true;
            break;
        }
        match parent_of(current) {
            Some(parent) if parent > 1 => current = parent,
            _ => break,
        }
    }
    // Still the same, living process: its number was not reused while the parents were read.
    found && pid_of(pidfd) == Some(pid)
}

/// The process number a pidfd refers to, if that process still runs.
fn pid_of(pidfd: &OwnedFd) -> Option<u32> {
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd())).ok()?;
    let pid: i64 = info.lines().find_map(|l| l.strip_prefix("Pid:"))?.trim().parse().ok()?;
    u32::try_from(pid).ok().filter(|p| *p > 0)
}

fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name may contain spaces and parentheses; the fields after its last ')' are fixed.
    let after = &stat[stat.rfind(')')? + 2..];
    after.split(' ').nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_saved_as_one_file_whenever_chromium_offers_it() {
        // As D-Bus carries them (`a(sa(us))`): a name, then (kind, pattern) pairs.
        let filter = |name: &str, globs: &[&str]| {
            (name.to_owned(), globs.iter().map(|g| (0u32, (*g).to_owned())).collect::<Vec<_>>())
        };
        // Chromium's "Save as" of a page, its names in the browser's language, each extension's letters as pairs.
        let (html, single) = (["*.[hH][tT][mM][lL]", "*.[hH][tT][mM]"], ["*.[mM][hH][tT][mM][lL]"]);
        let filters = Variant::from(vec![
            filter("Página da Web, somente HTML", &html),
            filter("Página da Web, arquivo único", &single),
            filter("Página da Web, completa", &html),
        ]);
        let options: HashMap<&str, Variant<'_>> = HashMap::from([("filters", filters)]);
        let chosen = single_file_filter(&options).expect("the single-file filter");
        assert_eq!(Variant::from(chosen), Variant::from(filter("Página da Web, arquivo único", &single)));
        assert_eq!(glob_extension("*.mhtml").as_deref(), Some("mhtml"));
        assert_eq!(glob_extension("*.[mM]ht[mX]l"), None);
        // A download's own "Save as" offers no such filter: answered as before.
        let options: HashMap<&str, Variant<'_>> =
            HashMap::from([("filters", Variant::from(vec![filter("PDF", &["*.pdf"])]))]);
        assert!(single_file_filter(&options).is_none());
        assert!(single_file_filter(&HashMap::new()).is_none());
        assert_eq!(single_file_name("Static article.html"), "Static article.mhtml");
        assert_eq!(single_file_name("notes"), "notes.mhtml");
        // A page with no name keeps the extension its delivery waits for once reserved.
        let scratch = crate::Scratch::new("portal-single");
        for nameless in ["", "...", " .html"] {
            let name = reserve_name(scratch.path(), &single_file_name(nameless), &mut HashMap::new()).unwrap();
            assert!(name.ends_with(SINGLE_FILE), "{nameless:?} became {name:?}");
        }
    }

    #[test]
    fn saved_names_are_cleaned_bounded_and_reserved_once() {
        let scratch = crate::Scratch::new("portal");
        let dir = scratch.path();
        let mut saves = HashMap::new();
        assert_eq!(reserve_name(dir, "../relatório.pdf", &mut saves).unwrap(), "_relatório.pdf");
        // The same suggestion twice before either file exists: each save gets its own name; a file on disk counts too.
        assert_eq!(reserve_name(dir, "a.pdf", &mut saves).unwrap(), "a.pdf");
        assert_eq!(reserve_name(dir, "a.pdf", &mut saves).unwrap(), "a (1).pdf");
        std::fs::write(format!("{dir}/b.pdf"), b"").unwrap();
        assert_eq!(reserve_name(dir, "b.pdf", &mut saves).unwrap(), "b (1).pdf");
        assert_eq!(reserve_name(dir, "", &mut saves).unwrap(), "download");
        // A long name loses its stem's end, never its extension, also once numbered.
        for extension in [".pdf", SINGLE_FILE] {
            let long = format!("{}{extension}", "漢".repeat(100));
            for _ in 0..2 {
                let name = reserve_name(dir, &long, &mut saves).unwrap();
                assert!(name.len() <= MAX_SAVED_NAME && name.ends_with(extension), "{name}");
            }
        }
        while saves.len() < MAX_SAVES {
            reserve_name(dir, &format!("{}.txt", saves.len()), &mut saves).unwrap();
        }
        assert_eq!(reserve_name(dir, "one more.txt", &mut saves), None, "a new save is refused while the list is full");
    }

    #[test]
    fn a_process_descends_from_its_parents_and_not_from_strangers() {
        let me = rustix::process::pidfd_open(rustix::process::getpid(), rustix::process::PidfdFlags::empty()).unwrap();
        let parent = rustix::process::getppid().map_or(1, |p| p.as_raw_nonzero().get() as u32);
        assert!(descends_from(&me, std::process::id()));
        assert!(descends_from(&me, parent) || parent == 1);
        assert!(!descends_from(&me, u32::MAX));
    }
}
