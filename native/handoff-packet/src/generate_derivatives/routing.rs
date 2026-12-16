//! Composition-only projection of repository-owned policy and lock inputs.
use super::paths::{Failure, Inputs, failure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
fn invalid(detail: impl std::fmt::Display) -> Failure {
    failure(1, Path::new("config/mir-derivatives.json"), detail)
}
fn unique_json(value: &crate::python_json::Value) -> bool {
    use crate::python_json::Value;
    match value {
        Value::Object(object) => {
            !object.has_duplicate_keys() && object.iter().all(|(_, v)| unique_json(v))
        }
        Value::Array(values) => values.iter().all(unique_json),
        _ => true,
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    policy: String,
    lock: String,
    role_field: String,
    #[serde(default, deserialize_with = "present")]
    compatibility: Option<String>,
}
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}
pub(super) struct Routing {
    pub(super) source: String,
    pub(super) role_field: String,
    pub(super) roles: BTreeSet<String>,
    model: String,
    effort: String,
    pub(super) compatibility: Option<String>,
}
// Provenance uses these paths verbatim, so require portable JSON-safe spelling.
pub(super) fn relative_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
        && path.split('/').all(|p| !matches!(p, "" | "." | ".."))
}
impl Routing {
    pub(super) fn read(inputs: &Inputs<'_>, record: Record) -> Result<Self, Failure> {
        if !relative_path(&record.policy)
            || !relative_path(&record.lock)
            || record.role_field.is_empty()
            || !record
                .role_field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(invalid("invalid routing input path or role field"));
        }
        if record.compatibility.as_ref().is_some_and(|p| {
            !relative_path(p)
                || !p.starts_with("config/")
                || !p.ends_with(".json")
                || ["config/mir-derivatives.json", &record.policy, &record.lock]
                    .contains(&p.as_str())
        }) {
            return Err(invalid("invalid routing compatibility destination"));
        }
        #[derive(Deserialize)]
        struct Policy {
            #[serde(rename = "mainRoute")]
            main_route: String,
            roles: Vec<String>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Route {
            tier: String,
            model: String,
            effort: String,
        }
        #[derive(Deserialize)]
        struct Lock {
            schema: String,
            routes: BTreeMap<String, Route>,
            #[serde(default)]
            effort_rank: Option<Vec<String>>,
        }
        let policy_text = inputs.text(Path::new(&record.policy))?;
        let lock_text = inputs.text(Path::new(&record.lock))?;
        for text in [&policy_text, &lock_text] {
            if !unique_json(&crate::python_json::parse(text).map_err(invalid)?) {
                return Err(invalid("duplicate routing input field"));
            }
        }
        let policy: Policy = serde_json::from_str(&policy_text).map_err(invalid)?;
        let lock: Lock = serde_json::from_str(&lock_text).map_err(invalid)?;
        let roles: BTreeSet<_> = policy.roles.iter().cloned().collect();
        if roles.is_empty()
            || roles.len() != policy.roles.len()
            || roles.iter().any(|r| !super::documents::valid_name(r))
            || !roles.contains(&policy.main_route)
        {
            return Err(invalid("invalid routing policy roles or main route"));
        }
        if lock.schema != "mir-model-routing-lock/v1" {
            return Err(invalid("invalid routing lock schema"));
        }
        for route in lock.routes.values() {
            if route.tier.trim().is_empty()
                || route.model.trim().is_empty()
                || !["low", "medium", "high", "xhigh", "max"].contains(&route.effort.as_str())
                || lock
                    .effort_rank
                    .as_ref()
                    .is_some_and(|rank| !rank.contains(&route.effort))
            {
                return Err(invalid("invalid routing tier, model or effort"));
            }
        }
        for role in &roles {
            if !lock.routes.contains_key(role) {
                return Err(invalid("missing routing lock route"));
            }
        }
        let main = &lock.routes[&policy.main_route];
        Ok(Self {
            source: format!("{} + {}", record.policy, record.lock),
            role_field: record.role_field,
            roles,
            model: main.model.clone(),
            effort: main.effort.clone(),
            compatibility: record.compatibility,
        })
    }
    pub(super) fn config_text(&self) -> Result<String, Failure> {
        Ok(format!(
            "model = {}\nmodel_reasoning_effort = {}\n",
            super::documents::basic_string(&self.model)?,
            super::documents::basic_string(&self.effort)?
        ))
    }
    pub(super) fn compatibility_text(&self) -> Result<String, Failure> {
        Ok(format!(
            "{{\n  \"_generated\": {},\n  \"model\": {},\n  \"model_reasoning_effort\": {}\n}}\n",
            serde_json::to_string(&format!("GENERATED FILE: regenerate from {}", self.source))
                .map_err(invalid)?,
            serde_json::to_string(&self.model).map_err(invalid)?,
            serde_json::to_string(&self.effort).map_err(invalid)?
        ))
    }
}
