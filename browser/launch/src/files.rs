//! The browser's side of `easi_files_v1` (protocol/wayland/easi-files-v1.xml): downloads stream to the display
//! as Chromium writes them (see `downloads`), and files the person uploads arrive on pipes and are stored in the
//! launcher's private `/uploads`, each in its own directory, created exclusively and never through a link; one is
//! removed once the display says so: nothing can reach it, or a newer upload needs its room.
//!
//! The launcher binds the global before it starts Chromium, so Chromium cannot (the display grants it once), and its
//! watch on /downloads exists before Chromium starts. Losing the display ends the container, as losing any other
//! process the launcher supervises does.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use display_protocol::browser::UPLOAD_DIR;
use rustix::fs::{Mode, OFlags};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

use crate::downloads::Downloads;
use crate::gate::Gate;
use crate::portal::Shared;

pub mod protocol {
    #![allow(missing_docs, clippy::all, unused_imports, non_upper_case_globals, non_camel_case_types)]
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocol/wayland/easi-files-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("../../protocol/wayland/easi-files-v1.xml");
}

use protocol::easi_files_v1::{self, EasiFilesV1};

/// The launcher's bound global and its Wayland connection.
pub struct Link {
    pub files: EasiFilesV1,
    pub conn: Connection,
    queue: EventQueue<Heard>,
}

/// What handles the display's events: the portal's shared state and the downloads, once they run, and the uploads
/// being written.
#[derive(Default)]
pub struct Heard {
    shared: Option<Arc<Shared>>,
    downloads: Option<Downloads>,
    pages: Option<Arc<crate::cdp::Pages>>,
    writing: Writing,
}

/// The uploads being written, each with whether the display forgot it meanwhile: its writer then removes it once done,
/// so a file still being written when the display forgets it is never left behind.
#[derive(Clone, Default)]
struct Writing(Arc<Mutex<HashMap<u32, bool>>>);

impl Writing {
    fn start(&self, upload: u32) {
        self.0.lock().unwrap().insert(upload, false);
    }

    /// The display forgot `upload`: whether to remove it now, as it is no longer being written.
    fn forgotten(&self, upload: u32) -> bool {
        match self.0.lock().unwrap().get_mut(&upload) {
            Some(asked) => {
                *asked = true;
                false
            }
            None => true,
        }
    }

    /// `upload` is no longer being written: whether the display forgot it meanwhile.
    fn done(&self, upload: u32) -> bool {
        self.0.lock().unwrap().remove(&upload).unwrap_or(false)
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Heard {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<EasiFilesV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        files: &EasiFilesV1,
        event: easi_files_v1::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            easi_files_v1::Event::Upload { upload, data, name, size_hi, size_lo } => {
                let size = u64::from(size_hi) << 32 | u64::from(size_lo);
                let (answer, conn, writing) = (files.clone(), conn.clone(), heard.writing.clone());
                heard.writing.start(upload);
                // One thread per upload (the display allows only a few at once), so a slow one never holds the rest.
                let spawned = std::thread::Builder::new().name("upload".into()).spawn(move || {
                    let path = store(UPLOAD_DIR, upload, data, &name, size);
                    // The display forgot it meanwhile: nothing can reach it.
                    let removed = writing.done(upload);
                    if removed {
                        remove(UPLOAD_DIR, upload);
                    }
                    match path.filter(|_| !removed) {
                        Some(path) => answer.stored(upload, path),
                        None => answer.failed(upload),
                    }
                    let _ = conn.flush();
                });
                if spawned.is_err() {
                    heard.writing.done(upload);
                    files.failed(upload);
                }
            }
            easi_files_v1::Event::RemoveUpload { upload } => {
                if heard.writing.forgotten(upload) {
                    remove(UPLOAD_DIR, upload);
                }
            }
            easi_files_v1::Event::Chosen { chooser, path } => {
                if let Some(shared) = &heard.shared {
                    shared.chosen(chooser, path);
                }
            }
            easi_files_v1::Event::ChooserDone { chooser } => {
                if let Some(shared) = &heard.shared {
                    shared.finish(chooser, true);
                }
            }
            easi_files_v1::Event::ChooserCancelled { chooser } => {
                if let Some(shared) = &heard.shared {
                    shared.finish(chooser, false);
                }
            }
            easi_files_v1::Event::Reading { id } => {
                if let Some(downloads) = &mut heard.downloads {
                    downloads.reading(id);
                }
            }
            // With no pages to ask, its pipe closes here: no answer.
            easi_files_v1::Event::Inspect { query, answer } => {
                if let Some(pages) = &heard.pages {
                    pages.inspect(&query, answer);
                }
            }
            // A script for the page shown, read whole from its sealed file: with no pages, or more of it than a
            // script may be, its pipe closes here with no answer.
            easi_files_v1::Event::RunScript { script, answer } => {
                use std::io::Read;
                let most = display_protocol::frame::MAX_SCRIPT as u64;
                let mut text = String::new();
                let read = std::fs::File::from(script).take(most + 1).read_to_string(&mut text);
                if let (Some(pages), Ok(_), true) = (&heard.pages, read, text.len() as u64 <= most) {
                    pages.run_script(text, answer);
                }
            }
            easi_files_v1::Event::StopScript => {
                if let Some(pages) = &heard.pages {
                    pages.stop_script();
                }
            }
            // A navigation of the page shown: with no pages to ask yet (the launcher is still binding), it is
            // answered that there was none.
            easi_files_v1::Event::Navigate { request, answer } => match &heard.pages {
                Some(pages) => pages.navigate(&request, answer),
                None => crate::cdp::no_page(answer),
            },
            easi_files_v1::Event::StopNavigate => {
                if let Some(pages) = &heard.pages {
                    pages.stop_navigate();
                }
            }
            // A passkey for the page shown, its request read whole from its sealed file: with no pages yet, or a
            // request longer than one may be, it is refused here, nothing put in.
            easi_files_v1::Event::Passkey { request, answer } => {
                use std::io::Read;
                let most = display_protocol::frame::MAX_PASSKEY as u64;
                let mut text = String::new();
                let read = std::fs::File::from(request).take(most + 1).read_to_string(&mut text);
                match (&heard.pages, read, text.len() as u64 <= most) {
                    (Some(pages), Ok(_), true) => pages.passkey(&text, answer),
                    (None, _, _) => crate::passkey::refuse(answer, "no_page"),
                    _ => crate::passkey::refuse(answer, "request"),
                }
            }
            easi_files_v1::Event::StopPasskey => {
                if let Some(pages) = &heard.pages {
                    pages.stop_passkey();
                }
            }
            // With no pages to ask, there is nothing to wait for.
            easi_files_v1::Event::Settle { serial, strict } => {
                let (files, conn) = (files.clone(), conn.clone());
                let settled = move || {
                    files.settled(serial);
                    let _ = conn.flush();
                };
                match &heard.pages {
                    Some(pages) => pages.settle(strict != 0, settled),
                    None => settled(),
                }
            }
            easi_files_v1::Event::Aim { serial, x, y, width, height } => {
                let (files, conn) = (files.clone(), conn.clone());
                let aimed = move |hit| {
                    files.aimed(serial, u32::from(hit));
                    let _ = conn.flush();
                };
                match &heard.pages {
                    Some(pages) => pages.aim((x, y, width, height), aimed),
                    None => aimed(false),
                }
            }
            easi_files_v1::Event::OpenPage { request, url } => match &heard.pages {
                Some(pages) => pages.open(request, &url),
                None => files.page_opened(request, 0),
            },
            easi_files_v1::Event::StopDownload { id } => {
                if let Some(downloads) = &mut heard.downloads {
                    downloads.stop(id);
                }
            }
        }
    }
}

/// Stores an upload from its pipe as `<uploads>/<upload>/<name>`, created exclusively; the path once all `size` bytes,
/// and no more, arrived, else nothing (and nothing left behind).
fn store(uploads: &str, upload: u32, data: OwnedFd, name: &str, size: u64) -> Option<String> {
    if size > display_protocol::MAX_UPLOAD {
        return None;
    }
    let dir = format!("{uploads}/{upload}");
    rustix::fs::mkdir(&dir, Mode::from_raw_mode(0o700)).ok()?;
    let name: String = name.chars().map(|c| if c == '/' || c.is_control() { '_' } else { c }).collect();
    let name = if name.is_empty() || name == "." || name == ".." { "upload".to_owned() } else { name };
    let path = format!("{dir}/{name}");
    let stored = crate::create_new(&path).ok().and_then(|file| {
        let mut to = std::fs::File::from(file);
        let copied = std::io::copy(&mut std::fs::File::from(data).take(size + 1), &mut to).ok()?;
        to.flush().ok()?;
        (copied == size).then_some(())
    });
    if stored.is_none() {
        let _ = rustix::fs::unlink(&path);
        let _ = rustix::fs::rmdir(&dir);
        return None;
    }
    Some(path)
}

/// Removes upload `upload` from `uploads`, its directory with its file, if they are there.
fn remove(uploads: &str, upload: u32) {
    let _ = std::fs::remove_dir_all(format!("{uploads}/{upload}"));
}

/// Connects to the display's browser socket and binds the global: before Chromium starts, so only the launcher holds
/// it.
pub fn bind(wayland: &str) -> Result<Link, String> {
    let socket = UnixStream::connect(wayland).map_err(|e| format!("{wayland}: {e}"))?;
    let conn = Connection::from_socket(socket).map_err(|e| format!("wayland: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<Heard>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
    let version = EasiFilesV1::interface().version;
    let files: EasiFilesV1 =
        globals.bind(&queue.handle(), 1..=version, ()).map_err(|e| format!("easi_files_v1: {e}"))?;
    queue.roundtrip(&mut Heard::default()).map_err(|e| format!("wayland: {e}"))?;
    Ok(Link { files, conn, queue })
}

/// Watches `dir` for downloads and streams each to the display, until either side fails; then the process ends.
/// The watch exists when this returns, before Chromium starts, so no file is missed.
pub fn watch(
    mut link: Link,
    dir: &'static str,
    shared: Arc<Shared>,
    gate: Arc<Gate>,
    sizes: Arc<crate::cdp::Sizes>,
    pages: Arc<crate::cdp::Pages>,
) {
    let watched = watching(dir).unwrap_or_else(|why| {
        eprintln!("browser-launch: files: {why}");
        std::process::exit(1);
    });
    let downloads = Downloads::new(watched, link.files.clone(), gate, shared.clone(), sizes);
    let spawned = std::thread::Builder::new().name("files".into()).spawn(move || {
        let heard = Heard { shared: Some(shared), downloads: Some(downloads), pages: Some(pages), ..Heard::default() };
        if let Err(why) = run(&mut link, heard) {
            eprintln!("browser-launch: files: {why}");
        }
        std::process::exit(1);
    });
    if let Err(e) = spawned {
        eprintln!("browser-launch: files: {e}");
        std::process::exit(1);
    }
}

/// What the downloads directory is watched for: every file created, moved, opened, closed after writing, or removed.
pub const WATCHED: rustix::fs::inotify::WatchFlags = rustix::fs::inotify::WatchFlags::CREATE
    .union(rustix::fs::inotify::WatchFlags::MOVED_FROM)
    .union(rustix::fs::inotify::WatchFlags::MOVED_TO)
    .union(rustix::fs::inotify::WatchFlags::OPEN)
    .union(rustix::fs::inotify::WatchFlags::CLOSE_WRITE)
    .union(rustix::fs::inotify::WatchFlags::DELETE);

/// An inotify descriptor told of what [`WATCHED`] names in `dir` (a removal also lets go of a reservation, and wakes the
/// loop for a file nothing else would wake it for), `dir` itself, and the launcher's own unwatched directory inside it.
pub fn watching(dir: &str) -> Result<(OwnedFd, OwnedFd, OwnedFd), String> {
    use rustix::fs::inotify::{self, CreateFlags};
    let notify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).map_err(|e| format!("inotify: {e}"))?;
    inotify::add_watch(&notify, dir, WATCHED).map_err(|e| format!("{dir}: {e}"))?;
    let dir_fd = rustix::fs::open(dir, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
        .map_err(|e| format!("{dir}: {e}"))?;
    let aside = ".launcher";
    rustix::fs::mkdirat(&dir_fd, aside, Mode::from_raw_mode(0o700)).map_err(|e| format!("{dir}/{aside}: {e}"))?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let aside = rustix::fs::openat(&dir_fd, aside, flags, Mode::empty()).map_err(|e| format!("{dir}/{aside}: {e}"))?;
    Ok((notify, dir_fd, aside))
}

/// Sends what is queued for the display: whether some is left, as its socket is full and the display behind, for the
/// loop to wait until it drains. The connection keeps what is unsent; any other failure loses the display.
fn flush(conn: &Connection) -> Result<bool, String> {
    match conn.flush() {
        Ok(()) => Ok(false),
        Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(true),
        Err(e) => Err(format!("wayland: {e}")),
    }
}

fn run(link: &mut Link, mut heard: Heard) -> Result<(), String> {
    let Link { conn, queue, .. } = link;
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    loop {
        let unsent = flush(conn)?;
        let guard = queue.prepare_read().ok_or("wayland: events were left unread")?;
        let downloads = heard.downloads.as_ref().ok_or("the downloads are not set up")?;
        let wayland = {
            let connection_fd = guard.connection_fd();
            let blocked = downloads.blocked_sockets();
            // Still reading the display while it is behind, so neither side waits on the other.
            let interest = if unsent { PollFlags::IN | PollFlags::OUT } else { PollFlags::IN };
            let mut fds = vec![PollFd::new(downloads.notify(), PollFlags::IN), PollFd::new(&connection_fd, interest)];
            fds.extend(blocked.iter().map(|socket| PollFd::new(*socket, PollFlags::OUT)));
            let timeout = downloads.timeout().map(|t| Timespec { tv_sec: 0, tv_nsec: t.as_nanos() as i64 });
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(format!("poll: {e}")),
            }
            fds[1].revents()
        };
        if wayland.intersects(PollFlags::IN | PollFlags::ERR | PollFlags::HUP) {
            guard.read().map_err(|e| format!("wayland: {e}"))?;
            queue.dispatch_pending(&mut heard).map_err(|e| format!("wayland: {e}"))?;
        } else {
            drop(guard);
        }
        let downloads = heard.downloads.as_mut().ok_or("the downloads are not set up")?;
        downloads.events()?;
        downloads.tick()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scratch;

    #[test]
    fn an_upload_the_display_forgot_goes_once_it_is_no_longer_being_written() {
        let writing = Writing::default();
        writing.start(1);
        assert!(!writing.forgotten(1), "still being written: its writer removes it");
        assert!(writing.done(1));
        writing.start(2);
        assert!(!writing.done(2), "nobody asked: it stays");
        assert!(writing.forgotten(2), "written: removed at once");
    }

    #[test]
    fn a_full_socket_keeps_what_is_unsent_and_only_a_lost_display_fails() {
        struct Callbacks;
        impl Dispatch<wayland_client::protocol::wl_callback::WlCallback, ()> for Callbacks {
            fn event(
                _: &mut Self,
                _: &wayland_client::protocol::wl_callback::WlCallback,
                _: wayland_client::protocol::wl_callback::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
        let (ours, mut display) = UnixStream::pair().unwrap();
        rustix::net::sockopt::set_socket_send_buffer_size(&ours, 4096).unwrap();
        let conn = Connection::from_socket(ours).unwrap();
        let queue = conn.new_event_queue::<Callbacks>();
        // Far more than the socket holds: each sync is 12 bytes.
        let syncs = 10_000;
        for _ in 0..syncs {
            conn.display().sync(&queue.handle(), ());
        }
        assert_eq!(flush(&conn), Ok(true), "the display is behind");
        display.set_nonblocking(true).unwrap();
        let mut received = 0;
        let mut buffer = vec![0; 1 << 16];
        while received < syncs * 12 {
            match display.read(&mut buffer) {
                Ok(n) => received += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    flush(&conn).unwrap();
                }
                Err(e) => panic!("{e}"),
            }
        }
        assert_eq!(received, syncs * 12, "every request arrives, once");
        assert_eq!(flush(&conn), Ok(false));
        conn.display().sync(&queue.handle(), ());
        drop(display);
        assert!(flush(&conn).is_err(), "the display is gone");
    }

    #[test]
    fn a_stored_upload_is_removed_with_its_directory() {
        let scratch = Scratch::new("uploads");
        let (read, write) = rustix::pipe::pipe().unwrap();
        std::fs::File::from(write).write_all(b"bytes").unwrap();
        let path = store(scratch.path(), 7, read, "a/b.txt", 5).unwrap();
        assert_eq!(path, format!("{}/7/a_b.txt", scratch.path()));
        assert_eq!(std::fs::read(&path).unwrap(), b"bytes");
        remove(scratch.path(), 7);
        assert!(!std::path::Path::new(&format!("{}/7", scratch.path())).exists());
        // Already gone: nothing to do.
        remove(scratch.path(), 7);
    }
}
