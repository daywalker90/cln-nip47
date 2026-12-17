use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::anyhow;
use cln_plugin::{Plugin, messages::Configuration};
use futures::StreamExt;
use nostr::{
    event::{Event, EventBuilder, EventId, FinalizeEventAsync, Kind, Tag},
    filter::Filter,
    key::{Keys, PublicKey, SecretKey},
    nips::{nip04, nip44, nip47},
    types::Timestamp,
};
use nostr_sdk::{
    client::{self, Client, ClientNotification},
    error::Error,
    proxy::Proxy,
    relay::RelayStatus,
};
use tokio::{sync::Semaphore, time};

use crate::{
    OPT_NOTIFICATIONS,
    nwc_balance::get_balance_response,
    nwc_hold::{
        cancel_hold_invoice_response,
        make_hold_invoice_response,
        settle_hold_invoice_response,
    },
    nwc_info::get_info_response,
    nwc_invoice::make_invoice_response,
    nwc_keysend::pay_keysend_response,
    nwc_lookups::{list_transactions_response, lookup_invoice_response},
    nwc_pay::pay_invoice_response,
    structs::{ID_MAX_AGE, NwcStore, PluginState, WalletService},
    util::{
        build_capabilities,
        build_notifications_vec,
        is_read_only_nwc,
        load_nwc_store,
        save_event_id,
    },
};

/// Relay connections follow lightningd's `proxy` and `always-use-proxy`:
/// every relay goes through the proxy when `always-use-proxy` is set,
/// otherwise only `.onion` relays do.
fn relay_proxy(config: &Configuration) -> Result<Option<Proxy>, Error> {
    let Some(info) = &config.proxy else {
        return Ok(None);
    };
    let ip: IpAddr = info
        .address
        .parse()
        .map_err(|e| Error::other(format!("Unsupported proxy address `{}`: {e}", info.address)))?;
    let port = u16::try_from(info.port)
        .map_err(|e| Error::other(format!("Invalid proxy port `{}`: {e}", info.port)))?;
    let addr = SocketAddr::new(ip, port);
    if config.always_use_proxy.unwrap_or(false) {
        log::info!("Connecting to all relays through proxy {addr}");
        Ok(Some(Proxy::all(addr)))
    } else {
        log::debug!("Connecting to .onion relays through proxy {addr}");
        Ok(Some(Proxy::onion(addr)))
    }
}

#[allow(clippy::too_many_lines)]
pub async fn run_nwc(
    plugin: Plugin<PluginState>,
    label: String,
    nwc_store: NwcStore,
) -> Result<(), Error> {
    let wallet_keys = Keys::new(SecretKey::from_hex(&nwc_store.walletkey)?);
    let client_keys = Keys::new(nwc_store.uri.secret.clone());

    let nostr_client = match relay_proxy(&plugin.configuration())? {
        Some(proxy) => Client::builder().proxy(proxy).build(),
        None => Client::new(),
    };

    log::debug!("relay_count:{}", nwc_store.uri.relays.len());

    for relay in &nwc_store.uri.relays {
        log::debug!("Adding relay: {relay}");
        nostr_client.add_relay(relay).await?;
    }

    if nwc_store.interval_config.is_some() {
        log::debug!("NWC {label} uses an interval budget");
    }

    let nostr_client_clone = nostr_client.clone();
    let plugin_clone = plugin.clone();
    let label_clone = label.clone();
    let client_keys_clone = client_keys.clone();
    let wallet_keys_clone = wallet_keys.clone();
    tokio::spawn(async move {
        loop {
            nostr_client_clone
                .connect()
                .and_wait(Duration::from_secs(30))
                .await;
            let relays = nostr_client_clone.relays().await;
            if relays.is_empty() {
                log::info!("No more relays left, we probably shut down. Exiting...");
                break;
            }
            let mut connected = false;
            for (url, relay) in relays {
                if relay.status() == RelayStatus::Connected {
                    connected = true;
                } else {
                    log::info!("Could not connect to {url}");
                }
            }
            if !connected {
                log::warn!("Could not connect to any relays!");
                time::sleep(Duration::from_secs(5)).await;
                continue;
            }

            let current_store = {
                let mut rpc = plugin_clone.state().rpc_lock.lock().await;
                load_nwc_store(&mut rpc, &label_clone).await
            };
            let current_store = match current_store {
                Ok(store) => store,
                Err(e) => {
                    if nostr_client_clone.is_shutdown() {
                        log::info!("NWC {label_clone} shut down. Exiting...");
                        break;
                    }
                    log::warn!("Could not load NWC store for {label_clone}: {e}");
                    nostr_client_clone.disconnect().await;
                    time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            let method_capabilities =
                build_capabilities(is_read_only_nwc(&current_store), &plugin_clone);

            if let Err(e) = send_nwc_info_event(
                plugin_clone.clone(),
                nostr_client_clone.clone(),
                method_capabilities,
                wallet_keys_clone.clone(),
            )
            .await
            {
                log::warn!("{e}");
                nostr_client_clone.disconnect().await;
                time::sleep(Duration::from_secs(5)).await;
                continue;
            }

            let filter = Filter::new()
                .kind(Kind::WalletConnectRequest)
                .author(client_keys_clone.public_key());

            let mut notifications = nostr_client_clone.notifications();

            match nostr_client_clone.subscribe(filter).await {
                Ok(o) => {
                    if o.success.is_empty() {
                        log::warn!("Could not subscribe to any relay!");
                        nostr_client_clone.disconnect().await;
                        time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                }
                Err(e) => {
                    log::warn!("Error subscribing to relays: {e}");
                    nostr_client_clone.disconnect().await;
                    time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            }

            const MAX_CONCURRENT_REQUESTS: usize = 16;
            let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS));

            while let Some(notification) = notifications.next().await {
                if !matches!(notification, ClientNotification::Event { .. }) {
                    continue;
                }
                let Ok(permit) = semaphore.clone().acquire_owned().await else {
                    break;
                };
                let client = nostr_client_clone.clone();
                let plugin = plugin_clone.clone();
                let label = label_clone.clone();
                let wallet_keys = wallet_keys_clone.clone();
                let client_pubkey = client_keys_clone.public_key();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Err(e) = nwc_request_handler(
                        notification,
                        &client,
                        &plugin,
                        &label,
                        &wallet_keys,
                        client_pubkey,
                    )
                    .await
                    {
                        log::warn!("NWC handler for `{label}` had an error: {e}");
                    }
                });
            }
        }
    });

    let mut locked_handles = plugin.state().handles.lock().await;
    let wallet_service = WalletService {
        client: nostr_client,
        client_pubkey: client_keys.public_key(),
        wallet_secret: wallet_keys,
    };
    locked_handles.insert(label.clone(), wallet_service);
    Ok(())
}

pub async fn send_nwc_info_event(
    plugin: Plugin<PluginState>,
    client: Client,
    capabilities: String,
    wallet_keys: Keys,
) -> Result<(), anyhow::Error> {
    let mut capabilities = capabilities;
    if plugin.option(&OPT_NOTIFICATIONS).unwrap() {
        capabilities.push_str(" notifications");
    }
    let mut info_event_builder = EventBuilder::new(Kind::WalletConnectInfo, capabilities)
        .tag(Tag::parse(vec!["encryption", "nip44_v2 nip04"]).unwrap());

    if plugin.option(&OPT_NOTIFICATIONS).unwrap() {
        let notification_capabilities = build_notifications_vec(&plugin).join(" ");
        info_event_builder = info_event_builder
            .tag(Tag::parse(vec!["notifications", &notification_capabilities]).unwrap());
    }

    let info_event = match info_event_builder.finalize_async(&wallet_keys).await {
        Ok(o) => o,
        Err(e) => {
            return Err(anyhow!("Could not sign info_event! {e}"));
        }
    };
    log::debug!("info_event:{info_event:?}");
    let send_result = match client.send_event(&info_event).await {
        Ok(o) => o,
        Err(e) => {
            return Err(anyhow!("Could not send info_event! {e}"));
        }
    };
    if send_result.success.is_empty() {
        return Err(anyhow!(
            "None of the relays received the info_event! {}",
            send_result
                .failed
                .into_values()
                .collect::<Vec<String>>()
                .join(", ")
        ));
    }
    Ok(())
}

pub async fn stop_nwc(plugin: Plugin<PluginState>, label: &String) {
    let mut locked_handles = plugin.state().handles.lock().await;
    if let Some(wallet_service) = locked_handles.remove(label) {
        wallet_service.client.shutdown().await;
    }
}

#[allow(clippy::too_many_lines)]
async fn nwc_request_handler(
    notification: ClientNotification,
    nostr_client: &client::Client,
    plugin: &Plugin<PluginState>,
    label: &str,
    wallet_keys: &Keys,
    client_pubkey: PublicKey,
) -> Result<(), anyhow::Error> {
    let (relay_url, subscription_id, event) = match notification {
        ClientNotification::Event {
            relay_url,
            subscription_id,
            event,
        } => (relay_url, subscription_id, event),
        ClientNotification::Message {
            relay_url: _,
            message: _,
        }
        | ClientNotification::Shutdown => return Ok(()),
    };

    log::trace!("relay_url:{relay_url} subscription_id:{subscription_id} {event:?}");

    if event.created_at.as_secs() < Timestamp::now().as_secs().saturating_sub(ID_MAX_AGE) {
        log::debug!("Ignoring historical event {}", event.id);
        return Ok(());
    }

    {
        let mut rpc = plugin.state().rpc_lock.lock().await;
        if !save_event_id(&mut rpc, event.id.to_hex(), event.created_at).await? {
            return Ok(());
        }
    }

    let mut use_nip44 = check_nip44_support(&event);

    let responses =
        match decrypt_request(&event.content, wallet_keys, &client_pubkey, &mut use_nip44)? {
            DecryptedRequest::UnknownMethod(method) => vec![(
                nip47::Response {
                    result_type: nip47::Method::Unknown(method.clone()),
                    error: Some(nip47::NIP47Error {
                        code: nip47::ErrorCode::NotImplemented,
                        message: format!("Method `{method}` is not implemented"),
                    }),
                    result: None,
                },
                None,
            )],
            DecryptedRequest::Valid(request) => {
                if event
                    .tags
                    .expiration()
                    .is_some_and(|exp| exp < Timestamp::now())
                {
                    vec![(
                        nip47::Response {
                            result_type: request.method,
                            error: Some(nip47::NIP47Error {
                                code: nip47::ErrorCode::Other,
                                message: "Event expired".to_owned(),
                            }),
                            result: None,
                        },
                        None,
                    )]
                } else {
                    match request.params {
                        nip47::RequestParams::PayInvoice(pay_invoice_request) => {
                            pay_invoice_response(plugin.clone(), pay_invoice_request, label).await
                        }
                        nip47::RequestParams::PayKeysend(pay_keysend_request) => {
                            pay_keysend_response(plugin.clone(), pay_keysend_request, label).await
                        }
                        nip47::RequestParams::MakeInvoice(make_invoice_request) => {
                            make_invoice_response(plugin.clone(), make_invoice_request).await
                        }
                        nip47::RequestParams::LookupInvoice(lookup_invoice_request) => {
                            lookup_invoice_response(plugin.clone(), lookup_invoice_request).await
                        }
                        nip47::RequestParams::ListTransactions(list_transactions_request) => {
                            list_transactions_response(plugin.clone(), list_transactions_request)
                                .await
                        }
                        nip47::RequestParams::GetBalance => {
                            get_balance_response(plugin.clone(), label).await
                        }
                        nip47::RequestParams::GetInfo => {
                            get_info_response(plugin.clone(), label).await
                        }
                        nip47::RequestParams::MakeHoldInvoice(make_hold_invoice_request) => {
                            make_hold_invoice_response(plugin.clone(), make_hold_invoice_request)
                                .await
                        }
                        nip47::RequestParams::CancelHoldInvoice(cancel_hold_invoice_request) => {
                            cancel_hold_invoice_response(
                                plugin.clone(),
                                cancel_hold_invoice_request,
                            )
                            .await
                        }
                        nip47::RequestParams::SettleHoldInvoice(settle_hold_invoice_request) => {
                            settle_hold_invoice_response(
                                plugin.clone(),
                                settle_hold_invoice_request,
                            )
                            .await
                        }
                    }
                }
            }
        };

    for (response, id) in responses {
        let content =
            match encrypt_response_content(&response, wallet_keys, &client_pubkey, use_nip44) {
                Ok(o) => o,
                Err(e) => {
                    log::warn!("{e}");
                    continue;
                }
            };

        let response_event =
            match build_response_event(event.id, content, wallet_keys, client_pubkey, id).await {
                Ok(o) => o,
                Err(e) => {
                    log::warn!("Error signing response event! {e}");
                    continue;
                }
            };

        let send_result = match nostr_client.send_event(&response_event).await {
            Ok(o) => o,
            Err(e) => {
                log::warn!("Error sending response event! {e}");
                continue;
            }
        };
        if send_result.success.is_empty() {
            log::warn!(
                "None of the relays accepted our nwc response: {}",
                send_result
                    .failed
                    .into_values()
                    .collect::<Vec<String>>()
                    .join(", ")
            );
            continue;
        }
        for success in send_result.success {
            log::trace!("Sent to {}", success.0);
        }
        for failure in send_result.failed {
            log::trace!("Failed to send to {}: {}", failure.0, failure.1);
        }
        log::trace!("SENT RESPONSE {response_event:?}");
    }

    Ok(())
}

fn check_nip44_support(event: &Event) -> bool {
    for tag in event.tags.iter() {
        if tag.kind() == "encryption" {
            if let Some(enc_tag_content) = tag.content() {
                if enc_tag_content.contains("nip44_v2") {
                    return true;
                }
            }
        }
    }
    false
}

enum DecryptedRequest {
    Valid(nip47::Request),
    UnknownMethod(String),
}

fn decrypt_request(
    event_content: &str,
    wallet_keys: &Keys,
    client_pubkey: &PublicKey,
    use_nip44: &mut bool,
) -> Result<DecryptedRequest, anyhow::Error> {
    let content = if *use_nip44 {
        match nip44::decrypt(wallet_keys.secret_key(), client_pubkey, event_content) {
            Ok(o) => o,
            Err(e) => {
                log::debug!("Could not decrypt using NIP-44:{e}. Trying NIP-04");
                match nip04::decrypt(wallet_keys.secret_key(), client_pubkey, event_content) {
                    Ok(o) => {
                        *use_nip44 = false;
                        o
                    }
                    Err(e) => {
                        log::warn!("Could not decrypt using NIP-04 or NIP-44:{e}");
                        return Err(e.into());
                    }
                }
            }
        }
    } else {
        match nip04::decrypt(wallet_keys.secret_key(), client_pubkey, event_content) {
            Ok(o) => o,
            Err(e) => {
                log::debug!("Could not decrypt using NIP-04:{e}. Trying NIP-44");
                match nip44::decrypt(wallet_keys.secret_key(), client_pubkey, event_content) {
                    Ok(o) => {
                        *use_nip44 = true;
                        o
                    }
                    Err(e) => {
                        log::warn!("Could not decrypt using NIP-04 or NIP-44:{e}");
                        return Err(e.into());
                    }
                }
            }
        }
    };
    log::trace!("Decrypted (nip44_v2:{use_nip44}):{content}");
    match serde_json::from_str::<nip47::Request>(&content) {
        Ok(o) => Ok(DecryptedRequest::Valid(o)),
        Err(e) => {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(method_str) = val.get("method").and_then(|m| m.as_str()) {
                    if let Ok(nip47::Method::Unknown(unknown)) = method_str.parse::<nip47::Method>()
                    {
                        return Ok(DecryptedRequest::UnknownMethod(unknown));
                    }
                }
            }
            log::warn!("Error parsing nip47::Request! {e}");
            Err(e.into())
        }
    }
}

fn encrypt_response_content(
    response: &nip47::Response,
    wallet_keys: &Keys,
    client_pubkey: &PublicKey,
    use_nip44: bool,
) -> Result<String, anyhow::Error> {
    let response_str = match serde_json::to_string(&response) {
        Ok(o) => o,
        Err(e) => {
            return Err(anyhow!("Error serializing response! {e}"));
        }
    };
    log::trace!("RESPONSE:{response_str}");
    if use_nip44 {
        match nip44::encrypt(
            wallet_keys.secret_key(),
            client_pubkey,
            response_str,
            nip44::Version::V2,
        ) {
            Ok(o) => Ok(o),
            Err(e) => Err(anyhow!("Error encrypting response with nip44! {e}")),
        }
    } else {
        match nip04::encrypt(wallet_keys.secret_key(), client_pubkey, response_str) {
            Ok(o) => Ok(o),
            Err(e) => Err(anyhow!("Error encrypting response with nip04! {e}")),
        }
    }
}

async fn build_response_event(
    event_id: EventId,
    content: String,
    wallet_keys: &Keys,
    client_pubkey: PublicKey,
    id: Option<String>,
) -> Result<Event, anyhow::Error> {
    let mut response_builder = EventBuilder::new(Kind::WalletConnectResponse, content)
        .tag(Tag::event(event_id))
        .tag(Tag::public_key(client_pubkey));
    if let Some(i) = id {
        response_builder = response_builder.tag(Tag::identifier(i));
    }
    match response_builder.finalize_async(wallet_keys).await {
        Ok(o) => Ok(o),
        Err(e) => Err(e.into()),
    }
}
