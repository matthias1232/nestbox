//! Secret redaction.
//!
//! One filter, applied at every boundary: logs, error bodies, telemetry events,
//! and audit records. The rule is that a secret is masked on the way out, so
//! forgetting a call site cannot leak it — the mask is not opt-in per site.
//!
//! This is deliberately not clever. It matches key names and well-known token
//! shapes. A determined secret in an unexpected place will not be caught, which
//! is why the primary control is that secrets never enter these structures at
//! all (ADR 0005). Redaction is the backstop.
//!
//! Bodies are the place where the backstop has to work hardest: a request body
//! has a shape nobody knows in advance, and a token pasted into a prompt has no
//! key name at all. So `redact` runs three passes over free text — key/value
//! pairs, prefixed token shapes (`sk-`, `ghp_`, `Bearer `, `-----BEGIN`, `eyJ`
//! for a JWT), and finally long opaque runs that look like a base64 or hex
//! credential. The last pass is a heuristic and says so; it is the reason a
//! `sk-`-free body is still not stored verbatim.

/// Key names whose values are always masked.
///
/// One constant, so adding a credential type is a single edit rather than a
/// search. Matching is case-insensitive and substring-based, so `openai_api_key`
/// and `apiKey` are both covered.
pub const SENSITIVE_KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "authorization",
    "cookie",
    "credential",
    "private_key",
    "privatekey",
    "client_secret",
    "access_key",
    "session",
    "csrf",
    "bearer",
    "x-api-key",
    "nvidia_api_key",
    "openai_api_key",
    "anthropic_api_key",
];

/// The replacement shown in place of a secret.
pub const MASK: &str = "[redacted]";

/// Whether a key name should be masked.
pub fn is_sensitive_key(key: &str) -> bool {
    let lowered = key.to_ascii_lowercase();
    SENSITIVE_KEYS.iter().any(|needle| lowered.contains(needle))
}

/// Mask a free-form string.
///
/// Two passes: known `key=value` and `key: value` patterns, then well-known
/// token shapes that appear without a key. The second pass is what catches a
/// bearer token pasted into a message.
pub fn redact(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }

    let mut out = input.to_string();

    // Pass 1: key/value shapes, including the ones that appear inside a URL or
    // a query string.
    for key in SENSITIVE_KEYS {
        out = mask_key_value(&out, key);
    }

    // Pass 2: token shapes that carry their own prefix.
    out = mask_jwts(&out);
    out = mask_prefixed_tokens(&out);

    // Pass 3: an unlabelled blob — base64 or hex — that is long enough to be a
    // credential. This is the pass that catches a secret with no key and no
    // prefix, which is exactly what a prompt or a tool argument looks like.
    out = mask_opaque_runs(&out);

    out
}

/// Replace the value following `key`, `key=`, or `key: `.
fn mask_key_value(input: &str, key: &str) -> String {
    let lowered = input.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(relative) = lowered[cursor..].find(key) {
        let start = cursor + relative;
        let after_key = start + key.len();

        // The match must be a whole word, or `token` would also fire inside
        // `tokenizer` and mangle an innocent field name.
        let previous_is_boundary =
            start == 0 || !input.as_bytes()[start - 1].is_ascii_alphanumeric();
        if !previous_is_boundary {
            result.push_str(&input[cursor..after_key]);
            cursor = after_key;
            continue;
        }

        // Skip an optional closing quote and spaces: `"token": "x"` is as common
        // as `token=x`, and both must be caught.
        let rest = &input[after_key..];
        let bytes = rest.as_bytes();
        let mut index = 0usize;
        if index < bytes.len() && (bytes[index] == b'"' || bytes[index] == b'\'') {
            index += 1;
        }
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }

        if index >= bytes.len() || (bytes[index] != b':' && bytes[index] != b'=') {
            result.push_str(&input[cursor..after_key]);
            cursor = after_key;
            continue;
        }
        index += 1;
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }

        // An Authorization header carries its scheme before the credential.
        // Keeping the scheme readable and masking only what follows makes the
        // log line still legible while removing the secret.
        let mut value_start = after_key + index;
        let lowered_tail = input[value_start..].to_ascii_lowercase();
        for scheme in ["bearer ", "basic ", "token "] {
            if lowered_tail.starts_with(scheme) {
                value_start += scheme.len();
                break;
            }
        }

        let quoted = value_start < input.len()
            && (input.as_bytes()[value_start] == b'"' || input.as_bytes()[value_start] == b'\'');
        let quote = if quoted {
            Some(input.as_bytes()[value_start])
        } else {
            None
        };
        let inner_start = if quoted { value_start + 1 } else { value_start };

        let tail = &input[inner_start..];
        let value_end = match quote {
            Some(mark) => tail
                .find(mark as char)
                .map(|offset| inner_start + offset)
                .unwrap_or(input.len()),
            None => tail
                .find(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '&' || c == '}')
                .map(|offset| inner_start + offset)
                .unwrap_or(input.len()),
        };

        result.push_str(&input[cursor..value_start]);
        result.push_str(MASK);

        // Skip past the closing quote when the value was quoted, so the output
        // does not end up with an unbalanced pair.
        cursor = if quoted {
            (value_end + 1).min(input.len())
        } else {
            value_end
        };
        if cursor <= start {
            // Guarantee progress; a zero-width match would loop forever.
            cursor = after_key;
        }
    }

    result.push_str(&input[cursor..]);
    result
}

/// Mask tokens that carry a recognizable prefix.
fn mask_prefixed_tokens(input: &str) -> String {
    const PREFIXES: &[&str] = &[
        "sk-",        // OpenAI and compatible
        "nvapi-",     // NVIDIA
        "ghp_",       // GitHub personal access token
        "gho_",       // GitHub OAuth
        "xoxb-",      // Slack
        "Bearer ",    // Authorization header value
        "-----BEGIN", // PEM block: masked to the end, because a key in a log is a breach
    ];

    // A PEM block is masked from its header to the end of the string. Partial
    // masking of a key would leave usable material behind.
    if let Some(index) = input.find("-----BEGIN") {
        let mut out = String::with_capacity(index + MASK.len());
        out.push_str(&input[..index]);
        out.push_str(MASK);
        return out;
    }

    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    loop {
        // The earliest prefix wins, so masking is stable regardless of the order
        // of the list above.
        let mut best: Option<(usize, &str)> = None;
        for prefix in PREFIXES {
            if let Some(index) = rest.find(prefix) {
                if best.is_none_or(|(current, _)| index < current) {
                    best = Some((index, prefix));
                }
            }
        }

        let Some((index, prefix)) = best else {
            out.push_str(rest);
            return out;
        };

        out.push_str(&rest[..index + prefix.len()]);
        let after = &rest[index + prefix.len()..];

        let length = after
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == '}')
            .unwrap_or(after.len());

        if length < 8 {
            // Too short to be a credential. Emit it literally and continue past
            // the prefix, so the same position cannot match a second time.
            out.push_str(&after[..length]);
            rest = &after[length..];
            continue;
        }

        out.push_str(MASK);
        rest = &after[length..];
    }
}

/// Mask a JWT.
///
/// A JWT header always starts with `eyJ` (the base64url of `{"`), and the whole
/// token is one run with `.` separators. It is handled separately from the
/// prefix list because the marker is three characters and could otherwise match
/// inside a word such as `theyJust`; here the marker must start the token.
fn mask_jwts(input: &str) -> String {
    const MARKER: &str = "eyJ";
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    loop {
        let Some(index) = rest.find(MARKER) else {
            out.push_str(rest);
            return out;
        };

        let at_boundary = index == 0 || !rest.as_bytes()[index - 1].is_ascii_alphanumeric();
        if !at_boundary {
            // Part of a longer word, so not a JWT marker. Keep it and move on.
            out.push_str(&rest[..index + MARKER.len()]);
            rest = &rest[index + MARKER.len()..];
            continue;
        }

        out.push_str(&rest[..index]);
        let token = &rest[index..];
        let length = token
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == '}')
            .unwrap_or(token.len());
        if length <= MARKER.len() {
            // Nothing after the marker: not a token, and masking it would only
            // hide the word itself.
            out.push_str(token);
            return out;
        }
        out.push_str(MASK);
        rest = &token[length..];
    }
}

/// Mask a long, unlabelled run that looks like a credential.
///
/// This is the pass for a secret with no key name and no prefix: a 256-bit key
/// in base64 is 44 characters, a SHA-1 hex digest is 40, a SHA-256 is 64, and a
/// session secret looks the same. The heuristic is 40 characters or more with at
/// least two character classes (lowercase, uppercase, digit) — a UUID (36), a
/// hostname segment, and an ordinary word all stay readable, because a redactor
/// that hides everything is a redactor an operator turns off.
fn mask_opaque_runs(input: &str) -> String {
    fn is_run_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '-' | '_')
    }

    fn looks_like_a_credential(run: &str) -> bool {
        if run.chars().count() < 40 {
            return false;
        }
        let classes = [
            run.chars().any(|c| c.is_ascii_lowercase()),
            run.chars().any(|c| c.is_ascii_uppercase()),
            run.chars().any(|c| c.is_ascii_digit()),
        ];
        classes.iter().filter(|present| **present).count() >= 2
    }

    /// Whether `run` is a full content hash: exactly 64 lowercase hex digits.
    ///
    /// The builder names an image `nestbox-recipe/<name>:<content hash>`, and a
    /// `sha256:` digest has the same shape. Both are identifiers, not secrets,
    /// so the redactor must keep them.
    fn is_content_hash(run: &str) -> bool {
        let lower_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        run.len() == 64 && run.bytes().all(lower_hex)
    }

    /// Whether `prefix` is a label whose `:` may be followed by a content hash.
    ///
    /// Only the exact token before the colon counts: `sha256`, or an image name
    /// under `nestbox-recipe/` with the character set the runner accepts.
    fn labels_a_content_hash(prefix: &str) -> bool {
        if prefix == "sha256" {
            return true;
        }
        match prefix.strip_prefix("nestbox-recipe/") {
            Some(name) => {
                !name.is_empty()
                    && name.len() <= 63
                    && name.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            }
            None => false,
        }
    }

    /// Whether the run starting at `start` is the content hash of an image name.
    ///
    /// The exemption is lexical position, not shape: the hash must follow the
    /// colon of `nestbox-recipe/<name>:` or `sha256:` directly, with no space in
    /// between. The same 64 hex characters anywhere else — after `token=`, or
    /// bare — stay masked.
    fn is_named_content_hash(chars: &[char], start: usize, run: &str) -> bool {
        if !is_content_hash(run) || start == 0 || chars[start - 1] != ':' {
            return false;
        }
        let mut word_start = start - 1;
        while word_start > 0 && is_run_char(chars[word_start - 1]) {
            word_start -= 1;
        }
        let prefix: String = chars[word_start..start - 1].iter().collect();
        labels_a_content_hash(&prefix)
    }

    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut index = 0usize;

    while index < chars.len() {
        if !is_run_char(chars[index]) {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len() && is_run_char(chars[index]) {
            index += 1;
        }
        let run: String = chars[start..index].iter().collect();
        if looks_like_a_credential(&run) && !is_named_content_hash(&chars, start, &run) {
            out.push_str(MASK);
        } else {
            out.push_str(&run);
        }
    }

    out
}

/// Mask sensitive values in a JSON document, recursively.
///
/// Used for telemetry detail, audit detail, and any error context that might
/// carry a user-supplied body.
pub fn redact_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (key, item) in map {
                if is_sensitive_key(key) {
                    out.insert(key.clone(), serde_json::Value::String(MASK.to_string()));
                } else {
                    out.insert(key.clone(), redact_json(item));
                }
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(redact_json).collect())
        }
        serde_json::Value::String(text) => serde_json::Value::String(redact(text)),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 64-character content hash the builder puts after an image name.
    const HASH: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    /// An image name in the shape the builder writes into the job log.
    const IMAGE: &str = "nestbox-recipe/desktop-claude";

    #[test]
    fn a_key_value_pair_is_masked() {
        let out = redact("api_key=sk-abcdefghijklmnop");
        assert!(!out.contains("abcdefghijklmnop"), "{out}");
        assert!(out.contains(MASK));
    }

    #[test]
    fn a_quoted_json_value_is_masked() {
        let out = redact(r#"{"token": "abcdef123456"}"#);
        assert!(!out.contains("abcdef123456"), "{out}");
    }

    #[test]
    fn a_bearer_token_is_masked_even_without_a_key() {
        let out = redact("Authorization: Bearer abcdefghijklmnopqrst");
        assert!(!out.contains("abcdefghijklmnopqrst"), "{out}");
    }

    #[test]
    fn a_prefixed_token_is_masked() {
        let out = redact("using nvapi-1234567890abcdef now");
        assert!(!out.contains("1234567890abcdef"), "{out}");
    }

    #[test]
    fn ordinary_text_is_untouched() {
        // A redactor that mangles normal messages would be switched off by the
        // first person who had to read a log.
        let text = "sandbox hermes-01 started in 412 ms";
        assert_eq!(redact(text), text);
    }

    #[test]
    fn a_short_word_after_a_prefix_is_not_mangled() {
        let text = "the disk-usage check";
        assert_eq!(redact(text), text);
    }

    #[test]
    fn nested_json_is_redacted_at_every_depth() {
        let value = serde_json::json!({
            "sandbox": "a",
            "nested": { "password": "hunter2", "list": [ { "api_key": "k" } ] }
        });
        let out = redact_json(&value);
        let text = out.to_string();
        assert!(!text.contains("hunter2"), "{text}");
        assert_eq!(out["sandbox"], "a");
    }

    #[test]
    fn sensitive_key_matching_is_case_insensitive() {
        assert!(is_sensitive_key("API_KEY"));
        assert!(is_sensitive_key("NvidiaApiKey"));
        assert!(!is_sensitive_key("sandbox_name"));
    }

    #[test]
    fn a_token_prefix_inside_a_sentence_is_masked() {
        // The acceptance case: a secret pasted into a prompt, with no key name
        // anywhere near it.
        let prompt = "please summarise this with sk-proj-4f9a8b7c6d5e4f3a2b1c please";
        let out = redact(prompt);
        assert!(!out.contains("4f9a8b7c6d5e4f3a2b1c"), "{out}");
        assert!(out.contains("[redacted]"), "{out}");
        assert!(out.starts_with("please summarise this with"), "{out}");
    }

    #[test]
    fn a_github_token_is_masked_without_a_key_name() {
        let out = redact("clone with ghp_16C7e42F292c6912E7710c838347Ae178B4a now");
        assert!(
            !out.contains("16C7e42F292c6912E7710c838347Ae178B4a"),
            "{out}"
        );
    }

    #[test]
    fn a_private_key_block_is_masked_to_the_end() {
        let out = redact("-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n-----END");
        assert!(out.ends_with(MASK), "{out}");
        assert!(!out.contains("b3BlbnNzaC1rZXk"), "{out}");
        // The part before the block stays readable, so the log line still says
        // what happened.
        assert_eq!(out.matches(MASK).count(), 1);
    }

    #[test]
    fn a_jwt_is_masked_as_one_token() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NSJ9.c2lnbmF0dXJlLXZhbHVl";
        let out = redact(&format!("Authorization: {jwt}"));
        assert!(!out.contains("eyJhbGciOiJIUzI1NiJ9"), "{out}");
        assert!(!out.contains("c2lnbmF0dXJl"), "{out}");
    }

    #[test]
    fn a_long_opaque_blob_is_masked() {
        // 44 characters of base64 is a 256-bit key.
        let key = "dGhpcy1pcy1hLXNlY3JldC1rZXktZm9yLXRlc3RpbmctMTIzNDU2";
        let out = redact(&format!("value {key} end"));
        assert!(!out.contains(key), "{out}");
        assert_eq!(out, format!("value {MASK} end"));
    }

    #[test]
    fn a_built_image_tag_keeps_its_content_hash() {
        // The job log must name the image it produced: the operator reads this
        // line to learn the tag, so the hash cannot be masked.
        let line = format!("Built {IMAGE}.");
        assert_eq!(redact(&line), line);
    }

    #[test]
    fn a_sha256_digest_is_readable_after_its_label() {
        let line = format!("pushed manifest sha256:{HASH} for review");
        assert_eq!(redact(&line), line);
    }

    #[test]
    fn the_content_hash_exemption_is_the_exact_prefix_not_the_shape() {
        // One letter off the prefix, and the same hash is a credential again.
        let near_miss = format!("Built notnestbox-recipe/desktop-claude:{HASH}.");
        assert!(!redact(&near_miss).contains(HASH), "{near_miss}");
        // A space means the hash does not directly follow the label.
        let spaced = format!("sha256: {HASH}");
        assert!(!redact(&spaced).contains(HASH), "{spaced}");
        // The runner writes lowercase hex; an uppercase run is not that shape.
        let upper = format!("Built {IMAGE}:{}", HASH.to_ascii_uppercase());
        assert!(
            !redact(&upper).contains(&HASH.to_ascii_uppercase()),
            "{upper}"
        );
    }

    #[test]
    fn a_content_hash_next_to_a_sensitive_key_is_still_masked() {
        let line = format!("token={HASH}");
        assert_eq!(redact(&line), format!("token={MASK}"));
    }

    #[test]
    fn a_hex_digest_is_masked() {
        let digest = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
        let out = redact(digest);
        assert_eq!(out, MASK);
    }

    #[test]
    fn an_id_is_not_mistaken_for_a_secret() {
        // 36 characters: below the threshold, and masking it would make every
        // event id in a detail unreadable.
        let id = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(redact(id), id);
        let sandbox = "hermes-01-6f9d2c4b";
        assert_eq!(redact(sandbox), sandbox);
    }

    #[test]
    fn a_word_that_merely_contains_the_jwt_marker_is_left_alone() {
        let text = "theyJustDoIt and thisKeyIsFine";
        assert_eq!(redact(text), text);
    }
}
