use std::{path::Path, str::FromStr, time::Duration};

use cln_plugin::Plugin;
use cln_rpc::{
    ClnRpc,
    model::requests::{DeldatastoreRequest, ListdatastoreRequest},
};
use nostr::types::Timestamp;

use crate::{
    PLUGIN_NAME,
    structs::{ID_MAX_AGE, ID_STORE, PluginState},
};

pub async fn cleanup_event_ids(plugin: Plugin<PluginState>) -> Result<(), anyhow::Error> {
    let mut rpc = ClnRpc::new(
        Path::new(&plugin.configuration().lightning_dir).join(&plugin.configuration().rpc_file),
    )
    .await?;

    loop {
        {
            let ids = rpc
                .call_typed(&ListdatastoreRequest {
                    key: Some(vec![format!("{}-{}", PLUGIN_NAME, ID_STORE)]),
                })
                .await?
                .datastore;

            let now = Timestamp::now();
            for id in ids {
                let Some(ts_str) = id.string else {
                    log::warn!(
                        "Skipping event id entry {:?} without string timestamp",
                        id.key
                    );
                    continue;
                };
                let timestamp = match Timestamp::from_str(&ts_str) {
                    Ok(ts) => ts,
                    Err(e) => {
                        log::warn!(
                            "Skipping malformed event id timestamp {:?} ({ts_str}): {e}",
                            id.key
                        );
                        continue;
                    }
                };
                if now.as_secs().saturating_sub(timestamp.as_secs()) > ID_MAX_AGE {
                    if let Err(e) = rpc
                        .call_typed(&DeldatastoreRequest {
                            generation: None,
                            key: id.key.clone(),
                        })
                        .await
                    {
                        log::warn!("Failed cleaning up event id {:?}: {e}", id.key);
                        continue;
                    }
                    log::debug!(
                        "Cleaned up event id: {}",
                        id.key.last().map_or("<empty>", String::as_str)
                    );
                }
            }
        }

        tokio::time::sleep(Duration::from_secs(120)).await;
    }
}
