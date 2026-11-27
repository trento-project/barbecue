// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Hides the passwords of URLs in the agent output, which `fakehost` copies to the container log.

use std::borrow::Cow;

const MASK: &str = "***";

/// Replaces the password of every `scheme://user:password@host` in `line` with `***`.
/// A URL without a password stays as it is, and so does a line without a URL.
pub fn mask_url_passwords(line: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = line[search..].find("://") {
        let authority_start = search + found + "://".len();
        search = authority_start;
        let after_scheme = line[..authority_start - 3]
            .bytes()
            .next_back()
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
        if !after_scheme {
            continue;
        }
        let authority_len = line[authority_start..]
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '/' | '?' | '#' | '"' | '\'' | '`' | '<' | '>' | '\\')
            })
            .unwrap_or(line.len() - authority_start);
        let authority = &line[authority_start..authority_start + authority_len];
        // The userinfo ends at the last `@` of the authority.
        let Some(at) = authority.rfind('@') else {
            continue;
        };
        let Some(colon) = authority[..at].find(':') else {
            continue;
        };
        if colon + 1 == at {
            continue;
        }
        let password_start = authority_start + colon + 1;
        out.push_str(&line[copied..password_start]);
        out.push_str(MASK);
        copied = authority_start + at;
        search = copied;
    }
    if copied == 0 {
        return Cow::Borrowed(line);
    }
    out.push_str(&line[copied..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::mask_url_passwords;
    use std::borrow::Cow;

    fn unchanged(line: &str) {
        assert!(
            matches!(mask_url_passwords(line), Cow::Borrowed(l) if l == line),
            "{line}"
        );
    }

    #[test]
    fn the_password_of_an_amqp_url_is_hidden() {
        assert_eq!(
            mask_url_passwords("amqp://trento:s3cret@rabbitmq:5672/vhost"),
            "amqp://trento:***@rabbitmq:5672/vhost"
        );
    }

    #[test]
    fn every_url_in_a_line_is_masked() {
        assert_eq!(
            mask_url_passwords(
                "factsEngineService=amqps://a:one@h1:5671/v and amqp_service_url=postgres://b:two@h2/db"
            ),
            "factsEngineService=amqps://a:***@h1:5671/v and amqp_service_url=postgres://b:***@h2/db"
        );
    }

    #[test]
    fn a_url_without_a_password_is_unchanged() {
        unchanged("amqp://rabbitmq:5672");
        unchanged("amqp://user@host");
        unchanged("amqp://user:@host");
        unchanged("a line without a url");
        unchanged("http://web:4000/path");
    }

    #[test]
    fn an_at_sign_after_the_authority_is_not_userinfo() {
        unchanged("amqp://rabbitmq:5672/a@b");
        unchanged("http://host:80/?mail=a:b@c");
    }

    #[test]
    fn a_quoted_url_keeps_its_quotes() {
        assert_eq!(mask_url_passwords("\"amqp://u:p@h\""), "\"amqp://u:***@h\"");
        assert_eq!(
            mask_url_passwords("url='amqp://u:p@h:5672/v' ok"),
            "url='amqp://u:***@h:5672/v' ok"
        );
    }

    #[test]
    fn an_at_sign_in_the_password_is_masked_up_to_the_last_one() {
        assert_eq!(mask_url_passwords("amqp://u:p@ss@h/v"), "amqp://u:***@h/v");
    }

    #[test]
    fn a_separator_without_a_scheme_is_ignored() {
        unchanged("://u:p@h");
    }
}
