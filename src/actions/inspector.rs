//! The property inspector's requests and replies, and the plugin-wide settings.

use crate::model::{GlobalSettings, Location, Place};
use crate::open_meteo::MAX_QUERY_CHARS;
use crate::services::Services;
use crate::wake::Wake;
use async_trait::async_trait;
use openaction::OpenActionResult;
use openaction::global_events::{DidReceiveGlobalSettingsEvent, GlobalEventHandler};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// Requests from the property inspector (`sendToPlugin`).
#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "camelCase")]
pub(super) enum InspectorMessage {
    /// Geocode a city or postal code - the plugin does it so the inspector
    /// needs no network access of its own.
    Search { query: String },
    /// Which location instances without their own one use.
    GetDefaultLocation,
    /// Make `location` the plugin-wide default.
    SetDefaultLocation { location: Location },
}

/// Replies to the property inspector (`sendToPropertyInspector`).
#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "event", rename_all = "camelCase")]
pub(super) enum PluginMessage {
    SearchResults {
        query: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        results: Option<Vec<Place>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    DefaultLocation {
        location: Option<Location>,
        /// Set when saving it failed: the keys follow it until a restart.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

/// The reply to `SetDefaultLocation`: the location either way (it is applied
/// in memory regardless), plus the error when it couldn't be saved.
fn default_location_reply(location: Option<Location>, saved: Result<(), String>) -> PluginMessage {
    PluginMessage::DefaultLocation {
        location,
        error: saved.err(),
    }
}

pub(super) async fn answer(
    services: &Services,
    wake: &Wake,
    message: InspectorMessage,
) -> PluginMessage {
    match message {
        InspectorMessage::Search { query } => {
            let (results, error) = if query_too_long(&query) {
                (
                    None,
                    Some(format!("search text over {MAX_QUERY_CHARS} characters")),
                )
            } else {
                match services.search(&query).await {
                    Ok(results) => (Some(results), None),
                    Err(e) => {
                        log::warn!("location search failed: {e}");
                        (None, Some(e.to_string()))
                    }
                }
            };
            PluginMessage::SearchResults {
                query,
                results,
                error,
            }
        }
        InspectorMessage::GetDefaultLocation => PluginMessage::DefaultLocation {
            location: services.default_location(),
            error: None,
        },
        InspectorMessage::SetDefaultLocation { location } => {
            let location = Some(location);
            let global = GlobalSettings {
                default_location: location.clone(),
            };
            let saved = openaction::set_global_settings(&global)
                .await
                .map_err(|e| e.to_string());
            if let Err(e) = &saved {
                log::warn!("saving the default location failed: {e}");
            }
            // Applied even when unsaved: the keys follow it until a restart.
            apply_default_location(services, wake, location.clone());
            default_location_reply(location, saved)
        }
    }
}

/// Longer than the geocoder is asked for (counted in characters, as the
/// inspector's `maxlength` counts them).
fn query_too_long(query: &str) -> bool {
    query.chars().count() > MAX_QUERY_CHARS
}

fn apply_default_location(services: &Services, wake: &Wake, location: Option<Location>) {
    if services.set_default_location(location) {
        wake.refresh_all();
    }
}

/// Loads the plugin-wide settings when the plugin connects, and follows
/// changes to them.
pub struct GlobalSettingsHandler {
    pub services: Arc<Services>,
    pub wake: Arc<Wake>,
}

impl GlobalSettingsHandler {
    /// The stored global settings arrived. Plain `fn`, like the action
    /// handlers' bodies. They are the source of truth: unreadable ones mean
    /// no default, the same as `null`.
    fn on_global_settings(&self, settings: Value) {
        let global: GlobalSettings = serde_json::from_value(settings).unwrap_or_default();
        apply_default_location(&self.services, &self.wake, global.default_location);
    }
}

#[async_trait]
impl GlobalEventHandler for GlobalSettingsHandler {
    async fn plugin_ready(&self) -> OpenActionResult<()> {
        openaction::get_global_settings().await
    }

    async fn did_receive_global_settings(
        &self,
        event: DidReceiveGlobalSettingsEvent,
    ) -> OpenActionResult<()> {
        self.on_global_settings(event.payload.settings);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_the_inspectors_requests() {
        let msg: InspectorMessage =
            serde_json::from_value(json!({"event": "search", "query": "Porto"})).unwrap();
        assert_eq!(
            msg,
            InspectorMessage::Search {
                query: "Porto".into()
            }
        );
        let lisbon = Location {
            name: "Lisbon".into(),
            latitude: 38.72,
            longitude: -9.13,
            label: Some("Lisbon, Portugal".into()),
        };
        let msg: InspectorMessage = serde_json::from_value(json!({
            "event": "setDefaultLocation",
            "location": {"name": "Lisbon", "latitude": 38.72, "longitude": -9.13,
                         "label": "Lisbon, Portugal"}
        }))
        .unwrap();
        assert_eq!(
            msg,
            InspectorMessage::SetDefaultLocation { location: lisbon }
        );
        // Clearing the default isn't part of the protocol (no UI sends it):
        // `send_to_plugin` ignores it as an unknown message.
        assert!(
            serde_json::from_value::<InspectorMessage>(
                json!({"event": "setDefaultLocation", "location": null})
            )
            .is_err()
        );
        let msg: InspectorMessage =
            serde_json::from_value(json!({"event": "getDefaultLocation"})).unwrap();
        assert_eq!(msg, InspectorMessage::GetDefaultLocation);
    }

    #[test]
    fn replies_have_the_shape_the_inspector_reads() {
        let ok = PluginMessage::SearchResults {
            query: "Porto".into(),
            results: Some(vec![]),
            error: None,
        };
        assert_eq!(
            serde_json::to_value(ok).unwrap(),
            json!({"event": "searchResults", "query": "Porto", "results": []})
        );
        let failed = PluginMessage::SearchResults {
            query: "Porto".into(),
            results: None,
            error: Some("timed out".into()),
        };
        assert_eq!(
            serde_json::to_value(failed).unwrap(),
            json!({"event": "searchResults", "query": "Porto", "error": "timed out"})
        );
        let default = PluginMessage::DefaultLocation {
            location: None,
            error: None,
        };
        assert_eq!(
            serde_json::to_value(default).unwrap(),
            json!({"event": "defaultLocation", "location": null})
        );
        let saved = default_location_reply(None, Ok(()));
        assert_eq!(
            serde_json::to_value(saved).unwrap(),
            json!({"event": "defaultLocation", "location": null})
        );
    }

    #[test]
    fn an_unsaved_default_location_is_reported_to_the_inspector() {
        let lisbon = Location {
            name: "Lisbon".into(),
            latitude: 38.72,
            longitude: -9.13,
            label: None,
        };
        let reply = default_location_reply(Some(lisbon), Err("closed".into()));
        assert_eq!(
            serde_json::to_value(reply).unwrap(),
            json!({"event": "defaultLocation",
                   "location": {"name": "Lisbon", "latitude": 38.72, "longitude": -9.13},
                   "error": "closed"})
        );
    }

    #[tokio::test]
    async fn an_overlong_search_is_refused_without_a_request() {
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = calls.clone();
        let services = Services::with_search(Arc::new(move |_| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(Vec::new()) })
        }));
        let reply = answer(
            &services,
            &Wake::default(),
            InspectorMessage::Search {
                query: "x".repeat(MAX_QUERY_CHARS + 1),
            },
        )
        .await;
        let PluginMessage::SearchResults { results, error, .. } = reply else {
            panic!("{reply:?}");
        };
        assert_eq!(results, None);
        assert!(error.unwrap().contains("characters"));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_search_as_long_as_the_inspector_allows_reaches_the_geocoder() {
        let services = Services::with_search(Arc::new(|_| Box::pin(async { Ok(Vec::new()) })));
        let reply = answer(
            &services,
            &Wake::default(),
            InspectorMessage::Search {
                query: "x".repeat(MAX_QUERY_CHARS),
            },
        )
        .await;
        let PluginMessage::SearchResults { results, error, .. } = reply else {
            panic!("{reply:?}");
        };
        assert_eq!(results, Some(Vec::new()));
        assert_eq!(error, None);
    }

    #[tokio::test]
    async fn a_failed_search_tells_the_inspector_why_without_the_search_text() {
        let services = Services::with_api(crate::open_meteo::OpenMeteo::unreachable());
        let reply = answer(
            &services,
            &Wake::default(),
            InspectorMessage::Search {
                query: "Rua Augusta".into(),
            },
        )
        .await;
        assert_eq!(
            reply,
            PluginMessage::SearchResults {
                query: "Rua Augusta".into(),
                results: None,
                error: Some("request failed: could not connect".into()),
            }
        );
    }

    #[tokio::test]
    async fn the_inspector_is_told_the_current_default_location() {
        let services = Services::default();
        let wake = Wake::default();
        let ask = || answer(&services, &wake, InspectorMessage::GetDefaultLocation);
        assert_eq!(
            ask().await,
            PluginMessage::DefaultLocation {
                location: None,
                error: None
            }
        );
        services.set_default_location(Some(lisbon()));
        assert_eq!(
            ask().await,
            PluginMessage::DefaultLocation {
                location: Some(lisbon()),
                error: None
            }
        );
        assert!(!wake.take_refresh_all(), "asking redraws nothing");
    }

    #[tokio::test]
    async fn setting_the_default_location_applies_it_and_echoes_it_back() {
        // No OpenDeck connection in tests: saving is a no-op that succeeds.
        let services = Services::default();
        let wake = Wake::default();
        let reply = answer(
            &services,
            &wake,
            InspectorMessage::SetDefaultLocation { location: porto() },
        )
        .await;
        assert_eq!(
            reply,
            PluginMessage::DefaultLocation {
                location: Some(porto()),
                error: None
            }
        );
        assert_eq!(services.default_location(), Some(porto()));
        assert!(wake.take_refresh_all(), "every card redraws for it");
    }

    #[test]
    fn a_query_as_long_as_the_inspector_allows_is_accepted() {
        assert!(!query_too_long(&"x".repeat(MAX_QUERY_CHARS)));
        assert!(query_too_long(&"x".repeat(MAX_QUERY_CHARS + 1)));
        assert!(
            !query_too_long(&"ã".repeat(MAX_QUERY_CHARS)),
            "characters, not bytes"
        );
    }

    #[test]
    fn a_new_default_location_is_stored_and_redraws_everything() {
        let services = Services::default();
        let wake = Wake::default();
        let lisbon = Location {
            name: "Lisbon".into(),
            latitude: 38.7,
            longitude: -9.1,
            label: None,
        };
        apply_default_location(&services, &wake, Some(lisbon.clone()));
        assert_eq!(services.default_location(), Some(lisbon.clone()));
        assert!(wake.take_refresh_all());
        apply_default_location(&services, &wake, Some(lisbon));
        assert!(!wake.take_refresh_all(), "unchanged: nothing to redraw");
    }

    fn global_settings() -> GlobalSettingsHandler {
        GlobalSettingsHandler {
            services: Arc::default(),
            wake: Arc::default(),
        }
    }

    #[test]
    fn the_saved_default_location_is_loaded_and_redraws_everything() {
        let handler = global_settings();
        // The wire shape OpenDeck sends, through openaction's own type.
        let event: DidReceiveGlobalSettingsEvent = serde_json::from_value(json!({
            "payload": {"settings": {"default_location": {
                "name": "Lisbon", "latitude": 38.7, "longitude": -9.1
            }}}
        }))
        .unwrap();
        handler.on_global_settings(event.payload.settings);
        assert_eq!(handler.services.default_location(), Some(lisbon()));
        assert!(handler.wake.take_refresh_all());
    }

    #[test]
    fn unreadable_global_settings_mean_no_default_and_never_panic() {
        let handler = global_settings();
        for garbage in [
            json!(null),
            json!("x"),
            json!([1]),
            json!({"default_location": 7}),
        ] {
            handler.on_global_settings(garbage);
            assert_eq!(handler.services.default_location(), None);
            assert!(!handler.wake.take_refresh_all(), "nothing changed");
        }
    }
}
