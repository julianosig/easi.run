//! The fixed per-session templates of `docs/topology.md`, turned into Docker Engine API bodies.
//!
//! Nothing here talks to Docker. Every container body passes `guard::check_container` before it is returned, and the
//! tests below prove that every template does and that the guard refuses each way of widening one.

use std::collections::HashMap;

use bollard::exec::CreateExecOptions;
use bollard::models::{
    ContainerCreateBody, EndpointSettings, HostConfig, HostConfigCgroupnsModeEnum, HostConfigLogConfig, Mount,
    MountType, MountVolumeOptions, NetworkCreateRequest, NetworkingConfig, ResourcesUlimits, VolumeCreateRequest,
};
use display_protocol::browser;
use display_protocol::session::SessionId;
use serde::Deserialize;

use crate::guard::{check_container, check_exec};
use crate::image::Images;

pub const LABEL_SESSION: &str = "run.easi.session";
pub const LABEL_ROLE: &str = "run.easi.role";
/// Which installation a resource belongs to. Every name starts with the instance and every cleanup filters on it, so
/// two installations on one Docker Engine (a development stack and the public demo) never see each other's sessions.
pub const LABEL_INSTANCE: &str = "run.easi.instance";

/// The agent's one exec, in the agent container (see [`Exec`]).
pub const AGENT_EXEC: &str = "/usr/local/bin/agent-mcp";
/// The browser's launcher, whose two profile commands are the browser container's only execs (see [`Exec`]).
pub const LAUNCHER: &str = "/usr/local/bin/browser-launch";

pub(crate) const UID_BROWSER: u32 = 10001;
pub(crate) const UID_DISPLAY: u32 = 10002;
pub(crate) const UID_PROXY: u32 = 10003;
pub(crate) const UID_ADMIN: u32 = 10004;
const UID_AGENT: u32 = 10005;
pub(crate) const UID_RUNNER: u32 = 10007;
/// The CDP relay's uid, and the group its socket and the browser's share (see [`Role::Cdp`]).
pub(crate) const UID_CDP: u32 = 10008;
pub(crate) const GID_CDP: u32 = 10017;
pub(crate) const GID_WAYLAND: u32 = 10011;
pub(crate) use display_protocol::browser::BUS_GID as GID_BUS;
pub(crate) const GID_AGENT_SOCKETS: u32 = 10013;
pub(crate) const GID_STREAMS: u32 = 10014;
pub(crate) const GID_PROXY: u32 = 10016;

pub(crate) const MIB: i64 = 1024 * 1024;

/// Paths inside `display`; `display/src/main.rs` reads them from its environment.
pub(crate) const DISPLAY_BROWSER_DIR: &str = "/run/display/browser";
pub(crate) const DISPLAY_AGENT_DIR: &str = "/run/display/agent";
pub(crate) const DISPLAY_STREAM_DIR: &str = "/run/display/stream";
/// Paths inside `browser` (and the bus directory inside `agent`).
pub(crate) use display_protocol::browser::{BUS_DIR, WAYLAND_DIR as BROWSER_WAYLAND_DIR};
/// The privileged Wayland and injection sockets inside `agent`.
pub(crate) const AGENT_DIR: &str = "/run/agent";
/// The proxy's socket: in `proxy`, and (read-only) in `browser`.
pub(crate) const PROXY_DIR: &str = "/run/proxy";
pub(crate) const BROWSER_PROXY_DIR: &str = "/run/browser/proxy";
/// The CDP socket's directory: in the relay (read-only), and in the browser, whose launcher makes the socket there.
pub(crate) const CDP_DIR: &str = "/run/cdp";
pub(crate) const BROWSER_CDP_DIR: &str = "/run/browser/cdp";
/// The relay's one port, inside its container, which Docker publishes on the host's loopback at a port of
/// [`CDP_HOST_PORTS`]: the first free one, which the creation's answer gives.
pub const CDP_PORT: &str = "9222/tcp";
pub(crate) const CDP_LISTEN: &str = "0.0.0.0:9222";
/// The host's ports a session's CDP may take, one each: as many as the controller's most sessions.
pub const CDP_HOST_PORTS: &str = "9222-9237";

/// Paths inside `runner`: the account's home, the runner proxy's socket, and the admin's MCP socket for this chat. The
/// image's `runner-start` and `runner-chat` read them as they are written here.
pub(crate) const RUNNER_HOME: &str = "/home/runner";
pub(crate) const RUNNER_PROXY_DIR: &str = "/run/chat/proxy";
pub(crate) const RUNNER_MCP_DIR: &str = "/run/chat/mcp";
/// The session's folder where the image has an empty one of the runner's own: a new folder takes its ownership there,
/// as an account's home does at [`RUNNER_HOME`]. The program works in it at its place in the home (see
/// [`runner_place`]), the path its conversations are kept by.
pub(crate) const RUNNER_FOLDER: &str = "/run/chat/work";
/// The account's home once more, without the session's folder over its place: what the account kept in that place
/// before sessions had a folder is there, for `runner-chat` to move into the folder.
pub(crate) const RUNNER_HOME_BELOW: &str = "/run/chat/home";
/// The conversations of the session's chats, every account's: a volume of the place's own, beside its folder and not
/// in it, so that whatever empties the folder leaves them. Each program writes its own there through a link in its
/// home (`runner-settle`).
pub(crate) const RUNNER_CHATS: &str = "/run/chat/chats";
/// Where `settle` has the other accounts' homes, each under its account's id.
pub(crate) const RUNNER_OTHERS: &str = "/run/chat/others";
/// The most other accounts a chat's start settles: as many as the admin keeps, less the chat's own.
pub const MAX_OTHERS: usize = 31;
/// The execs of `runner`: the terminal's attachment to the program its `runner-start` runs, and the count of what the
/// session's folder takes on disk (see [`Exec`]).
pub const RUNNER_ATTACH: &str = "/usr/local/bin/runner-attach";
pub const RUNNER_USAGE: &str = "/usr/local/bin/runner-usage";
/// The execs of the messages between chats that collaborate (see [`Exec::ChatSay`]).
pub const RUNNER_SAY: &str = "/usr/local/bin/runner-say";
pub const RUNNER_SEND: &str = "/usr/local/bin/runner-send";
pub const RUNNER_RECEIVE: &str = "/usr/local/bin/runner-receive";
/// The local address `runner-start` forwards to the runner proxy's socket.
const RUNNER_PROXY_URL: &str = "http://127.0.0.1:3128";
/// What the programs in `runner` reach directly: the servers they run themselves, on its own loopback.
const RUNNER_LOCAL: &str = "localhost,127.0.0.1,::1";
/// The `PATH` in `runner`: the home's own programs first, where the vendors' installers put them.
const RUNNER_PATH: &str = "/home/runner/.local/bin:/usr/local/bin:/usr/bin:/bin";
/// What a [`Vol::RunnerProxy`] is named after `<instance>-<id>-`, and the role label of an account's home.
const ACCOUNT: &str = "account";
/// The label naming the account a home belongs to: a home carries no session's label, so no session's teardown and no
/// cleanup at start touches it. Only `account_remove`, and the uninstall, which removes the instance's volumes, do.
pub const LABEL_ACCOUNT: &str = "run.easi.account";
/// What a session's folder is named after `<instance>-`, and its role label.
const FOLDER: &str = "folder";
/// The label naming the place a folder is of. As a home, a folder carries no session's label: it outlives every
/// session, and nothing but the uninstall removes it.
pub const LABEL_PLACE: &str = "run.easi.place";
/// What the keep of a place's conversations is named after `<instance>-`, and its role label: a volume as the folder.
const CHATS: &str = "chats";

const NOEXEC_TMPFS: &str = "rw,noexec,nosuid,nodev";

/// Everything the templates need besides the request: fixed at start from the environment.
#[derive(Clone, Debug)]
pub struct Fixed {
    /// This installation's name (`CONTROLLER_INSTANCE`): the prefix of every resource name and the value of
    /// [`LABEL_INSTANCE`].
    pub instance: String,
    pub images: Images,
    /// The browser container's CPU and memory limits.
    pub browser: BrowserLimits,
    /// A chat's memory limit (`CONTROLLER_CHAT_MEMORY_MIB`), what its program and the commands it runs share.
    pub chat_memory_mib: i64,
    /// The tabs each browser may keep (`CONTROLLER_BROWSER_MAX_TABS`): a new one past them closes as it opens.
    pub browser_max_tabs: u16,
    /// The browser seccomp profile, passed inline as `seccomp=<json>`.
    pub browser_seccomp: String,
    /// The long-lived `streams` volume; each display sees only its session's subpath.
    pub streams_volume: String,
    /// The benchmark fixture host, in the bench profile only.
    pub bench: Option<Bench>,
    /// The displays' background color (`CONTROLLER_DISPLAY_BACKGROUND`, `#rrggbb`), when not their own default.
    pub display_background: Option<String>,
    /// The displays' logo (`CONTROLLER_DISPLAY_LOGO_FILE`), as `DISPLAY_LOGO` carries it, when not their own.
    pub display_logo: Option<String>,
    /// The private network allowlist (`CONTROLLER_PRIVATE_ALLOW`), if any: the proxy of every session that leaves
    /// directly gets it as `PROXY_PRIVATE_ALLOW`.
    pub private_allow: Option<String>,
}

/// The browser container's limits. The defaults are the measured balance: 2 CPUs lift a full-screen repaint from 27 to
/// 32 fps, the measured step with the largest marginal gain (3 CPUs add 3 fps for 0.7 CPU more), while scrolling,
/// animation, video, and a 1080p YouTube video do not change with the browser's CPUs. A limit is a ceiling, not a
/// reservation. 2 GiB holds heavy pages; a YouTube video takes about 270 MiB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrowserLimits {
    pub cpus_milli: i64,
    pub memory_mib: i64,
}

impl Default for BrowserLimits {
    fn default() -> BrowserLimits {
        BrowserLimits { cpus_milli: 2000, memory_mib: 2048 }
    }
}

impl BrowserLimits {
    /// Limits from `CPUS` (a decimal number of CPUs, 0.5 to 16) and `MEMORY_MIB` (1024 to 65536), each defaulting when
    /// absent.
    pub fn parse(cpus: Option<&str>, memory_mib: Option<&str>) -> Result<BrowserLimits, String> {
        let mut limits = BrowserLimits::default();
        if let Some(text) = cpus {
            let value: f64 = text.trim().parse().map_err(|_| format!("browser CPUs must be a number, not {text:?}"))?;
            if !(0.5..=16.0).contains(&value) {
                return Err(format!("browser CPUs must be 0.5 to 16, not {text:?}"));
            }
            limits.cpus_milli = (value * 1000.0).round() as i64;
        }
        if let Some(text) = memory_mib {
            let value: i64 = text.trim().parse().map_err(|_| format!("browser memory must be MiB, not {text:?}"))?;
            if !(1024..=65536).contains(&value) {
                return Err(format!("browser memory must be 1024 to 65536 MiB, not {text:?}"));
            }
            limits.memory_mib = value;
        }
        Ok(limits)
    }
}

/// The bench profile's one exception: the session's proxy joins the fixture network and admits exactly the fixture
/// host's name and address, and Chromium accepts the fixture certificate's key despite its errors.
#[derive(Clone, Debug)]
pub struct Bench {
    pub network: String,
    /// `name=ipv4`, passed to the proxy as `PROXY_BENCH_FIXTURE`.
    pub fixture: String,
    /// Where the fixture host publishes its certificate's SPKI SHA-256 (base64).
    pub spki_file: std::path::PathBuf,
    /// The CPU lanes a benchmark may place a session in; none outside a measured benchmark.
    pub lanes: Vec<Lane>,
    /// The public demo's walled garden (`CONTROLLER_BENCH_FIXTURE_ONLY`): every session proxy sends every destination
    /// to the fixture and nowhere else, and the session's networks are internal, so not even a proxy fault reaches out.
    pub fixture_only: bool,
}

/// One benchmark lane: the CPUs the browser and the display run on, and the memory node of both, as cpuset lists
/// (`2,50`). Placement only narrows where a session runs; its CPU quota stays the template's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lane {
    pub browser: String,
    pub display: String,
    pub mems: String,
}

impl Lane {
    /// One lane from `BROWSER/DISPLAY/MEMS`, each a cpuset list of numbers, ranges, and commas.
    pub fn parse(text: &str) -> Result<Lane, String> {
        let list = |s: &str| {
            !s.is_empty()
                && s.len() <= 64
                && s.split(',').all(|part| {
                    let mut ends = part.splitn(2, '-');
                    ends.all(|n| !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()))
                })
        };
        match text.split('/').collect::<Vec<_>>()[..] {
            [browser, display, mems] if list(browser) && list(display) && list(mems) => {
                Ok(Lane { browser: browser.into(), display: display.into(), mems: mems.into() })
            }
            _ => Err(format!("a bench lane is BROWSER/DISPLAY/MEMS cpuset lists, not {text:?}")),
        }
    }
}

/// Where a role of this session runs: `(cpus, mems)` for the browser and the display of a session placed in a bench
/// lane, `None` otherwise. A lane the profile does not declare is an error.
pub fn placement(fixed: &Fixed, spec: &Spec, role: Role) -> Result<Option<(String, String)>, String> {
    let Some(index) = spec.lane else { return Ok(None) };
    let lane = fixed
        .bench
        .as_ref()
        .and_then(|b| b.lanes.get(usize::from(index)))
        .ok_or_else(|| format!("refused: no bench lane {index}"))?;
    Ok(match role {
        Role::Browser => Some((lane.browser.clone(), lane.mems.clone())),
        Role::Display => Some((lane.display.clone(), lane.mems.clone())),
        Role::Proxy | Role::Agent | Role::Check | Role::Runner | Role::RunnerProxy | Role::Settle | Role::Cdp => None,
    })
}

/// A base64 SHA-256, as Chromium's `--ignore-certificate-errors-spki-list` takes it.
pub fn valid_spki(text: &str) -> bool {
    text.len() == 44 && text.ends_with('=') && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
}

/// A validated session request.
#[derive(Clone, Debug)]
pub struct Spec {
    pub session: SessionId,
    pub url: String,
    pub devtools: bool,
    pub width: u32,
    pub height: u32,
    pub timezone: String,
    pub languages: Vec<String>,
    /// The refresh its screen advertises while nobody watches, and at the most.
    pub idle_fps: u8,
    pub max_fps: u8,
    /// The fixture certificate's SPKI hash, read at creation in the bench profile.
    pub bench_spki: Option<String>,
    /// The bench lane this session runs in (see [`Lane`]), if any.
    pub lane: Option<u8>,
    /// The upstream proxy the session's proxy dials through; it reaches the proxy on its standard input only.
    pub egress: Option<egress::Upstream>,
    /// Chrome in kiosk mode (the bench profile only, for the benchmark's like-for-like screen).
    pub kiosk: bool,
    /// The admin requires the walled garden for this session (the public demo).
    pub walled: bool,
    /// The session starts from a saved profile (see [`Exec`]).
    pub profile: bool,
    /// Its Chrome's DevTools reachable on the host's loopback, through the CDP relay (see [`Role::Cdp`]): DevTools mode
    /// only, never in the walled garden.
    pub cdp: bool,
    /// The chat running beside the session, while one does (`chat_start`): never part of creating a session.
    pub chat: Option<Chat>,
}

/// The program a chat runs, unmodified, as its vendor's installer put it in the account's home.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Product {
    Claude,
    Codex,
    /// Google's Antigravity CLI, by its command's name.
    Agy,
    /// Meta's Muse Code, by its command's name.
    Muse,
}

impl Product {
    pub fn name(self) -> &'static str {
        match self {
            Product::Claude => "claude",
            Product::Codex => "codex",
            Product::Agy => "agy",
            Product::Muse => "muse",
        }
    }
}

/// A session's chat: the account whose home it runs with, its program, and the place in that home it works in, where
/// it finds the conversation it had there before.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Chat {
    pub account: String,
    pub product: Product,
    pub place: String,
    /// The other accounts whose homes exist: what each has of the place is brought to the session's folder and its
    /// conversations' keep before the chat starts (see [`Role::Settle`]).
    #[serde(default)]
    pub others: Vec<String>,
}

/// Whether `place` can name a chat's place in a home: 12 to 16 lowercase hex digits (a session's id, or its saved
/// profile's), safe as a directory name.
pub fn valid_place(place: &str) -> bool {
    (12..=16).contains(&place.len()) && place.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether `id` can name an account: 16 lowercase hex digits, safe in a volume's name.
pub fn valid_account(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Spec {
    /// What an egress check's templates read: its id, in a session's place, and nothing else (the rest stays empty).
    pub fn check(id: SessionId) -> Spec {
        Spec {
            session: id,
            url: String::new(),
            devtools: false,
            width: 0,
            height: 0,
            timezone: String::new(),
            languages: Vec::new(),
            idle_fps: 0,
            max_fps: 0,
            bench_spki: None,
            lane: None,
            egress: None,
            kiosk: false,
            walled: false,
            profile: false,
            cdp: false,
            chat: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Display,
    Proxy,
    Browser,
    Agent,
    /// An egress check's one container (`check_egress`), never a session's: the proxy image in its check mode, on a
    /// network of its own made as a session's is, so the upstream is reached from where a session's proxy reaches it.
    Check,
    /// A chat's program, in the account's home, with no network: only its own proxy, and the admin's MCP socket.
    Runner,
    /// A chat's own way out: the proxy image on the session's network, never through the session's upstream.
    RunnerProxy,
    /// Before a chat starts, for the other accounts: the runner image with their homes, the place's folder and its
    /// conversations' keep, and nothing else (no network, no program of any vendor), which brings what each has of
    /// the place to where every account's chat finds it, then exits.
    Settle,
    /// A session's CDP relay, when it asked for one: the proxy image in its relay mode, alone on a network of its own,
    /// whose one port Docker publishes on the host's loopback, carrying each connection unchanged to the socket the
    /// browser's launcher serves Chrome's DevTools on.
    Cdp,
}

impl Role {
    /// The roles every session has (a CDP relay is one only a session that asked for CDP adds), for the tests that hold
    /// each to its template (`build` makes them, the agent after the browser whose namespaces it joins).
    #[cfg(test)]
    pub const ORDER: [Role; 4] = [Role::Display, Role::Proxy, Role::Browser, Role::Agent];

    pub fn name(self) -> &'static str {
        match self {
            Role::Display => "display",
            Role::Proxy => "proxy",
            Role::Browser => "browser",
            Role::Agent => "agent",
            Role::Check => "check",
            Role::Runner => "runner",
            Role::RunnerProxy => "runner-proxy",
            Role::Settle => "settle",
            Role::Cdp => "cdp",
        }
    }
}

/// The role of the session's egress network, the proxy's way out (the browser has none; a CDP relay has its own): the
/// end of its name, and its label.
const EGRESS: &str = "egress";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vol {
    Wayland,
    Agent,
    Bus,
    Proxy,
    /// A chat's proxy socket: made with the chat, so never among [`Vol::ORDER`].
    RunnerProxy,
    /// The CDP socket's directory, in a session that asked for CDP only: never among [`Vol::ORDER`].
    Cdp,
}

impl Vol {
    pub const ORDER: [Vol; 4] = [Vol::Wayland, Vol::Agent, Vol::Bus, Vol::Proxy];

    fn role(self) -> &'static str {
        match self {
            Vol::Wayland => "wayland",
            Vol::Agent => "agent",
            Vol::Bus => "bus",
            Vol::Proxy => "proxy",
            Vol::RunnerProxy => "runner-proxy",
            Vol::Cdp => "cdp",
        }
    }

    /// Owner, group, mode, and size of the tmpfs root.
    fn tmpfs(self) -> (u32, u32, &'static str, &'static str) {
        match self {
            Vol::Wayland => (UID_DISPLAY, GID_WAYLAND, "0750", "1m"),
            Vol::Agent => (UID_DISPLAY, GID_AGENT_SOCKETS, "0750", "1m"),
            Vol::Bus => (UID_BROWSER, GID_BUS, "0750", "8m"),
            Vol::Proxy | Vol::RunnerProxy => (UID_PROXY, GID_PROXY, "0750", "1m"),
            Vol::Cdp => (UID_BROWSER, GID_CDP, "0750", "1m"),
        }
    }
}

/// A chat's program: what it may use at most. Both programs take about 150 MiB idle; what they run may take the rest.
pub(crate) const RUNNER_CPUS_MILLI: i64 = 2000;
/// A chat's memory unless `CONTROLLER_CHAT_MEMORY_MIB` sets it: 1 GiB ran out under a long conversation's builds.
pub const CHAT_MEMORY_MIB: i64 = 2048;
/// The tabs a browser keeps unless `CONTROLLER_BROWSER_MAX_TABS` says otherwise: a task's few, with room to spare, while
/// each tab takes from the browser's memory.
pub const BROWSER_MAX_TABS: u16 = 8;
pub(crate) const RUNNER_PIDS: i64 = 512;

/// The directory of the streams volume that holds a chat's MCP socket, which the admin makes and serves.
pub fn chat_directory(session: &SessionId) -> String {
    format!("chat-{session}")
}

fn labels(instance: &str, session: &SessionId, role: &str) -> HashMap<String, String> {
    HashMap::from([
        (LABEL_INSTANCE.to_owned(), instance.to_owned()),
        (LABEL_SESSION.to_owned(), session.to_string()),
        (LABEL_ROLE.to_owned(), role.to_owned()),
    ])
}

/// The prefix every resource of one session's name starts with.
pub fn session_prefix(instance: &str, session: &SessionId) -> String {
    format!("{instance}-{session}-")
}

pub fn container_name(instance: &str, session: &SessionId, role: Role) -> String {
    format!("{}{}", session_prefix(instance, session), role.name())
}

pub fn network_name(instance: &str, session: &SessionId) -> String {
    format!("{}{EGRESS}", session_prefix(instance, session))
}

/// The CDP relay's network, in a session that asked for CDP.
pub fn cdp_network_name(instance: &str, session: &SessionId) -> String {
    format!("{}{}", session_prefix(instance, session), Role::Cdp.name())
}

pub fn volume_name(instance: &str, session: &SessionId, vol: Vol) -> String {
    format!("{}{}", session_prefix(instance, session), vol.role())
}

/// Every session's egress bridge's host interface is named `er-<session>` (15 bytes, the kernel's limit; a CDP relay's
/// bridge alone is `ec-<session>`, see [`cdp_network_body`]), so one host rule,
/// `iptables -t raw -I PREROUTING 1 -i er-+ -m addrtype --dst-type LOCAL -j DROP`, keeps sessions from the addresses
/// the host holds, which the proxy's public-address policy admits for a public one: in the raw table, before Docker's
/// port redirects, so the ports Docker publishes there are covered too.
pub const BRIDGE_PREFIX: &str = "er-";
const BRIDGE_NAME: &str = "com.docker.network.bridge.name";

pub fn bridge_name(session: &SessionId) -> String {
    format!("{BRIDGE_PREFIX}{session}")
}

/// The session network; `internal` (the demo's walled garden) gives it no route off the host.
pub fn network_body(instance: &str, session: &SessionId, internal: bool) -> NetworkCreateRequest {
    NetworkCreateRequest {
        name: network_name(instance, session),
        driver: Some("bridge".to_owned()),
        options: Some(HashMap::from([(BRIDGE_NAME.to_owned(), bridge_name(session))])),
        internal: Some(internal),
        attachable: Some(false),
        enable_ipv4: Some(true),
        enable_ipv6: Some(false),
        labels: Some(labels(instance, session, EGRESS)),
        ..Default::default()
    }
}

/// The CDP relay's bridge's host interface, `ec-<session>`: outside the `er-+` rule, which would drop the replies the
/// relay sends Docker's published port on the host. The relay dials nothing: it carries what the host's loopback sends
/// its port to the browser's socket, whose path is fixed, so no destination is anyone's to choose.
const CDP_BRIDGE_PREFIX: &str = "ec-";

/// The CDP relay's network: a bridge of its own, never internal (Docker publishes no port of an internal network).
pub fn cdp_network_body(instance: &str, session: &SessionId) -> NetworkCreateRequest {
    NetworkCreateRequest {
        name: cdp_network_name(instance, session),
        options: Some(HashMap::from([(BRIDGE_NAME.to_owned(), format!("{CDP_BRIDGE_PREFIX}{session}"))])),
        labels: Some(labels(instance, session, Role::Cdp.name())),
        ..network_body(instance, session, false)
    }
}

/// The relay's published port: its one port, on the host's loopback alone, at the first free port of the range.
pub fn cdp_port_bindings() -> bollard::models::PortMap {
    HashMap::from([(
        CDP_PORT.to_owned(),
        Some(vec![bollard::models::PortBinding {
            host_ip: Some("127.0.0.1".to_owned()),
            host_port: Some(CDP_HOST_PORTS.to_owned()),
        }]),
    )])
}

/// An egress check's network: a session network in all but its role label, so what a check leaves is told apart.
pub fn check_network_body(instance: &str, check: &SessionId) -> NetworkCreateRequest {
    NetworkCreateRequest {
        labels: Some(labels(instance, check, Role::Check.name())),
        ..network_body(instance, check, false)
    }
}

pub fn volume_body(instance: &str, session: &SessionId, vol: Vol) -> VolumeCreateRequest {
    let (uid, gid, mode, size) = vol.tmpfs();
    let options = format!("uid={uid},gid={gid},mode={mode},size={size},noexec,nosuid,nodev");
    VolumeCreateRequest {
        name: Some(volume_name(instance, session, vol)),
        driver: Some("local".to_owned()),
        driver_opts: Some(HashMap::from([
            ("type".to_owned(), "tmpfs".to_owned()),
            ("device".to_owned(), "tmpfs".to_owned()),
            ("o".to_owned(), options),
        ])),
        labels: Some(labels(instance, session, vol.role())),
        ..Default::default()
    }
}

/// An account's home: a volume of its own that outlives every session, named for the account alone.
pub fn account_volume_name(instance: &str, account: &str) -> String {
    format!("{instance}-{ACCOUNT}-{account}")
}

/// An account's home as Docker makes it: an ordinary local volume, so the programs in it run, and what they keep stays.
pub fn account_volume_body(instance: &str, account: &str) -> VolumeCreateRequest {
    VolumeCreateRequest {
        name: Some(account_volume_name(instance, account)),
        driver: Some("local".to_owned()),
        labels: Some(HashMap::from([
            (LABEL_INSTANCE.to_owned(), instance.to_owned()),
            (LABEL_ROLE.to_owned(), ACCOUNT.to_owned()),
            (LABEL_ACCOUNT.to_owned(), account.to_owned()),
        ])),
        ..Default::default()
    }
}

/// A place's folder: a volume of its own, the same one for every account that chats in the place (a saved session, in
/// each of its runs, or else one session), named for the place alone.
pub fn folder_volume_name(instance: &str, place: &str) -> String {
    format!("{instance}-{FOLDER}-{place}")
}

/// A place's folder as Docker makes it: an ordinary local volume, as an account's home is.
pub fn folder_volume_body(instance: &str, place: &str) -> VolumeCreateRequest {
    VolumeCreateRequest {
        name: Some(folder_volume_name(instance, place)),
        driver: Some("local".to_owned()),
        labels: Some(HashMap::from([
            (LABEL_INSTANCE.to_owned(), instance.to_owned()),
            (LABEL_ROLE.to_owned(), FOLDER.to_owned()),
            (LABEL_PLACE.to_owned(), place.to_owned()),
        ])),
        ..Default::default()
    }
}

/// The keep of a place's conversations: a volume of its own, as its folder is.
pub fn chats_volume_name(instance: &str, place: &str) -> String {
    format!("{instance}-{CHATS}-{place}")
}

pub fn chats_volume_body(instance: &str, place: &str) -> VolumeCreateRequest {
    VolumeCreateRequest {
        name: Some(chats_volume_name(instance, place)),
        driver: Some("local".to_owned()),
        labels: Some(HashMap::from([
            (LABEL_INSTANCE.to_owned(), instance.to_owned()),
            (LABEL_ROLE.to_owned(), CHATS.to_owned()),
            (LABEL_PLACE.to_owned(), place.to_owned()),
        ])),
        ..Default::default()
    }
}

/// Where a chat's program works: its place in the home, which is the session's folder.
pub(crate) fn runner_place(place: &str) -> String {
    format!("{RUNNER_HOME}/work/{place}")
}

fn volume(source: String, target: &str, read_only: bool, subpath: Option<String>) -> Mount {
    Mount {
        typ: Some(MountType::VOLUME),
        source: Some(source),
        target: Some(target.to_owned()),
        read_only: Some(read_only),
        // Never copy the image's directory (and its ownership) into the volume.
        volume_options: Some(MountVolumeOptions { no_copy: Some(true), subpath, ..Default::default() }),
        ..Default::default()
    }
}

fn tmpfs(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries.iter().map(|(path, extra)| ((*path).to_owned(), format!("{NOEXEC_TMPFS},{extra}"))).collect()
}

/// The uid that runs the agent: its own uid by default, Chromium's in DevTools mode (docs/agent-compatibility.md).
pub fn agent_uid(devtools: bool) -> u32 {
    if devtools { UID_BROWSER } else { UID_AGENT }
}

/// The user string of the agent container and of its one exec.
pub fn agent_user(devtools: bool) -> String {
    let uid = agent_uid(devtools);
    format!("{uid}:{uid}")
}

/// The period over which a container's CPU share is measured, in microseconds. Short: a container that spends its
/// quota early in a period (its threads busy on many cores at once) pauses until the next, and a 100 ms period would
/// pause its sound and input threads for most of one.
pub(crate) const CPU_PERIOD_US: i64 = 10_000;

/// A share of `cpus_milli` thousandths of a CPU, as CPU time per [`CPU_PERIOD_US`], in microseconds.
pub(crate) fn cpu_quota_us(cpus_milli: i64) -> i64 {
    cpus_milli * CPU_PERIOD_US / 1000
}

/// The display's CPU: two, so a recording encodes beside the live stream on a core of its own; one in a benchmark
/// lane, which measures it against a baseline at the same budget.
pub(crate) fn display_cpus_milli(spec: &Spec) -> i64 {
    if spec.lane.is_some() { 1000 } else { 2000 }
}

/// A container's limits, soft and hard, whatever the daemon's defaults. A core limit of 1 in every container, which the
/// kernel takes as no core dump at all: it writes no core file (1 byte is below any core's size) and pipes nothing to a
/// collector the host's core pattern names (fs/coredump.c aborts a piped dump at a limit of 1), so no crashed process's
/// memory, a page's cookies or what the person typed among it, reaches the host's disk. The proxy, the browser launcher
/// and the agent's idle process are also non-dumpable. The display also gets room for the descriptors it may hold at
/// once (`MAX_OPEN_FDS` in display/src/limits.rs, which it sets as its soft limit at startup, refusing to start where
/// the hard limit is lower; a test holds this limit at or above it).
pub(crate) fn ulimits(role: Role) -> Vec<ResourcesUlimits> {
    const NOFILE: i64 = 32768;
    let limit =
        |name: &str, value| ResourcesUlimits { name: Some(name.to_owned()), soft: Some(value), hard: Some(value) };
    let mut limits = vec![limit("core", 1)];
    if role == Role::Display {
        limits.push(limit("nofile", NOFILE));
    }
    limits
}

/// The hardening every container shares.
fn hardened(cpus_milli: i64, memory_mib: i64, pids: i64, network_mode: String) -> HostConfig {
    HostConfig {
        cpu_period: Some(CPU_PERIOD_US),
        cpu_quota: Some(cpu_quota_us(cpus_milli)),
        memory: Some(memory_mib * MIB),
        memory_swap: Some(memory_mib * MIB),
        pids_limit: Some(pids),
        init: Some(true),
        readonly_rootfs: Some(true),
        privileged: Some(false),
        cap_drop: Some(vec!["ALL".to_owned()]),
        cap_add: None,
        security_opt: Some(vec!["no-new-privileges:true".to_owned()]),
        network_mode: Some(network_mode),
        ipc_mode: Some("private".to_owned()),
        cgroupns_mode: Some(HostConfigCgroupnsModeEnum::PRIVATE),
        publish_all_ports: Some(false),
        log_config: Some(HostConfigLogConfig {
            typ: Some("local".to_owned()),
            config: Some(HashMap::from([
                ("max-size".to_owned(), "10m".to_owned()),
                ("max-file".to_owned(), "3".to_owned()),
            ])),
        }),
        ..Default::default()
    }
}

fn groups(ids: &[u32]) -> Option<Vec<String>> {
    Some(ids.iter().map(u32::to_string).collect())
}

fn env(pairs: &[(&str, String)]) -> Option<Vec<String>> {
    Some(pairs.iter().map(|(k, v)| format!("{k}={v}")).collect())
}

/// The create body of one role. `browser_id` is the browser container's id, required for the agent.
pub fn container_body(
    fixed: &Fixed,
    spec: &Spec,
    role: Role,
    browser_id: Option<&str>,
) -> Result<ContainerCreateBody, String> {
    let s = &spec.session;
    let mut body = ContainerCreateBody {
        labels: Some(labels(&fixed.instance, s, role.name())),
        network_disabled: None,
        attach_stdin: Some(false),
        attach_stdout: Some(false),
        attach_stderr: Some(false),
        open_stdin: Some(false),
        tty: Some(false),
        ..Default::default()
    };
    let egress = network_name(&fixed.instance, s);
    // The proxy and its check sit on the same networks: the session's egress, and the benchmark's when there is one.
    body.networking_config = matches!(role, Role::Proxy | Role::Check | Role::RunnerProxy).then(|| {
        let mut endpoints = HashMap::from([(egress.clone(), EndpointSettings::default())]);
        if let Some(bench) = &fixed.bench {
            endpoints.insert(bench.network.clone(), EndpointSettings::default());
        }
        NetworkingConfig { endpoints_config: Some(endpoints) }
    });
    if role == Role::Cdp {
        let endpoints = HashMap::from([(cdp_network_name(&fixed.instance, s), EndpointSettings::default())]);
        body.networking_config = Some(NetworkingConfig { endpoints_config: Some(endpoints) });
    }
    match role {
        Role::Display => {
            let agent_uid = agent_uid(spec.devtools);
            body.image = Some(fixed.images.display.clone());
            body.user = Some(format!("{UID_DISPLAY}:{UID_DISPLAY}"));
            let mut vars = vec![
                ("DISPLAY_OUTPUT", format!("{}x{}", spec.width, spec.height)),
                ("DISPLAY_IDLE_FPS", spec.idle_fps.to_string()),
                ("DISPLAY_MAX_FPS", spec.max_fps.to_string()),
                ("DISPLAY_BROWSER_SOCKET", format!("{DISPLAY_BROWSER_DIR}/{}", browser::WAYLAND_SOCKET)),
                ("DISPLAY_BROWSER_UID", UID_BROWSER.to_string()),
                ("DISPLAY_AGENT_SOCKET", format!("{DISPLAY_AGENT_DIR}/wayland-0")),
                ("DISPLAY_INJECT_SOCKET", format!("{DISPLAY_AGENT_DIR}/cua-inject")),
                ("DISPLAY_AGENT_UID", agent_uid.to_string()),
                ("DISPLAY_STREAM_SOCKET", format!("{DISPLAY_STREAM_DIR}/display.sock")),
                ("DISPLAY_ADMIN_UID", UID_ADMIN.to_string()),
                ("DISPLAY_AUDIO_FIFO", format!("{DISPLAY_BROWSER_DIR}/{}", browser::AUDIO_FIFO)),
            ];
            if let Some(color) = &fixed.display_background {
                vars.push(("DISPLAY_BACKGROUND", color.clone()));
            }
            if let Some(logo) = &fixed.display_logo {
                vars.push(("DISPLAY_LOGO", logo.clone()));
            }
            body.env = env(&vars);
            let mut host = hardened(display_cpus_milli(spec), 512, 256, "none".to_owned());
            host.group_add = groups(&[GID_WAYLAND, GID_AGENT_SOCKETS, GID_STREAMS]);
            host.tmpfs = Some(tmpfs(&[("/tmp", "size=64m")]));
            host.mounts = Some(vec![
                volume(volume_name(&fixed.instance, s, Vol::Wayland), DISPLAY_BROWSER_DIR, false, None),
                volume(volume_name(&fixed.instance, s, Vol::Agent), DISPLAY_AGENT_DIR, false, None),
                volume(fixed.streams_volume.clone(), DISPLAY_STREAM_DIR, false, Some(s.to_string())),
            ]);
            body.host_config = Some(host);
        }
        Role::Proxy => {
            body.image = Some(fixed.images.proxy.clone());
            body.user = Some(format!("{UID_PROXY}:{UID_PROXY}"));
            let mut vars = vec![
                ("PROXY_LISTEN_UNIX", format!("{PROXY_DIR}/proxy.sock")),
                ("PROXY_CLIENT_UID", UID_BROWSER.to_string()),
            ];
            if spec.egress.is_some() {
                // The upstream itself comes on standard input (ops.rs), never in the environment.
                vars.push(("PROXY_UPSTREAM_STDIN", "1".to_owned()));
                body.open_stdin = Some(true);
                body.stdin_once = Some(true);
                body.attach_stdin = Some(true);
            }
            // Only a session that leaves directly: an egress dials from outside the host's own rule.
            if let (Some(allow), None) = (&fixed.private_allow, &spec.egress) {
                vars.push(("PROXY_PRIVATE_ALLOW", allow.clone()));
            }
            if let Some(bench) = &fixed.bench {
                vars.push(("PROXY_BENCH_FIXTURE", bench.fixture.clone()));
                if bench.fixture_only {
                    vars.push(("PROXY_FIXTURE_ONLY", "1".to_owned()));
                }
            }
            body.env = env(&vars);
            let mut host = hardened(500, 128, 256, egress);
            host.group_add = groups(&[GID_PROXY]);
            host.sysctls = Some(HashMap::from([("net.ipv4.ip_forward".to_owned(), "0".to_owned())]));
            host.tmpfs = Some(tmpfs(&[("/tmp", "size=8m")]));
            host.mounts = Some(vec![volume(volume_name(&fixed.instance, s, Vol::Proxy), PROXY_DIR, false, None)]);
            body.host_config = Some(host);
        }
        Role::Browser => {
            body.image = Some(fixed.images.browser.clone());
            body.user = Some(format!("{UID_BROWSER}:{UID_BROWSER}"));
            body.env = env(&[
                ("BROWSER_URL", spec.url.clone()),
                ("BROWSER_SIZE", format!("{}x{}", spec.width, spec.height)),
                ("BROWSER_TIMEZONE", spec.timezone.clone()),
                ("BROWSER_LANGUAGES", spec.languages.join(",")),
                ("BROWSER_DEVTOOLS", if spec.devtools { "1" } else { "0" }.to_owned()),
                ("BROWSER_PROXY_SOCKET", format!("{BROWSER_PROXY_DIR}/proxy.sock")),
                ("BROWSER_MAX_TABS", fixed.browser_max_tabs.to_string()),
            ]);
            if let (Some(spki), Some(vars)) = (&spec.bench_spki, body.env.as_mut()) {
                vars.push(format!("BROWSER_BENCH_SPKI={spki}"));
            }
            if spec.kiosk {
                if fixed.bench.is_none() {
                    return Err("refused: kiosk sessions are the bench profile's alone".into());
                }
                body.env.get_or_insert_default().push("BROWSER_KIOSK=1".to_owned());
            }
            if spec.profile {
                // Chrome waits for the profile the admin restores (see `Exec`).
                body.env.get_or_insert_default().push("BROWSER_PROFILE=1".to_owned());
            }
            if spec.cdp {
                if !spec.devtools {
                    return Err("refused: CDP needs DevTools mode".into());
                }
                let vars = body.env.get_or_insert_default();
                vars.push(format!("BROWSER_CDP_SOCKET={BROWSER_CDP_DIR}/cdp.sock"));
            }
            let mut host = hardened(fixed.browser.cpus_milli, fixed.browser.memory_mib, 2048, "none".to_owned());
            host.group_add = groups(if spec.cdp {
                &[GID_WAYLAND, GID_BUS, GID_PROXY, GID_CDP]
            } else {
                &[GID_WAYLAND, GID_BUS, GID_PROXY]
            });
            host.shm_size = Some(512 * MIB);
            if let Some(opts) = host.security_opt.as_mut() {
                opts.push(format!("seccomp={}", fixed.browser_seccomp));
            }
            let owned = |size: &str| format!("size={size},uid={UID_BROWSER},gid={UID_BROWSER},mode=0700");
            // The profile reads as an ordinary disk, so pages see the usual storage quota; Chrome keeps each site's
            // storage small (browser/launch) and the browser's memory limit bounds the whole. Files the person
            // uploads are stored by the launcher, the newest within `browser::UPLOAD_ROOM` (the display has the older
            // removed), which this size leaves room around; the browser's memory limit still applies.
            host.tmpfs = Some(tmpfs(&[
                ("/tmp", "size=256m"),
                ("/home/browser", &owned("16g")),
                (browser::DOWNLOAD_DIR, &owned("256m")),
                (browser::UPLOAD_DIR, &owned("1g")),
            ]));
            let mut mounts = vec![
                volume(volume_name(&fixed.instance, s, Vol::Wayland), BROWSER_WAYLAND_DIR, true, None),
                volume(volume_name(&fixed.instance, s, Vol::Bus), BUS_DIR, false, None),
                volume(volume_name(&fixed.instance, s, Vol::Proxy), BROWSER_PROXY_DIR, true, None),
            ];
            if spec.cdp {
                // The launcher makes the CDP socket here.
                mounts.push(volume(volume_name(&fixed.instance, s, Vol::Cdp), BROWSER_CDP_DIR, false, None));
            }
            host.mounts = Some(mounts);
            body.host_config = Some(host);
        }
        Role::Check => {
            body.image = Some(fixed.images.proxy.clone());
            body.user = Some(format!("{UID_PROXY}:{UID_PROXY}"));
            // The upstream comes on standard input (ops.rs), never in the environment; the outcome leaves on standard
            // output, which the controller reads through its attachment.
            body.env = env(&[("PROXY_CHECK", "1".to_owned())]);
            body.open_stdin = Some(true);
            body.stdin_once = Some(true);
            body.attach_stdin = Some(true);
            let mut host = hardened(250, 64, 64, egress);
            host.group_add = Some(Vec::new());
            host.sysctls = Some(HashMap::from([("net.ipv4.ip_forward".to_owned(), "0".to_owned())]));
            host.tmpfs = Some(HashMap::new());
            host.mounts = Some(Vec::new());
            body.host_config = Some(host);
        }
        Role::Cdp => {
            if !spec.cdp || !spec.devtools {
                return Err("refused: the CDP relay belongs to a session in DevTools mode that asked for CDP".into());
            }
            body.image = Some(fixed.images.proxy.clone());
            body.user = Some(format!("{UID_CDP}:{UID_CDP}"));
            body.env = env(&[
                ("PROXY_RELAY_LISTEN", CDP_LISTEN.to_owned()),
                ("PROXY_RELAY_SOCKET", format!("{CDP_DIR}/cdp.sock")),
            ]);
            body.exposed_ports = Some(vec![CDP_PORT.to_owned()]);
            let mut host = hardened(250, 64, 64, cdp_network_name(&fixed.instance, s));
            host.group_add = groups(&[GID_CDP]);
            host.sysctls = Some(HashMap::from([("net.ipv4.ip_forward".to_owned(), "0".to_owned())]));
            host.tmpfs = Some(HashMap::new());
            // Read-only: the relay connects to the browser's socket, never replaces it.
            host.mounts = Some(vec![volume(volume_name(&fixed.instance, s, Vol::Cdp), CDP_DIR, true, None)]);
            host.port_bindings = Some(cdp_port_bindings());
            body.host_config = Some(host);
        }
        Role::RunnerProxy => {
            body.image = Some(fixed.images.proxy.clone());
            body.user = Some(format!("{UID_PROXY}:{UID_PROXY}"));
            body.env = env(&[
                ("PROXY_LISTEN_UNIX", format!("{PROXY_DIR}/proxy.sock")),
                ("PROXY_CLIENT_UID", UID_RUNNER.to_string()),
            ]);
            let mut host = hardened(500, 128, 256, egress);
            host.group_add = groups(&[GID_PROXY]);
            host.sysctls = Some(HashMap::from([("net.ipv4.ip_forward".to_owned(), "0".to_owned())]));
            host.tmpfs = Some(tmpfs(&[("/tmp", "size=8m")]));
            host.mounts = Some(vec![volume(volume_name(&fixed.instance, s, Vol::RunnerProxy), PROXY_DIR, false, None)]);
            body.host_config = Some(host);
        }
        Role::Runner => {
            let chat = spec.chat.as_ref().ok_or("the runner template needs a chat")?;
            body.image = Some(fixed.images.runner.clone());
            body.user = Some(format!("{UID_RUNNER}:{UID_RUNNER}"));
            body.env = env(&[
                ("HOME", RUNNER_HOME.to_owned()),
                ("PATH", RUNNER_PATH.to_owned()),
                ("TERM", "xterm-256color".to_owned()),
                ("LANG", "C.UTF-8".to_owned()),
                ("HTTPS_PROXY", RUNNER_PROXY_URL.to_owned()),
                ("HTTP_PROXY", RUNNER_PROXY_URL.to_owned()),
                // What it serves itself stays here: the proxy refuses this address, as it must.
                ("NO_PROXY", RUNNER_LOCAL.to_owned()),
                ("RUNNER_PRODUCT", chat.product.name().to_owned()),
                ("RUNNER_PLACE", chat.place.clone()),
                ("RUNNER_ACCOUNT", chat.account.clone()),
            ]);
            let mut host = hardened(RUNNER_CPUS_MILLI, fixed.chat_memory_mib, RUNNER_PIDS, "none".to_owned());
            host.group_add = groups(&[GID_STREAMS, GID_PROXY]);
            host.tmpfs = Some(tmpfs(&[("/tmp", "size=256m")]));
            // The image's empty directory, and its ownership, on a new volume's first use.
            let taking = |source: String, target: &str| Mount {
                typ: Some(MountType::VOLUME),
                source: Some(source),
                target: Some(target.to_owned()),
                read_only: Some(false),
                volume_options: Some(MountVolumeOptions { no_copy: Some(false), ..Default::default() }),
                ..Default::default()
            };
            let home = account_volume_name(&fixed.instance, &chat.account);
            let folder = folder_volume_name(&fixed.instance, &chat.place);
            host.mounts = Some(vec![
                taking(home.clone(), RUNNER_HOME),
                volume(volume_name(&fixed.instance, s, Vol::RunnerProxy), RUNNER_PROXY_DIR, true, None),
                // Read-only: the program may connect to the admin's socket, never replace it.
                volume(fixed.streams_volume.clone(), RUNNER_MCP_DIR, true, Some(chat_directory(s))),
                // The session's folder, twice: where it takes its ownership, and over the place in the home, the path
                // the program works in and finds its conversations by.
                taking(folder.clone(), RUNNER_FOLDER),
                volume(folder, &runner_place(&chat.place), false, None),
                volume(home, RUNNER_HOME_BELOW, false, None),
                taking(chats_volume_name(&fixed.instance, &chat.place), RUNNER_CHATS),
            ]);
            body.host_config = Some(host);
        }
        Role::Settle => {
            let chat = spec.chat.as_ref().ok_or("the settle template needs a chat")?;
            body.image = Some(fixed.images.runner.clone());
            body.user = Some(format!("{UID_RUNNER}:{UID_RUNNER}"));
            body.env = env(&[
                ("HOME", "/tmp".to_owned()),
                ("PATH", "/usr/local/bin:/usr/bin:/bin".to_owned()),
                ("RUNNER_SETTLE", "1".to_owned()),
                ("RUNNER_PLACE", chat.place.clone()),
            ]);
            let mut host = hardened(1000, 512, 128, "none".to_owned());
            host.group_add = Some(Vec::new());
            // Gone as it ends: an exited one would go on holding every home it mounted, and none could be removed.
            host.auto_remove = Some(true);
            host.tmpfs = Some(tmpfs(&[("/tmp", "size=16m")]));
            // The image's empty directory, and its ownership, on a new volume's first use.
            let taking = |source: String, target: &str| Mount {
                typ: Some(MountType::VOLUME),
                source: Some(source),
                target: Some(target.to_owned()),
                read_only: Some(false),
                volume_options: Some(MountVolumeOptions { no_copy: Some(false), ..Default::default() }),
                ..Default::default()
            };
            let mut mounts = vec![
                taking(folder_volume_name(&fixed.instance, &chat.place), RUNNER_FOLDER),
                taking(chats_volume_name(&fixed.instance, &chat.place), RUNNER_CHATS),
            ];
            for other in &chat.others {
                let home = account_volume_name(&fixed.instance, other);
                mounts.push(volume(home, &format!("{RUNNER_OTHERS}/{other}"), false, None));
            }
            host.mounts = Some(mounts);
            body.host_config = Some(host);
        }
        Role::Agent => {
            let browser = browser_id.ok_or("the agent template needs the browser container")?;
            if browser.is_empty() || !browser.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("the browser container id must be hex".into());
            }
            body.image = Some(fixed.images.agent.clone());
            body.user = Some(agent_user(spec.devtools));
            body.env = env(&[
                ("HOME", "/tmp".to_owned()),
                ("WAYLAND_DISPLAY", format!("{AGENT_DIR}/wayland-0")),
                ("CUA_INJECT_SOCKET", format!("{AGENT_DIR}/cua-inject")),
                ("CUA_DRIVER_RS_ENABLE_WAYLAND", "1".to_owned()),
                ("DBUS_SESSION_BUS_ADDRESS", browser::session_bus_address()),
                ("AGENT_DEVTOOLS", if spec.devtools { "1" } else { "0" }.to_owned()),
            ]);
            let network = if spec.devtools { format!("container:{browser}") } else { "none".to_owned() };
            let mut host = hardened(500, 512, 512, network);
            // In the browser's PID namespace Docker would drop `init` anyway; were it applied, its docker-init would be
            // a dumpable process in the agent's mount namespace.
            host.init = None;
            host.pid_mode = Some(format!("container:{browser}"));
            host.group_add = groups(&[GID_BUS, GID_AGENT_SOCKETS]);
            host.tmpfs = Some(tmpfs(&[("/tmp", "size=64m")]));
            host.mounts = Some(vec![
                volume(volume_name(&fixed.instance, s, Vol::Agent), AGENT_DIR, true, None),
                volume(volume_name(&fixed.instance, s, Vol::Bus), BUS_DIR, true, None),
            ]);
            body.host_config = Some(host);
        }
    }
    if let Some(host) = body.host_config.as_mut() {
        host.ulimits = Some(ulimits(role));
    }
    if let (Some((cpus, mems)), Some(host)) = (placement(fixed, spec, role)?, body.host_config.as_mut()) {
        host.cpuset_cpus = Some(cpus);
        host.cpuset_mems = Some(mems);
    }
    check_container(fixed, spec, role, browser_id, &body)?;
    Ok(body)
}

/// The closed set of execs the controller creates, each one fixed command as one fixed user, with standard streams
/// and no terminal: the agent's MCP server, and the launcher's two profile commands in the browser container of a
/// session started from a saved profile, which unpack the archive the admin streams to their standard input into the
/// profile before Chrome starts (`profile-restore`), and close Chrome and stream the profile back on their standard
/// output (`profile-save`). Each runs inside its container, with its privileges, namespaces and limits. The one with a
/// terminal is a chat's: `runner-attach` shows the program `runner-start` keeps running, and it alone runs there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exec {
    Agent,
    ProfileRestore,
    ProfileSave,
    Chat,
    ChatUsage,
    /// A message from another chat, typed into this one's program (`runner-say`); a file of this chat's folder read for
    /// another chat (`runner-send`); and one another chat sent, kept in this chat's folder (`runner-receive`). Each
    /// reads what it is given on its standard input, and checks it.
    ChatSay,
    ChatSend,
    ChatReceive,
}

impl Exec {
    /// The container it runs in.
    pub fn role(self) -> Role {
        match self {
            Exec::Agent => Role::Agent,
            Exec::ProfileRestore | Exec::ProfileSave => Role::Browser,
            Exec::Chat | Exec::ChatUsage | Exec::ChatSay | Exec::ChatSend | Exec::ChatReceive => Role::Runner,
        }
    }

    /// Its command, whole.
    pub fn command(self) -> Vec<String> {
        match self {
            Exec::Agent => vec![AGENT_EXEC.to_owned()],
            Exec::ProfileRestore => vec![LAUNCHER.to_owned(), "profile-restore".to_owned()],
            Exec::ProfileSave => vec![LAUNCHER.to_owned(), "profile-save".to_owned()],
            Exec::Chat => vec![RUNNER_ATTACH.to_owned()],
            Exec::ChatUsage => vec![RUNNER_USAGE.to_owned()],
            Exec::ChatSay => vec![RUNNER_SAY.to_owned()],
            Exec::ChatSend => vec![RUNNER_SEND.to_owned()],
            Exec::ChatReceive => vec![RUNNER_RECEIVE.to_owned()],
        }
    }

    /// The user it runs as: its container's.
    pub fn user(self, spec: &Spec) -> String {
        match self {
            Exec::Agent => agent_user(spec.devtools),
            Exec::ProfileRestore | Exec::ProfileSave => format!("{UID_BROWSER}:{UID_BROWSER}"),
            Exec::Chat | Exec::ChatUsage | Exec::ChatSay | Exec::ChatSend | Exec::ChatReceive => {
                format!("{UID_RUNNER}:{UID_RUNNER}")
            }
        }
    }

    /// Whether it reads its standard input: all but `profile-save` and the folder's count, which only write.
    pub fn reads(self) -> bool {
        !matches!(self, Exec::ProfileSave | Exec::ChatUsage)
    }

    /// Whether it runs on a terminal: a chat's alone.
    pub fn terminal(self) -> bool {
        self == Exec::Chat
    }
}

/// The create options of `exec` in `spec`'s session; a profile exec only in a session started from a profile.
pub fn exec_options(spec: &Spec, exec: Exec) -> Result<CreateExecOptions<String>, String> {
    let options = CreateExecOptions::<String> {
        attach_stdin: Some(exec.reads()),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        tty: Some(exec.terminal()),
        privileged: Some(false),
        user: Some(exec.user(spec)),
        cmd: Some(exec.command()),
        ..Default::default()
    };
    check_exec(spec, exec, &options)?;
    Ok(options)
}

// The display's own bounds, read from its source: it is a binary crate of its own.
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../display/src/limits.rs"]
mod display_limits;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    pub(crate) const BROWSER_ID: &str = "b0b0b0b0b0b0b0b0";
    const SPKI: &str = "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";

    pub(crate) fn fixed() -> Fixed {
        let image = |name: &str| ("IMAGE", format!("example.test/{name}@sha256:{DIGEST}"));
        Fixed {
            instance: "easirun".into(),
            images: Images::new([image("display"), image("browser"), image("agent"), image("proxy"), image("runner")])
                .unwrap(),
            browser: BrowserLimits::default(),
            chat_memory_mib: CHAT_MEMORY_MIB,
            browser_max_tabs: BROWSER_MAX_TABS,
            browser_seccomp: r#"{"defaultAction":"SCMP_ACT_ERRNO"}"#.into(),
            streams_volume: "display_streams".into(),
            bench: None,
            display_background: None,
            display_logo: None,
            private_allow: None,
        }
    }

    pub(crate) fn spec(devtools: bool) -> Spec {
        Spec {
            session: "0123456789ab".parse().unwrap(),
            url: "https://example.com/".into(),
            devtools,
            width: 1280,
            height: 800,
            timezone: "America/Sao_Paulo".into(),
            languages: vec!["pt-BR".into(), "pt".into(), "en-US".into(), "en".into()],
            idle_fps: 5,
            max_fps: 60,
            bench_spki: None,
            lane: None,
            egress: None,
            kiosk: false,
            walled: false,
            profile: false,
            cdp: false,
            chat: None,
        }
    }

    fn bodies(devtools: bool) -> Vec<(Role, ContainerCreateBody)> {
        Role::ORDER
            .iter()
            .map(|&role| (role, container_body(&fixed(), &spec(devtools), role, Some(BROWSER_ID)).unwrap()))
            .collect()
    }

    fn host(body: &ContainerCreateBody) -> &HostConfig {
        body.host_config.as_ref().unwrap()
    }

    fn h(b: &mut ContainerCreateBody) -> &mut HostConfig {
        b.host_config.as_mut().unwrap()
    }

    /// The bench profile's fixture exception, in the walled garden (`fixture_only`) or not, with these lanes.
    fn bench(fixture_only: bool, lanes: Vec<Lane>) -> Bench {
        Bench {
            network: "easi-run-bench".into(),
            fixture: "fixture.bench=172.31.250.10".into(),
            spki_file: "/run/bench/spki".into(),
            lanes,
            fixture_only,
        }
    }

    fn env_of(body: &ContainerCreateBody, key: &str) -> Option<String> {
        body.env.iter().flatten().find_map(|e| e.strip_prefix(&format!("{key}=")).map(str::to_owned))
    }

    #[test]
    fn the_displays_descriptor_limit_holds_what_it_may_open() {
        let [_, nofile] = &ulimits(Role::Display)[..] else { panic!("core and nofile") };
        let open = i64::try_from(display_limits::MAX_OPEN_FDS).unwrap();
        assert!(nofile.soft == nofile.hard && nofile.soft >= Some(open), "{nofile:?} < MAX_OPEN_FDS {open}");
    }

    #[test]
    fn exact_users_and_groups() {
        let expect = |devtools, role: Role| -> (&'static str, Vec<&'static str>) {
            match (role, devtools) {
                (Role::Display, _) => ("10002:10002", vec!["10011", "10013", "10014"]),
                (Role::Proxy | Role::RunnerProxy, _) => ("10003:10003", vec!["10016"]),
                (Role::Runner, _) => ("10007:10007", vec!["10014", "10016"]),
                (Role::Browser, _) => ("10001:10001", vec!["10011", "10012", "10016"]),
                (Role::Agent, false) => ("10005:10005", vec!["10012", "10013"]),
                (Role::Agent, true) => ("10001:10001", vec!["10012", "10013"]),
                (Role::Check | Role::Settle | Role::Cdp, _) => unreachable!("not among a session's own"),
            }
        };
        for devtools in [false, true] {
            for (role, body) in bodies(devtools) {
                let (user, groups) = expect(devtools, role);
                assert_eq!(body.user.as_deref(), Some(user), "{role:?}");
                let added: Vec<&str> = host(&body).group_add.iter().flatten().map(String::as_str).collect();
                assert_eq!(added, groups, "{role:?}");
            }
        }
    }

    #[test]
    fn browser_limits_parse_within_bounds_and_the_guard_holds_them() {
        assert_eq!(BrowserLimits::parse(None, None), Ok(BrowserLimits::default()));
        assert_eq!(
            BrowserLimits::parse(Some("3"), Some("4096")),
            Ok(BrowserLimits { cpus_milli: 3000, memory_mib: 4096 })
        );
        assert_eq!(BrowserLimits::parse(Some(" 0.75 "), None).map(|l| l.cpus_milli), Ok(750));
        for (cpus, memory) in [(Some("0.4"), None), (Some("17"), None), (Some("NaN"), None), (Some("two"), None)] {
            assert!(BrowserLimits::parse(cpus, memory).is_err(), "{cpus:?}");
        }
        assert!(BrowserLimits::parse(None, Some("512")).is_err());
        assert!(BrowserLimits::parse(None, Some("1.5")).is_err());
        // A browser body built with other limits is refused by a controller configured with the defaults.
        let mut wider = fixed();
        wider.browser = BrowserLimits { cpus_milli: 4000, memory_mib: 2048 };
        let body = container_body(&wider, &spec(false), Role::Browser, Some(BROWSER_ID)).unwrap();
        assert!(check_container(&fixed(), &spec(false), Role::Browser, Some(BROWSER_ID), &body).is_err());
    }

    #[test]
    fn resource_limits() {
        for (role, body) in bodies(false) {
            let host = host(&body);
            // CPU time per 10 ms period, in microseconds.
            let (quota, memory) = match role {
                Role::Display => (20_000, 512 * MIB),
                Role::Proxy => (5_000, 128 * MIB),
                Role::Browser => (20_000, 2048 * MIB),
                Role::Agent => (5_000, 512 * MIB),
                Role::Check | Role::Runner | Role::RunnerProxy | Role::Settle | Role::Cdp => {
                    unreachable!("not among a session's own")
                }
            };
            assert_eq!(
                (host.nano_cpus, host.cpu_period, host.cpu_quota),
                (None, Some(10_000), Some(quota)),
                "{role:?}"
            );
            assert_eq!(host.memory, Some(memory), "{role:?}");
            assert_eq!(host.memory_swap, Some(memory), "{role:?}");
            assert!(host.pids_limit.unwrap() > 0, "{role:?}");
            let shm = if role == Role::Browser { Some(512 * MIB) } else { None };
            assert_eq!(host.shm_size, shm, "{role:?}");
        }
    }

    #[test]
    fn a_cdp_session_s_relay_publishes_one_loopback_port_and_the_guard_holds_it() {
        let mut cdp = spec(true);
        cdp.cdp = true;
        let relay = container_body(&fixed(), &cdp, Role::Cdp, None).unwrap();
        assert_eq!(relay.user.as_deref(), Some("10008:10008"));
        assert_eq!(relay.exposed_ports, Some(vec![CDP_PORT.to_owned()]));
        let relay_host = host(&relay);
        assert_eq!(relay_host.network_mode.as_deref(), Some("easirun-0123456789ab-cdp"));
        let bindings = relay_host.port_bindings.clone().unwrap();
        let published = bindings[CDP_PORT].clone().unwrap();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].host_ip.as_deref(), Some("127.0.0.1"), "the host's loopback alone");
        assert_eq!(relay_host.group_add.as_deref(), Some(&["10017".to_owned()][..]));
        let mounts = relay_host.mounts.clone().unwrap();
        assert_eq!(mounts.len(), 1);
        assert_eq!((mounts[0].target.as_deref(), mounts[0].read_only), (Some(CDP_DIR), Some(true)));
        // The browser serves the socket: its group and its directory, read-write.
        let browser = container_body(&fixed(), &cdp, Role::Browser, None).unwrap();
        let groups = host(&browser).group_add.clone().unwrap();
        assert!(groups.contains(&GID_CDP.to_string()));
        assert!(env_of(&browser, "BROWSER_CDP_SOCKET").is_some());
        // Each way of widening it is refused: another address, a second port, a port for another role.
        let widened = |change: &dyn Fn(&mut ContainerCreateBody)| {
            let mut body = relay.clone();
            change(&mut body);
            check_container(&fixed(), &cdp, Role::Cdp, None, &body).is_err()
        };
        assert!(widened(&|b| {
            let ports = b.host_config.as_mut().unwrap().port_bindings.as_mut().unwrap();
            ports.get_mut(CDP_PORT).unwrap().as_mut().unwrap()[0].host_ip = Some("0.0.0.0".into());
        }));
        assert!(widened(&|b| {
            let ports = b.host_config.as_mut().unwrap().port_bindings.as_mut().unwrap();
            ports.insert("22/tcp".into(), None);
        }));
        assert!(widened(&|b| b.exposed_ports = Some(vec![CDP_PORT.to_owned(), "22/tcp".to_owned()])));
        let mut proxy = container_body(&fixed(), &cdp, Role::Proxy, None).unwrap();
        proxy.host_config.as_mut().unwrap().port_bindings = Some(cdp_port_bindings());
        assert!(check_container(&fixed(), &cdp, Role::Proxy, None, &proxy).is_err());
        // No relay, and no CDP browser, outside DevTools mode, without asking, or in the walled garden.
        let mut without = spec(false);
        without.cdp = true;
        assert!(container_body(&fixed(), &without, Role::Cdp, None).is_err());
        assert!(container_body(&fixed(), &without, Role::Browser, None).is_err());
        assert!(container_body(&fixed(), &spec(true), Role::Cdp, None).is_err());
        let mut walled = cdp.clone();
        walled.walled = true;
        assert!(container_body(&fixed(), &walled, Role::Cdp, None).is_err());
    }

    #[test]
    fn network_modes() {
        let egress = "easirun-0123456789ab-egress";
        for devtools in [false, true] {
            for (role, body) in bodies(devtools) {
                let host = host(&body);
                let endpoints: Vec<&str> = body
                    .networking_config
                    .iter()
                    .flat_map(|n| n.endpoints_config.iter().flat_map(|e| e.keys()))
                    .map(String::as_str)
                    .collect();
                match role {
                    Role::Display => {
                        assert_eq!(host.network_mode.as_deref(), Some("none"));
                        assert!(endpoints.is_empty());
                    }
                    Role::Proxy => {
                        assert_eq!(host.network_mode.as_deref(), Some(egress));
                        assert_eq!(endpoints, [egress]);
                        assert_eq!(host.sysctls.as_ref().unwrap()["net.ipv4.ip_forward"], "0");
                    }
                    Role::Browser => {
                        // No network at all: the proxy is reached through its socket.
                        assert_eq!(host.network_mode.as_deref(), Some("none"));
                        assert!(endpoints.is_empty());
                    }
                    Role::Agent => {
                        let net = if devtools { format!("container:{BROWSER_ID}") } else { "none".into() };
                        assert_eq!(host.network_mode.as_deref(), Some(net.as_str()));
                        assert_eq!(host.pid_mode.as_deref(), Some(format!("container:{BROWSER_ID}").as_str()));
                        assert!(endpoints.is_empty());
                    }
                    Role::Check | Role::Runner | Role::RunnerProxy | Role::Settle | Role::Cdp => {
                        unreachable!("not among a session's own")
                    }
                }
                if role != Role::Agent {
                    assert!(host.pid_mode.is_none(), "{role:?}");
                }
            }
        }
    }

    #[test]
    fn mounts_and_subpath() {
        let all = bodies(false);
        let mounts = |role: Role| -> Vec<(String, String, bool, Option<String>)> {
            let body = &all.iter().find(|(r, _)| *r == role).unwrap().1;
            host(body)
                .mounts
                .iter()
                .flatten()
                .map(|m| {
                    let options = m.volume_options.as_ref().unwrap();
                    assert_eq!(options.no_copy, Some(true));
                    (
                        m.source.clone().unwrap(),
                        m.target.clone().unwrap(),
                        m.read_only.unwrap(),
                        options.subpath.clone(),
                    )
                })
                .collect()
        };
        let m =
            |s: &str, t: &str, ro: bool, sub: Option<&str>| (s.to_owned(), t.to_owned(), ro, sub.map(str::to_owned));
        assert_eq!(
            mounts(Role::Display),
            [
                m("easirun-0123456789ab-wayland", "/run/display/browser", false, None),
                m("easirun-0123456789ab-agent", "/run/display/agent", false, None),
                m("display_streams", "/run/display/stream", false, Some("0123456789ab")),
            ]
        );
        assert_eq!(
            mounts(Role::Browser),
            [
                m("easirun-0123456789ab-wayland", "/run/browser/wayland", true, None),
                m("easirun-0123456789ab-bus", "/run/browser/bus", false, None),
                m("easirun-0123456789ab-proxy", "/run/browser/proxy", true, None),
            ]
        );
        assert_eq!(mounts(Role::Proxy), [m("easirun-0123456789ab-proxy", "/run/proxy", false, None)]);
        assert_eq!(
            mounts(Role::Agent),
            [
                m("easirun-0123456789ab-agent", "/run/agent", true, None),
                m("easirun-0123456789ab-bus", "/run/browser/bus", true, None)
            ]
        );
        for (role, body) in &all {
            for (path, options) in host(body).tmpfs.iter().flatten() {
                assert!(
                    options.contains("noexec") && options.contains("nosuid") && options.contains("nodev"),
                    "{role:?} {path}"
                );
            }
        }
        let browser_tmpfs = host(&all[2].1).tmpfs.clone().unwrap();
        let mut paths: Vec<_> = browser_tmpfs.keys().map(String::as_str).collect();
        paths.sort();
        assert_eq!(paths, ["/downloads", "/home/browser", "/tmp", "/uploads"]);
    }

    #[test]
    fn environment() {
        for devtools in [false, true] {
            let all = bodies(devtools);
            let display = &all[0].1;
            assert_eq!(env_of(display, "DISPLAY_BROWSER_SOCKET").unwrap(), "/run/display/browser/wayland-0");
            assert_eq!(env_of(display, "DISPLAY_AGENT_SOCKET").unwrap(), "/run/display/agent/wayland-0");
            assert_eq!(env_of(display, "DISPLAY_INJECT_SOCKET").unwrap(), "/run/display/agent/cua-inject");
            assert_eq!(env_of(display, "DISPLAY_STREAM_SOCKET").unwrap(), "/run/display/stream/display.sock");
            // The browser's sound arrives in the Wayland volume, which the browser mounts read-only.
            assert_eq!(env_of(display, "DISPLAY_AUDIO_FIFO").unwrap(), "/run/display/browser/audio");
            assert_eq!(env_of(display, "DISPLAY_BROWSER_UID").unwrap(), "10001");
            assert_eq!(env_of(display, "DISPLAY_AGENT_UID").unwrap(), if devtools { "10001" } else { "10005" });
            assert_eq!(env_of(display, "DISPLAY_ADMIN_UID").unwrap(), "10004");
            assert_eq!(env_of(display, "DISPLAY_OUTPUT").unwrap(), "1280x800");
            assert_eq!(env_of(display, "DISPLAY_IDLE_FPS").unwrap(), "5");
            assert_eq!(env_of(display, "DISPLAY_MAX_FPS").unwrap(), "60");
            assert_eq!(env_of(display, "DISPLAY_BACKGROUND"), None, "the display's own default");
            let browser = &all[2].1;
            assert_eq!(env_of(browser, "BROWSER_URL").unwrap(), "https://example.com/");
            assert_eq!(env_of(browser, "BROWSER_SIZE").unwrap(), "1280x800");
            assert_eq!(env_of(browser, "BROWSER_TIMEZONE").unwrap(), "America/Sao_Paulo");
            assert_eq!(env_of(browser, "BROWSER_LANGUAGES").unwrap(), "pt-BR,pt,en-US,en");
            assert_eq!(env_of(browser, "BROWSER_DEVTOOLS").unwrap(), if devtools { "1" } else { "0" });
            assert_eq!(env_of(browser, "BROWSER_PROXY_SOCKET").unwrap(), "/run/browser/proxy/proxy.sock");
            let proxy = &all[1].1;
            assert_eq!(env_of(proxy, "PROXY_LISTEN_UNIX").unwrap(), "/run/proxy/proxy.sock");
            assert_eq!(env_of(proxy, "PROXY_CLIENT_UID").unwrap(), "10001");
            let agent = &all[3].1;
            assert_eq!(env_of(agent, "WAYLAND_DISPLAY").unwrap(), "/run/agent/wayland-0");
            assert_eq!(env_of(agent, "CUA_INJECT_SOCKET").unwrap(), "/run/agent/cua-inject");
            assert_eq!(env_of(agent, "AGENT_DEVTOOLS").unwrap(), if devtools { "1" } else { "0" });
        }
    }

    #[test]
    fn kiosk_mode_is_the_bench_profiles_alone() {
        let mut fixed = fixed();
        let mut spec = spec(false);
        spec.kiosk = true;
        assert!(container_body(&fixed, &spec, Role::Browser, None).is_err());
        fixed.bench = Some(bench(false, vec![]));
        let body = container_body(&fixed, &spec, Role::Browser, None).unwrap();
        assert_eq!(env_of(&body, "BROWSER_KIOSK").as_deref(), Some("1"));
        spec.kiosk = false;
        let body = container_body(&fixed, &spec, Role::Browser, None).unwrap();
        assert_eq!(env_of(&body, "BROWSER_KIOSK"), None);
    }

    #[test]
    fn the_display_background_is_the_operator_s_when_set() {
        let mut fixed = fixed();
        fixed.display_background = Some("#112233".into());
        let body = container_body(&fixed, &spec(false), Role::Display, None).unwrap();
        assert_eq!(env_of(&body, "DISPLAY_BACKGROUND").as_deref(), Some("#112233"));
    }

    #[test]
    fn the_display_logo_is_the_one_read_at_start_and_no_other() {
        let mut fixed = fixed();
        fixed.display_logo = Some("iVBORw0KGgo=".into());
        let spec = spec(false);
        let mut body = container_body(&fixed, &spec, Role::Display, None).unwrap();
        assert_eq!(env_of(&body, "DISPLAY_LOGO").as_deref(), Some("iVBORw0KGgo="));
        let env = body.env.as_mut().unwrap();
        let at = env.iter().position(|v| v.starts_with("DISPLAY_LOGO=")).unwrap();
        env[at] = "DISPLAY_LOGO=iVBORw0KGgp=".into();
        assert!(check_container(&fixed, &spec, Role::Display, None, &body).is_err(), "another logo");
        body.env.as_mut().unwrap().remove(at);
        assert!(check_container(&fixed, &spec, Role::Display, None, &body).is_err(), "the logo left out");
        let body = container_body(&fixed, &spec, Role::Display, None).unwrap();
        assert!(check_container(&Fixed { display_logo: None, ..fixed }, &spec, Role::Display, None, &body).is_err());
    }

    #[test]
    fn every_proxy_gets_the_private_network_allowlist_and_the_check_holds_it_to_it() {
        let mut fixed = fixed();
        let body = container_body(&fixed, &spec(false), Role::Proxy, None).unwrap();
        assert_eq!(env_of(&body, "PROXY_PRIVATE_ALLOW"), None, "none by default");
        fixed.private_allow = Some("192.168.1.0/24:80,443".into());
        let body = container_body(&fixed, &spec(false), Role::Proxy, None).unwrap();
        assert_eq!(env_of(&body, "PROXY_PRIVATE_ALLOW").as_deref(), Some("192.168.1.0/24:80,443"));
        assert!(check_container(&fixed, &spec(false), Role::Proxy, None, &body).is_ok());
        let without = Fixed { private_allow: None, ..fixed.clone() };
        assert!(
            check_container(&without, &spec(false), Role::Proxy, None, &body).is_err(),
            "a proxy given rules not set"
        );
        // A session that leaves through an egress gets none: the upstream dials from outside the host's own rule.
        let upstream = egress::Upstream::parse_url("http://alice:secret@proxy.example.net:8080").unwrap();
        let through = Spec { egress: Some(upstream), ..spec(false) };
        let body = container_body(&fixed, &through, Role::Proxy, None).unwrap();
        assert_eq!(env_of(&body, "PROXY_PRIVATE_ALLOW"), None);
        assert!(check_container(&fixed, &through, Role::Proxy, None, &body).is_ok());
    }

    #[test]
    fn the_walled_garden_reaches_the_fixture_alone() {
        let mut fixed = fixed();
        fixed.bench = Some(bench(true, vec![]));
        let body = container_body(&fixed, &spec(false), Role::Proxy, None).unwrap();
        assert_eq!(env_of(&body, "PROXY_FIXTURE_ONLY").as_deref(), Some("1"));
        assert_eq!(env_of(&body, "PROXY_BENCH_FIXTURE").as_deref(), Some("fixture.bench=172.31.250.10"));
        fixed.bench = Some(bench(false, vec![]));
        let body = container_body(&fixed, &spec(false), Role::Proxy, None).unwrap();
        assert_eq!(env_of(&body, "PROXY_FIXTURE_ONLY"), None);
        let s = spec(false).session;
        assert_eq!(network_body("easirun-demo", &s, true).internal, Some(true));
        assert_eq!(network_body("easirun", &s, false).internal, Some(false));
    }

    #[test]
    fn a_bench_lane_places_the_browser_and_the_display_and_nothing_else() {
        let mut fixed = fixed();
        fixed.bench = Some(bench(false, vec![Lane::parse("4,52/5,53/0").unwrap()]));
        let mut spec = spec(false);
        spec.lane = Some(0);
        let placed = |role| {
            let host = container_body(&fixed, &spec, role, Some("abc123")).unwrap().host_config.unwrap();
            (host.cpuset_cpus, host.cpuset_mems, host.cpu_period, host.cpu_quota)
        };
        assert_eq!(placed(Role::Browser), (Some("4,52".into()), Some("0".into()), Some(10_000), Some(20_000)));
        assert_eq!(
            placed(Role::Display),
            (Some("5,53".into()), Some("0".into()), Some(10_000), Some(10_000)),
            "one CPU"
        );
        assert_eq!(placed(Role::Proxy).0, None);
        assert_eq!(placed(Role::Agent).0, None);
        // An undeclared lane, or a lane outside the bench profile, is refused.
        spec.lane = Some(1);
        assert!(container_body(&fixed, &spec, Role::Browser, None).is_err());
        spec.lane = Some(0);
        assert!(container_body(&self::fixed(), &spec, Role::Browser, None).is_err());
        // The guard refuses a placement the lane does not name, and any placement without a lane.
        let mut body = container_body(&fixed, &spec, Role::Browser, None).unwrap();
        body.host_config.as_mut().unwrap().cpuset_cpus = Some("0-95".into());
        assert!(check_container(&fixed, &spec, Role::Browser, None, &body).is_err());
        spec.lane = None;
        let mut body = container_body(&fixed, &spec, Role::Display, None).unwrap();
        body.host_config.as_mut().unwrap().cpuset_mems = Some("0".into());
        assert!(check_container(&fixed, &spec, Role::Display, None, &body).is_err());
        for bad in ["", "1/2", "1/2/3/4", "a/2/0", "1;2/3/0", "1,,2/3/0", "-1/2/0", "12345/1/0"] {
            assert!(Lane::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Lane::parse("0-3,48-51/4/0,1").is_ok());
    }

    #[test]
    fn the_bench_profile_adds_only_the_fixture_exception() {
        let mut fixed = fixed();
        fixed.bench = Some(bench(false, vec![]));
        let mut spec = spec(false);
        spec.bench_spki = Some(SPKI.into());
        let proxy = container_body(&fixed, &spec, Role::Proxy, None).unwrap();
        assert_eq!(env_of(&proxy, "PROXY_BENCH_FIXTURE").unwrap(), "fixture.bench=172.31.250.10");
        let networks = proxy.networking_config.as_ref().unwrap().endpoints_config.as_ref().unwrap();
        assert!(networks.contains_key("easi-run-bench") && networks.len() == 2);
        check_container(&fixed, &spec, Role::Proxy, None, &proxy).unwrap();
        let browser = container_body(&fixed, &spec, Role::Browser, None).unwrap();
        assert_eq!(env_of(&browser, "BROWSER_BENCH_SPKI").unwrap(), spec.bench_spki.clone().unwrap());
        assert!(browser.networking_config.is_none(), "the browser joins no network, bench or not");
        // Without the bench profile, the same network is refused.
        assert!(check_container(&self::fixed(), &spec, Role::Proxy, None, &proxy).is_err());
        assert!(valid_spki(SPKI));
        assert!(!valid_spki("not a hash"));
    }

    #[test]
    fn networks_and_volumes() {
        let s: SessionId = "0123456789ab".parse().unwrap();
        let egress = network_body("easirun", &s, false);
        assert_eq!(egress.name, "easirun-0123456789ab-egress");
        assert_eq!(egress.internal, Some(false));
        assert_eq!(egress.enable_ipv6, Some(false));
        // The one option: the host interface's name, within the kernel's 15 bytes, under the documented prefix.
        let options = HashMap::from([("com.docker.network.bridge.name".to_owned(), "er-0123456789ab".to_owned())]);
        assert_eq!(egress.options, Some(options));
        assert!(bridge_name(&s).len() <= 15);
        assert_eq!(egress.labels.unwrap()[LABEL_SESSION], "0123456789ab");
        let expect = [
            (Vol::Wayland, "uid=10002,gid=10011,mode=0750"),
            (Vol::Agent, "uid=10002,gid=10013,mode=0750"),
            (Vol::Bus, "uid=10001,gid=10012,mode=0750"),
            (Vol::Proxy, "uid=10003,gid=10016,mode=0750"),
        ];
        for (vol, owner) in expect {
            let body = volume_body("easirun", &s, vol);
            let opts = body.driver_opts.unwrap();
            assert_eq!(opts["type"], "tmpfs");
            assert!(opts["o"].starts_with(owner), "{vol:?}");
            assert!(opts["o"].ends_with(",noexec,nosuid,nodev"), "{vol:?}");
            assert_eq!(body.labels.unwrap()[LABEL_SESSION], "0123456789ab");
        }
    }

    #[test]
    fn two_instances_never_share_a_name_or_a_label() {
        let s = spec(false).session;
        assert_ne!(network_name("easirun", &s), network_name("demo", &s));
        assert_eq!(network_body("demo", &s, false).labels.unwrap()[LABEL_INSTANCE], "demo");
        for vol in [Vol::Wayland, Vol::Agent, Vol::Bus, Vol::Proxy] {
            assert!(volume_name("demo", &s, vol).starts_with("demo-0123456789ab-"));
            assert_eq!(volume_body("demo", &s, vol).labels.unwrap()[LABEL_INSTANCE], "demo");
        }
        for role in Role::ORDER {
            assert_ne!(container_name("easirun", &s, role), container_name("demo", &s, role));
        }
        let mut demo = fixed();
        demo.instance = "demo".into();
        for role in Role::ORDER {
            let body = container_body(&demo, &spec(false), role, Some(BROWSER_ID)).unwrap();
            assert_eq!(body.labels.as_ref().unwrap()[LABEL_INSTANCE], "demo", "{role:?}");
            assert!(check_container(&fixed(), &spec(false), role, Some(BROWSER_ID), &body).is_err(), "{role:?}");
        }
    }

    /// The guard's answer to `role`'s template body once `edit` changed it.
    fn mutated(role: Role, edit: &dyn Fn(&mut ContainerCreateBody)) -> Result<(), String> {
        let (fixed, spec) = (fixed(), spec(false));
        let mut body = container_body(&fixed, &spec, role, Some(BROWSER_ID)).unwrap();
        edit(&mut body);
        check_container(&fixed, &spec, role, Some(BROWSER_ID), &body)
    }

    #[test]
    fn the_guard_refuses_anything_outside_the_templates() {
        let fixed = fixed();
        let spec = spec(false);
        assert!(mutated(Role::Browser, &|b| h(b).binds = Some(vec!["/:/host".into()])).is_err());
        assert!(
            mutated(Role::Browser, &|b| h(b).mounts.as_mut().unwrap().push(Mount {
                typ: Some(MountType::BIND),
                source: Some("/".into()),
                target: Some("/host".into()),
                ..Default::default()
            }))
            .is_err()
        );
        assert!(
            mutated(Role::Display, &|b| {
                b.labels.as_mut().unwrap().insert(LABEL_INSTANCE.into(), "other".into());
            })
            .is_err()
        );
        assert!(
            mutated(Role::Display, &|b| {
                b.labels.as_mut().unwrap().remove(LABEL_INSTANCE);
            })
            .is_err()
        );
        // Another installation's volume, even for the same session id.
        assert!(
            mutated(Role::Browser, &|b| h(b).mounts.as_mut().unwrap()[0].source =
                Some("other-0123456789ab-wayland".into()))
            .is_err()
        );
        assert!(mutated(Role::Display, &|b| h(b).privileged = Some(true)).is_err());
        assert!(mutated(Role::Display, &|b| h(b).cap_add = Some(vec!["SYS_ADMIN".into()])).is_err());
        assert!(mutated(Role::Display, &|b| h(b).cap_drop = Some(vec![])).is_err());
        assert!(mutated(Role::Display, &|b| h(b).readonly_rootfs = Some(false)).is_err());
        assert!(mutated(Role::Display, &|b| h(b).security_opt = Some(vec![])).is_err());
        assert!(
            mutated(Role::Display, &|b| h(b).security_opt.as_mut().unwrap().push("seccomp=unconfined".into())).is_err()
        );
        assert!(
            mutated(Role::Display, &|b| h(b).security_opt.as_mut().unwrap().push("apparmor=unconfined".into()))
                .is_err()
        );
        assert!(mutated(Role::Proxy, &|b| h(b).network_mode = Some("host".into())).is_err());
        assert!(mutated(Role::Display, &|b| h(b).pid_mode = Some("host".into())).is_err());
        assert!(mutated(Role::Display, &|b| h(b).ipc_mode = Some("host".into())).is_err());
        assert!(mutated(Role::Display, &|b| h(b).userns_mode = Some("host".into())).is_err());
        assert!(mutated(Role::Display, &|b| h(b).uts_mode = Some("host".into())).is_err());
        assert!(mutated(Role::Agent, &|b| h(b).pid_mode = Some("container:ffff".into())).is_err());
        assert!(
            mutated(Role::Display, &|b| h(b).devices = Some(vec![bollard::models::DeviceMapping {
                path_on_host: Some("/dev/dri/renderD128".into()),
                ..Default::default()
            }]))
            .is_err()
        );
        assert!(mutated(Role::Display, &|b| b.user = Some("0:0".into())).is_err());
        assert!(mutated(Role::Display, &|b| b.image = Some("busybox:latest".into())).is_err());
        assert!(mutated(Role::Display, &|b| b.cmd = Some(vec!["sh".into()])).is_err());
        assert!(mutated(Role::Display, &|b| h(b).memory = None).is_err());
        assert!(mutated(Role::Display, &|b| h(b).mounts.as_mut().unwrap()[0].source = Some("other".into())).is_err());
        assert!(
            mutated(Role::Display, &|b| h(b).mounts.as_mut().unwrap()[2].volume_options.as_mut().unwrap().subpath =
                Some("ffffffffffff".into()))
            .is_err()
        );
        assert!(mutated(Role::Display, &|b| h(b).network_mode = Some("bridge".into())).is_err());
        assert!(
            mutated(Role::Browser, &|b| h(b).security_opt.as_mut().unwrap().retain(|o| !o.starts_with("seccomp")))
                .is_err()
        );
        assert!(container_body(&fixed, &spec, Role::Agent, None).is_err());
        assert!(container_body(&fixed, &spec, Role::Agent, Some("../x")).is_err());
        // Groups, scratch filesystems, kernel parameters, shared memory, limits, and the environment are exact too.
        assert!(mutated(Role::Display, &|b| h(b).group_add.as_mut().unwrap().push("0".into())).is_err());
        assert!(mutated(Role::Agent, &|b| h(b).group_add = None).is_err());
        assert!(
            mutated(Role::Browser, &|b| {
                h(b).tmpfs.as_mut().unwrap().insert("/tmp".into(), "rw,exec,size=256m".into());
            })
            .is_err()
        );
        assert!(
            mutated(Role::Agent, &|b| {
                h(b).tmpfs.as_mut().unwrap().insert("/run".into(), "rw,noexec,nosuid,nodev,size=1m".into());
            })
            .is_err()
        );
        assert!(
            mutated(Role::Display, &|b| h(b).sysctls =
                Some(HashMap::from([("net.ipv4.ip_forward".into(), "1".into())])))
            .is_err()
        );
        assert!(mutated(Role::Proxy, &|b| h(b).sysctls = None).is_err());
        assert!(mutated(Role::Browser, &|b| h(b).shm_size = Some(64 * 1024 * MIB)).is_err());
        assert!(mutated(Role::Display, &|b| h(b).shm_size = Some(MIB)).is_err());
        assert!(mutated(Role::Display, &|b| h(b).ulimits = Some(vec![])).is_err());
        assert!(mutated(Role::Display, &|b| h(b).ulimits.as_mut().unwrap()[1].hard = Some(1 << 20)).is_err());
        assert!(mutated(Role::Browser, &|b| h(b).ulimits = Some(ulimits(Role::Display))).is_err());
        for role in [Role::Display, Role::Browser, Role::Agent, Role::Proxy] {
            assert!(mutated(role, &|b| h(b).ulimits = None).is_err(), "{role:?} without its core limit");
            assert!(mutated(role, &|b| h(b).ulimits.as_mut().unwrap()[0].soft = Some(-1)).is_err(), "{role:?}");
        }
        assert!(mutated(Role::Display, &|b| h(b).oom_kill_disable = Some(true)).is_err());
        assert!(mutated(Role::Agent, &|b| b.env.as_mut().unwrap().push("LD_PRELOAD=/tmp/x.so".into())).is_err());
        assert!(mutated(Role::Browser, &|b| b.env.as_mut().unwrap().push("BROWSER_KIOSK=1".into())).is_err());
        assert!(mutated(Role::Proxy, &|b| b.env.as_mut().unwrap().pop().map(drop).unwrap()).is_err());
        assert!(mutated(Role::Display, &|b| b.env = None).is_err());
    }

    /// Every variant the controller builds: plain, DevTools, through an upstream, the bench fixture, the demo's walled
    /// garden (fixture only), kiosk, and a bench lane.
    fn variants() -> Vec<(&'static str, Fixed, Spec)> {
        let spki = Some(SPKI.to_owned());
        let with = |bench: Option<Bench>| Fixed { bench, ..fixed() };
        let upstream = egress::Upstream::parse_url("http://alice:secret@proxy.example.net:8080").unwrap();
        vec![
            ("plain", fixed(), spec(false)),
            ("devtools", fixed(), spec(true)),
            ("upstream", fixed(), Spec { egress: Some(upstream), ..spec(false) }),
            ("bench fixture", with(Some(bench(false, vec![]))), Spec { bench_spki: spki.clone(), ..spec(false) }),
            (
                "walled garden",
                with(Some(bench(true, vec![]))),
                Spec { bench_spki: spki.clone(), walled: true, ..spec(false) },
            ),
            ("kiosk", with(Some(bench(false, vec![]))), Spec { kiosk: true, ..spec(false) }),
            ("profile", fixed(), Spec { profile: true, ..spec(false) }),
            (
                "bench lane",
                with(Some(bench(false, vec![Lane::parse("4,52/5,53/0").unwrap()]))),
                Spec { lane: Some(0), bench_spki: spki, ..spec(false) },
            ),
        ]
    }

    #[test]
    fn every_template_variant_passes_the_guard() {
        for (name, fixed, spec) in variants() {
            for role in Role::ORDER {
                let body = container_body(&fixed, &spec, role, Some(BROWSER_ID))
                    .unwrap_or_else(|why| panic!("{name} {role:?}: {why}"));
                assert_eq!(check_container(&fixed, &spec, role, Some(BROWSER_ID), &body), Ok(()), "{name} {role:?}");
            }
        }
    }

    #[test]
    fn a_chat_works_in_its_place_with_the_configured_memory_and_the_guard_holds_both() {
        let mut fixed = fixed();
        fixed.chat_memory_mib = 4096;
        let mut spec = spec(false);
        let place = "0123456789abcdef".to_owned();
        spec.chat = Some(Chat {
            account: "fedcba9876543210".into(),
            product: Product::Codex,
            place: place.clone(),
            others: vec![],
        });
        let body = container_body(&fixed, &spec, Role::Runner, None).unwrap();
        assert!(body.env.iter().flatten().any(|v| *v == format!("RUNNER_PLACE={place}")));
        assert_eq!(host(&body).memory, Some(4096 * MIB));
        // Each program by its command's name, which is what runner/chat runs; the guard holds it too.
        let mut antigravity = spec.clone();
        antigravity.chat.as_mut().unwrap().product = Product::Agy;
        let agy = container_body(&fixed, &antigravity, Role::Runner, None).unwrap();
        assert!(agy.env.iter().flatten().any(|v| v == "RUNNER_PRODUCT=agy"));
        assert_eq!(check_container(&fixed, &antigravity, Role::Runner, None, &agy), Ok(()));
        assert!(check_container(&fixed, &spec, Role::Runner, None, &agy).is_err());
        let mut muse = spec.clone();
        muse.chat.as_mut().unwrap().product = Product::Muse;
        let meta = container_body(&fixed, &muse, Role::Runner, None).unwrap();
        assert!(meta.env.iter().flatten().any(|v| v == "RUNNER_PRODUCT=muse"));
        assert_eq!(check_container(&fixed, &muse, Role::Runner, None, &meta), Ok(()));
        assert!(check_container(&fixed, &antigravity, Role::Runner, None, &meta).is_err());
        assert_eq!(check_container(&fixed, &spec, Role::Runner, None, &body), Ok(()));
        let mut other = spec.clone();
        other.chat.as_mut().unwrap().place = "ba9876543210".into();
        assert!(check_container(&fixed, &other, Role::Runner, None, &body).is_err());
        fixed.chat_memory_mib = 2048;
        assert!(check_container(&fixed, &spec, Role::Runner, None, &body).is_err());
        for bad in ["", "0123456789a", "0123456789abcdef0", "../0123456789", "0123456789AB", "0123456789ab/"] {
            assert!(!valid_place(bad), "{bad:?} was accepted");
        }
        assert!(valid_place("0123456789ab") && valid_place(&place));
    }

    #[test]
    fn every_account_s_chat_in_a_place_works_in_the_same_folder_at_the_same_path() {
        let fixed = fixed();
        let chat = |account: &str, product, place: &str| {
            let mut spec = spec(false);
            spec.chat = Some(Chat { account: account.into(), product, place: place.into(), others: vec![] });
            let body = container_body(&fixed, &spec, Role::Runner, None).unwrap();
            assert_eq!(check_container(&fixed, &spec, Role::Runner, None, &body), Ok(()));
            let mounts = host(&body).mounts.clone().unwrap();
            let at = |target: &str| {
                let mount =
                    mounts.iter().find(|m| m.target.as_deref() == Some(target)).unwrap_or_else(|| panic!("{target}"));
                let copies = mount.volume_options.as_ref().unwrap().no_copy == Some(false);
                (mount.source.clone().unwrap(), mount.read_only == Some(false), copies)
            };
            (
                at(RUNNER_HOME),
                at(RUNNER_HOME_BELOW),
                at(RUNNER_FOLDER),
                at(&format!("/home/runner/work/{place}")),
                body.env.unwrap().contains(&format!("RUNNER_ACCOUNT={account}")),
            )
        };
        let (home, below, taking, place, named) = chat("fedcba9876543210", Product::Claude, "0123456789abcdef");
        let (other_home, _, _, other_place, _) = chat("0011223344556677", Product::Codex, "0123456789abcdef");
        let (_, _, _, elsewhere, _) = chat("fedcba9876543210", Product::Claude, "ba9876543210");
        // One folder for the place whichever the account, another for another place, and each account its own home.
        assert_eq!(place, ("easirun-folder-0123456789abcdef".to_owned(), true, false));
        assert_eq!(other_place, place);
        assert_eq!(elsewhere.0, "easirun-folder-ba9876543210");
        assert_ne!(other_home.0, home.0);
        // The folder takes the image's ownership where the image has its directory; the home is there once more,
        // without the folder over the place, for what the account kept there before.
        assert_eq!(taking, (place.0.clone(), true, true));
        assert_eq!((home.2, below), (true, (home.0.clone(), true, false)));
        assert!(named);
        // The keep of the place's conversations, beside the folder and not in it.
        let spec_with = |others: &[&str]| {
            let mut spec = spec(false);
            spec.chat = Some(Chat {
                account: "fedcba9876543210".into(),
                product: Product::Claude,
                place: "0123456789abcdef".into(),
                others: others.iter().map(|other| (*other).to_owned()).collect(),
            });
            spec
        };
        let runner = container_body(&fixed, &spec_with(&[]), Role::Runner, None).unwrap();
        let kept = host(&runner).mounts.clone().unwrap();
        let kept = kept.iter().find(|m| m.target.as_deref() == Some(RUNNER_CHATS)).expect("the keep");
        assert_eq!(kept.source.as_deref(), Some("easirun-chats-0123456789abcdef"));
        assert_eq!(kept.volume_options.as_ref().unwrap().no_copy, Some(false));
        // Before a chat starts, the other accounts' homes, the folder and the keep, with no network and nothing else.
        let others = spec_with(&["0011223344556677", "8899aabbccddeeff"]);
        let settle = container_body(&fixed, &others, Role::Settle, None).unwrap();
        assert_eq!(check_container(&fixed, &others, Role::Settle, None, &settle), Ok(()));
        assert!(check_container(&fixed, &spec_with(&["0011223344556677"]), Role::Settle, None, &settle).is_err());
        let settled: Vec<(String, String)> =
            host(&settle).mounts.clone().unwrap().into_iter().map(|m| (m.source.unwrap(), m.target.unwrap())).collect();
        let at = |source: &str, target: &str| (source.to_owned(), target.to_owned());
        assert_eq!(
            settled,
            [
                at("easirun-folder-0123456789abcdef", "/run/chat/work"),
                at("easirun-chats-0123456789abcdef", "/run/chat/chats"),
                at("easirun-account-0011223344556677", "/run/chat/others/0011223344556677"),
                at("easirun-account-8899aabbccddeeff", "/run/chat/others/8899aabbccddeeff"),
            ]
        );
        assert_eq!(host(&settle).network_mode.as_deref(), Some("none"));
        assert!(settle.env.unwrap().contains(&"RUNNER_SETTLE=1".to_owned()));
        let folder = folder_volume_body("easirun", "0123456789abcdef");
        let labels = folder.labels.unwrap();
        assert_eq!(folder.name.as_deref(), Some("easirun-folder-0123456789abcdef"));
        // No session's label: no session's teardown, and no cleanup at start, takes a folder.
        assert!(!labels.contains_key(LABEL_SESSION) && labels[LABEL_PLACE] == "0123456789abcdef");
    }

    #[test]
    fn the_folder_s_count_is_an_exec_of_its_own_that_reads_nothing() {
        let mut spec = spec(false);
        assert!(exec_options(&spec, Exec::ChatUsage).is_err(), "no chat, no count");
        spec.chat = Some(Chat {
            account: "fedcba9876543210".into(),
            product: Product::Codex,
            place: "0123456789ab".into(),
            others: vec![],
        });
        let options = exec_options(&spec, Exec::ChatUsage).unwrap();
        assert_eq!(options.cmd, Some(vec![RUNNER_USAGE.to_owned()]));
        assert_eq!((options.attach_stdin, options.tty, options.privileged), (Some(false), Some(false), Some(false)));
        assert_eq!(options.user.as_deref(), Some("10007:10007"));
    }

    #[test]
    fn the_guard_holds_mounts_limits_values_and_every_other_field_exactly() {
        fn set(b: &mut ContainerCreateBody, var: &str) {
            let name = var.split_once('=').unwrap().0;
            let env = b.env.as_mut().unwrap();
            env.retain(|v| !v.starts_with(&format!("{name}=")));
            env.push(var.to_owned());
        }
        assert!(
            mutated(Role::Browser, &|b| h(b).mounts.as_mut().unwrap()[0].read_only = Some(false)).is_err(),
            "a read-only mount made writable"
        );
        assert!(
            mutated(Role::Agent, &|b| h(b).mounts.as_mut().unwrap()[0].target = Some("/run/display/agent".into()))
                .is_err(),
            "a mount at another target"
        );
        assert!(
            mutated(Role::Display, &|b| h(b).mounts.as_mut().unwrap()[0].volume_options.as_mut().unwrap().no_copy =
                None)
            .is_err(),
            "a mount that copies the image's directory"
        );
        assert!(mutated(Role::Agent, &|b| drop(h(b).mounts.as_mut().unwrap().pop())).is_err(), "a mount left out");
        assert!(mutated(Role::Browser, &|b| h(b).pids_limit = Some(4096)).is_err(), "more processes");
        assert!(mutated(Role::Display, &|b| h(b).pids_limit = None).is_err(), "no process limit");
        assert!(
            mutated(Role::Browser, &|b| set(b, "BROWSER_URL=https://other.example/")).is_err(),
            "another start URL"
        );
        assert!(mutated(Role::Proxy, &|b| set(b, "PROXY_CLIENT_UID=0")).is_err(), "another client uid");
        assert!(mutated(Role::Display, &|b| set(b, "DISPLAY_OUTPUT=1920x1080")).is_err(), "another output size");
        assert!(
            mutated(Role::Agent, &|b| b.env.as_mut().unwrap().push("HOME=/tmp".into())).is_err(),
            "a repeated variable"
        );
        assert!(mutated(Role::Display, &|b| h(b).log_config = None).is_err(), "no log settings");
        assert!(
            mutated(Role::Display, &|b| h(b).log_config.as_mut().unwrap().typ = Some("json-file".into())).is_err(),
            "another log driver"
        );
        assert!(
            mutated(Role::Browser, &|b| h(b).annotations = Some(HashMap::from([("a".into(), "b".into())]))).is_err(),
            "annotations"
        );
        assert!(mutated(Role::Browser, &|b| h(b).oom_score_adj = Some(-1000)).is_err(), "an OOM score");
        assert!(mutated(Role::Proxy, &|b| h(b).restart_policy = Some(Default::default())).is_err(), "a restart policy");
        assert!(mutated(Role::Proxy, &|b| h(b).dns = Some(vec!["1.1.1.1".into()])).is_err(), "DNS servers");
        assert!(mutated(Role::Display, &|b| h(b).cap_add = Some(vec![])).is_err(), "an empty capability list");
        assert!(
            mutated(Role::Display, &|b| drop(b.labels.as_mut().unwrap().insert("x".into(), "y".into()))).is_err(),
            "another label"
        );
        assert!(
            mutated(Role::Proxy, &|b| {
                let endpoints = b.networking_config.as_mut().unwrap().endpoints_config.as_mut().unwrap();
                endpoints.values_mut().next().unwrap().aliases = Some(vec!["proxy".into()]);
            })
            .is_err(),
            "an endpoint alias"
        );
        assert!(
            mutated(Role::Browser, &|b| b.networking_config = Some(NetworkingConfig::default())).is_err(),
            "a network for the browser"
        );
        assert!(mutated(Role::Agent, &|b| b.working_dir = Some("/".into())).is_err(), "a working directory");
        assert!(mutated(Role::Agent, &|b| b.healthcheck = Some(Default::default())).is_err(), "a healthcheck");
        assert!(mutated(Role::Display, &|b| b.attach_stdout = Some(true)).is_err(), "attached output");
        let (fixed, spec) = (fixed(), spec(false));
        // A kiosk browser outside the bench profile, and a body built for another session's request.
        let mut kiosk = container_body(&fixed, &spec, Role::Browser, None).unwrap();
        kiosk.env.as_mut().unwrap().push("BROWSER_KIOSK=1".into());
        assert!(check_container(&fixed, &Spec { kiosk: true, ..spec.clone() }, Role::Browser, None, &kiosk).is_err());
        let other = Spec { url: "https://other.example/".into(), ..spec.clone() };
        let body = container_body(&fixed, &other, Role::Browser, None).unwrap();
        assert!(check_container(&fixed, &spec, Role::Browser, None, &body).is_err());
        // A browser waiting for a profile its session was not started with, and one not waiting for its own.
        let profiled = Spec { profile: true, ..spec.clone() };
        let body = container_body(&fixed, &profiled, Role::Browser, None).unwrap();
        assert!(check_container(&fixed, &spec, Role::Browser, None, &body).is_err());
        let body = container_body(&fixed, &spec, Role::Browser, None).unwrap();
        assert!(check_container(&fixed, &profiled, Role::Browser, None, &body).is_err());
    }

    #[test]
    fn a_profile_session_s_browser_waits_for_its_profile_and_no_other_does() {
        let fixed = fixed();
        let plain = container_body(&fixed, &spec(false), Role::Browser, None).unwrap();
        assert_eq!(env_of(&plain, "BROWSER_PROFILE"), None);
        let profiled = container_body(&fixed, &Spec { profile: true, ..spec(false) }, Role::Browser, None).unwrap();
        assert_eq!(env_of(&profiled, "BROWSER_PROFILE").as_deref(), Some("1"));
        assert_eq!(host(&profiled).mounts, host(&plain).mounts, "no other mount");
        assert_eq!(host(&profiled).tmpfs, host(&plain).tmpfs, "and the same scratch filesystems");
    }

    #[test]
    fn the_only_execs_are_the_agent_s_and_a_profile_session_s_two_launcher_commands() {
        let profiled = Spec { profile: true, ..spec(false) };
        let agent = exec_options(&spec(false), Exec::Agent).unwrap();
        assert_eq!(agent.cmd, Some(vec![AGENT_EXEC.to_owned()]));
        assert_eq!(agent.user.as_deref(), Some("10005:10005"));
        assert_eq!(exec_options(&spec(true), Exec::Agent).unwrap().user.as_deref(), Some("10001:10001"));
        for (exec, command, reads) in
            [(Exec::ProfileRestore, "profile-restore", true), (Exec::ProfileSave, "profile-save", false)]
        {
            let options = exec_options(&profiled, exec).unwrap();
            assert_eq!(options.cmd, Some(vec![LAUNCHER.to_owned(), command.to_owned()]));
            assert_eq!(options.user.as_deref(), Some("10001:10001"), "the browser's own uid");
            assert_eq!(
                (options.attach_stdin, options.tty, options.privileged),
                (Some(reads), Some(false), Some(false))
            );
            assert_eq!(exec.role(), Role::Browser);
        }
        // A restore only where the browser waits for one; a save in any session, but never the walled garden's.
        let why = exec_options(&spec(false), Exec::ProfileRestore).unwrap_err();
        assert!(why.contains("without a profile"), "{why}");
        assert!(exec_options(&spec(false), Exec::ProfileSave).is_ok());
        let mut walled = spec(false);
        walled.walled = true;
        let why = exec_options(&walled, Exec::ProfileSave).unwrap_err();
        assert!(why.contains("the walled garden"), "{why}");
        type Edit = fn(&mut CreateExecOptions<String>);
        let edits: [(&str, Edit); 9] = [
            ("another command", |o| o.cmd = Some(vec![LAUNCHER.into(), "profile-save".into(), "/".into()])),
            ("a shell", |o| o.cmd = Some(vec!["/bin/sh".into()])),
            ("root", |o| o.user = Some("0:0".into())),
            ("no user", |o| o.user = None),
            ("privileges", |o| o.privileged = Some(true)),
            ("a terminal", |o| o.tty = Some(true)),
            ("an environment", |o| o.env = Some(vec!["LD_PRELOAD=/tmp/x".into()])),
            ("a working directory", |o| o.working_dir = Some("/home/browser".into())),
            ("detach keys", |o| o.detach_keys = Some("ctrl-p".into())),
        ];
        for exec in [Exec::Agent, Exec::ProfileRestore, Exec::ProfileSave] {
            for (what, edit) in edits {
                let mut options = exec_options(&profiled, exec).unwrap();
                edit(&mut options);
                assert!(check_exec(&profiled, exec, &options).is_err(), "{exec:?}: {what}");
            }
        }
        let mut save = exec_options(&profiled, Exec::ProfileSave).unwrap();
        save.attach_stdin = Some(true);
        assert!(check_exec(&profiled, Exec::ProfileSave, &save).is_err(), "a save reads nothing");
        let restore = exec_options(&profiled, Exec::ProfileRestore).unwrap();
        assert!(check_exec(&profiled, Exec::ProfileSave, &restore).is_err(), "one command passed as the other");
    }

    #[test]
    fn an_upstream_reaches_only_the_proxys_standard_input() {
        let fixed = fixed();
        let mut spec = spec(false);
        spec.egress = Some(egress::Upstream::parse_url("http://alice:secret@proxy.example.net:8080").unwrap());
        for role in Role::ORDER {
            let body = container_body(&fixed, &spec, role, Some(BROWSER_ID)).unwrap();
            let shown = serde_json::to_string(&body).unwrap();
            assert!(
                !shown.contains("alice") && !shown.contains("secret") && !shown.contains("proxy.example"),
                "{role:?}"
            );
            let stdin = (body.open_stdin, body.stdin_once, body.attach_stdin);
            if role == Role::Proxy {
                assert_eq!(stdin, (Some(true), Some(true), Some(true)));
                assert_eq!(env_of(&body, "PROXY_UPSTREAM_STDIN").as_deref(), Some("1"));
            } else {
                assert_eq!(stdin, (Some(false), None, Some(false)), "{role:?}");
            }
            assert!(check_container(&fixed, &spec, role, Some(BROWSER_ID), &body).is_ok(), "{role:?}");
        }
        // Without an upstream, an open standard input is refused, for the proxy as for every other role.
        let direct = self::spec(false);
        for role in Role::ORDER {
            let mut body = container_body(&fixed, &direct, role, Some(BROWSER_ID)).unwrap();
            body.open_stdin = Some(true);
            assert!(check_container(&fixed, &direct, role, Some(BROWSER_ID), &body).is_err(), "{role:?}");
            let mut body = container_body(&fixed, &spec, role, Some(BROWSER_ID)).unwrap();
            body.tty = Some(true);
            assert!(check_container(&fixed, &spec, role, Some(BROWSER_ID), &body).is_err(), "{role:?}");
        }
    }

    #[test]
    fn a_check_runs_the_proxy_image_alone_on_its_own_session_like_network() {
        let id: SessionId = "c0ffeec0ffee".parse().unwrap();
        let spec = Spec::check(id.clone());
        for fixed in [fixed(), Fixed { bench: Some(bench(false, vec![])), ..fixed() }] {
            let body = container_body(&fixed, &spec, Role::Check, None).unwrap();
            assert_eq!(body.image.as_ref(), Some(&fixed.images.proxy));
            assert_eq!(body.user.as_deref(), Some("10003:10003"));
            assert_eq!(body.env, Some(vec!["PROXY_CHECK=1".to_owned()]), "its upstream comes on standard input only");
            assert_eq!((body.open_stdin, body.stdin_once, body.attach_stdin), (Some(true), Some(true), Some(true)));
            let host = host(&body);
            assert_eq!(host.network_mode.as_deref(), Some("easirun-c0ffeec0ffee-egress"));
            assert_eq!(host.mounts, Some(vec![]), "no volume, no socket");
            assert_eq!((host.memory, host.pids_limit), (Some(64 * MIB), Some(64)));
            let mut joined: Vec<_> =
                body.networking_config.as_ref().unwrap().endpoints_config.as_ref().unwrap().keys().cloned().collect();
            joined.sort();
            let mut expected = vec!["easirun-c0ffeec0ffee-egress".to_owned()];
            expected.extend(fixed.bench.as_ref().map(|b| b.network.clone()));
            expected.sort();
            assert_eq!(joined, expected, "the networks a session's proxy joins");
            assert_eq!(container_name(&fixed.instance, &id, Role::Check), "easirun-c0ffeec0ffee-check");
            // Its network is a session's, its host interface named so the host rule holds, labelled as a check's.
            let network = check_network_body(&fixed.instance, &id);
            let session = network_body(&fixed.instance, &id, false);
            assert_eq!(network.options, session.options);
            assert_eq!(network.options.unwrap()["com.docker.network.bridge.name"], "er-c0ffeec0ffee");
            assert_eq!((network.name, network.internal, network.enable_ipv6), (session.name, Some(false), Some(false)));
            assert_eq!(network.labels.unwrap()[LABEL_ROLE], "check");
            for edit in [
                &(|b: &mut ContainerCreateBody| b.env.as_mut().unwrap().push("PROXY_LISTEN=0.0.0.0:3128".into()))
                    as &dyn Fn(&mut ContainerCreateBody),
                &|b| b.image = Some(fixed.images.browser.clone()),
                &|b| b.user = Some("0:0".into()),
                &|b| h(b).mounts = Some(vec![volume("easirun-c0ffeec0ffee-proxy".into(), PROXY_DIR, false, None)]),
                &|b| h(b).network_mode = Some("host".into()),
                &|b| h(b).memory = Some(128 * MIB),
                &|b| h(b).cap_add = Some(vec!["NET_RAW".into()]),
                &|b| b.attach_stdout = Some(true),
            ] {
                let mut body = body.clone();
                edit(&mut body);
                assert!(check_container(&fixed, &spec, Role::Check, None, &body).is_err());
            }
        }
    }
}
