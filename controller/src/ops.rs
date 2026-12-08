//! The closed set of session operations against the Docker Engine API.
//!
//! The controller records every session it creates in this run, and every container and exec id of it, and acts only
//! on those; an operation on a session it did not create in this run is refused, but two. `cleanup` removes every
//! resource that carries the session label, which is how a crashed run's orphans are reclaimed, and stopping a session
//! an earlier run left removes what carries that session's label (`reclaim`). Until then, the sessions an earlier run
//! left count toward the session limit, since their resources still exist. A session of this run is removed by its
//! label too, so what a creation made whose answer was lost goes with it.

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bollard::Docker;
use bollard::container::{AttachContainerResults, LogOutput};
use bollard::errors::Error as DockerError;
use bollard::exec::{ResizeExecOptions, StartExecOptions, StartExecResults};
use bollard::models::{
    ContainerInspectResponse, ContainerState, ContainerStateStatusEnum, ContainerStatsResponse, ContainerSummary,
    HostConfig, Network, Volume,
};
use bollard::query_parameters::{
    AttachContainerOptionsBuilder, CreateContainerOptions, KillContainerOptions, ListContainersOptions,
    ListNetworksOptions, ListVolumesOptions, RemoveContainerOptions, RemoveVolumeOptions, StatsOptions,
};
use display_protocol::session::SessionId;
use egress::check::CheckOutcome;
use futures_util::future::join_all;
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::template::{self, Chat, Exec, Fixed, LABEL_INSTANCE, LABEL_ROLE, LABEL_SESSION, Role, Spec, Vol};

const TERMINATE_WAIT: Duration = Duration::from_secs(5);
/// How long a session's proxy may take to accept its upstream and listen.
const PROXY_READY_WITHIN: Duration = Duration::from_secs(10);
/// Egress checks at once (see [`Controller::check_egress`]), what earlier ones could not remove counted in; more are
/// refused until one ends, or a cleanup removes what they left.
const MAX_CHECKS: usize = 4;
/// How long a started check's container may take to answer: it reads its upstream within 5 s and checks it within 10 s.
const CHECK_WITHIN: Duration = Duration::from_secs(30);
/// The longest answer a check's container may give.
const MAX_CHECK_ANSWER: usize = 1024;
/// The most columns or rows a chat's terminal is sized to.
const MAX_TERMINAL: u16 = 1000;

/// How long a runner has to count its session's folder (its own count stops at ten seconds), and the most it may say:
/// a number of bytes and the folder's path.
const USAGE_WAIT: Duration = Duration::from_secs(12);
const MAX_USAGE_ANSWER: usize = 256;
/// How long a chat's start waits for the other accounts to be settled (see `settle_others`) before it goes on.
const SETTLE_WAIT: Duration = Duration::from_secs(10);

/// The bytes a runner's count says, each line `<digits>\t<label>`: the session's (its first line labelled otherwise,
/// as a runner from before the account was counted says it) and the account home's (`account`), each on its own,
/// none for a line not so made. What it says is its own, never trusted for more than numbers to show.
fn counted(said: &[u8]) -> (Option<u64>, Option<u64>) {
    let (mut session, mut account) = (None, None);
    for line in said.split(|b| *b == b'\n') {
        let digits = line.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || line.get(digits) != Some(&b'\t') {
            continue;
        }
        let Some(bytes) = std::str::from_utf8(&line[..digits]).ok().and_then(|n| n.parse().ok()) else { continue };
        match &line[digits + 1..] {
            b"account" => account = account.or(Some(bytes)),
            _ => session = session.or(Some(bytes)),
        }
    }
    (session, account)
}

pub type ExecOutput = Pin<Box<dyn Stream<Item = Result<LogOutput, DockerError>> + Send>>;
pub type ExecInput = Pin<Box<dyn AsyncWrite + Send>>;

/// What a session is, and its containers in creation order.
struct Session {
    spec: Spec,
    containers: Vec<(Role, String)>,
    /// The agent container's one exec, once attached.
    exec: Option<String>,
    /// The latest attachment to the chat's terminal, which `chat_resize` sizes.
    chat_exec: Option<String>,
    /// The host's loopback port Docker published the CDP relay on, once it runs.
    cdp_port: Option<u16>,
}

impl Session {
    fn new(spec: Spec) -> Self {
        Self { spec, containers: Vec::new(), exec: None, chat_exec: None, cdp_port: None }
    }

    fn container(&self, role: Role) -> Result<&str, String> {
        self.recorded(role).ok_or_else(|| format!("the session has no {} container", role.name()))
    }

    fn recorded(&self, role: Role) -> Option<&str> {
        self.containers.iter().find(|(r, _)| *r == role).map(|(_, id)| id.as_str())
    }
}

type Shared = Arc<tokio::sync::Mutex<Session>>;

pub struct Controller {
    docker: Docker,
    fixed: Fixed,
    sessions: Mutex<HashMap<SessionId, Shared>>,
    /// Creations hold it shared, cleanup exclusively: a cleanup never reports success while a creation is still
    /// building resources it would miss.
    builds: tokio::sync::RwLock<()>,
    /// When each held session's creation began, outside the session locks, for the walled garden's reaper.
    born: Mutex<HashMap<SessionId, std::time::Instant>>,
    /// The sessions an earlier run left, by their label, which this run holds no record of: each counts toward the
    /// limit until a stop reclaims it or a cleanup removes it.
    inherited: Mutex<HashSet<String>>,
    /// The sessions whose creation failed with a creation Docker never answered (its client's timeout): what it made may
    /// still appear at any time, so each counts toward the limit, and its id stays taken, for the rest of this run (the
    /// next run's start removes what they made), whether or not an incomplete rollback left its record meanwhile (it
    /// counts once).
    unsettled: Mutex<HashSet<SessionId>>,
    /// The most sessions at once (`CONTROLLER_MAX_SESSIONS`), held or inherited, whatever the admin asks.
    max_sessions: usize,
    /// The egress checks under way and those whose resources may remain, which together stay within [`MAX_CHECKS`].
    checks: Mutex<Checks>,
    /// Each running container's last CPU counters (its own and the host's) and when they were read: an inspection reads
    /// one instant sample and gives CPU since the previous one (see [`usage`]).
    samples: Mutex<HashMap<String, (CpuSample, std::time::Instant)>>,
}

/// A container's CPU time and the host's, both cumulative, as one stats sample gives them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CpuSample {
    container: u64,
    system: u64,
}

/// How long a CPU sample serves as the previous one; older, the next inspection gives no CPU, and it is forgotten.
const SAMPLE_FOR: Duration = Duration::from_secs(600);

/// The egress checks' ids, which no session may take: those under way; those whose removal failed, which count until a
/// cleanup removes what they left; and those with a creation Docker never answered, which may still take effect at any
/// time and so count for the rest of this run (the next run's start removes what they made).
#[derive(Default)]
struct Checks {
    running: HashSet<SessionId>,
    left: HashSet<SessionId>,
    uncertain: HashSet<SessionId>,
}

impl Checks {
    fn holds(&self, id: &SessionId) -> bool {
        self.running.contains(id) || self.left.contains(id) || self.uncertain.contains(id)
    }

    fn count(&self) -> usize {
        self.running.len() + self.left.len() + self.uncertain.len()
    }
}

/// What a check may have left once it ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    Nothing,
    /// Its removal failed.
    Resources,
    /// A creation of it got no answer from Docker.
    Uncertain,
}

/// A check under way, its id taken until dropped: then given back, or kept as `left` says.
struct Checking<'a> {
    checks: &'a Mutex<Checks>,
    id: SessionId,
    left: Left,
}

impl Drop for Checking<'_> {
    fn drop(&mut self) {
        let mut checks = lock(self.checks);
        checks.running.remove(&self.id);
        match self.left {
            Left::Nothing => {}
            Left::Resources => drop(checks.left.insert(self.id.clone())),
            Left::Uncertain => drop(checks.uncertain.insert(self.id.clone())),
        }
    }
}

/// Why a proxy or check given its upstream said nothing that counts.
#[derive(Debug)]
enum Unheard {
    /// Its standard input took no upstream.
    NotGiven,
    /// It said more than it may without saying it.
    TooLong,
    /// Its output ended first.
    Ended,
}

/// Gives a started proxy or check its upstream as one line on standard input, then closes it: credentials go there
/// only, never in the environment, which `docker inspect` shows. Then reads what it says, up to `limit` bytes, until
/// `heard` makes something of it.
async fn give_and_hear<R>(
    attached: AttachContainerResults,
    upstream: &egress::Upstream,
    limit: usize,
    heard: impl Fn(&[u8]) -> Option<R>,
) -> Result<R, Unheard> {
    let (mut output, mut input) = (attached.output, attached.input);
    let mut line = serde_json::to_vec(upstream).map_err(|_| Unheard::NotGiven)?;
    line.push(b'\n');
    let given = async {
        input.write_all(&line).await?;
        input.flush().await?;
        input.shutdown().await
    };
    given.await.map_err(|_| Unheard::NotGiven)?;
    let mut said = Vec::new();
    while let Some(Ok(chunk)) = output.next().await {
        if let LogOutput::StdOut { message } = chunk {
            said.extend_from_slice(&message);
            if let Some(answer) = heard(&said) {
                return Ok(answer);
            }
            if said.len() > limit {
                return Err(Unheard::TooLong);
            }
        }
    }
    Err(Unheard::Ended)
}

/// What a check's container answered, held to the shape the proxy's check mode prints (see [`egress::check`]), within
/// [`CHECK_WITHIN`]. Anything else is refused.
fn check_outcome(line: &[u8]) -> Result<CheckOutcome, String> {
    let within = |outcome: &CheckOutcome| match outcome {
        CheckOutcome::Passed { latency_ms, .. } => *latency_ms <= CHECK_WITHIN.as_millis() as u64,
        CheckOutcome::Failed { .. } => true,
    };
    serde_json::from_slice(line).ok().filter(within).ok_or_else(|| "the check's answer is malformed".to_owned())
}

/// A refused or failed operation: the message the client sees.
pub type OpResult = Result<Value, String>;

fn docker_error(what: &str, e: DockerError) -> String {
    match e {
        DockerError::DockerResponseServerError { status_code, message } => format!("{what}: {status_code} {message}"),
        other => format!("{what}: {other}"),
    }
}

/// A creation's failure. `unanswered`, if given, is set when Docker gave the creation no answer at all (its client's
/// timeout): what it made may then still appear.
fn creation_error(what: &str, e: DockerError, unanswered: Option<&std::sync::atomic::AtomicBool>) -> String {
    if let Some(flag) = unanswered.filter(|_| status_of(&e).is_none()) {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    docker_error(what, e)
}

fn status_of(e: &DockerError) -> Option<u16> {
    match e {
        DockerError::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

/// Removes a container whether or not it runs. A session's containers have no anonymous volumes; its named ones are
/// removed by name.
const FORCE: RemoveContainerOptions = RemoveContainerOptions { force: true, v: false, link: false };

/// What carries a label filter (see [`Controller::labelled_resources`]).
struct Inventory {
    containers: Vec<ContainerSummary>,
    networks: Vec<Network>,
    volumes: Vec<Volume>,
}

/// What [`Controller::remove_each`] removes.
#[derive(Clone, Copy)]
enum Resource {
    Container,
    Network,
    Volume,
}

/// Files each removal's outcome by name: among the removed when it worked, else among the errors.
fn tally(
    outcomes: impl IntoIterator<Item = (String, Result<(), String>)>,
    gone: &mut Vec<String>,
    errors: &mut Vec<String>,
) {
    for (name, outcome) in outcomes {
        match outcome {
            Ok(()) => gone.push(name),
            Err(e) => errors.push(e),
        }
    }
}

/// Removing what is already gone succeeds.
fn absent_ok(result: Result<(), DockerError>, what: &str) -> Result<(), String> {
    match result {
        Ok(()) => Ok(()),
        Err(e) if status_of(&e) == Some(404) => Ok(()),
        Err(e) => Err(docker_error(what, e)),
    }
}

/// Docker may discard, with only a warning, a limit the kernel cannot enforce: a CPU period and quota, the memory
/// limit, the swap limit (it then allows unlimited swap), or the pids limit. Such a container would run unbounded, so
/// unless it kept every one of them exactly it never starts (and the caller removes it).
fn kept_limits(wanted: Option<&HostConfig>, kept: Option<&HostConfig>) -> Result<(), &'static str> {
    let (Some(wanted), Some(kept)) = (wanted, kept) else {
        return Err("could not be checked for its limits");
    };
    if (kept.cpu_period, kept.cpu_quota) != (wanted.cpu_period, wanted.cpu_quota) {
        return Err("did not keep its CPU limit");
    }
    if kept.memory != wanted.memory {
        return Err("did not keep its memory limit");
    }
    if kept.memory_swap != wanted.memory_swap {
        return Err("did not keep its swap limit");
    }
    if kept.pids_limit != wanted.pids_limit {
        return Err("did not keep its pids limit");
    }
    Ok(())
}

/// A container's exit code once it runs no process: exited or dead; or created and never started (a restart whose
/// create or start failed), which has none (-1) and must count too, or that agent could never be restarted.
fn ended(state: &ContainerState) -> Option<i64> {
    if state.running != Some(false) || state.pid != Some(0) {
        return None;
    }
    match state.status? {
        ContainerStateStatusEnum::EXITED | ContainerStateStatusEnum::DEAD => Some(state.exit_code.unwrap_or(-1)),
        ContainerStateStatusEnum::CREATED => Some(-1),
        _ => None,
    }
}

/// Whether an inspected container is session `session`'s agent in `instance`, as its labels say, and runs nothing:
/// the one a restart's creation may have made without an answer.
fn stopped_agent_of(inspected: &ContainerInspectResponse, instance: &str, session: &SessionId) -> bool {
    let labels = inspected.config.as_ref().and_then(|c| c.labels.as_ref());
    let label = |key: &str| labels.and_then(|l| l.get(key)).map(String::as_str);
    label(LABEL_INSTANCE) == Some(instance)
        && label(LABEL_SESSION) == Some(session.to_string().as_str())
        && label(LABEL_ROLE) == Some(Role::Agent.name())
        && inspected.state.as_ref().and_then(ended).is_some()
}

/// The guarded value, poisoned or not: a panic while another task held it does not stop the controller.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Every session resource of this installation, or one session's: Docker ANDs the label filters, so another
/// instance's are never matched.
fn label_filter(instance: &str, session: Option<&SessionId>) -> HashMap<String, Vec<String>> {
    let session = session.map_or_else(|| LABEL_SESSION.to_owned(), |id| format!("{LABEL_SESSION}={id}"));
    HashMap::from([("label".to_owned(), vec![format!("{LABEL_INSTANCE}={instance}"), session])])
}

/// A stats sample's CPU counters, when it has them.
fn cpu_sample(stats: &ContainerStatsResponse) -> Option<CpuSample> {
    let cpu = stats.cpu_stats.as_ref()?;
    Some(CpuSample { container: cpu.cpu_usage.as_ref()?.total_usage?, system: cpu.system_cpu_usage? })
}

/// CPU% (100 = one CPU) since `previous` (the container's last sample) and memory, from one instant (one-shot)
/// stats sample: Docker answers it at once, where a sample that carries its own previous one waits a second for it.
fn usage(stats: &ContainerStatsResponse, previous: Option<CpuSample>) -> Value {
    let online = stats.cpu_stats.as_ref().and_then(|c| c.online_cpus).unwrap_or(1).max(1);
    let cpu_percent = match (cpu_sample(stats), previous) {
        (Some(now), Some(before)) if now.system > before.system && now.container >= before.container => Some(
            (now.container - before.container) as f64 / (now.system - before.system) as f64 * f64::from(online) * 100.0,
        ),
        _ => None,
    };
    let memory = stats.memory_stats.as_ref();
    let inactive = memory.and_then(|m| m.stats.as_ref()).and_then(|s| s.get("inactive_file").copied()).unwrap_or(0);
    let used = memory.and_then(|m| m.usage).map(|u| u.saturating_sub(inactive));
    json!({
        "cpu_percent": cpu_percent.map(|p| (p * 10.0).round() / 10.0),
        "memory_bytes": used,
        "memory_limit_bytes": memory.and_then(|m| m.limit),
    })
}

impl Controller {
    pub fn new(docker: Docker, fixed: Fixed, max_sessions: usize) -> Self {
        Self {
            docker,
            fixed,
            sessions: Mutex::new(HashMap::new()),
            builds: tokio::sync::RwLock::new(()),
            born: Mutex::new(HashMap::new()),
            inherited: Mutex::new(HashSet::new()),
            unsettled: Mutex::new(HashSet::new()),
            max_sessions,
            checks: Mutex::new(Checks::default()),
            samples: Mutex::new(HashMap::new()),
        }
    }

    /// Records the sessions whose containers, networks, or volumes an earlier run left (a creation it ended makes the
    /// network and the volumes first), before this run serves; returns how many.
    pub async fn inherit(&self) -> Result<usize, String> {
        let Inventory { containers, networks, volumes } =
            self.labelled_resources(label_filter(&self.fixed.instance, None)).await?;
        // An egress check never outlives its operation: what one left (its container, or its network alone) is removed
        // now rather than counted as a session; what cannot be removed counts toward the checks' bound instead. A check
        // has no volumes.
        let (mut checks, mut left) = (HashSet::new(), HashSet::new());
        let labelled =
            containers.into_iter().filter_map(|c| c.labels).chain(networks.into_iter().filter_map(|n| n.labels));
        for mut labels in labelled {
            let check = labels.get(LABEL_ROLE).map(String::as_str) == Some(Role::Check.name());
            match labels.remove(LABEL_SESSION) {
                Some(id) if check => drop(checks.insert(id)),
                Some(id) => drop(left.insert(id)),
                None => {}
            }
        }
        left.extend(volumes.into_iter().filter_map(|mut v| v.labels.remove(LABEL_SESSION)));
        for id in checks {
            let Ok(id) = id.parse::<SessionId>() else { continue };
            if let Err(why) = self.remove_labelled(label_filter(&self.fixed.instance, Some(&id))).await {
                tracing::warn!(check = %id, %why, "what an earlier run's egress check left was not removed");
                lock(&self.checks).left.insert(id);
            }
        }
        let count = left.len();
        *lock(&self.inherited) = left;
        Ok(count)
    }

    /// Whether this is the demo's walled garden: sessions reach the fixture alone.
    fn walled(&self) -> bool {
        self.fixed.bench.as_ref().is_some_and(|b| b.fixture_only)
    }

    fn session(&self, id: &SessionId) -> Result<Shared, String> {
        let sessions = lock(&self.sessions);
        sessions.get(id).cloned().ok_or_else(|| "unknown session".to_owned())
    }

    fn forget(&self, id: &SessionId) {
        lock(&self.sessions).remove(id);
        lock(&self.born).remove(id);
    }

    pub async fn create_session(&self, mut spec: Spec) -> OpResult {
        if spec.walled && !self.walled() {
            return Err("refused: this session needs the walled garden, and this controller does not enforce it".into());
        }
        if spec.cdp && self.walled() {
            return Err("refused: the walled garden opens no CDP".into());
        }
        let _building = self.builds.read().await;
        if let Some(bench) = &self.fixed.bench {
            let spki = std::fs::read_to_string(&bench.spki_file).map_err(|e| format!("bench fixture SPKI: {e}"))?;
            let spki = spki.trim();
            if !template::valid_spki(spki) {
                return Err("the bench fixture SPKI is not a base64 SHA-256".into());
            }
            spec.bench_spki = Some(spki.to_owned());
        }
        let id = spec.session.clone();
        let mut session = {
            let mut sessions = lock(&self.sessions);
            let inherited = lock(&self.inherited);
            let unsettled = lock(&self.unsettled);
            if sessions.contains_key(&id)
                || inherited.contains(&id.to_string())
                || unsettled.contains(&id)
                || lock(&self.checks).holds(&id)
            {
                return Err("the session exists".into());
            }
            // A record whose rollback was incomplete keeps counting, as an earlier run's session does: its resources
            // still exist.
            let max = self.max_sessions;
            let unsettled = unsettled.iter().filter(|id| !sessions.contains_key(*id)).count();
            if sessions.len() + inherited.len() + unsettled >= max {
                return Err(format!("refused: the controller already holds its maximum of {max} sessions"));
            }
            let shared = Arc::new(tokio::sync::Mutex::new(Session::new(spec)));
            let guard = shared.clone().try_lock_owned().map_err(|_| "the session is busy".to_owned())?;
            sessions.insert(id.clone(), shared);
            lock(&self.born).insert(id.clone(), std::time::Instant::now());
            guard
        };
        let unanswered = std::sync::atomic::AtomicBool::new(false);
        match self.build(&mut session, &unanswered).await {
            Ok(()) => {
                let containers: serde_json::Map<String, Value> =
                    session.containers.iter().map(|(role, cid)| (role.name().to_owned(), json!(cid))).collect();
                tracing::info!(session = %id, cdp_port = ?session.cdp_port, "session created");
                Ok(json!({ "ok": true, "containers": containers, "cdp_port": session.cdp_port }))
            }
            Err(why) => match self.teardown(&mut session).await {
                // A creation Docker never answered may still finish after the teardown: its id stays counted, from
                // before its record goes (no other creation is admitted in between).
                Ok(()) if unanswered.load(std::sync::atomic::Ordering::SeqCst) => {
                    lock(&self.unsettled).insert(id.clone());
                    drop(session);
                    self.forget(&id);
                    tracing::error!(session = %id, %why, "session creation failed; a creation Docker never answered may still appear");
                    Err(format!("{why}; rollback incomplete: a creation Docker never answered may still appear"))
                }
                Ok(()) => {
                    drop(session);
                    self.forget(&id);
                    tracing::warn!(session = %id, %why, "session creation failed and was rolled back");
                    Err(format!("{why} (rolled back)"))
                }
                Err(left) => {
                    // Its record stays; once a stop or a cleanup removes it, what a creation Docker never answered made
                    // may still appear: its id stays counted.
                    if unanswered.load(std::sync::atomic::Ordering::SeqCst) {
                        lock(&self.unsettled).insert(id.clone());
                    }
                    tracing::error!(session = %id, %why, %left, "session creation failed; rollback incomplete");
                    Err(format!("{why}; rollback incomplete: {left}"))
                }
            },
        }
    }

    /// The network, then the volumes at once (and, with CDP, the relay's network and volume); then the containers in
    /// chains at once (see below), the agent, which joins the browser's namespaces, created while the browser starts and
    /// started after it, and with CDP the relay's port read back. Every container created is recorded, whatever fails
    /// after. `unanswered` is set when Docker gave a creation no answer at all.
    async fn build(&self, session: &mut Session, unanswered: &std::sync::atomic::AtomicBool) -> Result<(), String> {
        let id = session.spec.session.clone();
        let failed = |what: &str, e: DockerError| creation_error(what, e, Some(unanswered));
        self.docker
            .create_network(template::network_body(&self.fixed.instance, &id, self.walled()))
            .await
            .map_err(|e| failed("create network", e))?;
        let volumes =
            Vol::ORDER.map(|vol| self.docker.create_volume(template::volume_body(&self.fixed.instance, &id, vol)));
        let mut created = Ok(());
        for result in join_all(volumes).await {
            if let Err(e) = result {
                created = created.and(Err(failed("create volume", e)));
            }
        }
        created?;
        if session.spec.cdp {
            self.docker
                .create_network(template::cdp_network_body(&self.fixed.instance, &id))
                .await
                .map_err(|e| failed("create the CDP network", e))?;
            (self.docker.create_volume(template::volume_body(&self.fixed.instance, &id, Vol::Cdp)).await)
                .map_err(|e| failed("create the CDP volume", e))?;
        }
        // Chains at once, each waiting only on what it needs: the display, created then started; the proxy, created then
        // started (and, through an egress, ready); with CDP, its relay, created then started; the browser, created, then
        // started while the agent, which joins its namespaces, is created, and the agent started once the browser is.
        // Every container made is recorded, whatever failed, for the rollback.
        let spec = &session.spec;
        let alone =
            [Role::Display, Role::Proxy].into_iter().chain(spec.cdp.then_some(Role::Cdp)).map(|role| async move {
                let mut recorded = Vec::new();
                let result = async {
                    let cid = self.create_container(spec, role, None, &mut recorded, Some(unanswered)).await?;
                    self.start(spec, role, &cid).await
                }
                .await;
                (recorded, result)
            });
        let browser = async {
            let mut recorded = Vec::new();
            let result = self.browser_and_agent(spec, &mut recorded, unanswered).await;
            (recorded, result)
        };
        let (alone, browser) = tokio::join!(join_all(alone), browser);
        let mut built = Ok(());
        for (recorded, result) in alone.into_iter().chain([browser]) {
            session.containers.extend(recorded);
            built = built.and(result);
        }
        built?;
        if let Some(relay) = session.recorded(Role::Cdp).map(str::to_owned) {
            session.cdp_port = Some(self.published_port(&relay).await?);
        }
        Ok(())
    }

    /// The host's port Docker published the CDP relay's one port on: it picks the first free one of the range as the
    /// relay starts, and says which once the container runs.
    async fn published_port(&self, relay: &str) -> Result<u16, String> {
        for _ in 0..20 {
            let inspected =
                self.docker.inspect_container(relay, None).await.map_err(|e| docker_error("inspect cdp", e))?;
            let port = (inspected.network_settings.and_then(|n| n.ports))
                .and_then(|ports| ports.get(template::CDP_PORT).cloned().flatten())
                .and_then(|bindings| bindings.into_iter().find(|b| b.host_ip.as_deref() == Some("127.0.0.1")))
                .and_then(|binding| binding.host_port?.parse::<u16>().ok());
            if let Some(port) = port {
                return Ok(port);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err("Docker did not say which port the CDP relay has".into())
    }

    /// The browser, created, then started while the agent is created on its namespaces; then the agent, started.
    async fn browser_and_agent(
        &self,
        spec: &Spec,
        recorded: &mut Vec<(Role, String)>,
        unanswered: &std::sync::atomic::AtomicBool,
    ) -> Result<(), String> {
        let browser = self.create_container(spec, Role::Browser, None, recorded, Some(unanswered)).await?;
        let mut agent = Vec::new();
        let (started, created) = tokio::join!(
            self.start(spec, Role::Browser, &browser),
            self.create_container(spec, Role::Agent, Some(&browser), &mut agent, Some(unanswered))
        );
        recorded.extend(agent);
        started?;
        self.start(spec, Role::Agent, &created?).await
    }

    async fn start(&self, spec: &Spec, role: Role, cid: &str) -> Result<(), String> {
        if let (Role::Proxy, Some(upstream)) = (role, &spec.egress) {
            return self.start_proxy_with(cid, upstream).await;
        }
        self.docker
            .start_container(cid, None)
            .await
            .map(drop)
            .map_err(|e| docker_error(&format!("start {}", role.name()), e))
    }

    /// Starts the session's proxy and gives it its upstream on standard input (never the environment, which
    /// `docker inspect` shows), then waits until the proxy says it accepted it and listens: until then the session is
    /// not created, and a proxy that refuses its upstream fails the creation instead of leaving a session without one.
    async fn start_proxy_with(&self, cid: &str, upstream: &egress::Upstream) -> Result<(), String> {
        let attached = self.attach_and_start(cid, "proxy").await?;
        let ready = give_and_hear(attached, upstream, 4096, |said| {
            said.windows(egress::READY.len()).any(|w| w == egress::READY.as_bytes()).then_some(())
        });
        match tokio::time::timeout(PROXY_READY_WITHIN, ready).await {
            Ok(Ok(())) => Ok(()),
            _ => Err("the session's proxy did not accept its upstream".to_owned()),
        }
    }

    /// Attaches to `cid`'s standard input and output, then starts it; `what` names it in errors.
    async fn attach_and_start(&self, cid: &str, what: &str) -> Result<AttachContainerResults, String> {
        let options = AttachContainerOptionsBuilder::new().stdin(true).stdout(true).stream(true).build();
        let attached = (self.docker.attach_container(cid, Some(options)).await)
            .map_err(|e| docker_error(&format!("attach {what}"), e))?;
        self.docker.start_container(cid, None).await.map_err(|e| docker_error(&format!("start {what}"), e))?;
        Ok(attached)
    }

    /// Creates the container of `role` and records it in `containers` at once, so the session's teardown removes it
    /// whatever follows. `unanswered` is as [`creation_error`]'s.
    async fn create_container(
        &self,
        spec: &Spec,
        role: Role,
        browser: Option<&str>,
        containers: &mut Vec<(Role, String)>,
        unanswered: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<String, String> {
        let body = template::container_body(&self.fixed, spec, role, browser)?;
        let wanted = body.host_config.clone();
        let name = template::container_name(&self.fixed.instance, &spec.session, role);
        let options = CreateContainerOptions { name: Some(name), ..Default::default() };
        let created = self
            .docker
            .create_container(Some(options), body)
            .await
            .map_err(|e| creation_error(&format!("create {}", role.name()), e, unanswered))?;
        containers.push((role, created.id.clone()));
        let inspected = self.docker.inspect_container(&created.id, None).await;
        let kept = inspected.ok().and_then(|i| i.host_config);
        kept_limits(wanted.as_ref(), kept.as_ref()).map_err(|lost| format!("the {} container {lost}", role.name()))?;
        Ok(created.id)
    }

    /// Removes everything that carries the session's label (see [`Controller::remove_labelled`]), what a creation made
    /// whose answer was lost included, and then its records of containers and exec. What could not be removed keeps
    /// them, and the session's record.
    async fn teardown(&self, session: &mut Session) -> Result<(), String> {
        // Its CDP relay may be gone whatever else is left, and its port another session's.
        session.cdp_port = None;
        self.remove_labelled(label_filter(&self.fixed.instance, Some(&session.spec.session))).await?;
        session.containers.clear();
        session.exec = None;
        session.chat_exec = None;
        session.spec.chat = None;
        Ok(())
    }

    /// Removes every item's resource at once, `id` naming it, and returns each item with its outcome; an already absent
    /// resource counts as removed.
    async fn remove_each<T>(
        &self,
        resource: Resource,
        batch: Vec<T>,
        id: impl Fn(&T) -> &str,
    ) -> Vec<(T, Result<(), String>)> {
        let removals = batch.iter().map(|item| {
            let id = id(item);
            async move {
                match resource {
                    Resource::Container => (self.docker.remove_container(id, Some(FORCE)).await, "remove container"),
                    Resource::Network => (self.docker.remove_network(id).await, "remove network"),
                    Resource::Volume => {
                        let options = RemoveVolumeOptions { force: false };
                        (self.docker.remove_volume(id, Some(options)).await, "remove volume")
                    }
                }
            }
        });
        let results = join_all(removals).await;
        batch.into_iter().zip(results).map(|(item, (result, what))| (item, absent_ok(result, what))).collect()
    }

    pub async fn stop_session(&self, id: &SessionId) -> OpResult {
        let Ok(shared) = self.session(id) else { return self.reclaim(id).await };
        let mut session = shared.lock().await;
        self.teardown(&mut session).await.map_err(|why| format!("stop incomplete: {why}"))?;
        drop(session);
        self.forget(id);
        tracing::info!(session = %id, "session stopped and removed");
        Ok(json!({ "ok": true }))
    }

    /// Keeps `now` as container `cid`'s last CPU sample and gives the one before it, if it is recent; forgets samples
    /// past [`SAMPLE_FOR`] (a removed container's too).
    fn sampled(&self, cid: &str, now: Option<CpuSample>) -> Option<CpuSample> {
        let mut samples = self.samples.lock().unwrap();
        samples.retain(|_, (_, at)| at.elapsed() < SAMPLE_FOR);
        let previous = samples.get(cid).map(|(sample, _)| *sample);
        match now {
            Some(now) => samples.insert(cid.to_owned(), (now, std::time::Instant::now())),
            None => samples.remove(cid),
        };
        previous
    }

    pub async fn inspect_session(&self, id: &SessionId) -> OpResult {
        let shared = self.session(id)?;
        // Probing takes a second or two; the session is not held meanwhile, so a terminate, an attach, a restart, or
        // a stop is never delayed by it. A container removed meanwhile shows as an inspection error.
        let (containers, devtools, cdp_port) = {
            let session = shared.lock().await;
            (session.containers.clone(), session.spec.devtools, session.cdp_port)
        };
        let probes = containers.iter().map(|(role, cid)| async move {
            let inspected = self.docker.inspect_container(cid, None).await;
            let state = match inspected {
                Ok(inspected) => inspected.state.unwrap_or_default(),
                Err(e) => return (*role, json!({ "id": cid, "error": docker_error("inspect", e) })),
            };
            let mut entry = json!({
                "id": cid,
                "status": state.status.map(|s| s.to_string()).unwrap_or_default(),
                "running": state.running.unwrap_or(false),
                "exit_code": state.exit_code,
                "oom_killed": state.oom_killed.unwrap_or(false),
            });
            if state.running == Some(true) {
                let options = StatsOptions { stream: false, one_shot: true };
                if let Some(Ok(stats)) = self.docker.stats(cid, Some(options)).next().await {
                    let previous = self.sampled(cid, cpu_sample(&stats));
                    if let (Some(map), Value::Object(extra)) = (entry.as_object_mut(), usage(&stats, previous)) {
                        map.extend(extra);
                    }
                }
            }
            (*role, entry)
        });
        let entries = futures_util::future::join_all(probes).await;
        let containers: serde_json::Map<String, Value> =
            entries.into_iter().map(|(role, entry)| (role.name().to_owned(), entry)).collect();
        Ok(json!({ "ok": true, "devtools": devtools, "cdp_port": cdp_port, "containers": containers }))
    }

    /// Starts `chat` beside the session: its own proxy, on the session's network and never through its upstream, then
    /// its program in the account's home. A session has one chat at most; whatever a failure leaves goes with it. A walled
    /// controller, which has no way out for it, runs none.
    pub async fn chat_start(&self, id: &SessionId, chat: Chat) -> OpResult {
        if self.walled() {
            return Err("refused: this installation runs no chats".into());
        }
        let _building = self.builds.read().await;
        let shared = self.session(id)?;
        let mut session = shared.lock().await;
        if session.spec.chat.is_some() {
            return Err("the session has a chat".into());
        }
        session.spec.chat = Some(chat);
        let built = self.build_chat(&mut session).await;
        if let Err(why) = built {
            let _ = self.remove_chat(&mut session).await;
            return Err(why);
        }
        tracing::info!(session = %id, "chat started");
        Ok(json!({ "ok": true }))
    }

    async fn build_chat(&self, session: &mut Session) -> Result<(), String> {
        let spec = session.spec.clone();
        let instance = &self.fixed.instance;
        let chat = spec.chat.as_ref().ok_or("no chat")?;
        // Creating a volume that exists changes nothing: an account's home, from its second chat on.
        (self.docker.create_volume(template::account_volume_body(instance, &chat.account)).await)
            .map_err(|e| docker_error("create the account's home", e))?;
        // As a home: the place's folder and the keep of its conversations, from the second chat in it on, whichever
        // account's.
        (self.docker.create_volume(template::folder_volume_body(instance, &chat.place)).await)
            .map_err(|e| docker_error("create the session's folder", e))?;
        (self.docker.create_volume(template::chats_volume_body(instance, &chat.place)).await)
            .map_err(|e| docker_error("create the keep of the session's conversations", e))?;
        (self.docker.create_volume(template::volume_body(instance, &spec.session, Vol::RunnerProxy)).await)
            .map_err(|e| docker_error("create the chat's proxy volume", e))?;
        self.settle_others(session).await;
        let spec = session.spec.clone();
        for role in [Role::RunnerProxy, Role::Runner] {
            let cid = self.create_container(&spec, role, None, &mut session.containers, None).await?;
            self.start(&spec, role, &cid).await?;
        }
        Ok(())
    }

    /// Before the chat's program starts: what the other accounts have of the place (files from before sessions had a
    /// folder, conversations) is brought to where every account's chat finds it, by a container of its own with their
    /// homes and nothing else (see [`Role::Settle`]). Waited for a moment only: a move of gigabytes goes on beside the
    /// chat, and ends with it. The chat starts whatever this does: an account that could not be settled now is at the
    /// next start, or when its own chat opens there.
    async fn settle_others(&self, session: &mut Session) {
        let Some(chat) = session.spec.chat.as_mut() else { return };
        // Only the homes there are: naming one in a mount would make it.
        let mut homes = Vec::new();
        for other in std::mem::take(&mut chat.others) {
            let home = template::account_volume_name(&self.fixed.instance, &other);
            if self.docker.inspect_volume(&home).await.is_ok() {
                homes.push(other);
            }
        }
        chat.others = homes;
        if chat.others.is_empty() {
            return;
        }
        let spec = session.spec.clone();
        let started = async {
            let cid = self.create_container(&spec, Role::Settle, None, &mut session.containers, None).await?;
            self.start(&spec, Role::Settle, &cid).await?;
            Ok::<String, String>(cid)
        };
        let cid = match started.await {
            Ok(cid) => cid,
            Err(why) => {
                tracing::warn!(session = %spec.session, %why, "the other accounts were not settled before the chat");
                return;
            }
        };
        let deadline = tokio::time::Instant::now() + SETTLE_WAIT;
        while tokio::time::Instant::now() < deadline {
            let running = self.docker.inspect_container(&cid, None).await.ok().and_then(|c| c.state?.running);
            if running != Some(true) {
                // Done, and gone with it (the template has it removed as it ends): nothing of it to keep track of.
                session.containers.retain(|(role, _)| *role != Role::Settle);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Removes the chat's containers and its proxy's volume; the account's home and the session's folder stay. No chat
    /// is a stopped chat too.
    pub async fn chat_stop(&self, id: &SessionId) -> OpResult {
        let shared = self.session(id)?;
        let mut session = shared.lock().await;
        self.remove_chat(&mut session).await?;
        tracing::info!(session = %id, "chat stopped");
        Ok(json!({ "ok": true }))
    }

    async fn remove_chat(&self, session: &mut Session) -> Result<(), String> {
        let chat_role = |role: &Role| matches!(role, Role::Runner | Role::RunnerProxy | Role::Settle);
        let containers: Vec<(Role, String)> =
            session.containers.iter().filter(|(role, _)| chat_role(role)).cloned().collect();
        let mut errors = Vec::new();
        for ((_, cid), outcome) in self.remove_each(Resource::Container, containers, |(_, cid)| cid).await {
            if let Err(why) = outcome {
                errors.push(format!("{cid}: {why}"));
            }
        }
        let volume = template::volume_name(&self.fixed.instance, &session.spec.session, Vol::RunnerProxy);
        for (_, outcome) in self.remove_each(Resource::Volume, vec![volume], |name| name).await {
            if let Err(why) = outcome {
                errors.push(why);
            }
        }
        if !errors.is_empty() {
            return Err(format!("the chat's removal is incomplete: {}", errors.join("; ")));
        }
        session.containers.retain(|(role, _)| !chat_role(role));
        session.chat_exec = None;
        session.spec.chat = None;
        Ok(())
    }

    /// Sizes the chat's terminal.
    pub async fn chat_resize(&self, id: &SessionId, cols: u16, rows: u16) -> OpResult {
        if cols == 0 || rows == 0 || cols > MAX_TERMINAL || rows > MAX_TERMINAL {
            return Err(format!("refused: a terminal is 1 to {MAX_TERMINAL} columns and rows"));
        }
        let shared = self.session(id)?;
        let exec = shared.lock().await.chat_exec.clone().ok_or("the chat has no terminal attached")?;
        let options = ResizeExecOptions { height: rows, width: cols };
        self.docker.resize_exec(&exec, options).await.map_err(|e| docker_error("resize the terminal", e))?;
        Ok(json!({ "ok": true }))
    }

    /// What the chat's session folder (with its conversations) and its account's home take on disk, in bytes, as its
    /// runner counts them: none for one the runner does not say within [`USAGE_WAIT`] (very many files), which is an
    /// answer too.
    pub async fn chat_usage(&self, id: &SessionId) -> OpResult {
        let (_, mut output, _input) = self.attach_exec(id, Exec::ChatUsage).await?;
        let mut said = Vec::new();
        let told = async {
            while let Some(Ok(chunk)) = output.next().await {
                if let LogOutput::StdOut { message } = chunk {
                    said.extend_from_slice(&message);
                    if said.len() > MAX_USAGE_ANSWER {
                        break;
                    }
                }
            }
        };
        let _ = tokio::time::timeout(USAGE_WAIT, told).await;
        let (bytes, account_bytes) = counted(&said);
        Ok(json!({ "ok": true, "bytes": bytes, "account_bytes": account_bytes }))
    }

    /// Removes an account's home, unless a chat is using it (Docker refuses then). An absent home is a removed one.
    pub async fn account_remove(&self, account: &str) -> OpResult {
        let name = template::account_volume_name(&self.fixed.instance, account);
        for (_, outcome) in self.remove_each(Resource::Volume, vec![name], |name| name).await {
            outcome?;
        }
        Ok(json!({ "ok": true }))
    }

    /// Creates and starts `exec` (see [`Exec`]) in its container, with its standard streams: the agent's one exec,
    /// recorded before it starts so that a second attach is refused, or a launcher profile command, in a session
    /// started from a saved profile only.
    pub async fn attach_exec(&self, id: &SessionId, exec: Exec) -> Result<(String, ExecOutput, ExecInput), String> {
        let shared = self.session(id)?;
        let mut session = shared.lock().await;
        let agent = exec == Exec::Agent;
        if agent && session.exec.is_some() {
            return Err("the agent already has its exec; terminate and restart it first".into());
        }
        let exec_id = self.create_exec(&session, exec).await?;
        // Before a saved session is packed (once its save is known to be allowed), whatever is attached to its CDP goes,
        // and nothing attaches again: the profile saved is the one the session ends with.
        if exec == Exec::ProfileSave
            && let Some(relay) = session.recorded(Role::Cdp).map(str::to_owned)
        {
            // Forgotten first: a removal that took effect with its answer lost still frees the port.
            session.cdp_port = None;
            for (_, outcome) in self.remove_each(Resource::Container, vec![relay], |cid| cid).await {
                outcome.map_err(|why| format!("the CDP relay was not removed before the save: {why}"))?;
            }
            session.containers.retain(|(role, _)| *role != Role::Cdp);
        }
        if agent {
            session.exec = Some(exec_id.clone());
        }
        if exec == Exec::Chat {
            session.chat_exec = Some(exec_id.clone());
        }
        let (output, input) = self.start_exec(&exec_id, exec.terminal()).await?;
        tracing::info!(session = %id, exec = %exec_id, command = ?exec.command(), "exec attached");
        Ok((exec_id, output, input))
    }

    /// Creates `exec` from its template, in its running container, and returns its id.
    async fn create_exec(&self, session: &Session, exec: Exec) -> Result<String, String> {
        let options = template::exec_options(&session.spec, exec)?;
        let role = exec.role();
        let container = session.container(role)?.to_owned();
        let state = self
            .docker
            .inspect_container(&container, None)
            .await
            .map_err(|e| docker_error(&format!("inspect {}", role.name()), e))?;
        if state.state.and_then(|s| s.running) != Some(true) {
            return Err(format!("the {} is not running", role.name()));
        }
        Ok(self.docker.create_exec(&container, options).await.map_err(|e| docker_error("create exec", e))?.id)
    }

    /// Starts a created exec, attached to its standard streams.
    async fn start_exec(&self, exec: &str, tty: bool) -> Result<(ExecOutput, ExecInput), String> {
        let started = self
            .docker
            .start_exec(exec, Some(StartExecOptions { detach: false, tty, output_capacity: None }))
            .await
            .map_err(|e| docker_error("start exec", e))?;
        match started {
            StartExecResults::Attached { output, input } => Ok((output, input)),
            StartExecResults::Detached => Err("the exec started detached".into()),
        }
    }

    /// Kills the agent container and answers only with proof that it, and its exec, no longer run. A session without
    /// an agent (a restart removed it and failed to create the fresh one) has nothing running: that is the proof.
    pub async fn agent_terminate(&self, id: &SessionId) -> OpResult {
        let shared = self.session(id)?;
        let session = shared.lock().await;
        let Some(agent) = session.recorded(Role::Agent).map(str::to_owned) else {
            tracing::info!(session = %id, "no agent to terminate");
            return Ok(json!({ "ok": true, "exited": true, "exit_code": null }));
        };
        let kill = KillContainerOptions { signal: "SIGKILL".to_owned() };
        match self.docker.kill_container(&agent, Some(kill)).await {
            Ok(()) => {}
            // 409: the container is not running, which the inspection below must still prove.
            Err(e) if status_of(&e) == Some(409) => {}
            Err(e) => return Err(docker_error("kill agent", e)),
        }
        let deadline = tokio::time::Instant::now() + TERMINATE_WAIT;
        loop {
            let proof = self.terminated(&agent, session.exec.as_deref()).await;
            match proof {
                Ok(Some(exit_code)) => {
                    tracing::info!(session = %id, exit_code, "agent terminated");
                    return Ok(json!({ "ok": true, "exited": true, "exit_code": exit_code }));
                }
                Ok(None) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Ok(None) => {
                    tracing::error!(session = %id, "agent termination not proven");
                    return Err("the agent's termination is not proven".into());
                }
                Err(why) => {
                    tracing::error!(session = %id, %why, "agent termination not proven");
                    return Err(why);
                }
            }
        }
    }

    /// `Some(exit code)` once the container is inspected as having no process (see [`ended`]) and its exec as not
    /// running.
    async fn terminated(&self, agent: &str, exec: Option<&str>) -> Result<Option<i64>, String> {
        let inspected =
            self.docker.inspect_container(agent, None).await.map_err(|e| docker_error("inspect agent", e))?;
        let Some(exit_code) = ended(&inspected.state.unwrap_or_default()) else { return Ok(None) };
        if let Some(exec) = exec {
            let inspected = self.docker.inspect_exec(exec).await.map_err(|e| docker_error("inspect exec", e))?;
            if inspected.running != Some(false) {
                return Ok(None);
            }
        }
        Ok(Some(exit_code))
    }

    /// Replaces a terminated agent container with a fresh one from the template, or creates it when there is none (an
    /// earlier restart removed it and failed to create the fresh one, or got no answer to that creation: see
    /// [`Controller::remove_unrecorded_agent`]).
    pub async fn agent_restart(&self, id: &SessionId) -> OpResult {
        // It creates a container, so a cleanup must not run meanwhile (see `builds`).
        let _building = self.builds.read().await;
        let shared = self.session(id)?;
        let mut session = shared.lock().await;
        let browser = session.container(Role::Browser)?.to_owned();
        if let Some(agent) = session.recorded(Role::Agent).map(str::to_owned) {
            if self.terminated(&agent, session.exec.as_deref()).await?.is_none() {
                return Err("the agent is not proven terminated; terminate it first".into());
            }
            absent_ok(self.docker.remove_container(&agent, Some(FORCE)).await, "remove agent")?;
            session.containers.retain(|(role, _)| *role != Role::Agent);
        } else {
            self.remove_unrecorded_agent(&session.spec).await?;
        }
        session.exec = None;
        let session = &mut *session;
        let fresh =
            self.create_container(&session.spec, Role::Agent, Some(&browser), &mut session.containers, None).await?;
        self.docker.start_container(&fresh, None).await.map_err(|e| docker_error("start agent", e))?;
        tracing::info!(session = %id, agent = %fresh, "agent restarted");
        Ok(json!({ "ok": true, "agent": fresh }))
    }

    /// Removes the agent an earlier restart created without getting Docker's answer, which no record holds and which
    /// never started, so its fixed name is free for the fresh one: found by that name, and removed only when it is
    /// this session's agent and runs nothing. There is usually none.
    async fn remove_unrecorded_agent(&self, spec: &Spec) -> Result<(), String> {
        let name = template::container_name(&self.fixed.instance, &spec.session, Role::Agent);
        let inspected = match self.docker.inspect_container(&name, None).await {
            Ok(inspected) => inspected,
            Err(e) if status_of(&e) == Some(404) => return Ok(()),
            Err(e) => return Err(docker_error("inspect agent", e)),
        };
        if !stopped_agent_of(&inspected, &self.fixed.instance, &spec.session) {
            return Err(format!("{name} is not this session's stopped agent"));
        }
        let id = inspected.id.unwrap_or(name);
        absent_ok(self.docker.remove_container(&id, Some(FORCE)).await, "remove agent")
    }

    /// Stops every session older than `max`: the walled garden's limit holds even if the admin that should have
    /// stopped them is gone.
    pub async fn reap(&self, max: Duration) {
        let old: Vec<SessionId> = {
            let born = lock(&self.born);
            born.iter().filter(|(_, at)| at.elapsed() > max).map(|(id, _)| id.clone()).collect()
        };
        for id in old {
            match self.stop_session(&id).await {
                Ok(_) => tracing::warn!(session = %id, "stopped a session past the walled garden's limit"),
                Err(why) => tracing::error!(session = %id, %why, "a session past the limit did not stop"),
            }
        }
    }

    /// Checks an upstream from where a session's proxy reaches it: on a network of its own made as a session's is (its
    /// host interface `er-<id>`, so the host rule holds; the fixture network too in the bench profile), one container
    /// from the check template, the proxy image in its check mode, is given the upstream on standard input (never the
    /// environment), and its one line of answer is read back, held to its shape, within [`CHECK_WITHIN`]. Both are
    /// removed before the answer goes back, whatever the outcome; what a removal leaves carries the labels a cleanup
    /// removes. At most [`MAX_CHECKS`] at once, beside the sessions and outside their limit; never in the walled
    /// garden, whose sessions leave through no egress.
    pub async fn check_egress(&self, upstream: egress::Upstream) -> OpResult {
        if self.walled() {
            return Err("refused: the walled garden has no egress to check".into());
        }
        // It creates resources, so a cleanup must not run meanwhile (see `builds`).
        let _building = self.builds.read().await;
        let mut checking = self.check_id()?;
        let spec = Spec::check(checking.id.clone());
        let uncertain = std::sync::atomic::AtomicBool::new(false);
        let outcome = self.run_check(&spec, &upstream, &uncertain).await;
        // Whatever carries its id goes. A creation that got no answer from Docker (its client's timeout) may still
        // finish after this, so its id then stays counted for the rest of this run (see `Checks`).
        let removed = self.remove_labelled(label_filter(&self.fixed.instance, Some(&checking.id))).await;
        checking.left = if uncertain.load(std::sync::atomic::Ordering::SeqCst) {
            Left::Uncertain
        } else if removed.is_err() {
            Left::Resources
        } else {
            Left::Nothing
        };
        if let Err(why) = removed {
            tracing::error!(check = %checking.id, %why, "an egress check left resources; a cleanup removes them");
        }
        let outcome = outcome?;
        let passed = matches!(outcome, CheckOutcome::Passed { .. });
        tracing::info!(check = %checking.id, passed, "egress checked");
        Ok(json!({ "ok": true, "outcome": outcome }))
    }

    /// A fresh id for a check, which no session or other check holds, taken until the returned guard is dropped; refused
    /// while [`MAX_CHECKS`] are under way or left.
    fn check_id(&self) -> Result<Checking<'_>, String> {
        loop {
            let mut bytes = [0u8; 6];
            // The kernel's generator; a failure leaves zeros, which the loop then takes only if nothing holds them.
            let _ = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty());
            let id = SessionId::from_bytes(bytes);
            let held = lock(&self.sessions).contains_key(&id)
                || lock(&self.inherited).contains(&id.to_string())
                || lock(&self.unsettled).contains(&id);
            let mut checks = lock(&self.checks);
            if checks.count() >= MAX_CHECKS {
                return Err(format!("refused: {MAX_CHECKS} {}; try again shortly", egress::check::CHECKS_BUSY));
            }
            if !held && !checks.holds(&id) {
                checks.running.insert(id.clone());
                return Ok(Checking { checks: &self.checks, id, left: Left::Nothing });
            }
        }
    }

    /// The check itself: its resources made (each Docker call bounded by the client's own timeout), then its answer,
    /// within [`CHECK_WITHIN`].
    /// `uncertain` is set when a creation got no answer from Docker.
    async fn run_check(
        &self,
        spec: &Spec,
        upstream: &egress::Upstream,
        uncertain: &std::sync::atomic::AtomicBool,
    ) -> Result<CheckOutcome, String> {
        self.docker
            .create_network(template::check_network_body(&self.fixed.instance, &spec.session))
            .await
            .map_err(|e| creation_error("create network", e, Some(uncertain)))?;
        let mut recorded = Vec::new();
        let cid = self.create_container(spec, Role::Check, None, &mut recorded, Some(uncertain)).await?;
        let attached = self.attach_and_start(&cid, "check").await?;
        let answered = give_and_hear(attached, upstream, MAX_CHECK_ANSWER, |said| {
            said.iter().position(|&b| b == b'\n').map(|end| check_outcome(&said[..end]))
        });
        match tokio::time::timeout(CHECK_WITHIN, answered).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(Unheard::NotGiven)) => Err("the check did not take its upstream".to_owned()),
            Ok(Err(Unheard::TooLong)) => Err("the check's answer is too long".to_owned()),
            Ok(Err(Unheard::Ended)) => Err("the check ended without an answer".to_owned()),
            Err(_) => Err("the check did not answer in time".to_owned()),
        }
    }

    /// Removes every container, network, and volume labelled with a session of this instance, what a crashed earlier
    /// run left behind included, and forgets every record but the checks Docker never answered (see `Checks`).
    pub async fn cleanup(&self) -> OpResult {
        let _quiet = self.builds.write().await;
        // Every CDP relay may be gone whatever else is left, and its port another session's.
        let held: Vec<Shared> = lock(&self.sessions).values().cloned().collect();
        for shared in held {
            shared.lock().await.cdp_port = None;
        }
        let removed = self.remove_labelled(label_filter(&self.fixed.instance, None)).await?;
        // Records go only once their resources are confirmed gone.
        lock(&self.sessions).clear();
        lock(&self.born).clear();
        lock(&self.inherited).clear();
        // What a creation Docker never answered made may still appear: those stay counted (`unsettled`, and the checks'
        // `uncertain`).
        lock(&self.checks).left.clear();
        Ok(json!({ "ok": true, "removed": removed }))
    }

    /// Removes what carries one session's label, for a session this run does not hold (an earlier run created it).
    /// Nothing labelled is a stopped session too.
    async fn reclaim(&self, id: &SessionId) -> OpResult {
        let removed = self.remove_labelled(label_filter(&self.fixed.instance, Some(id))).await?;
        lock(&self.inherited).remove(&id.to_string());
        tracing::info!(session = %id, %removed, "reclaimed a session this run did not hold");
        Ok(json!({ "ok": true, "reclaimed": removed }))
    }

    /// The containers (stopped ones too), networks, and volumes that match a label filter.
    async fn labelled_resources(&self, label: HashMap<String, Vec<String>>) -> Result<Inventory, String> {
        let filters = Some(label);
        let options = ListContainersOptions { all: true, filters: filters.clone(), ..Default::default() };
        let containers =
            self.docker.list_containers(Some(options)).await.map_err(|e| docker_error("list containers", e))?;
        let networks = self
            .docker
            .list_networks(Some(ListNetworksOptions { filters: filters.clone() }))
            .await
            .map_err(|e| docker_error("list networks", e))?;
        let volumes = self
            .docker
            .list_volumes(Some(ListVolumesOptions { filters }))
            .await
            .map_err(|e| docker_error("list volumes", e))?
            .volumes
            .unwrap_or_default();
        Ok(Inventory { containers, networks, volumes })
    }

    /// Removes the containers, networks, and volumes that match a label filter; an already absent one counts as
    /// removed. The agents go first, since they run in their browsers' namespaces, then the other containers at once;
    /// then the networks and, at once, the volumes.
    async fn remove_labelled(&self, label: HashMap<String, Vec<String>>) -> Result<Value, String> {
        let Inventory { containers, networks, volumes } = self.labelled_resources(label).await?;
        let mut errors = Vec::new();
        let (mut gone_containers, mut gone_networks, mut gone_volumes) = (Vec::new(), Vec::new(), Vec::new());
        let (agents, rest): (Vec<_>, Vec<_>) = containers
            .into_iter()
            .filter_map(|container| {
                let cid = container.id?;
                let name = container.names.and_then(|n| n.first().cloned()).unwrap_or_else(|| cid.clone());
                let role = container.labels.as_ref().and_then(|labels| labels.get(LABEL_ROLE));
                Some((role.is_some_and(|r| r == Role::Agent.name()), cid, name.trim_start_matches('/').to_owned()))
            })
            .partition(|(agent, ..)| *agent);
        for batch in [agents, rest] {
            let outcomes = self.remove_each(Resource::Container, batch, |(_, cid, _)| cid).await;
            tally(outcomes.into_iter().map(|((.., name), outcome)| (name, outcome)), &mut gone_containers, &mut errors);
        }
        let networks: Vec<_> = networks
            .into_iter()
            .filter_map(|network| network.id.map(|nid| (network.name.unwrap_or_else(|| nid.clone()), nid)))
            .collect();
        let outcomes = self.remove_each(Resource::Network, networks, |(_, nid)| nid).await;
        tally(outcomes.into_iter().map(|((name, _), outcome)| (name, outcome)), &mut gone_networks, &mut errors);
        let volumes: Vec<_> = volumes.into_iter().map(|volume| volume.name).collect();
        tally(self.remove_each(Resource::Volume, volumes, |name| name).await, &mut gone_volumes, &mut errors);
        let removed = json!({ "containers": gone_containers, "networks": gone_networks, "volumes": gone_volumes });
        tracing::info!(%removed, "removed labelled resources");
        if errors.is_empty() {
            Ok(removed)
        } else {
            Err(format!("removal incomplete: {}; removed {removed}", errors.join("; ")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bollard::models::{ContainerCpuStats, ContainerCpuUsage, ContainerMemoryStats};

    #[test]
    fn a_folder_s_and_an_account_s_counts_are_each_the_number_of_their_own_line() {
        assert_eq!(
            counted(b"4096\t/home/runner/work/0123456789ab\n"),
            (Some(4096), None),
            "an older runner's one line"
        );
        assert_eq!(counted(b"18446744073709551615\ttotal\n"), (Some(u64::MAX), None));
        assert_eq!(counted(b"4096\ttotal\n8192\taccount\n"), (Some(4096), Some(8192)));
        assert_eq!(counted(b"8192\taccount\n4096\ttotal\n"), (Some(4096), Some(8192)), "in either order");
        assert_eq!(counted(b"8192\taccount\n"), (None, Some(8192)), "each on its own");
        for none in
            [&b""[..], b"\t/x", b"12", b"12 /x", b"-1\t/x", b"1e3\t/x", b"18446744073709551616\t/x", b"du: no\n"]
        {
            assert_eq!(counted(none), (None, None), "{:?}", String::from_utf8_lossy(none));
        }
        assert_eq!(
            counted(b"du: no\n12\ttotal\n-3\taccount\n"),
            (Some(12), None),
            "a line not so made counts for nothing"
        );
    }

    /// A controller whose Docker Engine is unreachable (`/dev/null` is no socket), allowed `max_sessions` sessions and
    /// holding one session with a browser and no agent: what a restart that removed the agent and failed to create the
    /// fresh one leaves.
    fn holding_one(max_sessions: usize) -> (Controller, SessionId) {
        let spec = template::tests::spec(false);
        let id = spec.session.clone();
        let docker = Docker::connect_with_unix("/dev/null", 1, bollard::API_DEFAULT_VERSION).unwrap();
        let controller = Controller::new(docker, template::tests::fixed(), max_sessions);
        let mut session = Session::new(spec);
        session.containers.push((Role::Browser, template::tests::BROWSER_ID.into()));
        controller.sessions.lock().unwrap().insert(id.clone(), Arc::new(tokio::sync::Mutex::new(session)));
        (controller, id)
    }

    #[tokio::test]
    async fn a_session_whose_agent_is_gone_has_it_terminated_and_restarted_by_creating_it() {
        let (controller, id) = holding_one(16);
        let terminated = controller.agent_terminate(&id).await.unwrap();
        assert_eq!(terminated["exited"], json!(true), "nothing runs: no Docker call is needed to prove it");
        // The restart first looks for an agent a creation made without an answer, by its name, which this unreachable
        // Docker Engine cannot show.
        let why = controller.agent_restart(&id).await.unwrap_err();
        assert!(why.contains("inspect agent"), "{why}");
    }

    #[tokio::test]
    async fn a_profile_restore_is_refused_before_any_docker_call_in_a_session_without_a_profile() {
        let (controller, id) = holding_one(16);
        let why = controller.attach_exec(&id, Exec::ProfileRestore).await.err().unwrap();
        assert!(why.contains("a profile restore in a session without a profile"), "{why}");
        // A save goes on to Docker (unreachable here) in any session: the admin keeps what it holds as it stops.
        let why = controller.attach_exec(&id, Exec::ProfileSave).await.err().unwrap();
        assert!(why.contains("inspect browser"), "{why}");
        controller.session(&id).unwrap().lock().await.spec.profile = true;
        let why = controller.attach_exec(&id, Exec::ProfileRestore).await.err().unwrap();
        assert!(why.contains("inspect browser"), "with a profile it goes on to Docker (unreachable here): {why}");
        let unknown: SessionId = "ba5eba11ba5e".parse().unwrap();
        assert_eq!(controller.attach_exec(&unknown, Exec::ProfileSave).await.err().unwrap(), "unknown session");
    }

    #[tokio::test]
    async fn a_creation_past_the_session_limit_is_refused_before_any_docker_call() {
        let (controller, held) = holding_one(1);
        let mut spec = controller.session(&held).unwrap().lock().await.spec.clone();
        spec.session = "ba5eba11ba5e".parse().unwrap();
        let why = controller.create_session(spec.clone()).await.unwrap_err();
        assert!(why.contains("maximum of 1 sessions"), "{why}");
        assert_eq!(controller.sessions.lock().unwrap().len(), 1, "the refused session left no record");
        // Below the limit the creation goes on to Docker (unreachable here), and so does its rollback: what an unanswered
        // creation may have made cannot be proven gone, so the session keeps its record and counts.
        let (controller, _) = holding_one(2);
        let why = controller.create_session(spec.clone()).await.unwrap_err();
        assert!(why.contains("create network") && why.contains("rollback incomplete: list containers"), "{why}");
        assert_eq!(controller.sessions.lock().unwrap().len(), 2);
        // That creation got no answer: its id stays taken and counted, once while its record remains, and after a stop
        // or a cleanup removes the record.
        let (controller, _) = holding_one(3);
        assert!(controller.create_session(spec.clone()).await.unwrap_err().contains("rollback incomplete"));
        let mut other = spec.clone();
        other.session = "facefaceface".parse().unwrap();
        assert!(controller.create_session(other).await.unwrap_err().contains("create network"));
        controller.forget(&spec.session);
        assert_eq!(controller.create_session(spec.clone()).await.unwrap_err(), "the session exists");
        let mut third = spec.clone();
        third.session = "deafdeafdeaf".parse().unwrap();
        assert!(controller.create_session(third).await.unwrap_err().contains("maximum of 3 sessions"));
        // A session an earlier run left counts too, and its id is taken.
        let (controller, _) = holding_one(2);
        controller.inherited.lock().unwrap().insert("cafecafecafe".into());
        let why = controller.create_session(spec.clone()).await.unwrap_err();
        assert!(why.contains("maximum of 2 sessions"), "{why}");
        let (controller, _) = holding_one(3);
        controller.inherited.lock().unwrap().insert(spec.session.to_string());
        assert_eq!(controller.create_session(spec).await.unwrap_err(), "the session exists");
    }

    #[test]
    fn a_check_s_answer_is_held_to_its_shape() {
        let passed = |line: &[u8]| check_outcome(line).map(|outcome| json!(outcome));
        let line = br#"{"ok":true,"latency_ms":412,"ip":"203.0.113.9","country":"BR"}"#;
        assert_eq!(passed(line), Ok(json!({"ok": true, "latency_ms": 412, "ip": "203.0.113.9", "country": "BR"})));
        let placed =
            r#"{"ok":true,"latency_ms":412,"ip":"203.0.113.9","country":"BR","region":"São Paulo","city":"Campinas"}"#;
        assert_eq!(passed(placed.as_bytes()).unwrap()["city"], "Campinas");
        let failed = br#"{"ok":false,"reason":"auth","detail":"the proxy refused the user name or password"}"#;
        assert_eq!(passed(failed).unwrap()["reason"], "auth");
        for bad in [
            &br#"{"ok":true,"latency_ms":412,"ip":"203.0.113.9","country":"BR","city":"<script>"}"#[..],
            br#"{"ok":false,"reason":"auth","detail":"x","region":"Paris"}"#,
            &br#"{"ok":true}"#[..],
            br#"{"ok":true,"latency_ms":412}"#,
            br#"{"ok":true,"latency_ms":412,"ip":"203.0.113.9","country":"BR","detail":"x"}"#,
            br#"{"ok":true,"latency_ms":99999999,"ip":"203.0.113.9","country":"BR"}"#,
            br#"{"ok":true,"latency_ms":412,"ip":"somewhere","country":"BR"}"#,
            br#"{"ok":true,"latency_ms":412,"ip":"203.0.113.9","country":"Brazil"}"#,
            br#"{"ok":false,"reason":"other","detail":"x"}"#,
            br#"{"ok":false,"reason":"auth","detail":""}"#,
            br#"{"ok":false,"reason":"auth","detail":"line
break"}"#,
            br#"{"ok":false,"reason":"auth","detail":"x","password":"hunter2"}"#,
            br#"{"ok":false,"reason":"auth"}"#,
            b"not json",
        ] {
            assert!(check_outcome(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
        let long = format!(r#"{{"ok":false,"reason":"tls","detail":"{}"}}"#, "a".repeat(egress::check::MAX_DETAIL + 1));
        assert!(check_outcome(long.as_bytes()).is_err());
    }

    #[tokio::test]
    async fn a_check_is_refused_in_the_walled_garden_and_past_its_bound_before_any_docker_call() {
        let upstream = egress::Upstream::parse_url("http://proxy.example.net:8080").unwrap();
        let (controller, held) = holding_one(1);
        // Beside a session at the limit, which a check does not count toward: on to Docker (unreachable here).
        let why = controller.check_egress(upstream.clone()).await.unwrap_err();
        assert!(why.contains("create network"), "{why}");
        {
            let checks = controller.checks.lock().unwrap();
            assert!(checks.running.is_empty(), "its id is given back");
            // Docker never answered its creation: what it may have made counts, past a cleanup too.
            assert_eq!((checks.left.len(), checks.uncertain.len()), (0, 1));
        }
        let held_checks: Vec<_> = (1..MAX_CHECKS).map(|_| controller.check_id().unwrap()).collect();
        let why = controller.check_egress(upstream.clone()).await.unwrap_err();
        assert!(why.contains(egress::check::CHECKS_BUSY), "{why}");
        drop(held_checks);
        controller.checks.lock().unwrap().uncertain.clear();
        // An id a check holds is no session's.
        let checking = controller.check_id().unwrap();
        assert_ne!(checking.id, held);
        let mut spec = controller.session(&held).unwrap().lock().await.spec.clone();
        spec.session = checking.id.clone();
        assert_eq!(controller.create_session(spec).await.unwrap_err(), "the session exists");
        drop(checking);
        let mut fixed = template::tests::fixed();
        fixed.bench = Some(template::Bench {
            network: "fixtures".into(),
            fixture: "fixture.bench=10.250.250.10".into(),
            spki_file: "/nonexistent".into(),
            lanes: Vec::new(),
            fixture_only: true,
        });
        let docker = Docker::connect_with_unix("/dev/null", 1, bollard::API_DEFAULT_VERSION).unwrap();
        let walled = Controller::new(docker, fixed, 1);
        let why = walled.check_egress(upstream).await.unwrap_err();
        assert!(why.contains("walled garden"), "{why}");
    }

    #[test]
    fn a_container_that_lost_any_limit_never_starts() {
        let wanted = HostConfig {
            cpu_period: Some(10_000),
            cpu_quota: Some(20_000),
            memory: Some(2048 << 20),
            memory_swap: Some(2048 << 20),
            pids_limit: Some(2048),
            ..Default::default()
        };
        assert_eq!(kept_limits(Some(&wanted), Some(&wanted.clone())), Ok(()));
        // What Docker leaves when the kernel cannot enforce a limit.
        let w = || wanted.clone();
        for (limit, kept) in [
            ("CPU", HostConfig { cpu_quota: None, ..w() }),
            ("CPU", HostConfig { cpu_period: Some(0), ..w() }),
            ("memory", HostConfig { memory: Some(0), ..w() }),
            ("swap", HostConfig { memory_swap: Some(-1), ..w() }),
            ("pids", HostConfig { pids_limit: None, ..w() }),
            ("pids", HostConfig { pids_limit: Some(0), ..w() }),
        ] {
            let why = kept_limits(Some(&wanted), Some(&kept)).unwrap_err();
            assert_eq!(why, format!("did not keep its {limit} limit"), "{kept:?}");
        }
        assert!(kept_limits(Some(&wanted), None).is_err(), "an inspection that failed proves nothing");
        assert!(kept_limits(None, Some(&wanted)).is_err());
    }

    #[test]
    fn only_a_container_without_a_process_has_ended() {
        let state = |status, running, pid, exit_code| ContainerState {
            status: Some(status),
            running: Some(running),
            pid: Some(pid),
            exit_code: Some(exit_code),
            ..Default::default()
        };
        assert_eq!(ended(&state(ContainerStateStatusEnum::EXITED, false, 0, 137)), Some(137));
        assert_eq!(ended(&state(ContainerStateStatusEnum::DEAD, false, 0, 1)), Some(1));
        assert_eq!(ended(&state(ContainerStateStatusEnum::CREATED, false, 0, 0)), Some(-1), "never started");
        assert_eq!(ended(&state(ContainerStateStatusEnum::RUNNING, true, 42, 0)), None);
        assert_eq!(ended(&state(ContainerStateStatusEnum::PAUSED, false, 42, 0)), None);
        assert_eq!(ended(&state(ContainerStateStatusEnum::CREATED, false, 42, 0)), None, "a process runs");
        assert_eq!(ended(&state(ContainerStateStatusEnum::EXITED, true, 0, 0)), None);
        assert_eq!(ended(&ContainerState::default()), None);
    }

    #[test]
    fn only_this_session_s_agent_that_runs_nothing_is_removed_unrecorded() {
        let fixed = template::tests::fixed();
        let session = template::tests::spec(false).session;
        let agent = |instance: &str, session: &str, role: &str, status| ContainerInspectResponse {
            config: Some(bollard::models::ContainerConfig {
                labels: Some(HashMap::from([
                    (LABEL_INSTANCE.to_owned(), instance.to_owned()),
                    (LABEL_SESSION.to_owned(), session.to_owned()),
                    (LABEL_ROLE.to_owned(), role.to_owned()),
                ])),
                ..Default::default()
            }),
            state: Some(ContainerState {
                status: Some(status),
                running: Some(status == ContainerStateStatusEnum::RUNNING),
                pid: Some(if status == ContainerStateStatusEnum::RUNNING { 42 } else { 0 }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let (instance, id) = (fixed.instance.as_str(), session.to_string());
        let created = ContainerStateStatusEnum::CREATED;
        assert!(stopped_agent_of(&agent(instance, &id, "agent", created), instance, &session));
        assert!(stopped_agent_of(&agent(instance, &id, "agent", ContainerStateStatusEnum::EXITED), instance, &session));
        assert!(!stopped_agent_of(
            &agent(instance, &id, "agent", ContainerStateStatusEnum::RUNNING),
            instance,
            &session
        ));
        assert!(!stopped_agent_of(&agent("other", &id, "agent", created), instance, &session), "another instance's");
        assert!(!stopped_agent_of(&agent(instance, "ba5eba11ba5e", "agent", created), instance, &session));
        assert!(!stopped_agent_of(&agent(instance, &id, "browser", created), instance, &session));
        assert!(!stopped_agent_of(&ContainerInspectResponse::default(), instance, &session), "no labels");
    }

    #[test]
    fn cpu_since_the_previous_sample_and_memory() {
        let cpu = |total, system| ContainerCpuStats {
            cpu_usage: Some(ContainerCpuUsage { total_usage: Some(total), ..Default::default() }),
            system_cpu_usage: Some(system),
            online_cpus: Some(4),
            ..Default::default()
        };
        let stats = ContainerStatsResponse {
            cpu_stats: Some(cpu(1_500, 10_000)),
            memory_stats: Some(ContainerMemoryStats {
                usage: Some(100),
                limit: Some(1000),
                stats: Some(HashMap::from([("inactive_file".to_owned(), 30)])),
                ..Default::default()
            }),
            ..Default::default()
        };
        let before = CpuSample { container: 1_000, system: 8_000 };
        let value = usage(&stats, Some(before));
        assert_eq!(value["cpu_percent"], json!(100.0));
        assert_eq!(value["memory_bytes"], json!(70));
        assert_eq!(value["memory_limit_bytes"], json!(1000));
        assert_eq!(usage(&stats, None)["cpu_percent"], Value::Null, "no sample before: no CPU yet");
        assert_eq!(usage(&ContainerStatsResponse::default(), Some(before))["cpu_percent"], Value::Null);
    }
}
