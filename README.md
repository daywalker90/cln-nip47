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
</table>


# cln-nip47
A core lightning plugin to connect wallets via Nostr Wallet Connect (NWC) as specified in [NIP-47](https://github.com/nostr-protocol/nips/blob/master/47.md). Use this plugin only for a single user. Every NWC receives all notifications. The ``list_transactions`` and ``lookup_invoice`` methods show all transactions on the node.

* [Installation](#installation)
* [Building](#building)
* [Documentation](#documentation)

# Installation
For general plugin installation instructions see the plugins repo [README.md](https://github.com/lightningd/plugins/blob/master/README.md#Installation)

Release binaries for
* x86_64-linux
* armv7-linux (Raspberry Pi 32bit)
* aarch64-linux (Raspberry Pi 64bit)
* universal-apple-darwin (macOS)

can be found on the [release](https://github.com/daywalker90/cln-nip47/releases) page. If you are unsure about your architecture you can run ``uname -m``.

# Building
You can build the plugin yourself instead of using the release binaries.
First clone the repo:

```
git clone https://github.com/daywalker90/cln-nip47.git
```

Install a recent rust version ([rustup](https://rustup.rs/) is recommended) and in the ``cln-nip47`` folder run:

```
cargo build --release
```

After that the binary will be here: ``target/release/cln-nip47``

Note: Release binaries are built with the ``optimized`` profile.

# Documentation

## Receive-only NWC
If you want a receive-only NWC which also announces itself without any pay methods use `nip47-create` or `nip47-budget` and set `budget_msat` to `0`. Do NOT set an `interval` on these.

## Relays
It is highly recommended to use your own private relay since public relays may limit content length, amount of public keys per IP or require unsupported things like proof of work or payments. Each NWC you create is a separate public key and the ``list_transactions`` method can have quite a large content length! If you still want to use public relays, consider if you need nip47 notifications: if not, disable them with ``nip47-notifications=false``. This will reduce the amount of events sent to the relay and maybe not get you rate limited as quickly.

For a private relay you can for example use [nostr-rs-relay](https://github.com/scsibug/nostr-rs-relay) with ``pubkey_whitelist`` set to both ``clientkey_public`` and ``walletkey_public`` (returned from ``nip47-create``/``nip47-list``).

## Options
* ``nip47-relays``: Specify the relays that you want to use with your NWC. Can be set multiple times to use multiple relays. NWC's you create will save these and even if you add or remove relays keep the relays from the moment you created that NWC. If you don't set this yourself these default relays will be used:
  * ``wss://nos.lol``
  * ``wss://relay.primal.net``
  * ``wss://relay.getalby.com/v1``
  * ``wss://relay.nostr.net``
  * ``wss://relay.snort.social``
* ``nip47-notifications``: Enable/disable nip47 notifications. Default is enabled (``true``)

## Methods
* **nip47-create** *label* [*budget_msat*] [*interval*]
     * create a new NWC string (`uri`) with the currently configured relays. For example, ``nip47-create mynwc 15000 1d`` sets a daily budget of 15 satoshis. This lets you pay up to 10 satoshis per day and leaves 5 satoshis for the minimum fee reserve.
     * ***label***: a label to identify this NWC
     * ***budget_msat***: optional. Set an absolute budget in msat that this NWC is allowed to use. This will also be your balance in your wallet. Each payment reserves `max(5000 msat, 1% of amount)` for fees. Your budget must cover both the payment amount and this fee reserve. When the payment settles, the plugin deducts only the actual amount and fees. If you ***don't*** set this, the NWC will be allowed to use your ***whole*** node balance and show that as well in your wallet! Set it to ``0`` to disable paying anything with this NWC
     * ***interval***: optional. Set an amount of time after which the budget will be refreshed ***to*** the amount specified in ``budget_msat``, e.g.:``5seconds`` or ``4weeks``. Supported time units are:
          * seconds: "second", "seconds", "sec", "secs", "s"
          * minutes: "minute", "minutes", "min", "mins", "m"
          * hours: "hour", "hours", "h"
          * days: "day", "days", "d"
          * weeks: "week", "weeks", "w"

* **nip47-revoke** *label*
     * revoke and remove all data related to a previously created NWC with ``label``
     * ***label***: the label the NWC was created with

* **nip47-budget** *label* [*budget_msat*] [*interval*]
     * update/add/remove a budget for an existing NWC. For example, ``nip47-budget mynwc 15000 1d`` sets a daily budget of 15 satoshis. This lets you pay up to 10 satoshis per day and leaves 5 satoshis for the minimum fee reserve.
     * ***label***: a label to identify this NWC
     * ***budget_msat***: optional. Set an absolute budget in msat that this NWC is allowed to use. This will also be your balance in your wallet. See ``nip47-create`` for details about the fee reserve. If you ***don't*** set this, the NWC will be allowed to use your ***whole*** node balance and show that as well in your wallet! Set it to ``0`` to disable paying anything with this NWC
     * ***interval***: optional. Set an amount of time after which the budget will be refreshed ***to*** the amount specified in ``budget_msat``, e.g.:``5seconds`` or ``4weeks``. Supported time units are the same as in ``nip47-create``

* **nip47-list** [*label*]
     * list all NWC configurations or just the one with ``label``
     * ***label***: optional. The label the NWC was created with

## Holdinvoice support
For methods or notifications related to holdinvoices you need v0.3.2+ of [hold](https://github.com/BoltzExchange/hold) with enabled grpc (which is the default just make sure the port is free)

## Supported NWC methods
* ``pay_invoice``
* ``pay_keysend`` (no ``preimage`` in request allowed since CLN only supports generating it itself)
* ``make_invoice`` (needs ``description`` when you set ``description_hash``, because the CLN ``invoice`` RPC requires it)
* ``lookup_invoice``
* ``list_transactions`` (returns at most 500 transactions per source and ~63 KiB per response)
* ``get_balance``
* ``get_info`` (no ``block_hash``)
* ``make_hold_invoice`` (requires [Holdinvoice support](#holdinvoice-support))
* ``cancel_hold_invoice`` (requires [Holdinvoice support](#holdinvoice-support))
* ``settle_hold_invoice`` (requires [Holdinvoice support](#holdinvoice-support))

## Supported NWC notifications
* ``payment_received``
* ``payment_sent``
* ``hold_invoice_accepted`` (requires [Holdinvoice support](#holdinvoice-support))

## Supported content encryption:
* [NIP-04](https://github.com/nostr-protocol/nips/blob/master/04.md)
* [NIP-44v2](https://github.com/nostr-protocol/nips/blob/master/44.md)
