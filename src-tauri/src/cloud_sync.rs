//! "Sync with cloud" on the Setup screen — the GUI form of `puru-nucleus sync`.
//!
//! Lists each property in `existing_site::PROPERTIES` with this server's value
//! next to the hospital's Firebase record, and lets the operator copy one
//! value across, one property at a time, in either direction. Every write is
//! audited, like the CLI.
//!
//! Where "this server" keeps a value depends on the deployment:
//! - Docker: `general.env` (beside the compose file) + nucleus.toml — exactly
//!   what the CLI reads and writes.
//! - Native: nucleus.toml + auth's `puru_config`. Native `general.env` is
//!   regenerated from nucleus.toml and doesn't carry these keys.

use std::collections::HashMap;

use serde::Serialize;

use crate::config::{self, DeploymentMode, NucleusConfig};
use crate::existing_site::{self as site, Property, Store, PROPERTIES};
use crate::firestore::types::FirestoreDocument;
use crate::firestore::FirestoreClient;

const AUDIT_SOURCE: &str = "sync-ui";

#[derive(Serialize)]
pub struct SyncRow {
    /// Firebase field name — the row's id for `apply`.
    pub field: String,
    pub label: String,
    /// This server's value ("" = not set).
    pub local: String,
    /// The cloud record's value ("" = not set).
    pub cloud: String,
    /// Where "use the cloud value" writes, in words, for the confirm prompt.
    /// None = the cloud value can't be applied on this server.
    pub local_target: Option<String>,
}

#[derive(Serialize)]
pub struct SyncReport {
    pub hospital_code: String,
    pub deployment_mode: String,
    pub rows: Vec<SyncRow>,
    /// Things the operator should know (e.g. auth unreachable).
    pub notes: Vec<String>,
}

fn store_key(s: Store) -> &'static str {
    match s {
        Store::ServerIp => "server_ip",
        Store::DataPath => "puru_data_path",
        Store::None => "",
    }
}

fn local_target(p: &Property, native: bool) -> Option<String> {
    let mut parts = Vec::new();
    if native {
        if p.store != Store::None {
            parts.push(format!("nucleus.toml ({})", store_key(p.store)));
        }
        if let Some(k) = p.auth_key {
            parts.push(format!("auth settings ({})", k));
        }
    } else {
        if let Some(k) = p.env_key {
            parts.push(format!("general.env ({})", k));
        }
        if p.store != Store::None {
            parts.push(format!("nucleus.toml ({})", store_key(p.store)));
        }
    }
    (!parts.is_empty()).then(|| parts.join(" + "))
}

fn cloud_value(doc: &FirestoreDocument, p: &Property) -> String {
    doc.fields
        .get(p.firebase_field)
        .and_then(crate::firestore::convert::get_optional_string)
        .unwrap_or_default()
}

fn native_local(p: &Property, config: &NucleusConfig, auth: Option<&HashMap<String, String>>) -> String {
    match p.store {
        Store::ServerIp => return config.server_ip.clone(),
        Store::DataPath => return config.puru_data_path.clone().unwrap_or_default(),
        Store::None => {}
    }
    if p.firebase_field == "deployment_mode" {
        return "native".into();
    }
    p.auth_key
        .and_then(|k| auth.and_then(|m| m.get(k)).cloned())
        .unwrap_or_default()
}

async fn auth_values() -> Result<HashMap<String, String>, String> {
    let entries = crate::auth_config::list_all().await?;
    Ok(entries
        .into_iter()
        .map(|e| (e.config_key, e.config_value.unwrap_or_default()))
        .collect())
}

async fn cloud_doc(config: &NucleusConfig) -> Result<(FirestoreClient, FirestoreDocument), String> {
    if config.hospital_code.is_empty() {
        return Err("No hospital code on this server — activate Nucleus first.".into());
    }
    let client = FirestoreClient::new_from_config()
        .await
        .map_err(|e| format!("Can't reach the cloud: {}", e.user_message()))?;
    let doc = client
        .get_hospital(&config.hospital_code)
        .await
        .map_err(|e| e.user_message())?;
    Ok((client, doc))
}

/// This server vs the cloud record, one row per property.
pub async fn compare() -> Result<SyncReport, String> {
    let config = config::load_config().map_err(|e| e.user_message())?;
    let (_client, doc) = cloud_doc(&config).await?;
    let native = config.deployment_mode == DeploymentMode::Native;
    let mut notes = Vec::new();

    let locals: Vec<String> = if native {
        let auth = match auth_values().await {
            Ok(m) => Some(m),
            Err(e) => {
                notes.push(format!(
                    "Couldn't read auth's settings ({}) — hospital name, registration no. and logo show blank here, and can't be changed until auth is up.",
                    e
                ));
                None
            }
        };
        PROPERTIES.iter().map(|p| native_local(p, &config, auth.as_ref())).collect()
    } else {
        if config.docker_compose_path.is_empty() {
            return Err("No compose file set — finish setup (or connect) first.".into());
        }
        let facts = site::read_server(&config.docker_compose_path);
        if facts.general_env.is_none() {
            notes.push("No env/general.env beside the compose file — env-file values show blank.".into());
        }
        site::compare(&facts, &doc).into_iter().map(|r| r.server).collect()
    };

    let rows = PROPERTIES
        .iter()
        .zip(locals)
        .map(|(p, local)| {
            let can_take_cloud = if native {
                p.store != Store::None || p.auth_key.is_some()
            } else {
                p.can_take_firebase()
            };
            SyncRow {
                field: p.firebase_field.into(),
                label: p.label.into(),
                cloud: cloud_value(&doc, p),
                local,
                local_target: if can_take_cloud { local_target(p, native) } else { None },
            }
        })
        .collect();

    Ok(SyncReport {
        hospital_code: config.hospital_code.clone(),
        deployment_mode: if native { "native" } else { "docker" }.into(),
        rows,
        notes,
    })
}

/// Copy one property across. `direction` is `"to_local"` (cloud → this
/// server) or `"to_cloud"` (this server → cloud). Returns a message for the UI.
pub async fn apply(field: &str, direction: &str) -> Result<String, String> {
    let p = PROPERTIES
        .iter()
        .find(|p| p.firebase_field == field)
        .ok_or_else(|| format!("Unknown property: {}", field))?;
    let mut config = config::load_config().map_err(|e| e.user_message())?;
    let native = config.deployment_mode == DeploymentMode::Native;
    let report = compare().await?;
    let row = report
        .rows
        .iter()
        .find(|r| r.field == field)
        .ok_or_else(|| format!("Unknown property: {}", field))?;

    let result = match direction {
        "to_cloud" => {
            if row.local.is_empty() {
                return Err(format!("{} isn't set on this server — nothing to send.", p.label));
            }
            let (client, _) = cloud_doc(&config).await?;
            client
                .set_hospital_string_field(&config.hospital_code, p.firebase_field, &row.local)
                .await
                .map_err(|e| e.user_message())?;
            crate::audit::record(AUDIT_SOURCE, "firebase", p.firebase_field, &row.cloud, &row.local, None);
            Ok(format!("{}: cloud record updated", p.label))
        }
        "to_local" => {
            if row.cloud.is_empty() {
                return Err(format!("{} isn't set in the cloud record — nothing to take.", p.label));
            }
            if row.local_target.is_none() {
                return Err(format!("{} can't be set on this server from the cloud.", p.label));
            }
            let mut restart_hint = false;
            if native {
                if let Some(k) = p.auth_key {
                    crate::auth_config::update(k.to_string(), row.cloud.clone(), None, None).await?;
                    crate::audit::record(AUDIT_SOURCE, "puru_config", k, &row.local, &row.cloud, None);
                }
            } else if let Some(k) = p.env_key {
                let file = site::read_server(&config.docker_compose_path)
                    .general_env
                    .ok_or_else(|| "No general.env on this server to change.".to_string())?;
                site::set_env_value(&file, k, &row.cloud, AUDIT_SOURCE)
                    .map_err(|e| format!("Couldn't change {}: {}", file.display(), e))?;
                restart_hint = true;
            }
            if p.store != Store::None {
                let changes = site::apply_to_config(&mut config, p.store, &row.cloud);
                config::save_config(&config).map_err(|e| e.user_message())?;
                site::audit_config_changes(AUDIT_SOURCE, &changes);
                restart_hint = true;
            }
            let mut msg = format!("{}: this server updated", p.label);
            if restart_hint {
                msg.push_str(" — restart the services when it suits the hospital so they pick it up");
            }
            Ok(msg)
        }
        other => Err(format!("Unknown direction: {}", other)),
    };
    crate::audit::ship_pending().await;
    result
}
