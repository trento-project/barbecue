// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The data types of a scenario: the model, patches and rules.

use crate::actions::{ActionDef, ActionLibrary, UseAction};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A loaded scenario. The model is plain JSON so patches and templates can reach any key.
///
/// The actions keep their definitions: an action that uses the library is expanded when it
/// runs, against the model of that moment (see [`Scenario::action_patches`]).
#[derive(Debug, Clone)]
pub struct Scenario {
    pub name: String,
    pub dir: PathBuf,
    pub model: Value,
    pub actions: BTreeMap<String, ActionDef>,
    pub library: ActionLibrary,
    pub rules: Rules,
}

/// One effect of a rule: a patch, or a use of a library action. In YAML a use is
/// `{ use: <library action>, with: { <param>: <template> } }`. The `with` values are
/// templates rendered with the call (`host`, `args`, `extra`, `model`, `counters`), so a
/// parameter can come from the command line: `solution: "{{ args[2] }}"`.
///
/// With `after` the effect is deferred (see [`crate::deferred`]): `{ set: {..}, after:
/// { calls: 2, rule: crm-mon-once } }` or `{ use: .., with: {..}, after: { seconds: 20 } }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "raw::Effect")]
pub struct Effect {
    #[serde(flatten)]
    pub change: Change,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<After>,
}

/// What an effect changes: a patch, or a use of a library action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Change {
    Patch(Patch),
    Use(UseAction),
}

/// When a deferred effect applies. In YAML: `{ calls: <n>, rule: <rule id> }` waits for the
/// n-th later call that the rule answers on the host of the call that deferred it (on any
/// host for a named action). `{ seconds: <n> }` waits n seconds. Both numbers are at least 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, try_from = "raw::After")]
pub enum After {
    Calls { calls: u64, rule: String },
    Seconds { seconds: u64 },
}

/// One change to the model. Paths are dotted, numeric segments index arrays, and segments
/// can select list items and XML children (see [`crate::patch`]).
///
/// In YAML a patch is a one-key map: `set: { path: a.b, value: 1 }`, `unset: { path: a.b }`,
/// `remove: { path: a.b }`, `increment: { path: a.b, by: 1 }`,
/// `append: { path: a.list, value: 1 }` or `merge: { path: a, value: { b: 1 } }`.
///
/// `unset` removes the value if it is there, and nothing to remove is fine. `remove` fails
/// when there is nothing to remove. `append` pushes to a list, or adds a child element to an
/// XML element. `merge` deep merges a map into the value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "raw::Patch")]
pub enum Patch {
    Set { path: String, value: Value },
    Unset { path: String },
    Increment { path: String, by: i64 },
    Remove { path: String },
    Append { path: String, value: Value },
    Merge { path: String, value: Value },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    #[serde(default)]
    pub commands: Vec<CommandRule>,
    #[serde(default)]
    pub files: Vec<FileRule>,
    #[serde(default)]
    pub soap: Vec<SoapRule>,
    #[serde(default)]
    pub metadata: Vec<MetadataRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRule {
    pub id: String,
    /// Basename of the command.
    pub command: String,
    #[serde(default)]
    pub args: ArgMatch,
    pub user: Option<String>,
    pub template: Option<String>,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    #[serde(default)]
    pub exit_code: i32,
    /// A minijinja expression with the template context that gives the exit code, for
    /// example `"0 if args[3] in host.packages else 1"`. It wins over `exit_code`.
    pub exit_code_expr: Option<String>,
    pub hosts: Option<Vec<String>>,
    /// A minijinja expression with the context of the rule's template. A false `when` means
    /// that the rule does not match: the call falls through to the next rule.
    pub when: Option<String>,
    #[serde(default)]
    pub effects: Vec<Effect>,
    #[serde(default)]
    pub counters: Vec<String>,
}

/// In YAML: `any` (or no key), `{ exact: [..] }`, `{ prefix: [..] }` or `{ regex: "..." }`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "raw::ArgMatch")]
pub enum ArgMatch {
    Exact(Vec<String>),
    Prefix(Vec<String>),
    /// Matched against the arguments joined by a space.
    Regex(String),
    #[default]
    Any,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRule {
    pub id: String,
    /// May contain `{{ }}`.
    pub path: String,
    pub template: String,
    #[serde(default = "default_file_mode")]
    pub mode: u32,
    /// A minijinja expression with the context of the path that gives the mode as an octal
    /// text with a leading `0` or `0o`, like `"0640"`. A number is an error. It wins over
    /// `mode`.
    pub mode_expr: Option<String>,
    /// May contain `{{ }}`: the user name or uid that owns the file. Empty or missing leaves
    /// the owner as fakehost finds it.
    pub owner: Option<String>,
    /// Like `owner`, for the group.
    pub group: Option<String>,
    pub hosts: Option<Vec<String>>,
    /// A minijinja expression. The file exists only when it is true.
    pub when: Option<String>,
    /// A minijinja expression that gives a map or a list: the rule writes one file per item.
    /// The path and the template see the item as `extra.item` and its key (or its index in
    /// a list) as `extra.key`. `when` is checked first, without an item.
    pub each: Option<String>,
    /// How to read the rendered text. `hex` turns a hex string into the raw bytes of the file.
    #[serde(default)]
    pub encoding: FileEncoding,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileEncoding {
    #[default]
    Text,
    Hex,
}

fn default_file_mode() -> u32 {
    0o644
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoapRule {
    pub id: String,
    /// Name of the SOAP body element, for example `GetProcessList`.
    pub operation: String,
    /// The template of the response element. A rule has a template or a `fault`.
    #[serde(default)]
    pub template: String,
    /// An inline template of the fault string: the rule answers with a SOAP fault, as
    /// sapstartsrv does for a web method that the instance does not serve. The call counts
    /// as matched.
    pub fault: Option<String>,
    /// Like the `when` of a command rule. With no matching rule, the call gets the SOAP fault.
    pub when: Option<String>,
    #[serde(default)]
    pub effects: Vec<Effect>,
}

/// Answers a cloud metadata request (169.254.169.254) that fakehost forwards. The first rule
/// whose method, path and headers match answers. When its `when` is false, or no rule
/// matches, the answer is 404.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataRule {
    pub id: String,
    #[serde(default = "default_method")]
    pub method: String,
    /// A regular expression on the request path, for example `^/metadata/instance$`.
    pub path: String,
    /// Headers the request must carry. Names and values compare without case.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// A minijinja expression. The answer is 404 when it is false.
    pub when: Option<String>,
    /// The template of the body.
    pub template: Option<String>,
    /// An inline minijinja template of the body, for a rule without a template file.
    pub body: Option<String>,
    #[serde(default = "default_content_type")]
    pub content_type: String,
}

fn default_method() -> String {
    "GET".to_string()
}

fn default_content_type() -> String {
    "text/plain".to_string()
}

/// YAML has no native externally tagged enums, so the map forms are read through these types.
mod raw {
    use super::Value;
    use serde::Deserialize;
    use std::collections::BTreeMap;

    /// The fields of a patch plus `use`, `with` and `after`, so that an effect keeps the
    /// YAML positions and the unknown-field errors of a patch.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Effect {
        set: Option<ValueBody>,
        unset: Option<PathBody>,
        increment: Option<IncrementBody>,
        remove: Option<PathBody>,
        append: Option<ValueBody>,
        merge: Option<ValueBody>,
        #[serde(rename = "use")]
        action: Option<String>,
        with: Option<BTreeMap<String, Value>>,
        after: Option<super::After>,
    }

    impl TryFrom<Effect> for super::Effect {
        type Error = String;

        fn try_from(raw: Effect) -> Result<Self, String> {
            let patch = Patch {
                set: raw.set,
                unset: raw.unset,
                increment: raw.increment,
                remove: raw.remove,
                append: raw.append,
                merge: raw.merge,
            };
            let change = match raw.action {
                Some(action) if patch.is_empty() => super::Change::Use(crate::actions::UseAction {
                    action,
                    with: raw.with.unwrap_or_default(),
                }),
                Some(_) => return Err("an effect is a patch or a use, not both".into()),
                None if raw.with.is_some() => return Err("`with` needs `use`".into()),
                None => super::Change::Patch(super::Patch::try_from(patch)?),
            };
            Ok(Self {
                change,
                after: raw.after,
            })
        }
    }

    /// `after` of an effect or a library patch.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct After {
        calls: Option<u64>,
        rule: Option<String>,
        seconds: Option<u64>,
    }

    impl TryFrom<After> for super::After {
        type Error = String;

        fn try_from(raw: After) -> Result<Self, String> {
            match (raw.calls, raw.rule, raw.seconds) {
                (Some(_), _, Some(_)) | (_, Some(_), Some(_)) => {
                    Err("after waits for either calls (with rule) or seconds, not both".into())
                }
                (Some(0), _, None) => Err("after: calls must be at least 1".into()),
                (Some(calls), Some(rule), None) if !rule.is_empty() => {
                    Ok(Self::Calls { calls, rule })
                }
                (Some(_), _, None) => Err("after: calls needs the rule whose calls count".into()),
                (None, Some(_), None) => Err("after: a rule needs the number of calls".into()),
                (None, None, Some(0)) => Err("after: seconds must be at least 1".into()),
                (None, None, Some(seconds)) => Ok(Self::Seconds { seconds }),
                (None, None, None) => Err("after needs calls (with rule) or seconds".into()),
            }
        }
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Patch {
        set: Option<ValueBody>,
        unset: Option<PathBody>,
        increment: Option<IncrementBody>,
        remove: Option<PathBody>,
        append: Option<ValueBody>,
        merge: Option<ValueBody>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ValueBody {
        path: String,
        value: Value,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PathBody {
        path: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct IncrementBody {
        path: String,
        by: i64,
    }

    impl Patch {
        fn is_empty(&self) -> bool {
            self.set.is_none()
                && self.unset.is_none()
                && self.increment.is_none()
                && self.remove.is_none()
                && self.append.is_none()
                && self.merge.is_none()
        }
    }

    impl TryFrom<Patch> for super::Patch {
        type Error = String;

        fn try_from(raw: Patch) -> Result<Self, String> {
            let mut found: Vec<super::Patch> = Vec::new();
            if let Some(b) = raw.set {
                found.push(Self::Set {
                    path: b.path,
                    value: b.value,
                });
            }
            if let Some(b) = raw.unset {
                found.push(Self::Unset { path: b.path });
            }
            if let Some(b) = raw.increment {
                found.push(Self::Increment {
                    path: b.path,
                    by: b.by,
                });
            }
            if let Some(b) = raw.remove {
                found.push(Self::Remove { path: b.path });
            }
            if let Some(b) = raw.append {
                found.push(Self::Append {
                    path: b.path,
                    value: b.value,
                });
            }
            if let Some(b) = raw.merge {
                found.push(Self::Merge {
                    path: b.path,
                    value: b.value,
                });
            }
            match (found.pop(), found.is_empty()) {
                (Some(patch), true) => Ok(patch),
                _ => Err(
                    "a patch needs exactly one of set, unset, remove, increment, append or merge"
                        .into(),
                ),
            }
        }
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    pub enum ArgMatch {
        Word(String),
        Fields(ArgFields),
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct ArgFields {
        exact: Option<Vec<String>>,
        prefix: Option<Vec<String>>,
        regex: Option<String>,
    }

    impl TryFrom<ArgMatch> for super::ArgMatch {
        type Error = String;

        fn try_from(raw: ArgMatch) -> Result<Self, String> {
            match raw {
                ArgMatch::Word(word) if word == "any" => Ok(Self::Any),
                ArgMatch::Word(word) => Err(format!("unknown args match {word:?}")),
                ArgMatch::Fields(ArgFields {
                    exact: Some(a),
                    prefix: None,
                    regex: None,
                }) => Ok(Self::Exact(a)),
                ArgMatch::Fields(ArgFields {
                    exact: None,
                    prefix: Some(a),
                    regex: None,
                }) => Ok(Self::Prefix(a)),
                ArgMatch::Fields(ArgFields {
                    exact: None,
                    prefix: None,
                    regex: Some(r),
                }) => Ok(Self::Regex(r)),
                ArgMatch::Fields(_) => {
                    Err("args needs exactly one of exact, prefix or regex".into())
                }
            }
        }
    }
}
