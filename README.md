<table border="0">
  <tr>
    <td>
      <a href="https://github.com/daywalker90/cln-nip47/actions/workflows/latest_v26.06.yml">
        <img src="https://github.com/daywalker90/cln-nip47/actions/workflows/latest_v26.06.yml/badge.svg?branch=master">
      </a>
    </td>
    <td>
      <a href="https://github.com/daywalker90/cln-nip47/actions/workflows/master_v26.06.yml">
        <img src="https://github.com/daywalker90/cln-nip47/actions/workflows/master_v26.06.yml/badge.svg?branch=master">
      </a>
    </td>
  </tr>
  <tr>
    <td>
      <a href="https://github.com/daywalker90/cln-nip47/actions/workflows/latest_v26.12.yml">
        <img src="https://github.com/daywalker90/cln-nip47/actions/workflows/latest_v26.12.yml/badge.svg?branch=master">
      </a>
    </td>
    <td>
      <a href="https://github.com/daywalker90/cln-nip47/actions/workflows/master_v26.12.yml">
        <img src="https://github.com/daywalker90/cln-nip47/actions/workflows/master_v26.12.yml/badge.svg?branch=master">
      </a>
    </td>
  </tr>
</table>


# cln-nip47
This Core Lightning (CLN) plugin connects wallets with Nostr Wallet Connect (NWC) as defined in [NIP-47](https://github.com/nostr-protocol/nips/blob/master/47.md). Use this plugin only for a single user. Every NWC receives all notifications. The `list_transactions` and `lookup_invoice` methods show all transactions on the node.

* [Installation](#installation)
* [Building](#building)
* [Documentation](#documentation)

# Installation
For general steps to install a CLN plugin, see the plugins [README.md](https://github.com/lightningd/plugins/blob/master/README.md#Installation).

Download release binaries from the [release](https://github.com/daywalker90/cln-nip47/releases) page for these platforms:
* x86_64-linux
* armv7-linux (Raspberry Pi 32-bit)
* aarch64-linux (Raspberry Pi 64-bit)
* universal-apple-darwin (macOS)

To check your architecture, run `uname -m`.

# Building
You can build the plugin from source instead of using release binaries.
First, clone the repository:

```
git clone https://github.com/daywalker90/cln-nip47.git
```

Install a recent version of Rust. We recommend [rustup](https://rustup.rs/). Then run this command in the `cln-nip47` directory:

```
cargo build --release
```

This creates the binary at `target/release/cln-nip47`.

Note: Release builds use the `optimized` profile.

# Documentation

## Receive-only NWC
To create a receive-only NWC, run `nip47-create` or `nip47-budget` and set `budget_msat` to `0`. A receive-only NWC announces itself without pay methods. Do not set an `interval` when `budget_msat` is `0`.

## Relays
We strongly recommend that you use your own private relay. Public relays can limit event size or the number of public keys per IP address. Some public relays also require unsupported features such as proof of work or payment.

Each NWC uses a separate public key. The `list_transactions` method can return large responses. If you use public relays and do not need NIP-47 notifications, set `nip47-notifications=false`. This sends fewer events to the relay and lowers the risk of rate limits.

For a private relay, you can use [nostr-rs-relay](https://github.com/scsibug/nostr-rs-relay). Set `pubkey_whitelist` to both `clientkey_public` and `walletkey_public`. Both `nip47-create` and `nip47-list` return these keys.

### Proxy
Relay connections follow `lightningd`'s `proxy` and `always-use-proxy` settings:
* If `proxy` is set and `always-use-proxy` is `true`, the plugin routes non-local relays through the proxy. Relays on loopback (`localhost`, `127.0.0.0/8`, `::1`), private LAN (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `fc00::/7`, `fe80::/10`), or VPN/CGNAT (`100.64.0.0/10`) addresses connect directly.
* If `proxy` is set and `always-use-proxy` is `false`, the plugin routes only `.onion` relays through the proxy.
* If `proxy` is not set, all relays connect directly.

## Options
* `nip47-relays`: Set a relay for new NWCs. Repeat this option to add multiple relays. Each NWC saves the current `nip47-relays` when you create it. Later changes to `nip47-relays` do not affect existing NWCs. If you do not set this option, the plugin uses these default relays:
  * `wss://nos.lol`
  * `wss://relay.primal.net`
  * `wss://relay.getalby.com/v1`
  * `wss://relay.nostr.net`
  * `wss://relay.snort.social`
* `nip47-notifications`: Enable or disable NIP-47 notifications. Default is `true`.

## Methods
* **nip47-create** *label* [*budget_msat*] [*interval*]
     * Create a new NWC string (`uri`) with the configured relays. For example, `nip47-create mynwc 15000 1d` sets a daily budget of 15 satoshis. This lets you pay up to 10 satoshis per day and leaves 5 satoshis for the minimum fee reserve.
     * ***label***: A label that identifies this NWC.
     * ***budget_msat***: Optional. Set the maximum amount in msat that this NWC can spend. Your wallet shows this budget as your balance. Each payment reserves `max(5000 msat, 1% of amount)` for fees. Your budget must cover both the payment amount and this fee reserve. When the payment settles, the plugin deducts only the actual amount and fees. If you do **not** set `budget_msat`, this NWC can spend your **entire** node balance. In that case, your wallet shows your full node balance. Set `budget_msat` to `0` to disable all payments for this NWC.
     * ***interval***: Optional. Set how often the plugin resets the budget **to** `budget_msat`, for example `5seconds` or `4weeks`. Supported time units:
          * seconds: "second", "seconds", "sec", "secs", "s"
          * minutes: "minute", "minutes", "min", "mins", "m"
          * hours: "hour", "hours", "h"
          * days: "day", "days", "d"
          * weeks: "week", "weeks", "w"

* **nip47-revoke** *label*
     * Revoke the NWC with `label` and remove all data for it.
     * ***label***: The label of the NWC to revoke.

* **nip47-budget** *label* [*budget_msat*] [*interval*]
     * Add, update, or remove the budget for an existing NWC. For example, `nip47-budget mynwc 15000 1d` sets a daily budget of 15 satoshis. This lets you pay up to 10 satoshis per day and leaves 5 satoshis for the minimum fee reserve.
     * ***label***: The label that identifies this NWC.
     * ***budget_msat***: Optional. Set the maximum amount in msat that this NWC can spend. Your wallet shows this budget as your balance. See `nip47-create` for details about the fee reserve. If you do **not** set `budget_msat`, this NWC can spend your **entire** node balance. In that case, your wallet shows your full node balance. Set `budget_msat` to `0` to disable all payments for this NWC.
     * ***interval***: Optional. Set how often the plugin resets the budget **to** `budget_msat`, for example `5seconds` or `4weeks`. See `nip47-create` for supported time units.

* **nip47-list** [*label*]
     * List all NWC configurations, or only the NWC with `label`.
     * ***label***: Optional. The label of the NWC to list.

## Holdinvoice support
Methods and notifications for hold invoices require [hold](https://github.com/BoltzExchange/hold) v0.3.2 or later with gRPC enabled. The `hold` plugin enables gRPC by default. Make sure the gRPC port is free.

## Supported NWC methods
* `pay_invoice`
* `pay_keysend` (does not accept `preimage`, because CLN always generates the preimage)
* `make_invoice` (requires `description` when you set `description_hash`, because the CLN `invoice` RPC requires it)
* `lookup_invoice`
* `list_transactions` (returns at most 500 transactions per source and ~63 KiB per response)
* `get_balance`
* `get_info` (does not return `block_hash`)
* `make_hold_invoice` (requires [Holdinvoice support](#holdinvoice-support))
* `cancel_hold_invoice` (requires [Holdinvoice support](#holdinvoice-support))
* `settle_hold_invoice` (requires [Holdinvoice support](#holdinvoice-support))

## Supported NWC notifications
* `payment_received`
* `payment_sent`
* `hold_invoice_accepted` (requires [Holdinvoice support](#holdinvoice-support))

## Supported content encryption
* [NIP-04](https://github.com/nostr-protocol/nips/blob/master/04.md)
* [NIP-44v2](https://github.com/nostr-protocol/nips/blob/master/44.md)
