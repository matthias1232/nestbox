//! Per-person UI preferences the server has to know about.
//!
//! The alert pop-up switch lives in the browser's localStorage so the console
//! can paint the first frame without waiting for a request; the account's copy
//! is what makes the choice survive another device, and what lets the server
//! honour it while it builds a notification. Nothing here is tenant data: the
//! row follows the person across data centers (migration 0091).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::ServiceContext;
use crate::domain::auth::Principal;
use crate::error::ApiError;
use crate::store::postgres::preferences as store;

/// The alert pop-up choice: `on`, `off`, or a timed mute.
///
/// A timed mute carries the console's own clock (milliseconds since the epoch)
/// instead of a server timestamp: the switch is presentation, and the browser
/// that turned it on decides when the hour is over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum AlertPopups {
    /// `on` or `off`; nothing else is accepted.
    Word(String),
    /// A mute that ends at `until` (ms since the epoch).
    Until { until: i64 },
}

/// What one person prefers, as the console reads and writes it.
///
/// `alert_popups` is `None` when nothing has ever been stored: the console then
/// keeps its cached choice and publishes it once, instead of overwriting a
/// preference the operator already had before the server kept one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UserPreferences {
    #[serde(default, rename = "alertPopups", skip_serializing_if = "Option::is_none")]
    pub alert_popups: Option<AlertPopups>,
}

/// The key the switch is stored under, inside the row's JSON object.
const ALERT_POPUPS_KEY: &str = "alertPopups";

/// Check one alert pop-up choice without touching a database.
///
/// Kept separate from [`put`] so the rule is testable as a rule: two words and a
/// positive deadline, never a silently repaired value. A broken choice must not
/// silence an alert nobody muted.
fn check_alert_popups(value: AlertPopups) -> Result<AlertPopups, ApiError> {
    match value {
        AlertPopups::Word(word) if word == "on" || word == "off" => Ok(AlertPopups::Word(word)),
        AlertPopups::Word(_) => Err(ApiError::validation(
            "The alert pop-ups are 'on', 'off', or a timed mute with an 'until' in milliseconds.",
        )),
        AlertPopups::Until { until } if until > 0 => Ok(AlertPopups::Until { until }),
        AlertPopups::Until { .. } => Err(ApiError::validation(
            "A timed mute needs an 'until' in milliseconds since the epoch.",
        )),
    }
}

/// Read the caller's own preferences; a row that does not exist yet reads as empty.
pub async fn get(ctx: &ServiceContext, principal: &Principal) -> Result<UserPreferences, ApiError> {
    let stored = store::read(&ctx.pool, principal.user_id)
        .await
        .map_err(ApiError::from)?;
    // A value the console wrote under an older shape is not an error the person
    // can act on: an unreadable switch is left unset, which keeps the default.
    let alert_popups = stored
        .as_ref()
        .and_then(|value| value.get(ALERT_POPUPS_KEY).cloned())
        .and_then(|value| serde_json::from_value::<AlertPopups>(value).ok())
        .and_then(|value| check_alert_popups(value).ok());
    Ok(UserPreferences { alert_popups })
}

/// Store the switch for the caller; own row only, any signed-in person.
///
/// Only the keys the server understands are written, and the rest of the row's
/// JSON object is kept: the column grows with each preference instead of
/// gaining a column per switch.
pub async fn put(
    ctx: &ServiceContext,
    principal: &Principal,
    request: UserPreferences,
) -> Result<UserPreferences, ApiError> {
    let value = request.alert_popups.ok_or_else(|| {
        ApiError::validation("The request names no preference: send 'alertPopups'.")
    })?;
    let value = check_alert_popups(value)?;

    let stored = store::read(&ctx.pool, principal.user_id)
        .await
        .map_err(ApiError::from)?;
    let mut row = match stored {
        Some(value) if value.is_object() => value,
        _ => serde_json::json!({}),
    };
    let encoded = serde_json::to_value(&value).map_err(|error| {
        ApiError::internal("The preference could not be encoded.").with_internal(error.to_string())
    })?;
    row[ALERT_POPUPS_KEY] = encoded;
    store::write(&ctx.pool, principal.user_id, &row)
        .await
        .map_err(ApiError::from)?;
    Ok(UserPreferences {
        alert_popups: Some(value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_words_are_accepted() {
        for word in ["on", "off"] {
            let accepted = check_alert_popups(AlertPopups::Word(word.into()))
                .expect("a word the console stores is accepted");
            assert_eq!(accepted, AlertPopups::Word(word.into()));
        }
    }

    #[test]
    fn a_third_word_is_refused() {
        assert!(check_alert_popups(AlertPopups::Word("maybe".into())).is_err());
        assert!(check_alert_popups(AlertPopups::Word(String::new())).is_err());
    }

    #[test]
    fn a_timed_mute_needs_a_deadline_in_the_future_of_the_epoch() {
        let value = AlertPopups::Until {
            until: 1_762_174_800_000,
        };
        let accepted = check_alert_popups(value.clone()).expect("a deadline is accepted");
        assert_eq!(accepted, value);
        assert!(check_alert_popups(AlertPopups::Until { until: 0 }).is_err());
        assert!(check_alert_popups(AlertPopups::Until { until: -1 }).is_err());
    }

    #[test]
    fn the_wire_shape_matches_what_the_console_stores() {
        let word = serde_json::to_value(AlertPopups::Word("off".into())).expect("word encodes");
        assert_eq!(word, serde_json::json!("off"));
        let timed = serde_json::to_value(AlertPopups::Until { until: 42 }).expect("mute encodes");
        assert_eq!(timed, serde_json::json!({ "until": 42 }));
        let read: AlertPopups = serde_json::from_value(serde_json::json!({ "until": 42 }))
            .expect("mute decodes");
        assert_eq!(read, AlertPopups::Until { until: 42 });
    }

    #[test]
    fn an_empty_request_has_nothing_to_store() {
        assert!(UserPreferences::default().alert_popups.is_none());
    }
}
