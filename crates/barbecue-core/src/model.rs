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

/// One change to the model. Paths are dotted; numeric segments index arrays.
///
/// In YAML a patch is a one-key map: `set: { path: a.b, value: 1 }`, `unset: { path: a.b }`
/// or `increment: { path: a.b, by: 1 }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "raw::Patch")]
pub enum Patch {
    Set { path: String, value: Value },
    Unset { path: String },
    Increment { path: String, by: i64 },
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

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Patch {
        set: Option<SetBody>,
        unset: Option<PathBody>,
        increment: Option<IncrementBody>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SetBody {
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
            match raw {
                Patch {
                    set: Some(b),
                    unset: None,
                    increment: None,
                } => Ok(Self::Set {
                    path: b.path,
                    value: b.value,
                }),
                Patch {
                    set: None,
                    unset: Some(b),
                    increment: None,
                } => Ok(Self::Unset { path: b.path }),
                Patch {
                    set: None,
                    unset: None,
                    increment: Some(b),
                } => Ok(Self::Increment {
                    path: b.path,
                    by: b.by,
                }),
                _ => Err("a patch needs exactly one of set, unset or increment".into()),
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
