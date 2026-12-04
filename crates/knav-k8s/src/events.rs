
use k8s_openapi::api::core::v1::{Event, Node};

use super::*;

/// Kubernetes only has Normal and Warning events; there is no Error type.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EventSeverity {
    Normal,
    Warning,
}

/// Which events the Events browser shows, cycled with a/w/n.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum EventFilter {
    #[default]
    All,
    Warnings,
    Normal,
}

impl EventFilter {
    pub fn matches(self, entry: &EventEntry) -> bool {
        match self {
            EventFilter::All => true,
            EventFilter::Warnings => entry.severity == EventSeverity::Warning,
            EventFilter::Normal => entry.severity == EventSeverity::Normal,
        }
    }
}

/// The one object the browser is about (`E` on a row): its own events and its pods' and
/// ReplicaSets', which are named after it.
#[derive(Clone, Debug, PartialEq)]
pub struct EventScope {
    pub kind: String,
    pub name: String,
    pub namespace: String,
}

impl EventScope {
    pub fn matches(&self, e: &EventEntry) -> bool {
        if !self.namespace.is_empty() && e.namespace != self.namespace {
            return false;
        }
        e.object == self.name || (matches!(e.kind.as_str(), "Pod" | "ReplicaSet" | "Job") && e.kind != self.kind && e.object.starts_with(&format!("{}-", self.name)))
    }
}

/// The events the browser shows: the severity filter, then a case-insensitive
/// substring search over reason, object, kind and message.
pub fn filter_events<'a>(events: &'a [EventEntry], filter: EventFilter, scope: Option<&EventScope>, search: &str, sort: Option<crate::sort::SortSpec>) -> Vec<&'a EventEntry> {
    let needle = search.to_lowercase();
    let mut shown: Vec<&EventEntry> = events
        .iter()
        .filter(|e| filter.matches(e))
        .filter(|e| scope.is_none_or(|s| s.matches(e)))
        .filter(|e| {
            needle.is_empty()
                || [&e.reason, &e.object, &e.kind, &e.message].iter().any(|field| field.to_lowercase().contains(&needle))
        })
        .collect();
    crate::sort::apply(&mut shown, sort, |e, column| crate::sort::event_key(e, column));
    shown
}

/// One row in the Events feed: every cluster Event in time order, plus each node's
/// problem conditions as synthetic Warnings (no Event exists for a NotReady node).
#[derive(Clone)]
pub struct EventEntry {
    pub message: String,
    pub reason: String,
    pub object: String,
    pub namespace: String,
    pub kind: String,
    pub age: String,
    pub age_secs: i64,
    pub severity: EventSeverity,
}

/// Node conditions worth surfacing: `Ready != True`, or any pressure/unavailable
/// condition that is `True`.
pub fn node_warnings(node: &Node) -> Vec<EventEntry> {
    let name = node.metadata.name.clone().unwrap_or_default();
    let conditions = node.status.as_ref().and_then(|s| s.conditions.clone()).unwrap_or_default();

    conditions
        .into_iter()
        .filter_map(|c| {
            let is_problem = match c.type_.as_str() {
                "Ready" => c.status != "True",
                _ => c.status == "True",
            };
            if !is_problem {
                return None;
            }
            let age = c
                .last_transition_time
                .as_ref()
                .map(|t| humanize_age(t.0))
                .unwrap_or_else(|| "-".into());
            let age_secs = c
                .last_transition_time
                .as_ref()
                .map(|t| (k8s_openapi::jiff::Timestamp::now().as_second() - t.0.as_second()).max(0))
                .unwrap_or(0);
            Some(EventEntry {
                message: c.message.unwrap_or_else(|| c.type_.clone()),
                reason: c.type_.clone(),
                object: name.clone(),
                namespace: String::new(),
                kind: "Node".to_string(),
                age,
                age_secs,
                severity: EventSeverity::Warning,
            })
        })
        .collect()
}

pub fn event_entry(event: &Event) -> EventEntry {
    let severity = if event.type_.as_deref() == Some("Warning") { EventSeverity::Warning } else { EventSeverity::Normal };
    // For repeated events `series.lastObservedTime` is the real last-seen time;
    // `eventTime`/`lastTimestamp` only hold the first occurrence.
    let timestamp = event
        .series
        .as_ref()
        .and_then(|s| s.last_observed_time.as_ref())
        .map(|t| t.0)
        .or(event.last_timestamp.as_ref().map(|t| t.0))
        .or(event.event_time.as_ref().map(|t| t.0))
        .or(event.first_timestamp.as_ref().map(|t| t.0));
    let age = timestamp.map(humanize_age).unwrap_or_else(|| "-".into());
    let age_secs =
        timestamp.map(|t| (k8s_openapi::jiff::Timestamp::now().as_second() - t.as_second()).max(0)).unwrap_or(0);

    EventEntry {
        message: event.message.clone().unwrap_or_default(),
        reason: event.reason.clone().unwrap_or_default(),
        object: event.involved_object.name.clone().unwrap_or_default(),
        namespace: event.involved_object.namespace.clone().unwrap_or_default(),
        kind: event.involved_object.kind.clone().unwrap_or_default(),
        age,
        age_secs,
        severity,
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    fn entry(kind: &str, object: &str, namespace: &str) -> EventEntry {
        EventEntry { message: String::new(), reason: "r".into(), object: object.into(), namespace: namespace.into(), kind: kind.into(), age: "1m".into(), age_secs: 60, severity: EventSeverity::Normal }
    }

    #[test]
    fn a_scope_keeps_the_object_and_the_pods_and_replicasets_named_after_it() {
        let scope = EventScope { kind: "Deployment".into(), name: "web".into(), namespace: "shop".into() };
        let events = vec![
            entry("Deployment", "web", "shop"),
            entry("ReplicaSet", "web-7d9", "shop"),
            entry("Pod", "web-7d9-abcde", "shop"),
            entry("Pod", "web-7d9-abcde", "other"),
            entry("HorizontalPodAutoscaler", "web-hpa", "shop"),
            entry("Deployment", "web-api", "shop"),
        ];
        let kept: Vec<&str> = filter_events(&events, EventFilter::All, Some(&scope), "", None).iter().map(|e| e.object.as_str()).collect();
        assert_eq!(kept, ["web", "web-7d9", "web-7d9-abcde"]);
    }
}
