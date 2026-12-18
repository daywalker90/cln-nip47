# Changelog

## [0.2.4] 2026-12-18

### Added
- Route relay connections through `lightningd`'s `proxy`. When `always-use-proxy` is `true`, the plugin routes non-local relays through the proxy. Loopback, private LAN, and VPN/CGNAT relays still connect directly. When `always-use-proxy` is `false`, the plugin routes only `.onion` relays through the proxy.

## [0.2.3] 2026-12-10

### Changed
- Raise the minimum Rust version (MSRV) to 1.95.0. Update dependencies, including `cln-rpc` 0.8, `cln-plugin` 0.8, and `parking_lot` 0.13.
- Run up to 16 NWC requests at the same time per connection. Slow payments no longer block other requests such as `get_balance` or `lookup_invoice`.
- Limit `list_transactions` responses to ~63 KiB (down from 128 KiB). This fits within the 65,535-byte NIP-44v2 plaintext limit.

### Fixed
- Prevent integer underflow when calculating `fees_paid` for pending or failed payments in `list_transactions` and `lookup_invoice`. Log skipped invalid payment entries instead of failing the response.
- Return the actual received amount (`amount_received_msat`) instead of `0` for paid zero-amount invoices in `lookup_invoice`, `list_transactions`, and `payment_received`.
- Support outgoing payments with multiple attempts in `lookup_invoice` instead of returning not found. Prefer `COMPLETE`, then `PENDING`, then the latest `FAILED` attempt.
- Fix hold invoice filtering and state in `list_transactions`. Apply the `unpaid` filter to hold invoices. Mark expired unpaid hold invoices as `expired` instead of `pending`.
- Fix `list_transactions` pagination when deleted invoices leave gaps in the list.
- Load pending hold invoices after all NWCs start so the plugin sends `hold_invoice_accepted` notifications reliably. Skip expired unpaid hold invoices on startup. Check `nip47-notifications` before tracking hold invoices.
- Set `description`, `description_hash`, and `settle_deadline` accurately in `hold_invoice_accepted` notifications.
- Ignore old and duplicate NWC request events on restart or reconnect without sending error responses.
- Refund the reserved budget in `pay_invoice` and `pay_keysend` if opening the CLN RPC connection fails.
- Rebuild NWC capabilities on relay reconnect so info events match receive-only changes from `nip47-budget`. Log a warning instead of failing `nip47-budget` if publishing the updated info event fails.
- Release internal locks before relay network calls and retries during `hold` startup. Slow relays or `hold` startup delays no longer stall RPC commands or NWC requests.
- Fix NIP-47 error codes in payment, budget, invoice, and hold invoice methods.
- Return `NOT_IMPLEMENTED` for unknown or unsupported NWC methods instead of letting clients time out.
- Support bare IPv6 hosts (such as `::1`) for the gRPC endpoint of the `hold` plugin.
- Log and skip corrupt datastore entries during startup, `nip47-list`, and event ID cleanup instead of aborting. Replace unchecked `.unwrap()` calls with proper error handling.
- Send NIP-44 notifications even if NIP-04 delivery fails.
- Return the default description in `make_invoice` when the request has no description.
- Show the updated `spend_since_last_reset` value in `nip47-list` after a budget interval resets.

### Security
- Reject unknown named parameters and extra positional arguments in `nip47-create`, `nip47-budget`, `nip47-revoke`, and `nip47-list`. Parameter typos (such as `budget=` instead of `budget_msat=`) can no longer grant unlimited spend or remove a budget.
- Check interval strings strictly in `nip47-create` and `nip47-budget`. Reject zero and invalid values such as `"0s"`, `"-5d"`, `"1.5h"`, and `"1h30m"`.

## [0.2.2] 2026-10-22

### Changed
- updated dependencies in response to 7 RUSTSEC security advisories: RUSTSEC-2026-0365, RUSTSEC-2026-0346, RUSTSEC-2026-0349, RUSTSEC-2026-0347, RUSTSEC-2026-0348, RUSTSEC-2026-0382, and RUSTSEC-2026-0381

## [0.2.1] 2026-09-26

### Changed
- updated dependencies, including nostr dependencies

## [0.2.0] 2026-08-09

### Added
- holdinvoice methods: ``make_hold_invoice``, ``cancel_hold_invoice``, ``settle_hold_invoice``
- holdinvoice notification: ``hold_invoice_accepted``

### Changed
- there are now five default relays that will be used if ``nip47-relays`` is not set
- `pay_keysend` will use the new CLN `xkeysend` command using CLN v26.06+
- Budget is updated on demand instead of by a background task
- `list_transactions` is bounded (at most 500 transactions and ~128kB response) to prevent DoS
- Upgrade ``nostr_sdk`` and CLN dependencies

### Removed
- ``multi_pay_invoice`` and ``multi_pay_keysend``, they were removed from the spec

### Fixed
- ``nip47-create`` no longer fails if the NWC fails to start, the error is only logged, since the NWC at that point is already persisted to the DB
- Paying amount-less invoices with a request amount
- Legacy keysend TLV byte decoding
- Report the correct error when the payment route is too expensive
- Notifications are sent per client, so one failing client no longer prevents the others from receiving them
- Available payment methods are now determined from the node's RPC instead of it's (custom) version string
- Deduplication of request events instead of filtering unreliably

## [0.1.9] 2026-04-23

### Fixed
- ``nip47-budget``: race condition where new budget settings would sometimes be ignored

## [0.1.8] 2026-04-03

### Changed
- updated cln dependencies

## [0.1.7] 2025-11-27

### Fixed
- If there were failed payment attempts before success the ``payment_sent`` notification might not have been sent

## [0.1.6] 2025-11-10

### Added
- Include pending and failed payments in ``list_transactions``, now that ``state`` exists wallets can display these more meaningfully
- Include expired invoices in ``list_transactions``, now that ``state`` exists wallets can display these more meaningfully

### Changed
- Upgrade ``nostr_sdk`` to ``v0.44`` and implement new fields in sync with the ``nip47`` spec, e.g. ``state`` for transactions
- Only process events that were created after ``cln-nip47`` started so it does not sent duplicate responses

### Fixed
- Some minor fixes around ``bolt11`` invoices with 0 amount (aka any amount)
- Don't ignore `offset` parameter in ``list_transactions``
- Also add ``notifications`` to the ``info_event``'s ``content`` if enabled to be in line with the spec

## [0.1.5] 2025-07-24

### Changed

- cap `list_transactions` to under 128kB since more can lead to incompatibilities with certain wallets

## [0.1.4] 2025-07-24

### Fixed
- no longer panic on missing both bolt11 and bolt12 strings from listpays response

## [0.1.3] 2025-05-04

### Changed
- NWC's with budget at 0 and no renewing interval set (aka "receive-only" NWC) will now stop announcing pay methods when announcing itself to relays, this is for services which demand a receive-only NWC (e.g. stacker.news)

## [0.1.2] 2025-04-18

### Added
- ``nip47-create`` and ``nip47-list``: add ``clientkey_public`` and ``walletkey_public`` to output. These are useful for private relay whitelists.
- ``nip47-notifications``: new option to enable/disable nip47 notifications. Usefule if you don't need them and want to use public relays that may rate limit you.

### Fixed
- ``nip47-revoke``: actually stop task if no relays were ever connected

## [0.1.1] 2025-04-07

### Changed
- use `xpay` instead of `pay` if CLN version supports it, this is a workaround for a library issue but also xpay is better

### Fixed
- added missing nip47-list labels

## [0.1.0] 2025-04-02

### Added
- initial release of cln-nip47
