#!/usr/bin/env python3
"""Seed ChronoNode's watched-address activity from light provider APIs.

ChronoNode's dormancy scanner reads `address_activity` from its SQLite index.
A full genesis ingest can take days, so for chains with a provider evidence
API we backfill only the *last* activity for each watched address, then let
the normal ingest/follow service record new activity from the current tip.

This is an operational backfill, not a replacement for the archive. It writes
the same row the ingest pipeline writes (`record_activity`), so `dormancy
scan` sees a normal last-seen height.

Examples:
  python3 scripts/seed_watch_activity.py \
    --db /var/lib/chrononode-resurge/data/bitcoin/index.db --chain bitcoin

  python3 scripts/seed_watch_activity.py \
    --db /var/lib/chrononode-resurge/data/dogecoin/index.db --chain dogecoin \
    --api-url https://api.blockcypher.com/v1/doge/main

The script never prints credentials (there are none) and is safe to re-run:
it keeps the newest observed activity row and will not move an address
backwards.
"""

import argparse
import json
import sqlite3
import sys
import time
import urllib.error
import urllib.request

DEFAULT_APIS = {
    "bitcoin": "https://blockstream.info/api",
    "dogecoin": "https://api.blockcypher.com/v1/doge/main",
}


def get_json(url: str, timeout: int = 25):
    req = urllib.request.Request(url, headers={"User-Agent": "chrononode-backfill/1.0"})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.load(resp)


def bitcoin_last_activity(api: str, address: str):
    """Return (height, txid, tip) for the newest tx, or None if no tx history."""
    txs = get_json(f"{api}/address/{address}/txs")
    tip = int(get_json(f"{api}/blocks/tip/height"))
    if not txs:
        return None
    tx = txs[0]
    height = tx.get("status", {}).get("block_height")
    if height is None:
        # Unconfirmed activity is activity at the current tip.
        height = tip
    return int(height), tx.get("txid", ""), tip


def dogecoin_last_activity(api: str, address: str):
    """Return (height, txid, tip) for the newest tx, or None if no tx history."""
    data = get_json(f"{api}/addrs/{address}/full?limit=1")
    tip = int(get_json(f"{api}/")["height"])
    txs = data.get("txs") or []
    if not txs:
        return None
    tx = txs[0]
    height = tx.get("block_height")
    if height is None:
        height = tip
    return int(height), tx.get("hash", ""), tip


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", required=True, help="path to <chain>/index.db")
    parser.add_argument("--chain", required=True, choices=sorted(DEFAULT_APIS))
    parser.add_argument("--api-url", help="override the provider base URL")
    parser.add_argument("--address", help="seed only this watched address")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    api = (args.api_url or DEFAULT_APIS[args.chain]).rstrip("/")
    conn = sqlite3.connect(args.db)
    conn.row_factory = sqlite3.Row
    try:
        rows = conn.execute(
            "SELECT address, label, evm_wallet FROM watched_addresses WHERE chain_id = ? ORDER BY address",
            (args.chain,),
        ).fetchall()
        if args.address:
            rows = [r for r in rows if r["address"] == args.address]
        if not rows:
            print(f"no watched addresses for {args.chain} in {args.db}", file=sys.stderr)
            return 2

        now = int(time.time())
        seeded = 0
        skipped = 0
        for row in rows:
            address = row["address"]
            try:
                result = (
                    bitcoin_last_activity(api, address)
                    if args.chain == "bitcoin"
                    else dogecoin_last_activity(api, address)
                )
            except urllib.error.HTTPError as e:
                print(f"skip {address}: provider HTTP {e.code}", file=sys.stderr)
                skipped += 1
                continue
            except Exception as e:  # noqa: BLE001 - operational script
                print(f"skip {address}: {e}", file=sys.stderr)
                skipped += 1
                continue

            if result is None:
                print(f"skip {address}: no transaction history")
                skipped += 1
                continue

            height, txid, tip = result
            existing = conn.execute(
                "SELECT MAX(block_height) AS h FROM address_activity WHERE chain_id = ? AND address = ?",
                (args.chain, address),
            ).fetchone()["h"]
            if existing is not None and existing >= height:
                print(
                    f"keep {address}: existing height {existing} >= provider {height} "
                    f"(gap {tip - existing} blocks)"
                )
                skipped += 1
                continue

            print(
                f"seed {address}: height {height} tx {txid[:16]}… "
                f"gap {tip - height} blocks label={row['label'] or '-'} "
                f"evm={row['evm_wallet'] or '-'}"
            )
            if not args.dry_run:
                conn.execute(
                    """INSERT INTO address_activity
                       (chain_id, address, block_height, tx_hash_hex, first_seen_at, last_seen_at)
                       VALUES (?, ?, ?, ?, ?, ?)
                       ON CONFLICT(chain_id, address, block_height, tx_hash_hex)
                       DO UPDATE SET last_seen_at = excluded.last_seen_at""",
                    (args.chain, address, height, txid, now, now),
                )
                conn.commit()
            seeded += 1
            time.sleep(0.25)  # stay friendly to the public provider

        print(f"done: {seeded} seeded, {skipped} skipped (dry_run={args.dry_run})")
        return 0
    finally:
        conn.close()


if __name__ == "__main__":
    sys.exit(main())
