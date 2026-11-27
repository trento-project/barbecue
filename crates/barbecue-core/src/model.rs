// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The data types of a scenario: the model, patches and rules.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A loaded scenario. The model is plain JSON so patches and templates can reach any key.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub name: String,
    pub dir: PathBuf,
    pub model: Value,
    pub actions: BTreeMap<String, Vec<Patch>>,
    pub rules: Rules,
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
    pub hosts: Option<Vec<String>>,
    #[serde(default)]
    pub effects: Vec<Patch>,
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
    pub hosts: Option<Vec<String>>,
    /// A minijinja expression. The file exists only when it is true.
    pub when: Option<String>,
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
    pub template: String,
    #[serde(default)]
    pub effects: Vec<Patch>,
}

/// YAML has no native externally tagged enums, so the map forms are read through these types.
mod raw {
    use super::Value;
    use serde::Deserialize;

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
