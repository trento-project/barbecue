// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Unwrapping of `su` calls.
//!
//! The agent runs SAP tools as `/usr/bin/su -lc "<command>" <sid>adm`. The controller matches on
//! the command and the user, so the shim sends the inner command and not `su`.

use std::path::Path;

/// Returns the argv of the inner command and the user, or `None` for any other `su` call.
pub fn unwrap(args: &[String]) -> Option<(Vec<String>, String)> {
    let mut command = None;
    let mut positional = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "-" || arg == "--login" {
            continue;
        }
        if arg.starts_with("--") {
            return None;
        }
        if arg.len() > 1 && arg.starts_with('-') {
            for flag in arg[1..].chars() {
                match flag {
                    'l' => {}
                    'c' => command = Some(iter.next()?.clone()),
                    _ => return None,
                }
            }
            continue;
        }
        positional.push(arg.clone());
    }
    let [user] = positional.as_slice() else {
        return None;
    };
    let mut words = shell_words::split(&command?).ok()?;
    if words.is_empty() {
        return None;
    }
    words[0] = Path::new(&words[0])
        .file_name()?
        .to_string_lossy()
        .into_owned();
    Some((words, user.clone()))
}

#[cfg(test)]
mod tests {
    use super::unwrap;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn unwraps_basename_and_quotes() {
        let (argv, user) = unwrap(&s(&["-lc", "/a/b/python \"x y\" --z", "hdbadm"])).unwrap();
        assert_eq!(argv, ["python", "x y", "--z"]);
        assert_eq!(user, "hdbadm");
    }

    #[test]
    fn rejects_other_forms() {
        assert!(unwrap(&s(&["hdbadm"])).is_none());
        assert!(unwrap(&s(&["-c", "ls"])).is_none());
        assert!(unwrap(&s(&["-lc", "ls", "a", "b"])).is_none());
        assert!(unwrap(&s(&["-lc", "'unterminated", "a"])).is_none());
    }
}
