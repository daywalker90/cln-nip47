use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
};

use anyhow::anyhow;
use cln_plugin::{ConfiguredPlugin, messages::Configuration};
use cln_rpc::{ClnRpc, model::requests::HelpRequest};
use nostr::types::{RelayUrl, url::Host};
use nostr_sdk::proxy::Proxy;

use crate::{
    OPT_RELAYS,
    nwc_keysend::XKEYSEND_COMMAND,
    nwc_pay::XPAY_COMMAND,
    structs::{PluginState, TimeUnit},
};

/// Build the relay proxy policy from lightningd's `proxy` and `always-use-proxy`
/// settings:
/// - `always-use-proxy=true`: route non-local relays through the proxy, while
///   bypassing loopback, private LAN, and VPN/CGNAT addresses plus `localhost`.
/// - `always-use-proxy=false` (or unset): route only `.onion` relays through the
///   proxy.
/// - no `proxy`: connect directly.
pub fn parse_relay_proxy(config: &Configuration) -> Result<Option<Proxy>, anyhow::Error> {
    let Some(info) = &config.proxy else {
        return Ok(None);
    };
    let ip: IpAddr = info.address.parse().map_err(|e| {
        anyhow!(
            "Unsupported proxy address `{}` (type `{}`): {e}",
            info.address,
            info.typ
        )
    })?;
    let port = u16::try_from(info.port)
        .ok()
        .filter(|&p| p != 0)
        .ok_or_else(|| anyhow!("Invalid proxy port `{}`", info.port))?;
    let addr = SocketAddr::new(ip, port);

    if config.always_use_proxy.unwrap_or(false) {
        log::info!("Connecting to non-local relays through proxy {addr}");
        Ok(Some(Proxy::custom(move |relay_url| {
            (!is_local_or_private_relay(relay_url)).then_some(addr)
        })))
    } else {
        log::info!("Connecting to .onion relays through proxy {addr}");
        Ok(Some(Proxy::onion(addr)))
    }
}

fn is_local_or_private_relay(relay_url: &RelayUrl) -> bool {
    match relay_url.host() {
        Some(Host::Ipv4(ip)) => is_local_or_private_ipv4(ip),
        Some(Host::Ipv6(ip)) => is_local_or_private_ipv6(ip),
        Some(Host::Domain(domain)) => domain
            .trim_end_matches('.')
            .eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

fn is_local_or_private_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    let is_shared = a == 100 && (b & 0b1100_0000) == 64;
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || is_shared
}

fn is_local_or_private_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(ipv4) = ip.to_ipv4_mapped() {
        return is_local_or_private_ipv4(ipv4);
    }
    ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
}

pub async fn read_startup_options(
    plugin: &ConfiguredPlugin<PluginState, tokio::io::Stdin, tokio::io::Stdout>,
    state: &PluginState,
) -> Result<(), anyhow::Error> {
    let proxy = parse_relay_proxy(&plugin.configuration())?;

    let relays_str = if plugin
        .option(&OPT_RELAYS)
        .unwrap()
        .is_none_or(|v| v.is_empty())
    {
        vec![
            "wss://nos.lol".to_owned(),
            "wss://relay.primal.net".to_owned(),
            "wss://relay.getalby.com/v1".to_owned(),
            "wss://relay.nostr.net".to_owned(),
            "wss://relay.snort.social".to_owned(),
        ]
    } else {
        plugin.option(&OPT_RELAYS).unwrap().unwrap()
    };

    let mut rpc = ClnRpc::new(
        Path::new(&plugin.configuration().lightning_dir).join(&plugin.configuration().rpc_file),
    )
    .await?;
    let help = rpc.call_typed(&HelpRequest { command: None }).await?;

    let mut config = state.config.lock();

    let mut available_commands = HashSet::new();
    for command in &help.help {
        if let Some(method) = command.command.split_ascii_whitespace().next() {
            available_commands.insert(method);
        }
    }

    log::debug!(
        "Found {} commands available: {}",
        available_commands.len(),
        available_commands
            .iter()
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
    );

    config.has_xkeysend = available_commands.contains(XKEYSEND_COMMAND);
    config.has_xpay = available_commands.contains(XPAY_COMMAND);
    config.proxy = proxy;
    log::debug!(
        "Using xpay:{} xkeysend:{}",
        config.has_xpay,
        config.has_xkeysend
    );
    for relay in relays_str {
        log::debug!("RELAY:{relay}");
        config.relays.push(RelayUrl::parse(&relay)?);
    }
    Ok(())
}

pub fn parse_time_period(input: &str) -> Result<u64, anyhow::Error> {
    let re = regex::Regex::new(r"^\s*(\d+)\s*([a-zA-Z]+)\s*$")?;
    if let Some(caps) = re.captures(input) {
        let value: u64 = caps[1].parse()?;
        if value == 0 {
            return Err(anyhow!("Interval must be greater than 0"));
        }
        let unit = &caps[2].to_lowercase();

        if let Ok(time_unit) = unit.parse() {
            match time_unit {
                TimeUnit::Second => Ok(value),
                TimeUnit::Minute => Ok(value.saturating_mul(60)),
                TimeUnit::Hour => Ok(value.saturating_mul(60 * 60)),
                TimeUnit::Day => Ok(value.saturating_mul(60 * 60 * 24)),
                TimeUnit::Week => Ok(value.saturating_mul(60 * 60 * 24 * 7)),
            }
        } else {
            Err(anyhow!("Unsupported time unit: {unit}"))
        }
    } else {
        Err(anyhow!("Invalid time format: {input}"))
    }
}

#[test]
fn test_parse_time_period() {
    assert_eq!(parse_time_period("5s").unwrap(), 5);
    assert_eq!(parse_time_period(" 10 sec ").unwrap(), 10);
    assert_eq!(parse_time_period("2m").unwrap(), 120);
    assert_eq!(parse_time_period("3hours").unwrap(), 10_800);
    assert_eq!(parse_time_period("1d").unwrap(), 86_400);
    assert_eq!(parse_time_period("2weeks").unwrap(), 1_209_600);

    assert!(parse_time_period("0s").is_err());
    assert!(parse_time_period("0d").is_err());
    assert!(parse_time_period("-5d").is_err());
    assert!(parse_time_period("1.5h").is_err());
    assert!(parse_time_period("1h30m").is_err());
    assert!(parse_time_period("foo5d").is_err());
    assert!(parse_time_period("5d bar").is_err());
    assert!(parse_time_period("5years").is_err());
}

#[cfg(test)]
mod proxy_tests {
    use std::collections::HashMap;

    use cln_plugin::messages::ProxyInfo;
    use nostr_sdk::client::Client;

    use super::*;

    fn test_config(proxy: Option<ProxyInfo>, always_use_proxy: Option<bool>) -> Configuration {
        let torv3_enabled = proxy.as_ref().map(|_| true);
        Configuration {
            lightning_dir: "/tmp".to_owned(),
            rpc_file: "lightning-rpc".to_owned(),
            startup: true,
            network: "regtest".to_owned(),
            feature_set: HashMap::new(),
            proxy,
            torv3_enabled,
            always_use_proxy,
        }
    }

    async fn resolve_proxy_for(proxy: &Proxy, url: &str) -> Option<SocketAddr> {
        let client = Client::builder().proxy(proxy.clone()).build();
        client.add_relay(url).await.unwrap();
        client.relay(url).await.unwrap().unwrap().proxy()
    }

    #[test]
    fn test_parse_relay_proxy_none() {
        let cfg = test_config(None, None);
        assert!(parse_relay_proxy(&cfg).unwrap().is_none());
    }

    #[test]
    fn test_parse_relay_proxy_onion_only() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let expected: SocketAddr = "127.0.0.1:9050".parse().unwrap();

        for always in [Some(false), None] {
            let cfg = test_config(
                Some(ProxyInfo {
                    typ: "ipv4".to_owned(),
                    address: "127.0.0.1".to_owned(),
                    port: 9050,
                }),
                always,
            );
            let proxy = parse_relay_proxy(&cfg).unwrap().unwrap();
            rt.block_on(async {
                assert_eq!(
                    resolve_proxy_for(
                        &proxy,
                        "ws://2jsnlhfnelig5acq6iacydmzdbdmg7xwunm4xl6qwbvzacw4lwrjmlyd.onion"
                    )
                    .await,
                    Some(expected)
                );
                assert_eq!(
                    resolve_proxy_for(&proxy, "wss://relay.primal.net").await,
                    None
                );
                assert_eq!(resolve_proxy_for(&proxy, "ws://127.0.0.1:8080").await, None);
            });
        }
    }

    #[test]
    fn test_parse_relay_proxy_always_with_local_bypass() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let expected: SocketAddr = "127.0.0.1:9050".parse().unwrap();
        let cfg = test_config(
            Some(ProxyInfo {
                typ: "ipv4".to_owned(),
                address: "127.0.0.1".to_owned(),
                port: 9050,
            }),
            Some(true),
        );
        let proxy = parse_relay_proxy(&cfg).unwrap().unwrap();

        let proxied_urls = [
            "wss://relay.primal.net",
            "ws://2jsnlhfnelig5acq6iacydmzdbdmg7xwunm4xl6qwbvzacw4lwrjmlyd.onion",
            "wss://1.1.1.1:443",
            "wss://[2606:4700:4700::1111]:443",
            "ws://100.63.255.255:8080",
            "ws://100.128.0.1:8080",
            "ws://172.15.0.1:8080",
            "ws://172.32.0.1:8080",
            "ws://[::ffff:8.8.8.8]:8080",
            "wss://localhost.example.com",
        ];
        let bypassed_urls = [
            "ws://127.0.0.1:8080",
            "ws://127.1.2.3:8080",
            "ws://[::1]:8080",
            "ws://localhost:8080",
            "ws://LOCALHOST.:8080",
            "ws://10.0.0.5:8080",
            "ws://172.16.0.1:8080",
            "ws://172.31.255.254:8080",
            "ws://192.168.1.50:8080",
            "ws://169.254.1.1:8080",
            "ws://100.64.0.1:8080",
            "ws://100.127.255.254:8080",
            "ws://[fc00::1]:8080",
            "ws://[fd7a:115c:a1e0::1]:8080",
            "ws://[fe80::1]:8080",
            "ws://[::ffff:127.0.0.1]:8080",
            "ws://[::ffff:192.168.1.1]:8080",
            "ws://[::ffff:100.64.0.1]:8080",
        ];

        rt.block_on(async {
            for url in proxied_urls {
                assert_eq!(
                    resolve_proxy_for(&proxy, url).await,
                    Some(expected),
                    "expected {url} to use proxy"
                );
            }
            for url in bypassed_urls {
                assert_eq!(
                    resolve_proxy_for(&proxy, url).await,
                    None,
                    "expected {url} to bypass proxy"
                );
            }
        });
    }

    #[test]
    fn test_parse_relay_proxy_ipv6() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let expected: SocketAddr = "[::1]:9050".parse().unwrap();
        let cfg = test_config(
            Some(ProxyInfo {
                typ: "ipv6".to_owned(),
                address: "::1".to_owned(),
                port: 9050,
            }),
            Some(true),
        );
        let proxy = parse_relay_proxy(&cfg).unwrap().unwrap();
        rt.block_on(async {
            assert_eq!(
                resolve_proxy_for(&proxy, "wss://relay.primal.net").await,
                Some(expected)
            );
            assert_eq!(resolve_proxy_for(&proxy, "ws://[::1]:8080").await, None);
        });
    }

    #[test]
    fn test_parse_relay_proxy_invalid() {
        for addr in ["tor.local", "", "127.0.0.1:9050"] {
            let cfg = test_config(
                Some(ProxyInfo {
                    typ: "dns".to_owned(),
                    address: addr.to_owned(),
                    port: 9050,
                }),
                Some(true),
            );
            assert!(
                parse_relay_proxy(&cfg).is_err(),
                "expected {addr:?} to fail"
            );
        }

        for port in [0, -1, 65_536] {
            let cfg = test_config(
                Some(ProxyInfo {
                    typ: "ipv4".to_owned(),
                    address: "127.0.0.1".to_owned(),
                    port,
                }),
                Some(true),
            );
            assert!(
                parse_relay_proxy(&cfg).is_err(),
                "expected port {port} to fail"
            );
        }
    }
}
