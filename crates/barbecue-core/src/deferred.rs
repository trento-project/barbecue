// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Deferred effects.
//!
//! A rule effect, or a patch of a library action, with `after` does not apply at once. It
//! waits in [`Pending`] until its condition holds (see [`crate::model::After`]):
//!
//! - `{ calls: n, rule: <id> }`: after the n-th later call that rule `<id>` answers on the
//!   host of the call that deferred it. A named action has no host: then calls on any host
//!   count. Use it where the agent polls, for example a start sequence.
//! - `{ seconds: n }`: n seconds after it was deferred. Use it where nothing polls, for
//!   example a host that reboots.
//!
//! What waits, and when it is rendered:
//!
//! - A deferred patch of a rule applies as written.
//! - A deferred `use` renders its `with` from the call at once, because the call is gone
//!   later. The library action expands against the model of the moment it applies.
//! - A deferred patch of a library action renders with its `params` and the model of the
//!   moment it applies. So a later patch can read what happened in between, for example
//!   whether a scheduled shutdown was cancelled.
//!
//! Limits: at most [`MAX_PENDING`] effects wait at once, and scheduling one more is refused.
//! An effect that waits for calls expires [`CALLS_EXPIRE_AFTER`] after it was deferred. A
//! refusal and an expiry are reported like a due effect that fails (see [`Failure`]).
//!
//! The effects that become due at the same moment apply in the order they were deferred,
//! after the effects of the call that made them due. A due effect that fails is dropped and
//! reported; it never fails the call. [`after_call`] and [`tick`] hold the whole sequence, so
//! the controller and the offline tests do the same thing.

use crate::actions::UseAction;
use crate::api::PendingEffect;
use crate::model::{After, Effect, Patch};
use crate::surface::{Call, World};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

/// At most this many deferred effects wait at once. Scheduling one more is refused, and the
/// refusal is reported like a failure.
pub const MAX_PENDING: usize = 256;

/// An effect that waits for calls is dropped, and reported, when its calls have not all come
/// this long after it was deferred. An agent that polls does so within seconds.
pub const CALLS_EXPIRE_AFTER: Duration = Duration::from_secs(600);

/// What a deferred effect does when it applies. In JSON: a list of patches,
/// `{"use": <action>, "with": {..}}`, or `{"action": <action>, "index": <n>, "with": {..}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Work {
    /// Patches that apply as written.
    Patches(Vec<Patch>),
    /// A library action with its parameters, expanded against the model when it applies.
    Use(UseAction),
    /// Patch `index` (from 0) of a library action, rendered when it applies.
    LibraryPatch {
        action: String,
        index: usize,
        with: BTreeMap<String, Value>,
    },
}

/// An effect that waits for its condition.
#[derive(Debug, Clone, PartialEq)]
pub struct Deferred {
    /// What deferred it, for people: `rule <id>`, `action <name>`, plus the library action.
    pub source: String,
    /// The host of the call that deferred it. `None` counts calls on any host.
    pub host: Option<String>,
    pub after: After,
    pub work: Work,
}

#[derive(Debug, Clone)]
struct Entry {
    deferred: Deferred,
    /// Calls still to come, for `After::Calls`.
    calls_left: u64,
    /// The moment it is due, for `After::Seconds`.
    due: Duration,
    /// The moment it expires, for `After::Calls`.
    expires: Duration,
}

/// The deferred effects that wait, in the order they were deferred. Time is a [`Duration`]
/// since any fixed start: the controller passes its clock, tests pass whatever they want.
#[derive(Debug, Clone, Default)]
pub struct Pending {
    entries: Vec<Entry>,
}

impl Pending {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Starts the wait of `deferred` at `now`. With [`MAX_PENDING`] effects waiting, it is
    /// refused: the error is the failure to report.
    pub fn schedule(&mut self, deferred: Deferred, now: Duration) -> Result<(), Failure> {
        if self.entries.len() >= MAX_PENDING {
            return Err(Failure {
                source: deferred.source,
                host: deferred.host,
                error: format!("refused: {MAX_PENDING} deferred effects wait already"),
            });
        }
        let (calls_left, due, expires) = match &deferred.after {
            After::Calls { calls, .. } => (
                *calls,
                Duration::MAX,
                now.saturating_add(CALLS_EXPIRE_AFTER),
            ),
            After::Seconds { seconds } => (
                0,
                now.saturating_add(Duration::from_secs(*seconds)),
                Duration::MAX,
            ),
        };
        self.entries.push(Entry {
            deferred,
            calls_left,
            due,
            expires,
        });
        Ok(())
    }

    /// Takes out the effects that waited for calls until `now` in vain, as failures.
    pub fn take_expired(&mut self, now: Duration) -> Vec<Failure> {
        let expired = self.take(|entry| entry.expires <= now);
        expired
            .into_iter()
            .map(|deferred| {
                let error = match &deferred.after {
                    After::Calls { calls, rule } => format!(
                        "expired: {calls} call(s) of rule {rule} did not come within {} s",
                        CALLS_EXPIRE_AFTER.as_secs()
                    ),
                    After::Seconds { .. } => "expired".to_string(),
                };
                Failure {
                    source: deferred.source,
                    host: deferred.host,
                    error,
                }
            })
            .collect()
    }

    /// Counts a call that `rule` answered on `host`, and takes out the effects that are due
    /// after it, in order.
    pub fn count_call(&mut self, host: &str, rule: &str) -> Vec<Deferred> {
        for entry in &mut self.entries {
            let counts = matches!(&entry.deferred.after, After::Calls { rule: r, .. } if r == rule)
                && entry.deferred.host.as_deref().is_none_or(|h| h == host);
            if counts {
                entry.calls_left = entry.calls_left.saturating_sub(1);
            }
        }
        self.take(|entry| {
            matches!(entry.deferred.after, After::Calls { .. }) && entry.calls_left == 0
        })
    }

    /// Takes out the effects whose time has come at `now`, in order.
    pub fn take_due(&mut self, now: Duration) -> Vec<Deferred> {
        self.take(|entry| entry.due <= now)
    }

    /// The earliest moment [`tick`] has work: an effect is due by time, or an effect that
    /// waits for calls expires.
    pub fn next_due(&self) -> Option<Duration> {
        self.entries.iter().map(|e| e.due.min(e.expires)).min()
    }

    /// What waits, as `GET /v1/state` shows it.
    pub fn view(&self, now: Duration) -> Vec<PendingEffect> {
        self.entries
            .iter()
            .map(|entry| {
                let by_time = matches!(entry.deferred.after, After::Seconds { .. });
                let left = |at: Duration| {
                    u64::try_from(at.saturating_sub(now).as_millis()).unwrap_or(u64::MAX)
                };
                PendingEffect {
                    source: entry.deferred.source.clone(),
                    host: entry.deferred.host.clone(),
                    after: entry.deferred.after.clone(),
                    calls_left: (!by_time).then_some(entry.calls_left),
                    due_in_ms: by_time.then(|| left(entry.due)),
                    expires_in_ms: (!by_time).then(|| left(entry.expires)),
                    effect: entry.deferred.work.clone(),
                }
            })
            .collect()
    }

    fn take(&mut self, due: impl Fn(&Entry) -> bool) -> Vec<Deferred> {
        let (taken, kept) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition::<Vec<_>, _>(|e| due(e));
        self.entries = kept;
        taken.into_iter().map(|e| e.deferred).collect()
    }
}

/// A deferred effect that did not apply and was dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    /// What deferred it, as in [`Deferred::source`].
    pub source: String,
    pub host: Option<String>,
    pub error: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "deferred effect of {}: {}", self.source, self.error)
    }
}

/// The result of [`after_call`] and [`tick`].
#[derive(Debug, Default)]
pub struct Applied {
    /// The new model, `None` when nothing changed it.
    pub model: Option<Value>,
    /// One per deferred effect that did not apply and was dropped.
    pub errors: Vec<Failure>,
}

/// What the controller does once `rule` has answered `call` on `host`: apply the effects of
/// the rule and defer the ones with `after`, count the call for the effects that wait, and
/// apply the ones that became due. An error in the rule's own effects changes nothing.
pub fn after_call(
    pending: &mut Pending,
    world: &World,
    host: &str,
    rule: &str,
    call: &Call,
    effects: &[Effect],
    now: Duration,
) -> anyhow::Result<Applied> {
    let outcome = world.run_effects(host, &format!("rule {rule}"), call, effects)?;
    let mut applied = Applied {
        model: outcome.model,
        errors: Vec::new(),
    };
    // A call after the wait ended does not count, even before the timer noticed.
    applied.errors.extend(pending.take_expired(now));
    let due = pending.count_call(host, rule);
    for deferred in outcome.deferred {
        if let Err(refused) = pending.schedule(deferred, now) {
            applied.errors.push(refused);
        }
    }
    apply_due(pending, world, due, now, &mut applied);
    Ok(applied)
}

/// Applies the effects whose time has come at `now`.
pub fn tick(pending: &mut Pending, world: &World, now: Duration) -> Applied {
    let mut applied = Applied {
        model: None,
        errors: pending.take_expired(now),
    };
    let due = pending.take_due(now);
    apply_due(pending, world, due, now, &mut applied);
    applied
}

fn apply_due(
    pending: &mut Pending,
    world: &World,
    due: Vec<Deferred>,
    now: Duration,
    applied: &mut Applied,
) {
    for deferred in due {
        let model = applied.model.as_ref().unwrap_or(world.model);
        let at = World { model, ..*world };
        match at.apply_work(deferred.host.as_deref(), &deferred.source, &deferred.work) {
            Ok(outcome) => {
                if let Some(model) = outcome.model {
                    applied.model = Some(model);
                }
                for later in outcome.deferred {
                    if let Err(refused) = pending.schedule(later, now) {
                        applied.errors.push(refused);
                    }
                }
            }
            Err(e) => applied.errors.push(Failure {
                source: deferred.source,
                host: deferred.host,
                error: format!("{e:#}"),
            }),
        }
    }
}
