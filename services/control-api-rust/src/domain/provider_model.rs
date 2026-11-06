//! The models a provider profile reported at its last scan (ADR 0076).
//!
//! A scan answer is a fact about an upstream, not a catalogue entry: the id may
//! be one the seeded catalogue does not know, and the same id may be offered by
//! two providers. That is why these rows live beside `models` and not in it.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// One model id a profile reported, and when it was seen.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProviderModel {
    /// Row id.
    pub id: Uuid,
    /// The profile that reported it.
    pub provider_profile_id: Uuid,
    /// The id at the provider; what a grant calls `upstream_model`.
    pub model_id: String,
    /// The first scan that reported it.
    pub first_seen_at: DateTime<Utc>,
    /// The last scan that reported it.
    pub last_seen_at: DateTime<Utc>,
}

/// The longest id a provider may report.
///
/// OpenAI-compatible servers use short slugs, Hugging Face-style names carry an
/// owner prefix, and OpenRouter nests one more slash. 200 characters leaves
/// room for all of them without accepting a pasted paragraph.
pub const MODEL_ID_MAX: usize = 200;

/// Check one model id as a provider reported it.
///
/// The id is compared, stored and sent back, so it must survive a round trip:
/// no surrounding whitespace, no control characters, and not empty.
pub fn validate_model_id(model_id: &str) -> Result<(), String> {
    let length = model_id.chars().count();
    if length == 0 || length > MODEL_ID_MAX {
        return Err(format!(
            "A provider model id must be between 1 and {MODEL_ID_MAX} characters."
        ));
    }
    if model_id.trim() != model_id {
        return Err("A provider model id must not start or end with whitespace.".into());
    }
    if model_id.chars().any(|c| c.is_control()) {
        return Err("A provider model id must not contain control characters.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_provider_ids_are_accepted() {
        for id in [
            "llama-3.3-70b",
            "meta-llama/Llama-3.1-70B-Instruct",
            "openrouter/meta/muse-image",
            "qwen2.5:32b",
        ] {
            assert!(validate_model_id(id).is_ok(), "{id}");
        }
    }

    #[test]
    fn empty_padded_or_multiline_ids_are_refused() {
        assert!(validate_model_id("").is_err());
        assert!(validate_model_id(" llama").is_err());
        assert!(validate_model_id("llama ").is_err());
        assert!(validate_model_id("llama\n70b").is_err());
        assert!(validate_model_id(&"x".repeat(MODEL_ID_MAX + 1)).is_err());
    }
}
