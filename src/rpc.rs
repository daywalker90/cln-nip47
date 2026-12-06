use anyhow::anyhow;
use cln_plugin::Plugin;
use cln_rpc::model::requests::{
    DatastoreMode,
    DatastoreRequest,
    DeldatastoreRequest,
    ListdatastoreRequest,
};
use nostr::{
    key::{Keys, SecretKey},
    nips::nip47::NostrWalletConnectUri,
    types::Timestamp,
};
use serde_json::json;

use crate::{
    PLUGIN_NAME,
    nwc::{run_nwc, send_nwc_info_event, stop_nwc},
    parse::parse_time_period,
    structs::{BudgetIntervalConfig, NwcStore, PluginState},
    util::{
        build_capabilities,
        get_budget_msat,
        is_read_only_nwc,
        load_nwc_store,
        update_nwc_store,
    },
};

pub async fn nwc_create(
    plugin: Plugin<PluginState>,
    args: serde_json::Value,
) -> Result<serde_json::Value, anyhow::Error> {
    let mut rpc = plugin.state().rpc_lock.lock().await;

    let (label, budget_msat, interval_secs) = parse_full_args(args)?;

    let config = plugin.state().config.lock().clone();

    let wallet_keys = Keys::generate();
    let client_keys = Keys::generate();
    let uri = NostrWalletConnectUri::new(
        wallet_keys.public_key(),
        config.relays.clone(),
        client_keys.secret_key().clone(),
        None,
    );

    let mut result = serde_json::Map::new();
    result.insert("uri".to_owned(), serde_json::Value::String(uri.to_string()));
    result.insert("label".to_owned(), serde_json::Value::String(label.clone()));
    result.insert(
        "walletkey_public".to_owned(),
        serde_json::Value::String(wallet_keys.public_key().to_string()),
    );
    result.insert(
        "clientkey_public".to_owned(),
        serde_json::Value::String(client_keys.public_key().to_string()),
    );

    let interval_config = if let Some(bgt_msat) = budget_msat {
        result.insert(
            "budget_msat".to_owned(),
            serde_json::Value::Number(bgt_msat.into()),
        );
        if let Some(interval) = interval_secs {
            let conf = BudgetIntervalConfig {
                interval_secs: interval,
                reset_budget_msat: bgt_msat,
                last_reset: Timestamp::now().as_secs(),
                spend_since_last_reset: 0,
            };
            result.insert("interval_config".to_owned(), serde_json::to_value(&conf)?);
            Some(conf)
        } else {
            None
        }
    } else {
        None
    };
    let nwc_store = NwcStore {
        uri: uri.clone(),
        walletkey: wallet_keys.secret_key().to_secret_hex(),
        budget_msat,
        interval_config,
        reserved_msat: 0,
    };

    rpc.call_typed(&DatastoreRequest {
        generation: None,
        hex: None,
        mode: Some(DatastoreMode::MUST_CREATE),
        string: Some(serde_json::to_string(&nwc_store)?),
        key: vec![PLUGIN_NAME.to_owned(), label.clone()],
    })
    .await?;

    if let Err(e) = run_nwc(plugin.clone(), label.clone(), nwc_store.clone()).await {
        log::warn!("Failed running nwc: {e}");
    }

    Ok(serde_json::Value::Object(result))
}

pub async fn nwc_revoke(
    plugin: Plugin<PluginState>,
    args: serde_json::Value,
) -> Result<serde_json::Value, anyhow::Error> {
    let mut rpc = plugin.state().rpc_lock.lock().await;

    let label = parse_revoke_args(args)?;

    stop_nwc(plugin.clone(), &label).await;

    rpc.call_typed(&DeldatastoreRequest {
        generation: None,
        key: vec![PLUGIN_NAME.to_owned(), label.clone()],
    })
    .await?;

    Ok(json!({"revoked":label}))
}

pub async fn nwc_budget(
    plugin: Plugin<PluginState>,
    args: serde_json::Value,
) -> Result<serde_json::Value, anyhow::Error> {
    let mut rpc = plugin.state().rpc_lock.lock().await;

    let (label, budget_msat, interval_secs) = parse_full_args(args)?;

    let mut nwc_store = load_nwc_store(&mut rpc, &label).await?;

    let is_old_nwc_read_only = is_read_only_nwc(&nwc_store);

    if let Some(budget) = budget_msat {
        nwc_store.budget_msat = Some(budget);
        if let Some(interval) = interval_secs {
            let interval_config = BudgetIntervalConfig {
                interval_secs: interval,
                reset_budget_msat: budget,
                last_reset: Timestamp::now().as_secs(),
                spend_since_last_reset: 0,
            };
            nwc_store.interval_config = Some(interval_config.clone());
        } else {
            nwc_store.interval_config = None;
        }
    } else {
        nwc_store.budget_msat = None;
        nwc_store.interval_config = None;
    }

    let is_new_nwc_read_only = is_read_only_nwc(&nwc_store);

    update_nwc_store(&mut rpc, &label, nwc_store.clone()).await?;
    drop(rpc);

    if is_old_nwc_read_only != is_new_nwc_read_only {
        let wallet_keys = Keys::new(SecretKey::from_hex(&nwc_store.walletkey)?);
        let (method_capabilities, _) = build_capabilities(is_new_nwc_read_only, &plugin);
        let client = plugin
            .state()
            .handles
            .lock()
            .await
            .get(&label)
            .map(|ws| ws.client.clone());
        if let Some(client) = client {
            if let Err(e) =
                send_nwc_info_event(plugin.clone(), client, method_capabilities, wallet_keys).await
            {
                log::warn!("Failed sending updated info_event for {label}: {e}");
            }
        } else {
            log::warn!("No active client found for label {label} to update info_event");
        }
    }

    Ok(json!({"budget_updated":label}))
}

pub async fn nwc_list(
    plugin: Plugin<PluginState>,
    args: serde_json::Value,
) -> Result<serde_json::Value, anyhow::Error> {
    let mut rpc = plugin.state().rpc_lock.lock().await;

    let label = parse_list_args(args)?;

    let mut nwcs = Vec::new();

    if let Some(lbl) = label {
        let nwc_store = load_nwc_store(&mut rpc, &lbl).await?;
        nwcs.push(json!({lbl: format_nwc_list_entry(nwc_store)?}));
    } else {
        let all_stored_nwcs = rpc
            .call_typed(&ListdatastoreRequest {
                key: Some(vec![PLUGIN_NAME.to_owned()]),
            })
            .await?
            .datastore;

        for datastore in all_stored_nwcs {
            let Some(label) = datastore.key.last() else {
                log::warn!("Skipping datastore entry with empty key in nip47-list");
                continue;
            };
            let nwc_store = match load_nwc_store(&mut rpc, label).await {
                Ok(store) => store,
                Err(e) => {
                    log::warn!("Skipping corrupt NWC entry {label} in nip47-list: {e}");
                    continue;
                }
            };
            match format_nwc_list_entry(nwc_store) {
                Ok(entry) => nwcs.push(json!({label: entry})),
                Err(e) => {
                    log::warn!("Skipping malformed NWC entry {label} in nip47-list: {e}");
                }
            }
        }
    }
    Ok(serde_json::Value::Array(nwcs))
}

fn format_nwc_list_entry(mut nwc_store: NwcStore) -> Result<serde_json::Value, anyhow::Error> {
    nwc_store.budget_msat = get_budget_msat(&nwc_store);
    if let Some(conf) = nwc_store.interval_config.as_mut() {
        let now = Timestamp::now().as_secs();
        if now.saturating_sub(conf.last_reset) >= conf.interval_secs {
            conf.spend_since_last_reset = 0;
        }
    }
    let wallet_key = Keys::new(SecretKey::from_hex(&nwc_store.walletkey)?);
    let client_key = Keys::new(nwc_store.uri.secret.clone());
    let mut nwc_json = json!(nwc_store);
    nwc_json.as_object_mut().and_then(|n| {
        n.insert(
            "walletkey_public".to_owned(),
            json!(wallet_key.public_key()),
        );
        n.insert(
            "clientkey_public".to_owned(),
            json!(client_key.public_key()),
        )
    });
    Ok(nwc_json)
}

fn parse_full_args(
    args: serde_json::Value,
) -> Result<(String, Option<u64>, Option<u64>), anyhow::Error> {
    let (label, budget_msat, interval_secs) = match args {
        serde_json::Value::String(s) => return Ok((s, None, None)),
        serde_json::Value::Array(values) => {
            if values.len() > 3 {
                return Err(anyhow!("Too many arguments (expected at most 3)"));
            }
            let label = values
                .first()
                .ok_or_else(|| anyhow!("label missing"))?
                .as_str()
                .ok_or_else(|| anyhow!("label is not a string"))?
                .to_owned();
            let budget_msat = if let Some(b) = values.get(1) {
                Some(
                    b.as_u64()
                        .ok_or_else(|| anyhow!("budget_msat is not an integer"))?,
                )
            } else {
                None
            };
            let interval_secs = if let Some(t) = values.get(2) {
                Some(parse_time_period(
                    t.as_str()
                        .ok_or_else(|| anyhow!("interval is not a string"))?,
                )?)
            } else {
                None
            };
            (label, budget_msat, interval_secs)
        }
        serde_json::Value::Object(map) => {
            for key in map.keys() {
                if !matches!(key.as_str(), "label" | "budget_msat" | "interval") {
                    return Err(anyhow!("Unknown parameter: {key}"));
                }
            }
            let label = map
                .get("label")
                .ok_or_else(|| anyhow!("label missing"))?
                .as_str()
                .ok_or_else(|| anyhow!("label is not a string"))?
                .to_owned();
            let budget_msat = if let Some(b) = map.get("budget_msat") {
                Some(
                    b.as_u64()
                        .ok_or_else(|| anyhow!("budget_msat is not an integer"))?,
                )
            } else {
                None
            };
            let interval_secs = if let Some(t) = map.get("interval") {
                Some(parse_time_period(
                    t.as_str()
                        .ok_or_else(|| anyhow!("interval is not a string"))?,
                )?)
            } else {
                None
            };
            (label, budget_msat, interval_secs)
        }
        _ => return Err(anyhow!("Invalid argument type")),
    };

    if interval_secs.is_some() && budget_msat.is_none() {
        return Err(anyhow!("Must set `budget_msat` if you use `interval`"));
    }
    if interval_secs.is_some() && budget_msat.unwrap() == 0 {
        return Err(anyhow!(
            "`budget_msat` must be greater than 0 if you use `interval`"
        ));
    }
    Ok((label, budget_msat, interval_secs))
}

fn parse_revoke_args(args: serde_json::Value) -> Result<String, anyhow::Error> {
    match args {
        serde_json::Value::String(s) => Ok(s),
        serde_json::Value::Array(values) => {
            if values.len() > 1 {
                return Err(anyhow!("Too many arguments (expected 1)"));
            }
            let label = values
                .first()
                .ok_or_else(|| anyhow!("label missing"))?
                .as_str()
                .ok_or_else(|| anyhow!("label is not a string"))?
                .to_owned();
            Ok(label)
        }
        serde_json::Value::Object(map) => {
            for key in map.keys() {
                if key != "label" {
                    return Err(anyhow!("Unknown parameter: {key}"));
                }
            }
            let label = map
                .get("label")
                .ok_or_else(|| anyhow!("label missing"))?
                .as_str()
                .ok_or_else(|| anyhow!("label is not a string"))?
                .to_owned();
            Ok(label)
        }
        _ => Err(anyhow!("Invalid argument type")),
    }
}

fn parse_list_args(args: serde_json::Value) -> Result<Option<String>, anyhow::Error> {
    match args {
        serde_json::Value::String(s) => Ok(Some(s)),
        serde_json::Value::Array(values) => {
            if values.len() > 1 {
                return Err(anyhow!("Too many arguments (expected at most 1)"));
            }
            let label = if let Some(v) = values.first() {
                Some(
                    v.as_str()
                        .ok_or_else(|| anyhow!("label is not a string"))?
                        .to_owned(),
                )
            } else {
                None
            };

            Ok(label)
        }
        serde_json::Value::Object(map) => {
            for key in map.keys() {
                if key != "label" {
                    return Err(anyhow!("Unknown parameter: {key}"));
                }
            }
            let label = if let Some(v) = map.get("label") {
                Some(
                    v.as_str()
                        .ok_or_else(|| anyhow!("label is not a string"))?
                        .to_owned(),
                )
            } else {
                None
            };

            Ok(label)
        }
        _ => Err(anyhow!("Invalid argument type")),
    }
}

#[test]
fn test_parse_rpc_args() {
    assert_eq!(
        parse_full_args(json!(["mynwc", 1000, "1d"])).unwrap(),
        ("mynwc".to_owned(), Some(1000), Some(86_400))
    );
    assert_eq!(
        parse_full_args(json!({"label": "mynwc", "budget_msat": 500})).unwrap(),
        ("mynwc".to_owned(), Some(500), None)
    );
    assert!(parse_full_args(json!({"label": "mynwc", "budget": 500})).is_err());
    assert!(parse_full_args(json!(["mynwc", 1000, "1d", "extra"])).is_err());
    assert!(parse_revoke_args(json!({"label": "mynwc", "extra": true})).is_err());
    assert!(parse_revoke_args(json!(["mynwc", "extra"])).is_err());
    assert!(parse_list_args(json!({"unknown": "mynwc"})).is_err());
    assert!(parse_list_args(json!(["mynwc", "extra"])).is_err());
    assert_eq!(parse_list_args(json!({})).unwrap(), None);
}
