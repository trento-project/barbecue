// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A minimal `org.freedesktop.systemd1` on the system bus, answered by the controller.
//!
//! The agent v3.2.0 talks to systemd through go-systemd v22.7.0 (internal/core/dbus). Each
//! method call that it makes becomes one exec request to the controller with the argv
//! `["@systemd", <Method>, <args>...]`. Booleans are `true` or `false`, and a list
//! argument adds one word per item. Both property reads use `["@systemd", "GetAll", <unit>]`.
//!
//! The controller answers `Key=value` lines. A list answer has one record per item, and an
//! empty line ends a record. Keys are the D-Bus property and struct field names. fakehost
//! types them for D-Bus, and a key that it does not know is an error. A non-zero exit code
//! is a D-Bus error. Its name comes from the stderr `org.example.Name: message`, or else it
//! is `org.freedesktop.DBus.Error.Failed` with the stderr as the message.
//!
//! Served, because the agent calls them:
//! - `Properties.GetAll("org.freedesktop.systemd1.Unit")` and `Properties.Get` on
//!   `/org/freedesktop/systemd1/unit/<escaped name>`: gatherer `systemd@v2`, host discovery,
//!   and the `pacemakerenable` and `pacemakerdisable` operators.
//! - On `/org/freedesktop/systemd1`, interface `org.freedesktop.systemd1.Manager`:
//!   `EnableUnitFiles`, `DisableUnitFiles`, `Reload` (the two operators), `ListJobs`,
//!   `ListUnits` (operator `hostreboot`) and `ListUnitsByNames` (gatherer `systemd@v1`).

use crate::sync;
use anyhow::{Context, Result};
use barbecue_core::api::ExecResponse;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use zbus::export::futures_core::Stream;
use zbus::message::Type as MessageType;
use zbus::{Connection, Message, MessageStream, OwnedObjectPath, Variant};

pub const BUS_NAME: &str = "org.freedesktop.systemd1";
/// The system bus configuration includes this folder.
const POLICY_FILE: &str = "/etc/dbus-1/system.d/org.freedesktop.systemd1.conf";
const SOCKET: &str = "/run/dbus/system_bus_socket";

const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const UNIT_PREFIX: &str = "/org/freedesktop/systemd1/unit/";
const JOB_PREFIX: &str = "/org/freedesktop/systemd1/job/";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const UNIT: &str = "org.freedesktop.systemd1.Unit";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";

/// The unit properties that the agent reads, and whether each one is a boolean.
const UNIT_PROPERTIES: &[(&str, bool)] = &[
    ("ActiveState", false),
    ("Description", false),
    ("Id", false),
    ("LoadState", false),
    ("NeedDaemonReload", true),
    ("UnitFilePreset", false),
    ("UnitFileState", false),
];

/// Sends one argv to the controller and returns its answer, or why there is none.
pub type Exec = Arc<
    dyn Fn(Vec<String>) -> Pin<Box<dyn Future<Output = Result<ExecResponse, String>> + Send>>
        + Send
        + Sync,
>;

/// The D-Bus policy that lets root own `org.freedesktop.systemd1` and call it. The default
/// system bus policy denies both.
pub fn policy() -> &'static str {
    r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<!-- Written by barbecue fakehost: it serves org.freedesktop.systemd1. -->
<busconfig>
  <policy user="root">
    <allow own="org.freedesktop.systemd1"/>
    <allow send_destination="org.freedesktop.systemd1"/>
  </policy>
</busconfig>
"#
}

/// How long the agent start waits for the bus. After that the agent starts without it, and
/// the bus keeps coming up in the background.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one start of `dbus-daemon` may take until the name is ours.
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Keeps `org.freedesktop.systemd1` on the system bus: starts `dbus-daemon --system`, takes
/// the name and serves it, and starts the daemon again with a back-off whenever it exits or
/// fails to come up. It waits at most 10 s for the first start, because the agent connects
/// at its start. The bus runs in its own task, so a stalled daemon never holds up the file
/// sync or the agent supervisor.
///
/// The receiver gets one `()` each time the bus comes up after `start` returned: a daemon
/// that started again, or a first start after the timeout. The agent keeps the connection it
/// opened at its start (agent v3.2.0 `internal/core/dbus/dbus.go` has no reconnect), so the
/// caller restarts the agent then.
pub async fn start(exec: Exec) -> (Result<()>, mpsc::UnboundedReceiver<()>) {
    supervise(
        move |ready| life(exec.clone(), ready),
        restart_delay,
        START_TIMEOUT,
    )
    .await
}

/// One life of the bus: writes the policy, starts `dbus-daemon --system`, takes the name and
/// serves it, then sends `ready`. It returns when the daemon exits, or with an error when
/// the daemon does not come up within 10 s.
async fn life(exec: Exec, ready: oneshot::Sender<()>) -> Result<()> {
    sync::write_file(Path::new(POLICY_FILE), policy().as_bytes(), 0o644)?;
    std::fs::create_dir_all("/run/dbus").context("creating /run/dbus")?;
    // A socket left by an earlier daemon blocks the bind.
    let _ = std::fs::remove_file(SOCKET);
    // Dropping the child kills it, so a failed setup leaves no daemon behind.
    let mut daemon = tokio::process::Command::new("dbus-daemon")
        .args(["--system", "--nofork", "--nopidfile"])
        .kill_on_drop(true)
        .spawn()
        .context("starting dbus-daemon")?;
    let setup = async {
        let conn = connect().await?;
        // Listen before the name is ours, so no call to the name gets lost.
        tokio::spawn(serve(conn.clone(), exec));
        conn.request_name(BUS_NAME)
            .await
            .with_context(|| format!("taking the name {BUS_NAME}"))?;
        anyhow::Ok(conn)
    };
    let _conn = tokio::time::timeout(SETUP_TIMEOUT, setup)
        .await
        .map_err(|_| anyhow::anyhow!("dbus-daemon is not up after {SETUP_TIMEOUT:?}"))??;
    let _ = ready.send(());
    let status = daemon.wait().await;
    eprintln!("fakehost: dbus-daemon exited ({status:?})");
    Ok(())
}

/// The wait before the next start after `failures` exits or failures in a row: 1 s, 2 s,
/// 4 s and so on, at most 30 s.
fn restart_delay(failures: u32) -> Duration {
    Duration::from_secs((1u64 << failures.saturating_sub(1).min(5)).min(30))
}

/// Runs `life` in a task of its own, again after each exit or failure, `delay` later. A life
/// gets a sender that it fires once the bus is up. Returns when the first life is up, or
/// with an error after `timeout`; the lives go on in the background either way. Each time the
/// bus comes up after that, the receiver gets one `()`.
async fn supervise<L, F>(
    life: L,
    delay: fn(u32) -> Duration,
    timeout: Duration,
) -> (Result<()>, mpsc::UnboundedReceiver<()>)
where
    L: FnMut(oneshot::Sender<()>) -> F + Send + 'static,
    F: Future<Output = Result<()>> + Send + 'static,
{
    let (first, up) = oneshot::channel();
    let (again, ups) = mpsc::unbounded_channel();
    tokio::spawn(keep_alive(life, delay, first, again));
    let result = match tokio::time::timeout(timeout, up).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(anyhow::anyhow!("the bus supervisor stopped")),
        Err(_) => Err(anyhow::anyhow!(
            "the system bus is not ready after {timeout:?}; it keeps starting in the background"
        )),
    };
    (result, ups)
}

async fn keep_alive<L, F>(
    mut life: L,
    delay: fn(u32) -> Duration,
    first: oneshot::Sender<()>,
    again: mpsc::UnboundedSender<()>,
) where
    L: FnMut(oneshot::Sender<()>) -> F,
    F: Future<Output = Result<()>>,
{
    let mut first = Some(first);
    let mut failures = 0u32;
    loop {
        let (ready, mut up) = oneshot::channel();
        let run = life(ready);
        tokio::pin!(run);
        let mut was_up = false;
        let result = loop {
            tokio::select! {
                result = &mut run => break result,
                Ok(()) = &mut up, if !was_up => {
                    was_up = true;
                    // `start` waits for the first life. When it gave up waiting, this life
                    // is news too.
                    let waited = first.take().is_some_and(|first| first.send(()).is_ok());
                    if !waited {
                        let _ = again.send(());
                    }
                }
            }
        };
        // A life that got the bus up starts the back-off over.
        failures = if was_up { 1 } else { failures + 1 };
        if let Err(e) = result {
            eprintln!("fakehost: D-Bus: {e:#}");
        }
        let wait = delay(failures);
        eprintln!("fakehost: starting dbus-daemon again in {wait:?}");
        tokio::time::sleep(wait).await;
    }
}

/// Connects to the system bus, waiting up to 5 s for `dbus-daemon` to listen.
async fn connect() -> Result<Connection> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let attempt = zbus::connection::Builder::address(format!("unix:path={SOCKET}").as_str())
            .build()
            .await;
        match attempt {
            Ok(conn) => return Ok(conn),
            Err(e) if tokio::time::Instant::now() >= deadline => {
                return Err(e).context("connecting to the system bus");
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

/// Answers the method calls that reach `conn` until the connection closes. Each call runs
/// in its own task, so a slow controller answer does not hold up the others.
///
/// The message stream exists from the call on, before the future first runs: a stream only
/// sees the messages that arrive after its creation.
pub fn serve(conn: Connection, exec: Exec) -> impl Future<Output = ()> {
    let stream = MessageStream::from(&conn);
    serve_stream(conn, stream, exec)
}

async fn serve_stream(conn: Connection, mut stream: MessageStream, exec: Exec) {
    while let Some(item) = std::future::poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await {
        let Ok(msg) = item else { continue };
        if msg.message_type() != MessageType::MethodCall {
            continue;
        }
        let conn = conn.clone();
        let exec = exec.clone();
        tokio::spawn(async move { handle(&conn, &msg, &exec).await });
    }
}

/// A D-Bus error reply.
#[derive(Debug, PartialEq)]
struct Fault {
    name: String,
    message: String,
}

impl Fault {
    fn new(name: &str, message: impl Into<String>) -> Fault {
        Fault {
            name: name.to_string(),
            message: message.into(),
        }
    }
}

/// One method call that the agent makes.
#[derive(Debug)]
enum Call {
    GetAll {
        unit: String,
    },
    Get {
        unit: String,
        property: String,
    },
    EnableUnitFiles {
        files: Vec<String>,
        runtime: bool,
        force: bool,
    },
    DisableUnitFiles {
        files: Vec<String>,
        runtime: bool,
    },
    Reload,
    ListJobs,
    ListUnits,
    ListUnitsByNames {
        names: Vec<String>,
    },
}

impl Call {
    fn parse(msg: &Message) -> Result<Call, Fault> {
        let header = msg.header();
        let path = header.path().map_or("", |p| p.as_str());
        let interface = header.interface().map_or("", |i| i.as_str());
        let member = header.member().map_or("", |m| m.as_str());
        let body = msg.body();
        let invalid = |e: zbus::Error| {
            Fault::new(
                "org.freedesktop.DBus.Error.InvalidArgs",
                format!("{interface}.{member}: {e}"),
            )
        };
        let unknown = || {
            Fault::new(
                "org.freedesktop.DBus.Error.UnknownMethod",
                format!("barbecue serves no {interface}.{member} on {path}"),
            )
        };
        let unit = || unit_name(path).ok_or_else(unknown);
        let unit_interface = |name: &str| {
            if name == UNIT {
                Ok(())
            } else {
                Err(Fault::new(
                    "org.freedesktop.DBus.Error.UnknownInterface",
                    format!("barbecue serves only the {UNIT} properties, not {name}"),
                ))
            }
        };
        match (interface, member) {
            (PROPERTIES, "GetAll") => {
                let unit = unit()?;
                unit_interface(&body.deserialize::<String>().map_err(invalid)?)?;
                Ok(Call::GetAll { unit })
            }
            (PROPERTIES, "Get") => {
                let unit = unit()?;
                let (name, property): (String, String) = body.deserialize().map_err(invalid)?;
                unit_interface(&name)?;
                Ok(Call::Get { unit, property })
            }
            (MANAGER, _) if path == MANAGER_PATH => match member {
                "EnableUnitFiles" => {
                    let (files, runtime, force) = body.deserialize().map_err(invalid)?;
                    Ok(Call::EnableUnitFiles {
                        files,
                        runtime,
                        force,
                    })
                }
                "DisableUnitFiles" => {
                    let (files, runtime) = body.deserialize().map_err(invalid)?;
                    Ok(Call::DisableUnitFiles { files, runtime })
                }
                "Reload" => Ok(Call::Reload),
                "ListJobs" => Ok(Call::ListJobs),
                "ListUnits" => Ok(Call::ListUnits),
                "ListUnitsByNames" => Ok(Call::ListUnitsByNames {
                    names: body.deserialize().map_err(invalid)?,
                }),
                _ => Err(unknown()),
            },
            _ => Err(unknown()),
        }
    }

    fn argv(&self) -> Vec<String> {
        let mut argv = vec!["@systemd".to_string()];
        let mut push = |words: &[&str]| argv.extend(words.iter().map(ToString::to_string));
        match self {
            Call::GetAll { unit } | Call::Get { unit, .. } => push(&["GetAll", unit]),
            Call::EnableUnitFiles {
                files,
                runtime,
                force,
            } => {
                push(&["EnableUnitFiles"]);
                push(&files.iter().map(String::as_str).collect::<Vec<_>>());
                push(&[flag(*runtime), flag(*force)]);
            }
            Call::DisableUnitFiles { files, runtime } => {
                push(&["DisableUnitFiles"]);
                push(&files.iter().map(String::as_str).collect::<Vec<_>>());
                push(&[flag(*runtime)]);
            }
            Call::Reload => push(&["Reload"]),
            Call::ListJobs => push(&["ListJobs"]),
            Call::ListUnits => push(&["ListUnits"]),
            Call::ListUnitsByNames { names } => {
                push(&["ListUnitsByNames"]);
                push(&names.iter().map(String::as_str).collect::<Vec<_>>());
            }
        }
        argv
    }
}

fn flag(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// `(type, file name, destination)` of `EnableUnitFiles` and `DisableUnitFiles`.
type Change = (String, String, String);
/// `(id, unit, job type, state, job path, unit path)` of `ListJobs`.
type Job = (
    u32,
    String,
    String,
    String,
    OwnedObjectPath,
    OwnedObjectPath,
);
/// `(name, description, load, active, sub, followed, unit path, job id, job type, job path)`.
type UnitStatus = (
    String,
    String,
    String,
    String,
    String,
    String,
    OwnedObjectPath,
    u32,
    String,
    OwnedObjectPath,
);

/// The body of a method return.
enum Reply {
    Properties(HashMap<String, Variant<'static>>),
    Property(Variant<'static>),
    Enabled(bool, Vec<Change>),
    Changes(Vec<Change>),
    Empty,
    Jobs(Vec<Job>),
    Units(Vec<UnitStatus>),
}

async fn handle(conn: &Connection, msg: &Message, exec: &Exec) {
    let header = msg.header();
    let sent = match answer(msg, exec).await {
        Ok(Reply::Properties(props)) => conn.reply(&header, &props).await,
        Ok(Reply::Property(value)) => conn.reply(&header, &value).await,
        Ok(Reply::Enabled(carries, changes)) => conn.reply(&header, &(carries, changes)).await,
        Ok(Reply::Changes(changes)) => conn.reply(&header, &changes).await,
        Ok(Reply::Empty) => conn.reply(&header, &()).await,
        Ok(Reply::Jobs(jobs)) => conn.reply(&header, &jobs).await,
        Ok(Reply::Units(units)) => conn.reply(&header, &units).await,
        Err(fault) => {
            conn.reply_error(&header, fault.name.as_str(), &fault.message)
                .await
        }
    };
    if let Err(e) = sent {
        eprintln!("fakehost: cannot answer a D-Bus call: {e}");
    }
}

async fn answer(msg: &Message, exec: &Exec) -> Result<Reply, Fault> {
    let call = Call::parse(msg).inspect_err(|fault| {
        eprintln!("fakehost: D-Bus: {}", fault.message);
    })?;
    let argv = call.argv();
    let summary = argv.join(" ");
    let response = exec(argv).await.map_err(|e| Fault::new(FAILED, e))?;
    if response.exit_code != 0 {
        return Err(fault_of(&response, &summary));
    }
    let bad = |e: String| Fault::new(FAILED, format!("barbecue: bad answer to {summary}: {e}"));
    let records = records(&response.stdout).map_err(bad)?;
    match call {
        Call::GetAll { .. } => unit_properties(records).map(Reply::Properties).map_err(bad),
        Call::Get { property, .. } => {
            let mut props = unit_properties(records).map_err(bad)?;
            props.remove(&property).map(Reply::Property).ok_or_else(|| {
                Fault::new(
                    "org.freedesktop.DBus.Error.UnknownProperty",
                    format!("{summary} has no {property}"),
                )
            })
        }
        Call::EnableUnitFiles { .. } => enabled(records).map_err(bad),
        Call::DisableUnitFiles { .. } => changes(records).map(Reply::Changes).map_err(bad),
        Call::Reload => Ok(Reply::Empty),
        Call::ListJobs => jobs(records).map(Reply::Jobs).map_err(bad),
        Call::ListUnits | Call::ListUnitsByNames { .. } => {
            units(records).map(Reply::Units).map_err(bad)
        }
    }
}

/// The D-Bus error for a failed exec: `<name>: <message>` on stderr, or `Failed`.
fn fault_of(response: &ExecResponse, summary: &str) -> Fault {
    let stderr = response.stderr.trim();
    if stderr.is_empty() {
        return Fault::new(
            FAILED,
            format!("barbecue: {summary} exited {}", response.exit_code),
        );
    }
    if let Some((name, message)) = stderr.split_once(": ")
        && is_error_name(name)
    {
        return Fault::new(name, message.trim());
    }
    Fault::new(FAILED, stderr)
}

/// A D-Bus error name: two or more dot-separated elements of `[A-Za-z0-9_]`, none starting
/// with a digit.
fn is_error_name(name: &str) -> bool {
    let elements: Vec<&str> = name.split('.').collect();
    elements.len() >= 2
        && elements.iter().all(|e| {
            e.bytes().next().is_some_and(|b| !b.is_ascii_digit())
                && e.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

/// `Key=value` lines. An empty line ends a record.
fn records(stdout: &str) -> Result<Vec<Record>, String> {
    let mut out = Vec::new();
    let mut current = BTreeMap::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                out.push(Record(std::mem::take(&mut current)));
            }
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("{line:?} is not Key=value"))?;
        if current.insert(key.to_string(), value.to_string()).is_some() {
            return Err(format!("{key} appears twice in one record"));
        }
    }
    if !current.is_empty() {
        out.push(Record(current));
    }
    Ok(out)
}

/// One record. Each `take` removes its key, and `done` rejects the keys that are left.
struct Record(BTreeMap<String, String>);

impl Record {
    fn text(&mut self, key: &str) -> String {
        self.0.remove(key).unwrap_or_default()
    }

    fn number(&mut self, key: &str) -> Result<u32, String> {
        self.0.remove(key).map_or(Ok(0), |v| {
            v.parse().map_err(|_| format!("{key}={v} is not a number"))
        })
    }

    fn flag(&mut self, key: &str) -> Result<Option<bool>, String> {
        self.0.remove(key).map(|v| parse_bool(key, &v)).transpose()
    }

    fn has(&self, keys: &[&str]) -> bool {
        keys.iter().any(|k| self.0.contains_key(*k))
    }

    fn done(self) -> Result<(), String> {
        match self.0.keys().next() {
            None => Ok(()),
            Some(key) => Err(format!("unknown key {key}")),
        }
    }
}

fn parse_bool(key: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{key}={value} is not true or false")),
    }
}

fn unit_properties(records: Vec<Record>) -> Result<HashMap<String, Variant<'static>>, String> {
    if records.len() > 1 {
        return Err("a unit has one record".into());
    }
    let mut props = HashMap::new();
    for (key, value) in records.into_iter().flat_map(|r| r.0) {
        let is_bool = UNIT_PROPERTIES
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, is_bool)| *is_bool)
            .ok_or_else(|| format!("unknown unit property {key}"))?;
        let typed = if is_bool {
            Variant::from(parse_bool(&key, &value)?)
        } else {
            Variant::from(value)
        };
        props.insert(key, typed);
    }
    Ok(props)
}

fn change(record: &mut Record) -> Change {
    (
        record.text("Type"),
        record.text("Filename"),
        record.text("Destination"),
    )
}

fn enabled(records: Vec<Record>) -> Result<Reply, String> {
    let mut carries = false;
    let mut out = Vec::new();
    for mut record in records {
        if let Some(value) = record.flag("CarriesInstallInfo")? {
            carries = value;
        }
        if record.has(&["Type", "Filename", "Destination"]) {
            out.push(change(&mut record));
        }
        record.done()?;
    }
    Ok(Reply::Enabled(carries, out))
}

fn changes(records: Vec<Record>) -> Result<Vec<Change>, String> {
    records
        .into_iter()
        .map(|mut record| {
            let c = change(&mut record);
            record.done().map(|()| c)
        })
        .collect()
}

fn jobs(records: Vec<Record>) -> Result<Vec<Job>, String> {
    records
        .into_iter()
        .map(|mut r| {
            let id = r.number("Id")?;
            let unit = r.text("Unit");
            let job = (
                id,
                unit.clone(),
                r.text("JobType"),
                r.text("State"),
                object_path(format!("{JOB_PREFIX}{id}"))?,
                object_path(unit_path(&unit))?,
            );
            r.done().map(|()| job)
        })
        .collect()
}

fn units(records: Vec<Record>) -> Result<Vec<UnitStatus>, String> {
    records
        .into_iter()
        .map(|mut r| {
            let name = r.text("Name");
            let job_id = r.number("JobId")?;
            let job_path = if job_id == 0 {
                "/".to_string()
            } else {
                format!("{JOB_PREFIX}{job_id}")
            };
            let unit = (
                name.clone(),
                r.text("Description"),
                r.text("LoadState"),
                r.text("ActiveState"),
                r.text("SubState"),
                r.text("Followed"),
                object_path(unit_path(&name))?,
                job_id,
                r.text("JobType"),
                object_path(job_path)?,
            );
            r.done().map(|()| unit)
        })
        .collect()
}

fn object_path(path: String) -> Result<OwnedObjectPath, String> {
    OwnedObjectPath::try_from(path).map_err(|e| e.to_string())
}

/// The object path of a unit, escaped like go-systemd `PathBusEscape`: ASCII letters stay,
/// digits stay except in first place, and every other byte becomes `_` and two hex digits.
fn unit_path(name: &str) -> String {
    let mut path = UNIT_PREFIX.to_string();
    if name.is_empty() {
        path.push('_');
    }
    for (i, b) in name.bytes().enumerate() {
        if b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()) {
            path.push(char::from(b));
        } else {
            path.push_str(&format!("_{b:02x}"));
        }
    }
    path
}

/// The unit name of a unit object path, or `None` for any other path.
fn unit_name(path: &str) -> Option<String> {
    let escaped = path.strip_prefix(UNIT_PREFIX)?;
    if escaped.is_empty() || escaped.contains('/') {
        return None;
    }
    if escaped == "_" {
        return Some(String::new());
    }
    let bytes = escaped.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'_' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::Duration;
    use zbus::{OwnedObjectPath, OwnedVariant};

    const UNIT: &str = "org.freedesktop.systemd1.Unit";
    const MANAGER: &str = "org.freedesktop.systemd1.Manager";
    const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
    const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
    const PACEMAKER_PATH: &str = "/org/freedesktop/systemd1/unit/pacemaker_2eservice";

    /// A fake controller: one answer for every call, and the argv it saw.
    struct Fake {
        argvs: Arc<Mutex<Vec<Vec<String>>>>,
        client: Connection,
    }

    fn answer(stdout: &str, stderr: &str, exit_code: i32) -> ExecResponse {
        ExecResponse {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code,
            rule: (exit_code != 127).then(|| "fake".to_string()),
        }
    }

    /// Serves on one end of a socket pair, peer to peer, and returns a client on the other.
    async fn start(reply: ExecResponse) -> Fake {
        let argvs = Arc::new(Mutex::new(Vec::new()));
        let seen = argvs.clone();
        let exec: Exec = Arc::new(move |argv| {
            seen.lock().unwrap().push(argv);
            let reply = reply.clone();
            Box::pin(async move { Ok(reply) })
        });
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let (server, client) = tokio::join!(
            zbus::connection::Builder::unix_stream(a)
                .p2p()
                .server(guid)
                .build(),
            zbus::connection::Builder::unix_stream(b).p2p().build(),
        );
        tokio::spawn(serve(server.unwrap(), exec));
        Fake {
            argvs,
            client: client.unwrap(),
        }
    }

    impl Fake {
        async fn call<B>(
            &self,
            path: &str,
            interface: &str,
            member: &str,
            body: &B,
        ) -> zbus::Result<zbus::Message>
        where
            B: zbus::export::serde::Serialize + zbus::DynamicType,
        {
            tokio::time::timeout(
                Duration::from_secs(5),
                self.client
                    .call_method(None::<&str>, path, Some(interface), member, body),
            )
            .await
            .expect("no answer within 5 s")
        }

        fn argvs(&self) -> Vec<Vec<String>> {
            self.argvs.lock().unwrap().clone()
        }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    /// The name and message of a D-Bus error reply. zbus maps the standard names to `FDO`.
    fn fault(error: &zbus::Error) -> (String, String) {
        use zbus::DBusError;
        match error {
            zbus::Error::MethodError(name, message, _) => {
                (name.to_string(), message.clone().unwrap_or_default())
            }
            zbus::Error::FDO(e) => (
                e.name().to_string(),
                e.description().unwrap_or_default().to_string(),
            ),
            other => panic!("not a D-Bus error reply: {other:?}"),
        }
    }

    const PACEMAKER: &str = "ActiveState=active\nDescription=Pacemaker High Availability Cluster Manager\nId=pacemaker.service\nLoadState=loaded\nNeedDaemonReload=false\nUnitFilePreset=disabled\nUnitFileState=enabled\n";

    #[tokio::test(flavor = "multi_thread")]
    async fn get_all_types_the_unit_properties() {
        let fake = start(answer(PACEMAKER, "", 0)).await;
        let reply = fake
            .call(PACEMAKER_PATH, PROPERTIES, "GetAll", &UNIT)
            .await
            .unwrap();
        let mut props: HashMap<String, OwnedVariant> = reply.body().deserialize().unwrap();
        assert_eq!(props.len(), 7);
        let text = |props: &mut HashMap<String, OwnedVariant>, key: &str| {
            String::try_from(props.remove(key).unwrap()).unwrap()
        };
        assert_eq!(text(&mut props, "UnitFileState"), "enabled");
        assert_eq!(text(&mut props, "Id"), "pacemaker.service");
        assert_eq!(text(&mut props, "ActiveState"), "active");
        assert!(!bool::try_from(props.remove("NeedDaemonReload").unwrap()).unwrap());
        assert_eq!(
            fake.argvs(),
            [s(&["@systemd", "GetAll", "pacemaker.service"])]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn get_reads_one_property_through_get_all() {
        let fake = start(answer(PACEMAKER, "", 0)).await;
        let reply = fake
            .call(PACEMAKER_PATH, PROPERTIES, "Get", &(UNIT, "UnitFileState"))
            .await
            .unwrap();
        let value: OwnedVariant = reply.body().deserialize().unwrap();
        assert_eq!(String::try_from(value).unwrap(), "enabled");
        assert_eq!(
            fake.argvs(),
            [s(&["@systemd", "GetAll", "pacemaker.service"])]
        );

        let missing = fake
            .call(PACEMAKER_PATH, PROPERTIES, "Get", &(UNIT, "SubState"))
            .await
            .unwrap_err();
        assert_eq!(
            fault(&missing).0,
            "org.freedesktop.DBus.Error.UnknownProperty"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_rule_is_a_dbus_error_with_the_controller_message() {
        let fake = start(answer(
            "",
            "barbecue: no rule for @systemd GetAll pacemaker.service",
            127,
        ))
        .await;
        let error = fake
            .call(PACEMAKER_PATH, PROPERTIES, "GetAll", &UNIT)
            .await
            .unwrap_err();
        assert_eq!(
            fault(&error),
            (
                "org.freedesktop.DBus.Error.Failed".to_string(),
                "barbecue: no rule for @systemd GetAll pacemaker.service".to_string()
            )
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_rule_can_name_the_dbus_error() {
        let fake = start(answer(
            "",
            "org.freedesktop.systemd1.NoSuchUnit: Unit nope.service does not exist.\n",
            1,
        ))
        .await;
        let error = fake
            .call(
                MANAGER_PATH,
                MANAGER,
                "DisableUnitFiles",
                &(vec!["nope.service"], false),
            )
            .await
            .unwrap_err();
        assert_eq!(
            fault(&error),
            (
                "org.freedesktop.systemd1.NoSuchUnit".to_string(),
                "Unit nope.service does not exist.".to_string()
            )
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_with_an_unknown_property_is_an_error() {
        let fake = start(answer("SubState=running\n", "", 0)).await;
        let error = fake
            .call(PACEMAKER_PATH, PROPERTIES, "GetAll", &UNIT)
            .await
            .unwrap_err();
        let (name, message) = fault(&error);
        assert_eq!(name, "org.freedesktop.DBus.Error.Failed");
        assert!(
            message.contains("unknown unit property SubState"),
            "{message}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn enable_unit_files_forwards_the_files_and_flags() {
        let fake = start(answer(
            "CarriesInstallInfo=true\n\nType=symlink\nFilename=/etc/systemd/system/multi-user.target.wants/pacemaker.service\nDestination=/usr/lib/systemd/system/pacemaker.service\n",
            "",
            0,
        ))
        .await;
        let reply = fake
            .call(
                MANAGER_PATH,
                MANAGER,
                "EnableUnitFiles",
                &(vec!["pacemaker.service"], false, true),
            )
            .await
            .unwrap();
        let (carries, changes): (bool, Vec<(String, String, String)>) =
            reply.body().deserialize().unwrap();
        assert!(carries);
        assert_eq!(
            changes,
            [(
                "symlink".to_string(),
                "/etc/systemd/system/multi-user.target.wants/pacemaker.service".to_string(),
                "/usr/lib/systemd/system/pacemaker.service".to_string()
            )]
        );
        assert_eq!(
            fake.argvs(),
            [s(&[
                "@systemd",
                "EnableUnitFiles",
                "pacemaker.service",
                "false",
                "true"
            ])]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disable_unit_files_and_reload() {
        let fake = start(answer("", "", 0)).await;
        let reply = fake
            .call(
                MANAGER_PATH,
                MANAGER,
                "DisableUnitFiles",
                &(vec!["pacemaker.service"], false),
            )
            .await
            .unwrap();
        let changes: Vec<(String, String, String)> = reply.body().deserialize().unwrap();
        assert!(changes.is_empty());
        let reply = fake
            .call(MANAGER_PATH, MANAGER, "Reload", &())
            .await
            .unwrap();
        assert_eq!(reply.body().signature().to_string(), "");
        assert_eq!(
            fake.argvs(),
            [
                s(&["@systemd", "DisableUnitFiles", "pacemaker.service", "false"]),
                s(&["@systemd", "Reload"]),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn list_jobs_builds_the_object_paths() {
        let fake = start(answer(
            "Id=7\nUnit=reboot.target\nJobType=start\nState=waiting\n",
            "",
            0,
        ))
        .await;
        let reply = fake
            .call(MANAGER_PATH, MANAGER, "ListJobs", &())
            .await
            .unwrap();
        type Job = (
            u32,
            String,
            String,
            String,
            OwnedObjectPath,
            OwnedObjectPath,
        );
        let jobs: Vec<Job> = reply.body().deserialize().unwrap();
        assert_eq!(jobs.len(), 1);
        let (id, unit, job_type, state, job_path, unit_path) = &jobs[0];
        assert_eq!((*id, unit.as_str()), (7, "reboot.target"));
        assert_eq!((job_type.as_str(), state.as_str()), ("start", "waiting"));
        assert_eq!(job_path.as_str(), "/org/freedesktop/systemd1/job/7");
        assert_eq!(
            unit_path.as_str(),
            "/org/freedesktop/systemd1/unit/reboot_2etarget"
        );
        assert_eq!(fake.argvs(), [s(&["@systemd", "ListJobs"])]);
    }

    type UnitStatus = (
        String,
        String,
        String,
        String,
        String,
        String,
        OwnedObjectPath,
        u32,
        String,
        OwnedObjectPath,
    );

    #[tokio::test(flavor = "multi_thread")]
    async fn list_units_and_list_units_by_names() {
        let fake = start(answer(
            "Name=shutdown.timer\nDescription=Shutdown at a given time\nLoadState=loaded\nActiveState=active\nSubState=waiting\n\nName=pacemaker.service\nLoadState=loaded\nActiveState=inactive\nSubState=dead\n",
            "",
            0,
        ))
        .await;
        let reply = fake
            .call(MANAGER_PATH, MANAGER, "ListUnits", &())
            .await
            .unwrap();
        let units: Vec<UnitStatus> = reply.body().deserialize().unwrap();
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].0, "shutdown.timer");
        assert_eq!(units[0].1, "Shutdown at a given time");
        assert_eq!(
            (units[0].2.as_str(), units[0].3.as_str()),
            ("loaded", "active")
        );
        assert_eq!(
            units[0].6.as_str(),
            "/org/freedesktop/systemd1/unit/shutdown_2etimer"
        );
        assert_eq!(units[0].7, 0);
        assert_eq!(units[0].9.as_str(), "/");
        assert_eq!(units[1].1, "");

        fake.call(
            MANAGER_PATH,
            MANAGER,
            "ListUnitsByNames",
            &(vec!["pacemaker.service", "sbd.service"],),
        )
        .await
        .unwrap();
        assert_eq!(
            fake.argvs(),
            [
                s(&["@systemd", "ListUnits"]),
                s(&[
                    "@systemd",
                    "ListUnitsByNames",
                    "pacemaker.service",
                    "sbd.service"
                ]),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_method_the_agent_does_not_use_is_unknown() {
        let fake = start(answer("", "", 0)).await;
        let error = fake
            .call(
                MANAGER_PATH,
                MANAGER,
                "StartUnit",
                &("x.service", "replace"),
            )
            .await
            .unwrap_err();
        assert_eq!(fault(&error).0, "org.freedesktop.DBus.Error.UnknownMethod");
        assert!(fake.argvs().is_empty());
    }

    #[test]
    fn unit_paths_escape_like_go_systemd() {
        assert_eq!(
            unit_path("pacemaker.service"),
            "/org/freedesktop/systemd1/unit/pacemaker_2eservice"
        );
        assert_eq!(
            unit_path("sapping@1-x.service"),
            "/org/freedesktop/systemd1/unit/sapping_401_2dx_2eservice"
        );
        assert_eq!(unit_path("0a"), "/org/freedesktop/systemd1/unit/_30a");
        for name in ["pacemaker.service", "sapping@1-x.service", "0a", "a_b"] {
            assert_eq!(unit_name(&unit_path(name)).as_deref(), Some(name));
        }
        assert_eq!(unit_name("/org/freedesktop/systemd1"), None);
    }

    #[test]
    fn the_policy_lets_root_own_and_call_systemd1() {
        let policy = policy();
        assert!(policy.contains(r#"<policy user="root">"#), "{policy}");
        assert!(policy.contains(r#"<allow own="org.freedesktop.systemd1"/>"#));
        assert!(policy.contains(r#"<allow send_destination="org.freedesktop.systemd1"/>"#));
    }
}

/// The supervision of the bus with fake lives in place of `dbus-daemon`.
#[cfg(test)]
mod supervision_tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn quick(_failures: u32) -> Duration {
        Duration::from_millis(5)
    }

    #[test]
    fn the_restart_delay_doubles_up_to_30_seconds() {
        let delays: Vec<u64> = [1, 2, 3, 4, 5, 6, 7, 50]
            .into_iter()
            .map(|n| restart_delay(n).as_secs())
            .collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30, 30]);
    }

    #[tokio::test]
    async fn start_returns_once_the_first_life_is_ready() {
        let started = tokio::time::Instant::now();
        let (result, _ups) = supervise(
            |ready: oneshot::Sender<()>| async move {
                let _ = ready.send(());
                std::future::pending::<Result<()>>().await
            },
            quick,
            Duration::from_secs(10),
        )
        .await;
        assert!(result.is_ok(), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_stalled_bus_gives_up_after_the_timeout_and_keeps_trying() {
        let lives = Arc::new(AtomicU32::new(0));
        let counted = lives.clone();
        let (result, _ups) = supervise(
            move |_ready: oneshot::Sender<()>| {
                counted.fetch_add(1, Ordering::SeqCst);
                async { std::future::pending::<Result<()>>().await }
            },
            quick,
            Duration::from_millis(50),
        )
        .await;
        let error = result.expect_err("a bus that never gets ready");
        assert!(format!("{error:#}").contains("not ready"), "{error:#}");
        assert_eq!(
            lives.load(Ordering::SeqCst),
            1,
            "the stalled life still runs"
        );
    }

    #[tokio::test]
    async fn a_failing_start_is_retried_with_the_back_off() {
        let lives = Arc::new(AtomicU32::new(0));
        let counted = lives.clone();
        let (result, _ups) = supervise(
            move |ready: oneshot::Sender<()>| {
                let n = counted.fetch_add(1, Ordering::SeqCst) + 1;
                async move {
                    if n < 3 {
                        anyhow::bail!("dbus-daemon is not listening");
                    }
                    let _ = ready.send(());
                    std::future::pending::<Result<()>>().await
                }
            },
            quick,
            Duration::from_secs(5),
        )
        .await;
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(lives.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_daemon_that_exits_is_started_again() {
        let lives = Arc::new(AtomicU32::new(0));
        let counted = lives.clone();
        supervise(
            move |ready: oneshot::Sender<()>| {
                counted.fetch_add(1, Ordering::SeqCst);
                async move {
                    let _ = ready.send(());
                    // The daemon runs a moment, then exits.
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    Ok(())
                }
            },
            quick,
            Duration::from_secs(5),
        )
        .await
        .0
        .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while lives.load(Ordering::SeqCst) < 3 {
            assert!(tokio::time::Instant::now() < deadline, "no restart");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// The agent keeps the bus connection it opened at its start, so fakehost restarts the
    /// agent when the bus is up again. The first life is what `start` waits for: it sends
    /// nothing.
    #[tokio::test]
    async fn each_life_after_the_first_reports_that_the_bus_is_up_again() {
        let (result, mut ups) = supervise(
            |ready: oneshot::Sender<()>| async move {
                let _ = ready.send(());
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(())
            },
            quick,
            Duration::from_secs(5),
        )
        .await;
        result.unwrap();
        for n in 0..2 {
            let up = tokio::time::timeout(Duration::from_secs(5), ups.recv()).await;
            assert_eq!(up, Ok(Some(())), "restart {n}");
        }
    }

    #[tokio::test]
    async fn a_bus_that_comes_up_after_the_timeout_reports_it() {
        let (result, mut ups) = supervise(
            |ready: oneshot::Sender<()>| async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let _ = ready.send(());
                std::future::pending::<Result<()>>().await
            },
            quick,
            Duration::from_millis(20),
        )
        .await;
        assert!(result.is_err());
        let up = tokio::time::timeout(Duration::from_secs(5), ups.recv()).await;
        assert_eq!(up, Ok(Some(())));
    }
}
