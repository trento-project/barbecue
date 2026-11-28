// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! crypt(3) SHA-512 (`$6$`), for the password hashes of `/etc/shadow`. The salt is fixed by
//! the caller, so the hash of a model password is the same on every render.
//!
//! The algorithm follows Ulrich Drepper's "Unix crypt using SHA-256 and SHA-512" with the
//! default 5000 rounds, the only kind that the agent's `verify_password` gatherer reads.

use anyhow::{Result, bail};
use sha2::{Digest, Sha512};

const ROUNDS: usize = 5000;
const SALT_MAX: usize = 16;
const ITOA64: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// The order in which the 64 digest bytes go into the 4-character groups of the result.
const GROUPS: [(usize, usize, usize); 21] = [
    (0, 21, 42),
    (22, 43, 1),
    (44, 2, 23),
    (3, 24, 45),
    (25, 46, 4),
    (47, 5, 26),
    (6, 27, 48),
    (28, 49, 7),
    (50, 8, 29),
    (9, 30, 51),
    (31, 52, 10),
    (53, 11, 32),
    (12, 33, 54),
    (34, 55, 13),
    (56, 14, 35),
    (15, 36, 57),
    (37, 58, 16),
    (59, 17, 38),
    (18, 39, 60),
    (40, 61, 19),
    (62, 20, 41),
];

/// `$6$<salt>$<hash>` of `password`. A salt longer than 16 characters is cut to 16. A salt
/// character outside `[./0-9A-Za-z]` is an error, because the hash could not be read back.
pub fn sha512_crypt(password: &str, salt: &str) -> Result<String> {
    if let Some(bad) = salt.bytes().find(|b| !ITOA64.contains(b)) {
        bail!(
            "the salt {salt:?} has {:?}: use only . / 0-9 A-Z a-z",
            char::from(bad)
        );
    }
    let p = password.as_bytes();
    let s = &salt.as_bytes()[..salt.len().min(SALT_MAX)];

    let b = digest(&[p, s, p]);
    let mut a = Sha512::new();
    a.update(p);
    a.update(s);
    a.update(repeat(&b, p.len()));
    let mut n = p.len();
    while n > 0 {
        if n & 1 == 1 {
            a.update(b);
        } else {
            a.update(p);
        }
        n >>= 1;
    }
    let mut a = a.finalize();

    let dp = digest(&vec![p; p.len()]);
    let p_seq = repeat(&dp, p.len());
    let ds = digest(&vec![s; 16 + usize::from(a[0])]);
    let s_seq = repeat(&ds, s.len());

    for round in 0..ROUNDS {
        let mut c = Sha512::new();
        if round % 2 == 1 {
            c.update(&p_seq);
        } else {
            c.update(a);
        }
        if round % 3 != 0 {
            c.update(&s_seq);
        }
        if round % 7 != 0 {
            c.update(&p_seq);
        }
        if round % 2 == 1 {
            c.update(a);
        } else {
            c.update(&p_seq);
        }
        a = c.finalize();
    }

    let mut out = format!("$6${}$", String::from_utf8_lossy(s));
    for (x, y, z) in GROUPS {
        encode(&mut out, a[x], a[y], a[z], 4);
    }
    encode(&mut out, 0, 0, a[63], 2);
    Ok(out)
}

fn digest(parts: &[&[u8]]) -> [u8; 64] {
    let mut h = Sha512::new();
    for part in parts {
        h.update(part);
    }
    h.finalize().into()
}

/// `len` bytes of `block` repeated.
fn repeat(block: &[u8; 64], len: usize) -> Vec<u8> {
    block.iter().copied().cycle().take(len).collect()
}

fn encode(out: &mut String, b2: u8, b1: u8, b0: u8, chars: usize) {
    let mut w = (u32::from(b2) << 16) | (u32::from(b1) << 8) | u32::from(b0);
    for _ in 0..chars {
        out.push(char::from(ITOA64[(w & 0x3f) as usize]));
        w >>= 6;
    }
}
