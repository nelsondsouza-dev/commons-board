//! Secret rejection and channel-cap guards for shared project memory (`ADR-0070`).

use crate::refusal::Refusal;
use crate::store::memory;
use crate::wake_confine;
use rusqlite::Transaction;

fn bad(cause: String, fix: &str) -> Refusal {
    Refusal::BadRequest {
        cause,
        fix: fix.to_owned(),
    }
}

const SECRET_ENV_EXACT: &[&str] = &[
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "API_KEY",
    "API_TOKEN",
    "ACCESS_TOKEN",
    "AUTH_TOKEN",
    "SECRET_KEY",
    "PRIVATE_KEY",
];

const SECRET_ENV_SUFFIXES: &[&str] = &[
    "_TOKEN",
    "_SECRET",
    "_API_KEY",
    "_ACCESS_KEY",
    "_PRIVATE_KEY",
    "_PASSWORD",
];

const DIGEST_LABELS: &[&str] = &["sha256", "sha-256", "blake3", "digest", "checksum"];

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn is_bearer_val_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

fn is_assign_val_byte(b: u8) -> bool {
    !b.is_ascii_whitespace() && !matches!(b, b'&' | b'"' | b'\'' | b'<' | b'>')
}

fn has_telegram_bot_token(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        let mut digits_start = i;
        if bytes[i..].starts_with(b"bot") {
            digits_start = i + 3;
        }
        let digits = bytes[digits_start..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits >= 5 && bytes.get(digits_start + digits) == Some(&b':') {
            let secret_len = bytes[digits_start + digits + 1..]
                .iter()
                .take_while(|&&b| is_token_byte(b))
                .count();
            if secret_len >= 30 {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn has_bearer_token(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i + 6 < bytes.len() {
        let boundary = i == 0 || !is_word_byte(bytes[i - 1]);
        if boundary && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer") {
            let ws = bytes[i + 6..]
                .iter()
                .take_while(|b| b.is_ascii_whitespace())
                .count();
            if ws >= 1 {
                let val_len = bytes[i + 6 + ws..]
                    .iter()
                    .take_while(|&&b| is_bearer_val_byte(b))
                    .count();
                if val_len >= 16 {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn has_sk_provider_key(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < bytes.len() {
        let boundary = i == 0 || !is_word_byte(bytes[i - 1]);
        if boundary && &bytes[i..i + 3] == b"sk-" {
            let val_len = bytes[i + 3..]
                .iter()
                .take_while(|&&b| is_token_byte(b))
                .count();
            if val_len >= 16 {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn has_credential_assignment(bytes: &[u8]) -> bool {
    const PREFIXES: &[&[u8]] = &[
        b"api_key",
        b"api-key",
        b"apikey",
        b"access_token",
        b"access-token",
        b"accesstoken",
        b"auth_token",
        b"auth-token",
        b"authtoken",
        b"token",
    ];
    let mut i = 0;
    while i < bytes.len() {
        if let Some(prefix) = PREFIXES.iter().find(|p| {
            let end = i + p.len();
            end < bytes.len()
                && bytes[i..end].eq_ignore_ascii_case(p)
                && bytes[end] == b'='
                && (**p != b"token" || i == 0 || !is_word_byte(bytes[i - 1]))
        }) {
            let val_len = bytes[i + prefix.len() + 1..]
                .iter()
                .take_while(|&&b| is_assign_val_byte(b))
                .count();
            if val_len >= 8 {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Pure-Rust check matching the 4 credential shapes from `sage-secrets`:
/// Telegram bot token, `Bearer <tok>`, `sk-<tok>`, and `api_key`/`access_token`/`auth_token`/`token=<val>`.
fn has_credential_shape(text: &str) -> bool {
    let bytes = text.as_bytes();
    has_telegram_bot_token(bytes)
        || has_bearer_token(bytes)
        || has_sk_provider_key(bytes)
        || has_credential_assignment(bytes)
}

fn ends_with_bearer_word(trimmed: &[u8]) -> bool {
    let Some(head) = trimmed.len().checked_sub(6) else {
        return false;
    };
    trimmed[head..].eq_ignore_ascii_case(b"bearer")
        && (head == 0 || !is_word_byte(trimmed[head - 1]))
}

fn in_value_position(bytes: &[u8], dollar: usize) -> bool {
    let mut before = &bytes[..dollar];
    while let Some(last) = before.last() {
        if matches!(last, b'"' | b'\'' | b'`') {
            before = &before[..before.len() - 1];
        } else {
            break;
        }
    }
    if before.ends_with(b"=") {
        return true;
    }
    let trimmed = before.trim_ascii_end();
    trimmed.len() < before.len() && ends_with_bearer_word(trimmed)
}

fn is_hard_delim(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'"' | b'\''
                | b'`'
                | b'&'
                | b';'
                | b','
                | b')'
                | b']'
                | b'}'
                | b'/'
                | b':'
                | b'|'
                | b'\\'
        )
}

fn at_value_end(bytes: &[u8], end: usize) -> bool {
    let Some(&b) = bytes.get(end) else {
        return true;
    };
    if is_hard_delim(b) {
        return true;
    }
    matches!(b, b'.' | b'*')
        && bytes[end..]
            .iter()
            .find(|&&c| !matches!(c, b'.' | b'*'))
            .is_none_or(|&c| is_hard_delim(c))
}

fn mask_shell_vars(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && in_value_position(bytes, i) {
            if let Some(end) = shell_var_end(bytes, i + 1).filter(|&end| at_value_end(bytes, end)) {
                out.push('v');
                i = end;
                continue;
            }
        }
        let ch = value[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn ident_end(bytes: &[u8], start: usize, braced: bool) -> Option<usize> {
    let first = *bytes.get(start)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let rest = bytes[start + 1..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
        .count();
    let end = start + 1 + rest;
    let ident = &bytes[start..end];
    if ident.eq_ignore_ascii_case(b"bearer") {
        return None;
    }
    if !braced
        && !(ident
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            && ident.iter().any(u8::is_ascii_uppercase))
    {
        return None;
    }
    Some(end)
}

fn shell_var_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) == Some(&b'{') {
        let end = ident_end(bytes, start + 1, true)?;
        return (bytes.get(end) == Some(&b'}')).then_some(end + 1);
    }
    ident_end(bytes, start, false)
}

fn has_env_secret(masked: &str) -> bool {
    masked
        .split(|c: char| {
            c.is_whitespace() || matches!(c, '&' | ';' | ',' | '(' | ')' | '[' | ']' | '{' | '}')
        })
        .any(|tok| {
            let Some((raw_key, raw_val)) = tok.split_once('=') else {
                return false;
            };
            let key = raw_key
                .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '?' | '<' | '>' | '$'))
                .to_ascii_uppercase();
            let val = raw_val.trim_matches(|c: char| matches!(c, '"' | '\'' | '`'));
            let is_secret_key = SECRET_ENV_EXACT.contains(&key.as_str())
                || SECRET_ENV_SUFFIXES.iter().any(|s| key.ends_with(s));
            let is_placeholder = val.starts_with('<') && val.ends_with('>');
            is_secret_key && val.len() >= 8 && !is_placeholder
        })
}

fn preceded_by_digest_label(value: &str, start: usize) -> bool {
    let prefix = value[..start].trim_end_matches(|c: char| {
        c.is_ascii_whitespace() || matches!(c, ':' | '=' | '(' | '`' | '"' | '\'')
    });
    let label = prefix
        .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    DIGEST_LABELS.contains(&label.as_str())
}

fn has_bare_hex_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        let word = &bytes[start..i];
        if word.len() == 64
            && word.iter().all(u8::is_ascii_hexdigit)
            && !preceded_by_digest_label(value, start)
        {
            return true;
        }
    }
    false
}

fn has_unbraced_lower_shell_var(value: &str) -> bool {
    let bytes = value.as_bytes();
    (0..bytes.len()).any(|i| {
        if bytes[i] != b'$' || !in_value_position(bytes, i) {
            return false;
        }
        let Some(&first) = bytes.get(i + 1) else {
            return false;
        };
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return false;
        }
        let rest = bytes[i + 2..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        let end = i + 2 + rest;
        let ident = &bytes[i + 1..end];
        ident.iter().any(u8::is_ascii_lowercase)
            && !ident.eq_ignore_ascii_case(b"bearer")
            && at_value_end(bytes, end)
    })
}

/// Fail-closed secret check: `wake_confine::credential_in`, standalone credential shape matching
/// (with shell variable references masked), env-style `*_TOKEN`/`*_SECRET`/`*_API_KEY`
/// assignments, and unlabeled bare 64-hex tokens (allowing labeled sha256/digest hashes).
/// Never echoes the matched value.
///
/// # Errors
/// [`Refusal::BadRequest`] if `value` appears to contain a credential or 64-hex token.
pub(super) fn reject_secret(field: &str, value: &str) -> Result<(), Refusal> {
    let fix = "remove the credential before storing; shared memory refuses secrets (ADR-0048)";
    let var_fix = "remove the credential before storing, or wrap lowercase shell variable names in braces like ${var} (or use uppercase $VAR); shared memory refuses secrets (ADR-0048)";
    if let Some(kind) = wake_confine::credential_in(value) {
        return Err(bad(
            format!("memory `{field}` appears to contain a {kind}"),
            fix,
        ));
    }
    let masked = mask_shell_vars(value);
    if has_credential_shape(&masked) || has_env_secret(&masked) {
        let hint = if has_unbraced_lower_shell_var(value) {
            var_fix
        } else {
            fix
        };
        return Err(bad(
            format!("memory `{field}` appears to contain a credential"),
            hint,
        ));
    }
    if has_bare_hex_token(value) {
        return Err(bad(
            format!("memory `{field}` appears to contain a 64-hex token"),
            fix,
        ));
    }
    Ok(())
}

/// Return `true` when `value` triggers any of the fail-closed secret checks.
#[must_use]
pub(crate) fn contains_secret(value: &str) -> bool {
    reject_secret("input", value).is_err()
}

/// Enforce total head and revision caps for `channel` (all statuses count).
///
/// # Errors
/// [`Refusal::BadRequest`] when adding the entry or revisions would exceed the cap, or
/// [`Refusal::Internal`] on a store failure.
pub(crate) fn check_channel_caps(
    tx: &Transaction<'_>,
    channel: &str,
    is_new_key: bool,
    heads_max: usize,
    revs_max: usize,
    revs_to_add: usize,
) -> Result<(), Refusal> {
    if is_new_key && memory::count_heads(tx, channel)? >= heads_max {
        return Err(bad(
            format!("channel `{channel}` is at the {heads_max} total memory key limit"),
            "update existing keys instead of adding new ones",
        ));
    }
    if memory::count_revisions(tx, channel)?.saturating_add(revs_to_add) > revs_max {
        return Err(bad(
            format!("channel `{channel}` is at the {revs_max} total memory revision limit"),
            "archive the channel or raise the configured limit after compaction",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_shapes_match_secrets_and_ignore_ordinary_text() {
        let tg = format!("123456:{}", "TEST_ONLY_not_a_real_token_abcdefghij");
        assert!(has_credential_shape(&tg));
        assert!(has_credential_shape(&format!(
            "https://api.telegram.org/bot{tg}/getUpdates"
        )));
        assert!(has_credential_shape(
            "Authorization: Bearer abcdEFGH1234.ijkl-5678_mnop"
        ));
        assert!(has_credential_shape("bearer abcdEFGH1234ijkl5678mnop"));
        assert!(has_credential_shape("sk-abcdefghijklmnop1234"));
        assert!(has_credential_shape("sk-or-v1-0123456789abcdef"));
        assert!(has_credential_shape("GET /m?api_key=abcd1234efgh&limit=5"));
        assert!(has_credential_shape(&format!(
            "access_token={}",
            ["abcdefgh", "12345678"].concat()
        )));
        assert!(has_credential_shape(&format!(
            "?token={}",
            ["01234567", "89abcdef"].concat()
        )));
        for ok in [
            "telegram getUpdates failed: Unauthorized",
            "connector status at 12:30:45 took 1500ms",
            "chat 123456 message 7890123456789012345678901234567890",
            "max_tokens=1024 and token=short",
            "the task-force risk-adjusted approach uses bearer authentication",
            "sk-short",
            "",
        ] {
            assert!(!has_credential_shape(ok), "false positive on: {ok}");
        }
    }

    #[test]
    fn mask_shell_vars_and_env_secret_boundaries() {
        assert_eq!(
            mask_shell_vars(
                "TOKEN=$A_1 K=\"${A_1}\" L='$X_1' M=`${_x1}` Bearer $TOK Authorization: Bearer ${API_TOKEN} B=$1 C=${1} D=${ABC T=$MY_TOKEN. U=$MY_TOKEN|cat V=$MY_TOKEN\\n W=$MY_TOKEN # note **X=$MY_TOKEN**"
            ),
            "TOKEN=v K=\"v\" L='v' M=`v` Bearer v Authorization: Bearer v B=$1 C=${1} D=${ABC T=v. U=v|cat V=v\\n W=v # note **X=v**"
        );
        assert_eq!(
            mask_shell_vars(
                "L='$x_1' L='$____1' PASSWORD=$ecret#9x PASSWORD=$ECRET#9x PASSWORD=$ECRET.9x PASSWORD=$ECRET*9x $access_token=secret $sk-123 KEY=$sk-123 KEY=$Bearer tok KEY=${Bearer} tok Bearer$A mybearer $A x_bearer $A x $A foobar $A KEY=${A_1}X"
            ),
            "L='$x_1' L='$____1' PASSWORD=$ecret#9x PASSWORD=$ECRET#9x PASSWORD=$ECRET.9x PASSWORD=$ECRET*9x $access_token=secret $sk-123 KEY=$sk-123 KEY=$Bearer tok KEY=${Bearer} tok Bearer$A mybearer $A x_bearer $A x $A foobar $A KEY=${A_1}X"
        );
        let dummy = ["01234567", "89abcdef"].concat();
        assert!(has_env_secret(&["PASSWORD", "=", &dummy].concat()));
        assert!(has_env_secret(&["$token", "=", &dummy].concat()));
        assert!(has_env_secret(&["$access_token", "=", &dummy].concat()));
        assert!(has_env_secret(&["a&PASSWORD", "=", &dummy].concat()));
        assert!(has_env_secret(&["CUSTOM_SECRET", "=", &dummy].concat()));
        assert!(has_env_secret(&["PASSWORD", "=<", &dummy].concat()));
        assert!(has_env_secret(&["PASSWORD", "=", &dummy, ">"].concat()));
        assert!(!has_env_secret(&["FOO_BAR", "=", &dummy].concat()));
        assert!(has_unbraced_lower_shell_var("TOKEN=$my_token"));
        assert!(has_unbraced_lower_shell_var("TOKEN=$_foo"));
        assert!(has_unbraced_lower_shell_var("TOKEN=$a"));
        assert!(!has_unbraced_lower_shell_var("TOKEN=${my_token}"));
        assert!(!has_unbraced_lower_shell_var("PASSWORD=$ecret#9x"));
        assert!(!has_unbraced_lower_shell_var("TOKEN=$MY_TOKEN"));
        assert!(!has_unbraced_lower_shell_var("TOKEN=$"));
        assert!(!has_unbraced_lower_shell_var("TOKEN=$1a"));
        assert!(!has_unbraced_lower_shell_var("TOKEN=$bearer"));
        assert!(!has_unbraced_lower_shell_var("PASSWORD=x $foo"));
        let err = reject_secret("body", "TOKEN=$my_token")
            .expect_err("lower var refused")
            .render();
        assert!(err.fix.contains("${var}"), "{}", err.fix);
        assert!(!err.cause.contains("my_token") && !err.fix.contains("my_token"));
        let err_hash = reject_secret("body", "PASSWORD=$ecret#9x")
            .expect_err("hash var refused")
            .render();
        assert!(!err_hash.fix.contains("${var}"), "{}", err_hash.fix);
    }
}
