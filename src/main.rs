use std::{
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use anyhow::anyhow;
use cln_plugin::{
    Builder,
    Plugin,
    options::{ConfigOption, DefaultBooleanConfigOption, StringArrayConfigOption},
};
use cln_rpc::{
    ClnRpc,
    Notification,
    model::{
        requests::{DecodeRequest, ListconfigsRequest, ListdatastoreRequest},
        responses::DecodeType,
    },
};
use nostr::{nips::nip47, types::Timestamp};
use nwc::run_nwc;
use nwc_notifications::{payment_received_handler, payment_sent_handler};
use parse::read_startup_options;
use rpc::{nwc_budget, nwc_create, nwc_list, nwc_revoke};
use structs::PluginState;
use tokio::time;
use tonic::transport::{Certificate, ClientTlsConfig, Endpoint, Identity};
use util::{load_nwc_store, update_nwc_store};

use crate::{
    hold::{InvoiceState, ListRequest, hold_client::HoldClient},
    nwc_notifications::holdinvoice_accepted_handler,
};

mod nwc;
mod nwc_balance;
mod nwc_hold;
mod nwc_info;
mod nwc_invoice;
mod nwc_keysend;
mod nwc_lookups;
mod nwc_notifications;
mod nwc_pay;
mod parse;
mod rpc;
mod structs;
mod tasks;
mod util;

pub const STARTUP_DELAY: u64 = 1;
pub mod hold {
    tonic::include_proto!("hold");
}

const OPT_RELAYS: StringArrayConfigOption = ConfigOption::new_str_arr_no_default(
    "nip47-relays",
    "Set a Nostr relay for new NWCs. Repeat this option to add multiple relays.",
);
const OPT_NOTIFICATIONS: DefaultBooleanConfigOption = ConfigOption::new_bool_with_default(
    "nip47-notifications",
    true,
    "Enable or disable NIP-47 notifications. Default is `true`.",
);
pub const PLUGIN_NAME: &str = "cln-nip47";
pub const WALLET_READ_OR_RECEIVE_METHODS: [nip47::Method; 5] = [
    nip47::Method::MakeInvoice,
    nip47::Method::LookupInvoice,
    nip47::Method::ListTransactions,
    nip47::Method::GetBalance,
    nip47::Method::GetInfo,
];
pub const WALLET_PAY_METHODS: [nip47::Method; 2] =
    [nip47::Method::PayInvoice, nip47::Method::PayKeysend];
pub const WALLET_HOLD_METHODS: [nip47::Method; 3] = [
    nip47::Method::MakeHoldInvoice,
    nip47::Method::CancelHoldInvoice,
    nip47::Method::SettleHoldInvoice,
];
pub const WALLET_NOTIFICATIONS: [nip47::NotificationType; 2] = [
    nip47::NotificationType::PaymentReceived,
    nip47::NotificationType::PaymentSent,
];
pub const WALLET_HOLD_NOTIFICATIONS: [nip47::NotificationType; 1] =
    [nip47::NotificationType::HoldInvoiceAccepted];

#[tokio::main]
async fn main() -> Result<(), anyhow::Error> {
    unsafe {
        std::env::set_var(
            "CLN_PLUGIN_LOG",
            "cln_plugin=info,cln_rpc=info,cln_nip47=trace,info",
        );
    };
    log_panics::init();

    let state;

    let confplugin = match Builder::new(tokio::io::stdin(), tokio::io::stdout())
        .option(OPT_RELAYS)
        .option(OPT_NOTIFICATIONS)
        .rpcmethod("nip47-create", "Create a new NWC connection", nwc_create)
        .rpcmethod("nip47-revoke", "Revoke an NWC connection", nwc_revoke)
        .rpcmethod(
            "nip47-budget",
            "Set or remove the budget for an NWC connection",
            nwc_budget,
        )
        .rpcmethod("nip47-list", "List NWC connections", nwc_list)
        .subscribe("shutdown", shutdown_handler)
        .subscribe("invoice_payment", payment_received_handler)
        .subscribe("sendpay_success", payment_sent_handler)
        .dynamic()
        .configure()
        .await?
    {
        Some(plugin) => {
            let rpc_file = Path::new(&plugin.configuration().lightning_dir)
                .join(plugin.configuration().rpc_file);
            state = match PluginState::new(rpc_file).await {
                Ok(state) => state,
                Err(e) => {
                    return plugin
                        .disable(format!("Error connecting to cln rpc: {e}").as_str())
                        .await;
                }
            };
            match read_startup_options(&plugin, &state).await {
                Ok(()) => &(),
                Err(e) => return plugin.disable(format!("{e}").as_str()).await,
            };
            log::debug!("read startup options done");
            plugin
        }
        None => return Err(anyhow!("Error configuring cln-nip47!")),
    };
    let plugin = confplugin.start(state).await?;

    let hold_supported = match check_hold_support(plugin.clone()).await {
        Ok(()) => {
            log::info!("Hold support activated");
            true
        }
        Err(e) => {
            log::info!("Hold support not activated: {e}");
            false
        }
    };

    {
        let mut rpc = plugin.state().rpc_lock.lock().await;

        // Make sure incase of rapid nip47-create and plugin restarts info_events
        // have a different timestamp and therefore ID so relays don't disconnect us
        time::sleep(Duration::from_secs(STARTUP_DELAY)).await;

        match load_nwcs(plugin.clone(), &mut rpc).await {
            Ok(()) => log::info!("All NWC's loaded"),
            Err(e) => {
                log::warn!("{e}");
                let _ = plugin.shutdown();
                let _ = plugin.join().await;
                return Err(e);
            }
        }
    }

    if hold_supported {
        log::info!("Loading pending hold invoices...");
        if let Err(e) = load_pending_hold_invoices(plugin.clone()).await {
            log::error!("Error loading pending hold invoices: {e}");
        }
    }

    let plugin_clone_cleanup = plugin.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = tasks::cleanup_event_ids(plugin_clone_cleanup.clone()).await {
                log::warn!("Error in cleanup_event_ids thread: {e}");
            }
            time::sleep(Duration::from_secs(10)).await;
        }
    });

    plugin.join().await
}

async fn shutdown_handler(
    plugin: Plugin<PluginState>,
    args: serde_json::Value,
) -> Result<(), anyhow::Error> {
    let notif: Notification = serde_json::from_value(args)?;
    if !matches!(notif, Notification::Shutdown(_)) {
        return Err(anyhow!("Wrong notification type, expected shutdown"));
    }
    let mut locked_handles = plugin.state().handles.lock().await;
    for (_x, wallet_service) in locked_handles.drain() {
        wallet_service.client.shutdown().await;
    }
    std::process::exit(0)
}

async fn load_nwcs(plugin: Plugin<PluginState>, rpc: &mut ClnRpc) -> Result<(), anyhow::Error> {
    let labels = rpc
        .call_typed(&ListdatastoreRequest {
            key: Some(vec![PLUGIN_NAME.to_owned()]),
        })
        .await?;
    for datastore in labels.datastore {
        let Some(label) = datastore.key.last() else {
            log::warn!("Skipping datastore entry with empty key");
            continue;
        };
        let mut nwc_store = match load_nwc_store(rpc, label).await {
            Ok(store) => store,
            Err(e) => {
                log::error!("Failed loading NWC {label}: {e}");
                continue;
            }
        };

        // check NWC's created with cln-nip47 <= v0.1.3 for intervals with 0 reset budget
        if let Some(interval_conf) = &nwc_store.interval_config {
            if interval_conf.reset_budget_msat == 0 {
                nwc_store.interval_config = None;
                nwc_store.budget_msat = Some(0);
                if let Err(e) = update_nwc_store(rpc, label, nwc_store.clone()).await {
                    log::error!("Failed migrating NWC {label}: {e}");
                    continue;
                }
            }
        }

        // We don't keep track of inflight payments succeeding
        // while the plugin is dynamically restarted
        if nwc_store.reserved_msat != 0 {
            log::warn!(
                "Releasing {} msat leftover budget reservation for {label}",
                nwc_store.reserved_msat
            );
            nwc_store.reserved_msat = 0;
            if let Err(e) = update_nwc_store(rpc, label, nwc_store.clone()).await {
                log::error!("Failed releasing reservation for NWC {label}: {e}");
                continue;
            }
        }

        if let Err(e) = run_nwc(plugin.clone(), label.clone(), nwc_store).await {
            log::error!("Failed starting NWC {label}: {e}");
        }
    }
    Ok(())
}

async fn load_pending_hold_invoices(plugin: Plugin<PluginState>) -> Result<(), anyhow::Error> {
    if !plugin.option(&OPT_NOTIFICATIONS).unwrap() {
        return Ok(());
    }

    let mut hold_client = plugin.state().hold_client.lock().clone().unwrap();
    let invoices_request = ListRequest { constraint: None };
    let invoices = hold_client
        .list(invoices_request)
        .await?
        .into_inner()
        .invoices;

    let now = Timestamp::now().as_secs();
    let mut rpc = plugin.state().rpc_lock.lock().await;

    for invoice in invoices {
        if invoice.state() == InvoiceState::Accepted || invoice.state() == InvoiceState::Unpaid {
            let payment_hash_str = hex::encode(&invoice.payment_hash);
            // Bound the accepted handler by the invoice's expiry. The hold
            // plugin has no expired state, so without this it would wait
            // forever on an invoice that expires while Unpaid.
            let invoice_decoded = match rpc
                .call_typed(&DecodeRequest {
                    string: invoice.invoice.clone(),
                })
                .await
            {
                Ok(decoded) => decoded,
                Err(e) => {
                    log::warn!("Skipping hold invoice {payment_hash_str}: decode RPC error: {e}");
                    continue;
                }
            };

            if !invoice_decoded.valid {
                log::warn!("Skipping hold invoice {payment_hash_str}, could not decode it");
                continue;
            }

            let (created_at, expiry) = match invoice_decoded.item_type {
                DecodeType::BOLT12_INVOICE => (
                    invoice_decoded.invoice_created_at,
                    invoice_decoded
                        .invoice_relative_expiry
                        .map(u64::from)
                        .or(Some(7200)),
                ),
                DecodeType::BOLT11_INVOICE => (invoice_decoded.created_at, invoice_decoded.expiry),
                other => {
                    log::warn!(
                        "Skipping hold invoice {payment_hash_str}: unsupported decoded type {other:?}"
                    );
                    continue;
                }
            };

            let (Some(created_at), Some(expiry)) = (created_at, expiry) else {
                log::warn!(
                    "Skipping hold invoice {payment_hash_str}: missing creation time or expiry"
                );
                continue;
            };
            let expires_at = created_at.saturating_add(expiry);

            if invoice.state() == InvoiceState::Unpaid && expires_at <= now {
                log::debug!("Skipping already expired unpaid hold invoice {payment_hash_str}");
                continue;
            }

            log::debug!("Starting holdinvoice accepted handler for {payment_hash_str}");
            let plugin_clone = plugin.clone();
            let payment_hash = invoice.payment_hash;
            tokio::spawn(async move {
                if let Err(e) =
                    holdinvoice_accepted_handler(plugin_clone, payment_hash, expires_at).await
                {
                    log::warn!("Error in holdinvoice_accepted_handler for {payment_hash_str}: {e}");
                }
            });
        }
    }

    Ok(())
}

async fn check_hold_support(plugin: Plugin<PluginState>) -> Result<(), anyhow::Error> {
    let (hold_grpc_host_response, hold_grpc_port_response) = {
        let mut rpc = plugin.state().rpc_lock.lock().await;
        let host: serde_json::Value = rpc
            .call_raw(
                "listconfigs",
                &ListconfigsRequest {
                    config: Some("hold-grpc-host".to_owned()),
                },
            )
            .await?;
        let port: serde_json::Value = rpc
            .call_raw(
                "listconfigs",
                &ListconfigsRequest {
                    config: Some("hold-grpc-port".to_owned()),
                },
            )
            .await?;
        (host, port)
    };

    let Some(hold_grpc_host_configs) = hold_grpc_host_response.get("configs") else {
        return Err(anyhow!("Unsupported listconfigs response!"));
    };
    let Some(hold_grpc_host_config) = hold_grpc_host_configs.get("hold-grpc-host") else {
        return Err(anyhow!("hold-grpc-host config not found"));
    };
    let Some(hold_grpc_host_value) = hold_grpc_host_config.get("value_str") else {
        return Err(anyhow!("hold-grpc-host config not a string"));
    };
    let Some(hold_grpc_host) = hold_grpc_host_value.as_str() else {
        return Err(anyhow!("hold-grpc-host config not convertible to string"));
    };

    let Some(hold_grpc_port_configs) = hold_grpc_port_response.get("configs") else {
        return Err(anyhow!("Unsupported listconfigs response!"));
    };
    let Some(hold_grpc_port_config) = hold_grpc_port_configs.get("hold-grpc-port") else {
        return Err(anyhow!("hold-grpc-port config not found"));
    };
    let Some(hold_grpc_port_value) = hold_grpc_port_config.get("value_int") else {
        return Err(anyhow!("hold-grpc-port config not a number"));
    };
    let hold_grpc_port = if let Some(hgh) = hold_grpc_port_value.as_u64() {
        u16::try_from(hgh)?
    } else {
        return Err(anyhow!("hold-grpc-port config not convertible to integer"));
    };

    let cert_dir = PathBuf::from_str(&plugin.configuration().lightning_dir)?.join("hold");

    log::debug!(
        "Searching {} for hold plugin certs",
        cert_dir.to_str().unwrap()
    );

    let cert_max_retries = 10;
    let mut cert_retries = 0;
    while cert_retries < cert_max_retries && !do_certificates_exist(&cert_dir) {
        log::debug!("Hold certificates incomplete. Waiting...");
        time::sleep(Duration::from_millis(500)).await;
        cert_retries += 1;
    }

    let ca_cert = tokio::fs::read(cert_dir.join("ca.pem")).await?;
    let client_cert = tokio::fs::read(cert_dir.join("client.pem")).await?;
    let client_key = tokio::fs::read(cert_dir.join("client-key.pem")).await?;

    let identity = Identity::from_pem(client_cert, client_key);

    let ca = Certificate::from_pem(ca_cert);

    let tls_config = ClientTlsConfig::new()
        .ca_certificate(ca)
        .identity(identity)
        .domain_name("hold");

    let endpoint_uri = if hold_grpc_host.contains(':') && !hold_grpc_host.starts_with('[') {
        format!("https://[{hold_grpc_host}]:{hold_grpc_port}")
    } else {
        format!("https://{hold_grpc_host}:{hold_grpc_port}")
    };
    let endpoint = Endpoint::from_shared(endpoint_uri)?
        .tls_config(tls_config)?
        .keep_alive_while_idle(true)
        .connect_timeout(Duration::from_secs(5));

    let chan_max_retries = 20;
    let mut chan_retries = 0;

    let channel = loop {
        match endpoint.connect().await {
            Ok(channel) => break channel,
            Err(e) if chan_retries < chan_max_retries => {
                chan_retries += 1;

                log::debug!(
                    "Hold gRPC server not ready, retrying ({chan_retries}/{chan_max_retries}): {e}"
                );

                time::sleep(Duration::from_millis(500)).await;
            }
            Err(e) => {
                return Err(anyhow!("Hold gRPC server did not become ready: {e}"));
            }
        }
    };

    *plugin.state().hold_client.lock() = Some(HoldClient::new(channel));

    Ok(())
}

fn do_certificates_exist(cert_dir: &Path) -> bool {
    let required_files = ["client.pem", "client-key.pem", "ca.pem"];

    required_files.iter().all(|file| {
        let path = cert_dir.join(file);
        path.exists() && path.metadata().is_ok_and(|m| m.len() > 0)
    })
}
