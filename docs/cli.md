# cli.md - DOLI Command Line Interface Reference

Complete reference for all DOLI CLI operations. Every operation described in the [WHITEPAPER.md](/WHITEPAPER.md) can be performed via CLI.

DOLI provides two binaries:
- **doli**: Wallet operations, transactions, producer management
- **doli-node**: Node operations, updates, maintainer management

---

## Running Commands

```bash
# Build from source
cargo build --release

# Run commands via cargo
cargo run -p doli -- <command>
cargo run -p doli-node -- <command>

# Or use the built binaries directly
doli <command>
doli-node <command>
```

---

## Quick Start

```bash
# Create a wallet (displays 24-word recovery phrase + saves to .seed.txt)
doli new

# Generate an address
doli address

# Check balance
doli balance

# Check someone else's balance (no wallet needed — the address comes from the CLI)
doli balance --address doli1abc...

# Send coins (prompts for confirmation; use --yes to skip)
doli send <recipient> <amount>

# Become a block producer
doli producer register --bonds 1
```

---

## Global Options

All commands support these options:

| Option | Description | Default | Env Var |
|--------|-------------|---------|---------|
| `-w, --wallet <PATH>` | Wallet file path (auto-detected from network if not set) | Auto-detected | `DOLI_WALLET_FILE` |
| `-r, --rpc <URL>` | Node RPC endpoint (auto-detected from --network if not set) | Auto-detected | `DOLI_RPC_URL` |
| `-n, --network <NETWORK>` | Network: mainnet, testnet, devnet | `mainnet` | `DOLI_NETWORK` |

> **IMPORTANT:** The `-w`, `-r`, and `-n` flags must be passed **before** the subcommand (e.g., `doli -w wallet.json balance`, NOT `doli balance -w wallet.json`). If the wallet file cannot be auto-detected, you **must** specify `-w` explicitly or the CLI will fail.

**Network-specific RPC ports:**

| Network | RPC Port | Example |
|---------|----------|---------|
| Mainnet | 8500 | `--rpc http://127.0.0.1:8500` |
| Testnet | 18500 | `--rpc http://127.0.0.1:18500` |
| Devnet | 28500 | `--rpc http://127.0.0.1:28500` |

### RPC Admin Token

The node refuses its 14 admin RPC methods without `Authorization: Bearer <token>` and answers `-32008 Unauthorized`. These CLI commands call admin methods:

| Command | Admin method |
|---------|--------------|
| `doli guardian halt` / `resume` / `checkpoint` | `pauseProduction` / `resumeProduction` / `createCheckpoint` |
| `doli chain-verify` | `verifyChainIntegrity` |
| `doli snap` | `getStateRootDebug`, `getStateSnapshot` (on remote seeds) |

The CLI sends the header only on admin calls. Token resolution:

1. `DOLI_RPC_ADMIN_TOKEN` (when not empty after trim).
2. `<node data dir>/rpc-admin.token` (owner-only). The node always writes this file: it creates a token on first start, or writes its env/config token there. The CLI reads this file only when `--rpc` is a loopback address. It picks the data dir in this order: `DOLI_DATA_DIR`; else the data dir of the process that listens on the `--rpc` port, resolved by the node's own rule (its `--data-dir`, else its own `DOLI_DATA_DIR` env, else its platform default, else its legacy `~/.doli/<network>` in the node user's home; the CLI can read another process's env only as root or as the same user); else the network default dir. When the CLI can see a process listening on the port, it sends a token file only if that process's uid owns that file — this applies to all three dirs. If no candidate file is owned by that uid, the CLI sends no token and the `-32008` hint says that the process on the port is not owned by the token file's owner (a different local user cannot get a token by listening on the port). On Linux, when a LISTEN socket on the port is in `/proc/net/tcp{,6}` but the CLI cannot identify its owner process (a non-root CLI and a root node, or a root CLI without `CAP_SYS_PTRACE` in a container or a hardened unit, for any node, root-owned included), the CLI sends no token; the hint says that it found a listener on the port but could not identify its owner process: run with `sudo` on the host, or set `DOLI_RPC_ADMIN_TOKEN`. The ownership check uses the process uid, not the socket uid in `/proc/net/tcp`: the socket uid is the uid that created the socket, so a socket made by root and kept by a process that dropped privileges, or passed to it, would pass. Only when no listener is visible on the port (macOS `lsof` sees none, or no LISTEN socket on Linux) does the CLI use `DOLI_DATA_DIR` or the default dir without the check; the hint then says that the CLI could not identify the node on the port. A non-root user cannot read a root-owned token file: run the CLI with `sudo`.

`doli snap` sends only `DOLI_RPC_ADMIN_TOKEN` to remote seeds. It never sends the local token file. For remote access to your own node, use `ssh -L 8500:127.0.0.1:8500 <host>`. Do not bind the RPC to `0.0.0.0`.

On `-32008`, the error has a hint line that names the env var and the token file path the CLI tried.

`doli snap` keeps `rpc-admin.token` when it wipes the data dir (with `keys/`, `wallet.json`, `wallet.seed.txt`, `.env`, `node_key`, `config.toml`).

---

## Agent Safety Rules

`doli --help` prints these rules after the command list. `doli -h` prints the
short help only. `doli <command> --help` prints a `DANGER:` note for each command
that can lose DOLI, expose keys, or delete data. The text below is the same text
as `bins/cli/src/help_text.rs`; `bins/cli/src/help_text_tests.rs` checks each
number against the code.

```text
FACTS
  Units     1 DOLI = 100,000,000 base units (8 decimals).
            CLI amounts and --fee are in DOLI. RPC results are in base units.
  Network   The default is MAINNET. Always pass -n mainnet|testnet|devnet.
  RPC       Default http://127.0.0.1:8500 (testnet :18500, devnet :28500).
            Use your own synced node. The CLI trusts what the node returns.
  Wallet    -w <path>, else $DOLI_WALLET_FILE, else <data-dir>/wallet.json.
            wallet.json holds PLAIN-TEXT private keys.
  Bond      1 bond = 10 DOLI on mainnet. Maximum 3,000 bonds per producer.
  Time      1 slot = 10 s. 1 epoch = 360 blocks = 1 hour.
  Rewards   Each block adds 1 DOLI to a reward pool. At the end of each epoch
            the pool goes, by bond weight, to producers that attested in at
            least 54 of the 60 minutes. Fewer minutes = 0 for that epoch.
  Delays    Register, add-bond, withdrawal, delegation and rotate-bls apply at
            the next epoch boundary. Rewards are spendable after 6 blocks.

NEVER DO THESE - EACH ONE CAN LOSE DOLI
  1. Do not withdraw bonds without checking the penalty first.
     A bond younger than 1 year loses 75%. 1-2 years: 50%. 2-3 years: 25%.
     3 years or more: 0%. The penalty is burned. request-withdrawal does not
     ask for confirmation. From mainnet height 806,859 the payout is also
     locked for 60,480 blocks (about 7 days).
     Do this: doli producer simulate-withdrawal --count N
     To stop operating a node, delegate the bond. Do not withdraw it.
  2. Do not run one producer key on two nodes at the same time.
     From mainnet height 806,859, this burns 100% of the bonds and bars the
     key for life.
     Do this: stop the old node and confirm it is stopped before you start
     the new one.
  3. Do not pass --fee to send or channel. It is in DOLI: --fee 1 pays
     1 DOLI. The fee above the minimum is destroyed.
     Do this: leave out --fee. The CLI pays the minimum (1 base unit).
  4. Do not put a public key where an address is expected. Some commands
     accept 64-hex text as an address hash. Coins sent to a public key are
     lost forever.
     Do this: use the doli1... address that "doli info" shows.
  5. Do not use "doli spend" without a change output. All value that you do
     not list as an output is destroyed as fee.
     Do this: --output for the recipient AND --output for your own change.
  6. Do not lock coins with a bare timelock(...) or hashlock(...). Anyone can
     spend them when the condition becomes true.
     Do this: vesting(<your address>, <height>).
  7. Do not wipe or snap a data directory that holds wallet files.
     wipe and snap keep only wallet.json and wallet.seed.txt by exact name.
     They delete all other files, for example producer.json or backups.
     "wipe" ignores -n: use "doli wipe --network <net>".
     Do this: keep wallets outside the data directory (-w <path>).
  8. Do not trust the 24 words as your only backup. Keys made by
     "doli address", "add-bls", "import-bls", and BLS keys of wallets made
     before version 3, cannot come back from the words.
     Do this: back up wallet.json after each of these commands.
  9. Do not run new, init, export, import-bls or bridge-swap where the output
     is logged. They print or write secrets.
 10. Do not run "doli upgrade" without sudo on a host that runs the node as a
     service.

MOVE A PRODUCER TO A NEW MACHINE
  1. Stop the node on the old machine. Confirm that it is stopped.
  2. Copy wallet.json to the new machine. Start the node with it. Done.
  If you have only the 24 words:
     doli restore
     (start the node and let it sync)
     doli producer rotate-bls --yes
  rotate-bls costs 3 base units. If the keys already match, it stops with
  "the wallet BLS key is already the key on chain" and costs nothing.
  Without this step the node runs but can earn 0 rewards.

EXIT CODES
  Most commands exit 0 when you cancel their prompt.
  "producer exit" without --force is a dry run and exits 0.
  Read the output. Do not rely only on the exit code.
```

---

## 1. Wallet Management

### 1.1. Create New Wallet

Create a new wallet file with a BIP-39 seed phrase and derived Ed25519 keypair.

New wallets (version 2) generate a 24-word recovery phrase. **Both** keypairs are
deterministically derived from it — the Ed25519 spending key and the BLS attestation key
used by producers — so the 24 words are a complete backup of a newly created wallet.

New wallets are written as **version 3**.

> ⚠️ **Version 1 and 2 wallets are different.** Before BLS keys became seed-derived, the
> BLS key was random and no seed phrase can reproduce it. For those wallets — which
> includes every producer registered before this change — `wallet.json` is the only copy
> of the producer identity. Run `doli info` to see the version of any wallet. See
> [§1.3 Restore Wallet](#13-restore-wallet).

```bash
doli new [OPTIONS]

Options:
  -n, --name <NAME>    Wallet name
```

**Example:**
```bash
doli new --name my_wallet
```

**Output:**
```
  Your wallet has been created.

  Recovery phrase:

     1. abandon   2. ability   3. able      4. about    5. above    6. absent
     7. absorb    8. abstract  9. absurd   10. abuse   11. access  12. accident
    13. account  14. accuse   15. achieve  16. acid    17. across  18. act
    19. action   20. actor    21. actress  22. actual  23. adapt   24. add

  Address: doli1qpzry9x8gf2tvdw0s3jn54khce6mua7l...

  Wallet saved to: "/home/user/.doli/wallet.json"
  Seed phrase saved to: "/home/user/.doli/wallet.seed.txt"

  Write down the 24 words above, then delete the seed file:
    rm "/home/user/.doli/wallet.seed.txt"
```

The seed phrase is written to a separate `.seed.txt` file and is **not stored in the wallet JSON**. Write down the 24 words on paper, then delete the seed file. If you lose both the wallet file and the seed words, your funds are unrecoverable.

**Back up `wallet.json` itself as well** — encrypted and offline. For wallets created
before BLS keys became seed-derived, the file is the *only* copy of a producer's BLS key.
Treat the wallet file like cash: it contains your private keys in plaintext, so never put
it in cloud storage, a shared drive, email, or a chat message, and do not change its
permissions on a server (it is deliberately locked to the service account).

Legacy wallets (version 1, e.g. existing producer keys) continue to work unchanged.

---

### 1.2. Initialize Producer Wallet

Combines `new` + `add-bls` into one step. Creates a new wallet and generates a BLS attestation key.

```bash
doli init [OPTIONS]

Options:
      --force            Overwrite existing wallet (DANGEROUS: destroys existing keys)
      --non-producer     Skip BLS key generation (non-producer wallet)
```

**Example:**
```bash
# Initialize a producer wallet
doli init

# Initialize a non-producer wallet (no BLS key)
doli init --non-producer
```

---

### 1.3. Restore Wallet

Restore a wallet from a 24-word BIP-39 seed phrase.

```bash
doli restore [OPTIONS]

Options:
  -n, --name <NAME>    Wallet name
```

**Example:**
```bash
doli restore
# Follow the interactive prompt to enter your 24-word seed phrase
```

`restore` will not overwrite an existing wallet file — it exits with an error and leaves
the file untouched. Use `-w` to restore to a different path.

#### ⚠️ Whether restore recovers a producer identity depends on when the wallet was made

A wallet holds **two** keypairs. Which of them the phrase can reproduce changed:

| Key | Wallet **version 3** | Wallet **version 1 or 2** |
|-----|:---:|:---:|
| Ed25519 spending key | **Restored** | **Restored** |
| BLS attestation key  | **Restored** — seed-derived | **NOT restored** — random |

Run `doli info` to see which version a wallet is. It states plainly whether the
phrase is a complete backup.

For a wallet created before the change, restore looks completely correct — same address,
same balance, everything reconciles — while holding a BLS key that does **not** match the
`blsPubkey` committed on-chain at registration. Nothing warns you: the node starts,
produces, and attests normally, because attestation currently uses only the Ed25519 key.

**Every producer registered before this change is version 2 or lower.** You no longer have
to guess: `doli info` reports the version and tells you directly whether your 24 words can
restore this wallet.

You can check for a mismatch yourself:

```bash
doli info                       # prints this wallet's BLS public key
# compare against the registered value:
curl -s -X POST $RPC -d '{"jsonrpc":"2.0","id":1,"method":"getProducer","params":["<your-address>"]}' \
  | jq -r '.result.blsPubkey'
```

If they differ, the cheapest remedy is `doli import-bls <secret-hex>` when you still hold the
old secret. If the secret is lost, `doli producer rotate-bls` publishes the key the wallet holds
now, for one transaction fee, from `bls_key_rotation_activation_height` (457_855 mainnet,
176_200 testnet, `u64::MAX` devnet). Exit-and-re-register is the last resort, not the only one.
The full decision tree is in [docs/bls-key-recovery.md](bls-key-recovery.md).

**Therefore: back up `wallet.json` itself** — or stop needing to. For a version 1 or 2 wallet the
phrase is insufficient for a producer. Restoring the phrase into a NEW file and rotating to the
phrase-derived key makes the 24 words a complete backup: section 11 of
[docs/bls-key-recovery.md](bls-key-recovery.md).

---

### 1.4. Add BLS Key

Add a BLS attestation key to an existing wallet. Required for producers to sign attestations and qualify for epoch rewards.

```bash
doli add-bls
```

> This adds a BLS key to a wallet that has none (e.g. a legacy v1 wallet). It **cannot**
> repair a producer whose BLS key no longer matches its registration — it refuses if a key
> is already present, and a newly generated key would not match the registered one either.

---

### 1.5. Generate New Address

Generate a new address in the wallet. Note: additional addresses are random keypairs, not derived from the seed phrase.

```bash
doli address [OPTIONS]

Options:
  -l, --label <LABEL>    Label for the address
```

**Example:**
```bash
doli address --label "savings"
```

---

### 1.6. List Addresses

Display all addresses in the wallet.

```bash
doli addresses
```

---

### 1.7. Show Wallet Info

Display wallet metadata and summary.

```bash
doli info
```

For a wallet whose BLS producer key is random (version 1 or 2, and a BLS key present), the Backup
block also recommends the proactive migration — restore the phrase into a new file, then
`doli producer rotate-bls` — and quotes `bls_key_rotation_activation_height` for the `--network`
you invoked, or says it is not yet activated there.

---

### 1.8. Export Wallet

Export wallet to a file (backup).

```bash
doli export <OUTPUT>

Arguments:
  <OUTPUT>    Output file path

Options:
      --force    Overwrite the output file if it already exists
```

**Example:**
```bash
doli export ~/backup/wallet-backup.json
```

> **Will not overwrite by default.** If `<OUTPUT>` already exists, the export is
> refused and nothing is written. This matters because a wallet that was restored
> from a seed phrase has a *different* BLS key than the one registered on-chain
> (see §1.9) — letting it write over a good backup would destroy the only copy of
> the real producer key.
>
> For a rotating backup that deliberately reuses one filename, pass `--force`:
> ```bash
> doli export --force ~/backup/wallet-backup.json
> ```

---

### 1.9. Import Wallet

Import wallet from a file.

```bash
doli import <INPUT>

Arguments:
  <INPUT>    Input file path

Options:
      --force    Overwrite the active wallet if one already exists
                 (DANGEROUS: destroys its keys, including any BLS producer key)
```

**Example:**
```bash
doli import ~/backup/wallet-backup.json
```

> **Will not overwrite by default.** The wallet is written to the active wallet path
> (`-w`, or the network default). If a wallet already exists there, the import is
> refused and the existing file is left untouched:
>
> ```
> Refusing to overwrite existing wallet at /var/lib/doli/mainnet/wallet.json
>   That file may be the only copy of its BLS producer key — a 24-word seed phrase
>   does NOT restore it.
>   Back it up first, then use a different path with -w, or --force if you really
>   mean to replace it.
> ```
>
> This guard exists because a wallet file is the **only** durable copy of a
> producer's registered BLS attestation key. The 24-word seed phrase restores the
> address, funds, and spending key, but **not** that BLS key — so overwriting a
> producer's `wallet.json` destroys its on-chain identity permanently. Recovery
> then requires exiting and re-registering, which burns roughly 75% of the bond and
> resets seniority and delegations.
>
> To import somewhere else instead, point `-w` at a new path:
> ```bash
> doli -w ~/wallets/imported.json import ~/backup/wallet-backup.json
> ```
>
> To deliberately restore a backup over a damaged or superseded wallet, pass
> `--force`. It prints a warning naming the file it is about to replace:
> ```bash
> doli import --force ~/backup/wallet-backup.json
> ```
> **Back up the file you are about to replace first.** If it holds a registered
> producer's BLS key, `--force` destroys that identity irreversibly.
>
> `doli init --force` behaves the same way for wallet creation.

---

### 1.10. Import a BLS Producer Key

Import a BLS producer key that you already hold into the wallet (INC-I-217
recovery). This is a **top-level** command. It is `doli import-bls`, not
`doli wallet import-bls`.

Use it when the chain has registered a BLS key for your producer, you still hold
that secret, but `wallet.json` no longer matches it. Nothing here reaches a
block, a transaction or the producer set.

```bash
doli import-bls <SECRET> [OPTIONS]

Arguments:
  <SECRET>               BLS secret key, 64 hex characters

Options:
      --force            Replace an existing BLS key
                         (DANGEROUS: no seed phrase restores what it replaces)
      --rpc <URL>        Node RPC endpoint — compare the key with the chain
                         before writing
      --address <ADDR>   Wallet address whose producer registration to compare
                         (default: primary)
```

**Example:**
```bash
doli -w ~/.doli/mainnet/wallet.json import-bls <64-hex-secret> \
  --rpc http://127.0.0.1:8500
```

**Example output:**
```
Chain check: MATCH — getProducer -> blsPubkey equals the imported key.

BLS producer key imported.
  BLS Public Key: 8f2a...

Backup:
  Your 24-word phrase does NOT restore an imported key. This wallet
  file is now the only copy of it — back up the file itself.

Restart the node to load the imported BLS key.
```

**Behaviour:**

- The secret is validated and the public key derived **in memory first**. Every
  failure returns before the file is written, so a rejected secret leaves
  `wallet.json` byte-identical.
- With `--rpc`, the derived key is compared against `getProducer -> blsPubkey`
  **before** the write. A mismatch aborts and writes nothing. A producer with no
  `blsPubkey` on chain also aborts; re-run without `--rpc` to import anyway.
- Without `--rpc`, the command prints the key and asks you to compare it with
  `getProducer -> blsPubkey` yourself.
- The key is written to the **primary** address of the wallet. `--address` only
  chooses which address's producer registration is compared against the chain.
- An imported key is not seed-derived, so the wallet version marker drops below
  the seed-derived-BLS threshold.
- The node reads the BLS key at start-up. Restart the node after the import.

**Exit codes:**
| Outcome | Exit | Output |
|---------|------|--------|
| Imported | 0 | `BLS producer key imported.` plus the BLS public key |
| Wallet already holds a BLS key, no `--force` | non-zero | `This wallet already holds a BLS producer key.` — nothing written |
| Secret is not a valid BLS scalar | non-zero | validation error — nothing written |
| Chain check mismatch (`--rpc`) | non-zero | `Chain check FAILED — nothing was written.` |

> **Back up the wallet file before you use `--force`.** No seed phrase restores
> the key that `--force` replaces. Recovering from that loss costs an `Exit` plus
> a fresh `Registration`, which forfeits `registered_at` seniority.

Related: [1.4. Add BLS Key](#14-add-bls-key) creates a NEW key in a wallet that
has none. [4.10. Rotate the Producer BLS Key](#410-rotate-the-producer-bls-key)
changes the key the CHAIN holds.

---

## 2. Balance & Transactions

### 2.1. Check Balance

Show wallet balance for all addresses or a specific address.

```bash
doli balance [OPTIONS]

Options:
  -A, --address <ADDRESS>    Show balance for a specific address only
      --all                  Show per-address breakdown (all addresses in wallet)
```

**Wallet access:** `--address` is a pure RPC lookup of the address you pass on the command line, so it
reads **no** wallet file — it works with no wallet present, or with an unreadable one (INC-I-161). This
matters on a producer host, where `wallet.json` is the producer signing key at mode `600`. Without
`--address` the balance is scoped to the wallet's own addresses, so a readable wallet **is** required —
including for `--all` on its own.

**Example:**
```bash
# Aggregate balance (requires a readable wallet)
doli balance

# Specific address (no wallet read)
doli balance -A a1b2c3d4e5f6...

# Per-address breakdown (requires a readable wallet)
doli balance --all
```

**Output:**
```
Balances:
------------------------------------------------------------
a1b2c3d4e5f6... (primary)
  Pubkey Hash: a1b2c3d4e5f6...
  Confirmed:   100.00000000 DOLI
  Unconfirmed: 0.00000000 DOLI
  Immature:    50.00000000 DOLI
  Total:       150.00000000 DOLI
```

**Balance Types:**
| Type | Description |
|------|-------------|
| Confirmed | Spendable balance (mature UTXOs, minus mempool-spent) |
| Unconfirmed | Pending credits from mempool (incoming change outputs) |
| Immature | Coinbase/epoch rewards pending 6-block maturity |
| Bonded | Balance locked in Bond UTXOs |
| Total | confirmed + unconfirmed + immature + bonded |

---

### 2.2. Send Coins

Transfer coins to another address, optionally with a covenant condition on the output.

```bash
doli send [OPTIONS] <TO> <AMOUNT>

Arguments:
  <TO>        Recipient address (bech32m or 64-char hex)
  <AMOUNT>    Amount to send in DOLI

Options:
  -f, --fee <FEE>            Transaction fee (default: auto-calculated)
  -c, --condition <COND>     Covenant condition on the output (see below)
      --yes                  Skip confirmation prompt
```

**Condition primitives:**

| Condition | Syntax | Description |
|-----------|--------|-------------|
| Multisig | `multisig(threshold, addr1, addr2, ...)` | M-of-N multisig |
| Hashlock | `hashlock(hex_hash)` | Hash-locked output |
| HTLC | `htlc(hex_hash, lock_height, expiry_height, refund_pubkey_hash)` | Hash time-locked contract |
| Timelock | `timelock(min_height)` | Time-locked output (spendable after height) |
| Timelock Expiry | `timelock_expiry(max_height)` | Expires after height (refund path) |
| Vesting | `vesting(addr, unlock_height)` | Vesting schedule |
| Amount Guard | `amount_guard(min_amount, output_index)` | Requires spending tx output at `output_index` to have at least `min_amount` DOLI |
| Output Type Guard | `output_type_guard(type_name, output_index)` | Requires spending tx output at `output_index` to match `type_name` |
| Recipient Guard | `recipient_guard(addr, output_index)` | Requires spending tx output at `output_index` to pay `addr` |
| Threshold | `threshold(n, cond1, cond2, ...)` | N-of-M condition threshold (min 2, max 5 sub-conditions) |

**Composition operators:**
- `and(cond1, cond2)` -- both conditions must be satisfied
- `or(cond1, cond2)` -- either condition must be satisfied
- `threshold(n, cond1, cond2, ...)` -- at least `n` of the listed conditions must be satisfied

Guards can be composed with other conditions. For example, to require that a spend sends at least 500 DOLI to a specific address:

```bash
doli send doli1examp... 1000 --condition \
  "and(amount_guard(500.0, 0), recipient_guard(doli1recvr..., 0))"
```

**`output_type_guard` accepted type names (all 15 OutputType variants):**

`normal`, `bond`, `multisig`, `hashlock`, `htlc`, `vesting`, `nft`, `fungibleasset`, `bridgehtlc`, `pool`, `lpshare`, `zkrollup`, `encryptedcontent`

Type names are case-insensitive.

**Example:**
```bash
# Send 10 DOLI
doli -w ~/.doli/wallet.json send doli1examp... 10

# Send with explicit fee
doli -w ~/.doli/wallet.json send doli1examp... 10 --fee 0.001

# Send with hashlock condition
doli send doli1examp... 10 --condition "hashlock(abcd1234...)"

# Send with amount guard (spending tx must produce >= 500 DOLI at output 0)
doli send doli1examp... 1000 --condition "amount_guard(500.0, 0)"

# Send with output type guard (spending tx output 0 must be NFT type)
doli send doli1examp... 5 --condition "output_type_guard(nft, 0)"

# Send with recipient guard (spending tx output 0 must pay doli1recvr...)
doli send doli1examp... 100 --condition "recipient_guard(doli1recvr..., 0)"

# Send with threshold (2-of-3 conditions must be met)
doli send doli1examp... 1000 --condition \
  "threshold(2, amount_guard(500.0, 0), recipient_guard(doli1recvr..., 0), output_type_guard(normal, 0))"

# Send without confirmation prompt
doli send doli1examp... 10 --yes
```

**Mainnet guard activation status:** Guard conditions are active on devnet/testnet only (`guards_activation_height = MAX` on mainnet until coordinated activation). The CLI emits a warning when constructing guard conditions on mainnet; the transaction is still broadcast but will be rejected by mainnet validators. The warning message:

```
WARNING: Guard conditions are not yet activated on mainnet (guards_activation_height = MAX).
This transaction WILL be rejected by mainnet nodes. Use --network devnet or --network testnet.
```

**Display caveat (explorers, wallets, RPC):** A UTXO locked with guard conditions (`amount_guard`, `output_type_guard`, `recipient_guard`) inside an `and(...)` or `or(...)` composition may be displayed as `Vesting`, `HTLC`, or `Multisig` in explorers, wallets, and RPC responses. This is a display-side categorization quirk in `condition_to_output_type` (`bins/cli/src/parsers.rs:317`) — the `OutputType` tag is a lossy label, not the source of truth. Validation reads the encoded `extra_data` and enforces the actual guard conditions correctly; funds are safe. A proper fix requires a new `OutputType::Guard` variant, which is a consensus change deferred to a future workflow.

**WHITEPAPER Reference:** Section 2 (Transactions) - Transactions require valid inputs, signatures, and positive amounts.

---

### 2.3. Spend Conditioned UTXO

Spend a covenant-conditioned UTXO by providing the witness data that satisfies the condition. Supports single-output (positional arguments) or multi-output (`--output` flag) modes.

**The single-output mode makes NO change output (INC-I-264).** `doli spend <UTXO> <TO> <AMOUNT>`
builds one output of `<AMOUNT>`. The rest of the input is destroyed as fee. The fee is
always the input minus the outputs; `--fee` does not change it. Use `--output` for the
recipient AND `--output` for your own change, and do not pass `--yes`.

```bash
doli spend <UTXO> [<TO> <AMOUNT>] [OPTIONS]

Arguments:
  <UTXO>      UTXO to spend: txhash:output_index
  <TO>        Recipient address (positional, mutually exclusive with --output)
  <AMOUNT>    Amount to send (positional, mutually exclusive with --output)

Options:
  -w, --witness <WITNESS>    Witness data to satisfy the condition (required)
  -f, --fee <FEE>            Fee (default: 1 unit)
  -o, --output <SPEC>        Output specification (repeatable, see below)
      --yes                  Skip fee-overpayment confirmation prompt
```

**`--output` flag format:** `index:type:recipient:amount`

Each `--output` specifies one output of the spending transaction. The flag can be repeated up to 8 times. Indices must be contiguous starting from 0, with no duplicates.

**`--output` and positional `<TO>`/`<AMOUNT>` are mutually exclusive.** You must use one or the other, never both. Using both produces an error:

```
Error: Cannot use --output with positional <TO> and <AMOUNT> arguments
```

**Allowed `--output` type names (user-constructible only):**

`normal`, `multisig`, `hashlock`, `htlc`, `vesting`, `nft`

Protocol-internal types are rejected with a specific error:

```
Error: Output type 'bond' cannot be used in spend transactions (protocol-internal)
```

The rejected types are: `bond`, `bridgehtlc`, `pool`, `lpshare`, `zkrollup`, `encryptedcontent`, `fungibleasset`.

**Fee overpayment warning:** When using `--output`, the CLI warns if the computed fee exceeds `max(1% of input value, 10000 units)`. This typically means you forgot a change output. The warning prompts for confirmation; pass `--yes` to bypass.

```
WARNING: Computed fee (50000 units) is unusually high (>1% of input or >10000 units).
Did you forget a change output? Continue anyway? [yes/no]
```

**Witness examples:**
- `preimage(hex_secret)` -- satisfy a hashlock
- `sign(wallet1.json, wallet2.json)` -- satisfy a multisig
- `branch(right, preimage(hex_secret))` -- satisfy a branch condition

**Example (single-output, legacy):**
```bash
# Spend a hashlock UTXO
doli spend abcd1234...:0 doli1examp... 10 --witness "preimage(deadbeef...)"

# Spend a multisig UTXO
doli spend abcd1234...:0 doli1examp... 10 --witness "sign(wallet1.json, wallet2.json)"
```

**Example (multi-output, for guard satisfaction):**
```bash
# Spend a guarded UTXO with 2 outputs: payment + change
doli spend abcd1234...:0 \
  --output 0:normal:doli1recvr...:500 \
  --output 1:normal:doli1chang...:499.99999 \
  --witness "none()" \
  --yes

# Spend with NFT output to satisfy an output_type_guard
doli spend abcd1234...:0 \
  --output 0:nft:doli1buyer...:5 \
  --output 1:normal:doli1chang...:94.99999 \
  --witness "preimage(deadbeef...)"
```

**Example (error case -- non-contiguous indices):**
```bash
doli spend abcd1234...:0 \
  --output 0:normal:doli1aaa...:100 \
  --output 2:normal:doli1bbb...:50 \
  --witness "none()"
# Error: Output indices must be contiguous starting from 0. Missing index 1
```

---


### 2.4. Transaction History

Show recent transactions.

```bash
doli history [OPTIONS]

Options:
  -l, --limit <LIMIT>    Maximum transactions to show [default: 10]
```

**Example:**
```bash
doli history --limit 20
```

---

## 3. Chain Information

### 3.1. Chain Status

Display current blockchain status.

```bash
doli chain
```

**Output:**
```
Chain Information
------------------------------------------------------------
Network:      mainnet
Version:      1.1.11
Best Height:  12,345
Best Hash:    a1b2c3d4e5f6...
Best Slot:    12,380
Genesis Hash: 0000000000000...
Reward Pool:  5.00000000 DOLI
------------------------------------------------------------
```

**WHITEPAPER Reference:** Section 4.2 (Time Structure) - Slots, epochs, and chain progression.

---

### 3.2. Chain Verify

Verify chain integrity and compute a running BLAKE3 commitment. Two nodes with the same commitment have identical chains.

```bash
doli chain-verify
```

**Output:**
```
Chain Integrity Verification
------------------------------------------------------------
Scanning all blocks from genesis to tip...

Tip Height:       12,345
Blocks Scanned:   12,345
Complete:         YES
Missing Blocks:   0
Chain Commitment: abcd1234...
```

---

## 4. Producer Operations

These commands implement the producer lifecycle from the WHITEPAPER.

### 4.1. Register as Producer

Register as a block producer with bonds.

```bash
doli producer register [OPTIONS]

Options:
  -b, --bonds <BONDS>    Number of bonds to stake (1-3000) [default: 1]
  -y, --yes              Accept the bond lock and vesting penalty without a prompt
```

**Bond-lock disclosure.** Before the transaction is built, the CLI prints the bond-lock notice
— a bond is locked stake, and withdrawing it before it is fully vested destroys part of it —
and asks for confirmation. The notice is printed **after** the duplicate guard and the balance
check, so a run that was going to fail still fails for its own reason.

`--yes` skips the **prompt**, never the **notice**: an automated caller is still told what it
is agreeing to. Without `--yes`, a non-interactive stdin (a pipe, a cron job, `</dev/null`)
is **not** treated as consent — the command exits non-zero and creates nothing, so a script can
never mistake silence for a bond. Any non-interactive caller must pass `--yes`.

**Bond Requirements:**
- **Mainnet**: Each bond = 10 DOLI (minimum 1 bond)
- **Testnet**: Each bond = 1 DOLI (minimum 1 bond)
- **Consensus limit**: MAX_BONDS_PER_PRODUCER = 3,000 (enforced by node validation, not CLI)
- **Devnet**: Each bond = 1 DOLI (for testing)

**Example:**
```bash
# Register with 1 bond (10 DOLI on mainnet, 1 DOLI on testnet/devnet)
doli producer register

# Register with 5 bonds (50 DOLI on mainnet, 5 DOLI on testnet)
doli producer register --bonds 5
```

Registration is epoch-deferred — your producer becomes active at the next epoch boundary.

**Duplicate guard.** Before building the transaction the CLI queries `getProducers` and refuses
if the wallet key is already `active` or already has a `pending` registration. The plural method
is used deliberately: `getProducer` (singular) only reports keys in the committed producer map,
so a registration that has mined but not yet crossed the epoch boundary is invisible to it.
A second registration inside that window is rejected by block validation and poisons the next
block your producer builds (INC-I-147).

**Slashed-key guard.** The same `getProducers` answer also refuses a key with status `slashed`
or with a pending `slash` update, before anything is submitted. A Slashed key is refused for
life; nodes refuse its Registration with `[ERRTX071]` from the slashing activation height. An
`exited` key that was never slashed may still re-register.

**Producer signature (INC-I-182).** After the inputs and outputs are final, the CLI signs the
transaction with the producer key and appends that signature to `extra_data`, with the chain
genesis hash from `getChainInfo`. It does this at every height. Nodes require it from
`inc_i_182_producer_auth_activation_height` (devnet `0`; testnet `330849`; mainnet `806859`)
and refuse an unsigned or foreign-signed transaction with `[ERRTX-PAUTH001]`. `add-bond`,
`request-withdrawal` and `exit` append the same signature. See `specs/protocol.md` §3.13.2.

**Retention verification.** `sendTransaction` returning OK only means the node accepted the
transaction — it can be evicted moments later. After submitting, the CLI re-queries the same node
with `getTransaction` (a short bounded poll) and only then prints the success line and the
activation ETA:

```
Submitting registration transaction...
Verifying the node retained the transaction...
Registration submitted successfully!
TX Hash: 4ac6808e...
Retention: held in the node mempool, not yet mined
```

**Exit codes:**
| Outcome | Exit | Output |
|---------|------|--------|
| Accepted and retained | 0 | success line, TX hash, retention state, activation ETA |
| Rejected at submit | non-zero | `Error submitting registration: ...` |
| Accepted then dropped | non-zero | `Registration was NOT retained by the node.` — no success line, no ETA |
| Retention could not be checked | non-zero | `Registration could NOT be verified.` — query the TX hash before retrying |

Never resubmit on a non-zero exit without first checking the transaction's fate.

**WHITEPAPER Reference:** Section 6 (Producer Registration)
- Requires activation bond (Section 6.2)
- Bond stacking up to 3,000x (Section 6.3)
- Dynamic registration difficulty (Section 6.1)

---

### 4.2. Check Producer Status

View producer status, bond vesting tiers, and pending epoch-deferred updates.

```bash
doli producer status [OPTIONS]

Options:
  -p, --pubkey <PUBKEY>    Check specific producer (default: wallet's key)
```

**Example:**
```bash
# Check your status
doli producer status

# Check another producer
doli producer status --pubkey c455c65d3e17...
```

**Output:**
```
Producer Status
------------------------------------------------------------

Address:       doli17engd6utnqs4ag6l6xme7tdhvgh6rcd8ezay5qw0vssqxyw239ts9dygef
Status:        active
Registered at: block 0
Bond Count:    10 (from UTXO set)
Current Era:   1

Bonds: 10 (100.00000000 DOLI):
  Vested (0% penalty):   7 bonds
  Q3 (25% penalty):      1 bond  — ~2h 10m to 0%
  Q2 (50% penalty):      1 bond  — ~30m to 25%
  Q1 (75% penalty):      1 bond  — ~4h 40m to 50%
```

Each bond tier shows time remaining until the oldest bond in that tier graduates to the next tier (lower penalty).

The tier shown is computed with `withdrawal_penalty_rate_with_quarter` — the SAME core
ladder consensus uses — never from a node-supplied penalty field, and the net amount with
`doli_core::validation::vesting::penalized_bond_net`, the SAME function the consensus payout
bound sums. The display evaluates at the slot the node reported (the chain tip), so a tier
can graduate between this display and the block that carries the withdrawal.

**Rewards:** Pooled epoch distribution — coinbase goes to reward pool, EpochReward tx distributes bond-weighted shares at epoch boundaries. No manual claim needed.

**WHITEPAPER Reference:** Section 7.2 (Deterministic Rewards) - All producers earn identical ROI percentage.

---

### 4.3. Per-Bond Vesting Details

Show detailed per-bond vesting information (age, quarter, penalty, time to next tier).

```bash
doli producer bonds [OPTIONS]

Options:
  -p, --pubkey <PUBKEY>    Check specific producer (default: wallet's key)
```

**Example:**
```bash
doli producer bonds
```

**Output:**
```
Bond Details (5 bonds, 50.00000000 DOLI staked)
------------------------------------------------------------
 #    Outpoint              Created (slot)   Age          Quarter    Penalty  Time to Next
 -----------------------------------------------------------------------------------------
 1    a1b2c3d4...:0         slot 361         23h 45m      Q4+        0%       Fully vested
 2    a1b2c3d4...:1         slot 361         23h 45m      Q4+        0%       Fully vested
 3    e5f6a7b8...:0         slot 2500        12h 10m      Q3         25%      ~5h 50m to 0%
 4    c9d0e1f2...:0         slot 5000        5h 30m       Q2         50%      ~30m to 25%
 5    f3a4b5c6...:0         slot 8000        1h 20m       Q1         75%      ~4h 40m to 50%
```

Bond data is derived from Bond UTXOs in the UTXO set (`output_type=1`, `lock_until=u64::MAX`). The `creation_slot` is stored in the Bond UTXO's `extra_data` field (4 bytes, little-endian u32).

**Vesting schedule** (1-day, quarter-based):

| Quarter | Age | Penalty |
|---------|-----|---------|
| Q1 | 0-6h | 75% burn |
| Q2 | 6-12h | 50% burn |
| Q3 | 12-18h | 25% burn |
| Q4+ | 18h+ | 0% (fully vested) |

---

### 4.4. List All Producers

Display all producers in the network.

```bash
doli producer list [OPTIONS]

Options:
  -a, --active              Show only active producers
      --format <FORMAT>     Output format: table (default), json, csv
```

**Example:**
```bash
# All producers
doli producer list

# Active only
doli producer list --active

# JSON output
doli producer list --format json
```

---

### 4.5. Add Bonds (Bond Stacking)

Increase stake by adding more bonds. Activation is epoch-deferred.

```bash
doli producer add-bond --count <COUNT>

Options:
  -c, --count <COUNT>    Number of bonds to add (1-3000 bonds in total per producer)
  -y, --yes              Accept the bond lock and vesting penalty without a prompt
```

**Bond-lock disclosure.** Same notice and confirmation as `producer register`, printed
**after** the cap headroom check below, so an over-cap request still exits non-zero on
`Bond cap exceeded` and never reaches the prompt. `--yes` skips the prompt but still prints
the notice; a non-interactive stdin without `--yes` exits non-zero and creates nothing.

**Example:**
```bash
# Add 3 more bonds (30 DOLI on mainnet/testnet)
doli producer add-bond --count 3
```

**Slashed-key guard.** The CLI refuses `add-bond` when `getProducers` reports the key with
status `slashed` or with a pending `slash` update, before anything is submitted. Nodes refuse
such an AddBond with `[ERRTX071]` from the slashing activation height.

**Cap headroom check (INC-I-203).** A producer may hold at most
`MAX_BONDS_PER_PRODUCER` (3,000) bonds. The CLI reads the producer's
`producerSetBondCount` and its pending epoch-deferred `add_bond` updates from
`getProducers`, and refuses the request **before** signing when
`current + pending + requested` would exceed the cap. `producerSetBondCount` is
the flush-only count the consensus gate itself reads; the UTXO-derived
`bondCount` is used only as a fallback against a node that predates the field
(INC-I-203 M6). The refusal exits non-zero; no UTXO is selected, nothing is
signed, and no transaction is submitted:

```
Bond cap exceeded: current=2999 pending=0 requested=4 cap=3000.
You may still add 1 bond(s). Re-run with --count 1 or less;
to grow beyond the cap, use delegation.
```

With no headroom left at all the refusal names no `--count`, because `--count 0`
is rejected up front:

```
Bond cap reached: current=3000 pending=0 requested=5 cap=3000.
No bonds may be added to this key; to grow beyond the cap, use delegation.
```

A request that exactly fills the cap still succeeds
(`--count 1` at `current=2999`). Pending AddBonds already count against the
headroom, so two calls in the same epoch cannot straddle the cap. The node
enforces the same limit independently — `sendTransaction` refuses an over-cap
AddBond with `[ADDBOND_CAP_EXCEEDED]` (see `docs/troubleshooting.md` §2.5) — so
an older CLI is still blocked at the node; this check only moves the refusal
earlier, before the operator's funds are touched.

**Producer signature (INC-I-182).** The CLI appends the producer signature, as for
`producer register` (§4.1).

**WHITEPAPER Reference:** Section 6.3 (Bond Stacking) - More bonds = more block production slots in deterministic rotation.

---

### 4.6. Withdraw Bonds

Withdraw bonds using FIFO order (oldest first). The withdrawal transaction consumes Bond UTXOs and creates one output with the net amount (after penalty). Penalty is burned via UTXO accounting (inputs - outputs = burn). Below `inc_i_257_unbonding_activation_height` the payout is a Normal output, spendable as soon as the transaction is **mined** (the bond removal itself is epoch-deferred).

**Unbonding lock (INC-I-257).** When the next block is at or above the gate (devnet `0`; testnet `330849`; mainnet `806859`), the CLI builds the gated shape: one Unbonding output to the producer's own address, locked until `best_height + unbonding_period + 10` (the 10-block margin covers the wait for inclusion). The fee comes from the withdrawn amount, so no other wallet UTXO is spent or locked. `--destination` must then be the producer's own address, or the command refuses to build. The CLI prints the lock height before it submits. `doli send` spends an Unbonding output only once it is spendable. See `specs/protocol.md` §3.13.1.

```bash
doli producer request-withdrawal --count <COUNT> [OPTIONS]

Options:
  -c, --count <COUNT>              Number of bonds to withdraw
  -d, --destination <DESTINATION>  Destination doli1... address (default: this wallet).
                                   Never a public key
```

**No confirmation prompt.** `request-withdrawal` prints the penalty and submits in the same
run. The penalty is burned. Run `doli producer simulate-withdrawal --count N` first.
`--destination` reads 64-hex text as an address hash: a public key there loses the payout
(INC-I-267). Use a `doli1...` address.

**Example:**
```bash
# Withdraw 2 bonds
doli producer request-withdrawal --count 2

# Withdraw to a different address
doli producer request-withdrawal --count 2 --destination doli1abc...
```

**INC-I-180:** the CLI derives the withdrawable allowance from the **ProducerSet**
(`selectionWeight − Σ receivedDelegations + delegatedBonds`, minus pending
withdrawals), **aborts** if that disagrees with the wallet's Bond-UTXO count (a
ledger mismatch — retry after the next epoch boundary flushes pending bond
changes), prints both numbers before submitting, and selects Bond inputs by
**count**, not by value. `doli producer exit` applies the same guard for a full drain,
except when the wallet holds no live Bond UTXO (§4.8).

**Producer signature (INC-I-182).** The CLI appends the producer signature, as for
`producer register` (§4.1).

**INC-I-171:** the payout printed below is computed with
`doli_core::validation::vesting::penalized_bond_net` — the SAME core function the consensus
payout bound sums — so what the CLI builds **equals** the bound, one implementation of the
ladder rather than two. The CLI evaluates at the tip slot the node reported and consensus at
`block.header.slot`; the penalty is non-increasing in bond age, so the block's bound can only
be equal or looser, and an honest CLI-built withdrawal is accepted at every tier.

From `inc_i_171_vesting_penalty_activation_height` a hand-crafted transaction claiming a
higher payout than that bound is **rejected** at block validation with
`ECON_WITHDRAWAL_PAYOUT_EXCEEDS_NET`, and a Bond input with undecodable `extra_data` with
`ECON_WITHDRAWAL_BOND_EXTRA_DATA_MALFORMED`. That height is pinned at 133_640 on testnet and 418_000 on mainnet (both 2026-09-07); `u64::MAX` on devnet
today, so the penalty is still a client-side convention below it — see
`specs/protocol.md` §3.13.

**Output shows FIFO breakdown before submitting:**
```
Your bonds (5 total):
  2 bonds — vested (0% penalty)
  1 bonds — Q3 (25% penalty)
  1 bonds — Q2 (50% penalty)
  1 bonds — Q1 (75% penalty)

Withdrawing 3 bonds (FIFO — oldest first):
  2 x vested (0% penalty): 20.00000000 DOLI -> 20.00000000 DOLI (0.00000000 DOLI burned)
  1 x Q3 (25% penalty): 10.00000000 DOLI -> 7.50000000 DOLI (2.50000000 DOLI burned)
  --------------------------------------------------
  Total: 30.00000000 DOLI -> 27.50000000 DOLI (2.50000000 DOLI burned)

You receive: 27.50000000 DOLI
Penalty burned: 2.50000000 DOLI
```

**Retention verification.** As with `producer register`, the CLI re-queries the node with
`getTransaction` after submitting and only reports on the payout once the node confirms it still
holds the transaction:

```
Submitting withdrawal request...
Verifying the node retained the transaction...
Withdrawal submitted. TX: 7356efe0...
Held in the node mempool — funds become spendable once this transaction is mined.
Bonds removed at next epoch boundary (~7 minutes, Epoch 11).
```

Once mined, the last line becomes `Payout output created — funds are spendable (N confirmation(s)).`
For a gated withdrawal it reads `The payout becomes spendable at height H, after this transaction is mined.`
If the node accepted the transaction and then dropped it, the command exits non-zero with
`Withdrawal request was NOT retained by the node.` and makes no claim about funds.

---

### 4.7. Simulate Withdrawal (Dry Run)

Preview the FIFO penalty breakdown without submitting a transaction.

```bash
doli producer simulate-withdrawal --count <COUNT>

Options:
  -c, --count <COUNT>    Number of bonds to simulate withdrawing
```

**Example:**
```bash
doli producer simulate-withdrawal --count 3
```

Output is identical to `request-withdrawal` but clearly marked as a dry run with no transaction submitted.

---

### 4.8. Exit Producer Set

Exit the producer set completely. Uses 1-day vesting with quarter-based penalties.

```bash
doli producer exit [OPTIONS]

Options:
      --force    Force early exit with penalty
```

**Exit Penalty (1-day vesting):**

| Quarter | Age | Penalty |
|---------|-----|---------|
| Q1 | 0-6h | 75% burn |
| Q2 | 6-12h | 50% burn |
| Q3 | 12-18h | 25% burn |
| Q4+ | 18h+ | 0% |

**Example:**
```bash
# Exit without penalty (after 1 day)
doli producer exit

# Force early exit (with penalty)
doli producer exit --force
```

Without `--force`, the command builds the exit (it reads the wallet's UTXOs and the chain
info), prints the summary below, and stops. Nothing is signed or submitted. If the exit
cannot be built, the preview fails with the same `Cannot build the exit: ...` error.

**What `exit` builds.** `exit` withdraws the producer's whole ProducerSet allowance in one
RequestWithdrawal, built by the same builder as `request-withdrawal`, and appends the producer
signature (§4.1). The bond count comes from the ProducerSet, never from the UTXO-derived
`bondCount`. When the wallet holds Bond UTXOs, their count must equal that allowance, or the
command aborts with `Ledger mismatch`.

**Exit with no live Bond UTXO (INC-I-182, INC-I-262).** When the ProducerSet still lists bonds
but the wallet holds no live Bond UTXO, `exit` still works: it builds the full exit with no Bond
input. When the next block is at or above `inc_i_257_unbonding_activation_height`, the payout is
one Unbonding output to the producer's own address, locked for the unbonding period, and a change
output is not possible. So the exit spends exactly **one** coin: the smallest spendable Normal
output whose amount is above the fee (a coin of exactly fee + 1 locks 1 unit), whatever order the
node lists the coins in. That coin minus the fee is locked; every other coin stays spendable. If
no coin is above the fee, the command refuses to build (`insufficient spendable balance`) and
nothing is submitted. Below that gate it is one Normal output to the same address, funded as
before. See `specs/protocol.md` §3.13.2.

For this zero-Bond exit at or above the gate, the summary replaces `You receive: ...` (which would
read 0) with the locked amount, the lock height and what stays spendable:

```
No Bond is withdrawn. This exit locks 2.99999999 DOLI from one coin.
Unbonding: the payout is locked until height 1070 (unbonding period 60 blocks).
Stays spendable: 40.00000000 DOLI
```

An exit with Bond inputs prints the same lines as before: `You receive: ...`, the penalty lines and,
at or above the gate, the `Unbonding: the payout is locked until height ...` line.

**WHITEPAPER Reference:** Section 6.4 (Bond Lifecycle)
- Penalty burns are permanent (deflationary)

---

### 4.9. Check Slashing Evidence

Check two blocks for double production (equivocation). **This command submits
nothing.** It checks the two blocks and prints advice; nodes detect and submit the
evidence themselves. From the slashing activation height (mainnet 806,859), a
slashed producer has all bonds burned and the key is barred for life: it cannot
register or add bonds again.

```bash
doli producer slash --block1 <HASH> --block2 <HASH>

Options:
      --block1 <HASH>    First conflicting block hash
      --block2 <HASH>    Second conflicting block hash (same slot)
```

**Example:**
```bash
doli producer slash \
  --block1 a1b2c3d4e5f6... \
  --block2 c7d8e9f0a1b2...
```

**WHITEPAPER Reference:** Section 10.3 (Double Production)
- 100% of bond burned permanently
- Immediate exclusion from producer set
- Only unambiguously intentional infractions are slashed

---

### 4.10. Rotate the Producer BLS Key

Replace the producer's on-chain BLS attestation key with the BLS key that this
wallet holds (INC-I-217). The command builds and submits a `RotateBlsKey`
transaction (type 32). The wallet is opened READ-ONLY: a rotation changes the
chain, never `wallet.json`.

```bash
doli producer rotate-bls [OPTIONS]

Options:
  -y, --yes    Accept the irreversible key change without an interactive prompt
```

There are no other flags. The wallet, the RPC endpoint and the network come from
the global options, which go BEFORE the subcommand.

**Preconditions.** The command refuses, before it signs anything, when:

| Refusal | Message |
|---------|---------|
| The wallet holds no BLS key | `this wallet holds no BLS key, so there is nothing to rotate to. Add one first: doli --wallet <wallet> add-bls` |
| The key is not a registered producer | `this key is not a registered producer, so it has no BLS key to rotate` |
| The wallet key is already the on-chain key | `the wallet BLS key is already the key on chain — a rotation would pay a fee to change nothing` |
| A rotation is already queued | the queued key and its effective height are printed first, then the refusal |
| No single UTXO strictly covers the fee | `NoUtxoCoversFee`, with the fee and the largest spendable amount |

The fee is `BASE_FEE + 240 * FEE_PER_BYTE / FEE_DIVISOR` = **3 base units**, the
same formula registration uses. The command spends the SMALLEST single `Normal`
spendable output that strictly exceeds the fee, so the one change output is never
zero.

**Example:**
```bash
# Interactive — prints the notice and prompts
doli -w ~/.doli/mainnet/wallet.json producer rotate-bls

# Non-interactive (scripts, no terminal)
doli -w ~/.doli/mainnet/wallet.json producer rotate-bls --yes
```

**Example output:**
```
Producer BLS Key Rotation
------------------------------------------------------------

  Current BLS key: 8f2a...
  New BLS key:     b41c...
  Fee:             3 base units
  Change output:   99999997 base units
  Takes effect:    at the next epoch boundary

IMPORTANT — a BLS key rotation CANNOT BE UNDONE.

  The new key is queued now and installed at the next epoch boundary.
  Until that boundary the chain still expects the OLD key, and the boundary
  block's own attestation can be lost while the swap lands.
  The only way back to the previous key is ANOTHER ROTATION, with another fee.
  Keep the new BLS secret in this wallet: an attestation signed with a key the
  chain does not hold is not counted.

Rotate the BLS key now? This cannot be undone. [y/N] y

Submitting the rotation transaction...
Verifying the node retained the transaction...
Rotation submitted.
TX Hash: 4ac6808e...
Retention: held in the node mempool, not yet mined

  Current BLS key: 8f2a...
  New BLS key:     b41c...
  Fee:             3 base units
  Change output:   99999997 base units
  Takes effect:    height 412000 (next epoch boundary)
Use 'doli producer status' to confirm the new key once the boundary passes.
```

**Consent.** Only `y` or `yes` is consent. Any other answer aborts with
`Aborted — no rotation was submitted.` A non-terminal stdin is never consent: in
a script you must pass `--yes`, or the command refuses. Every refusal path exits
non-zero, so a caller can never read the exit code as a rotation that happened.

**Activation gate.** `RotateBlsKey` is gated by
`bls_key_rotation_activation_height`, which is 457_855 on mainnet (re-pinned 2026-09-13) and 176_200 on testnet
(pinned 2026-09-12) and `u64::MAX` on devnet. **No RPC method exposes that height**, so the CLI cannot check the
gate before it submits. Below the height the node rejects the transaction and the
CLI prints the node's own text verbatim:

```
Error submitting the BLS key rotation: [ERRTX-ROT002] bls key rotation not activated: current_height=... activation_height=...
```

The text is not paraphrased, because paraphrasing it would hide the real reason.

**Exit codes:**
| Outcome | Exit | Output |
|---------|------|--------|
| Accepted and retained | 0 | `Rotation submitted.`, TX hash, retention state, effective height |
| A precondition refused | non-zero | the refusal message above — nothing submitted |
| Operator declined the prompt | non-zero | `Aborted — no rotation was submitted.` |
| Rejected at submit | non-zero | `Error submitting the BLS key rotation: ...` |
| Accepted then dropped, or retention not checkable | non-zero | the retention error — query the TX hash before retrying |

Never resubmit on a non-zero exit without first checking the transaction's fate.

**After the rotation.** The new key is QUEUED, not installed. Until the epoch
boundary at the reported height, the chain still expects the OLD key. Check the
queue with `getProducer`: a `pendingUpdates` entry with `updateType`
`rotate_bls_key` carries `newBlsPubkey` and `effectiveAtHeight`. After the
boundary, `blsPubkey` reports the new key.

Related: [1.10. Import a BLS Producer Key](#110-import-a-bls-producer-key)
repairs the WALLET when you still hold the registered secret. A rotation changes
what the CHAIN holds, and costs a fee.

---

### 4.11. Delegate Bonds and Revoke a Delegation

Delegate bond weight to another active producer, or revoke your delegation. Both
transactions pay no fee. Both take effect at the next epoch boundary.

```bash
doli producer delegate <DELEGATEE> --bonds <N>
doli producer revoke-delegation
doli producer delegation-status [--address <PUBKEY>]
```

Before it submits, the CLI reads the applied producer set. You and the delegatee
must be registered and active. You cannot delegate to yourself. `--bonds` must not
exceed your available bonds. You must have no delegation. `revoke-delegation`
revokes the delegation that the applied set shows.

The node checks the same conditions against the applied set plus your queued
updates (`MPTX016`). It keeps at most one pending delegation tx per delegator.

- **Revoke, then delegate.** `delegate` refuses until the next epoch boundary,
  because the applied set still shows the delegation. A tool that builds the
  DelegateBond itself gets `MPTX016` until the revoke is mined: wait one block.
- **A pending delegation holds the slot.** While one delegation tx from your key
  is pending, a second one gets `Transaction already in mempool`
  (`TX_ALREADY_EXISTS`). Wait until the first is mined, evicted or expires.
- **Revoke during a queued switch.** `revoke-delegation` names the applied
  delegate. If a same-epoch switch to another delegate is queued, the node
  refuses it with `MPTX013`. Wait for the epoch boundary.
- **Same delegation again after a revoke.** The CLI signs deterministically, so the
  same delegatee and `--bonds` give the same txid as the mined tx, and the node
  refuses it with `MPTX014`. A delegator with one bond has no other `--bonds`
  value. Use AddBond first (`add-bond`, then the new `--bonds` value), or delegate
  to a different delegate. A different `--bonds` value works only while you have
  an unused one.
- **Node busy checking a replay.** If the node must read a block to check a
  DelegateBond that a canonical block may carry and its read budget is spent, it
  refuses with `MPTX017`. Retry after a second.

Codes and causes: `docs/error-codes.md` (MPTX).

---

## 5. Rewards

Block rewards in DOLI work via a pooled epoch model: each block's coinbase goes to the reward pool, and at epoch boundaries, the pool is drained and distributed bond-weighted to qualified producers.

### 5.1. Rewards Subcommands

The `doli rewards` command group has 5 subcommands:

```bash
doli rewards list              # List claimable epochs
doli rewards claim <EPOCH>     # No-op (rewards are paid each epoch)
  -r, --recipient <ADDRESS>    # Recipient address (default: wallet)
doli rewards claim-all         # No-op (rewards are paid each epoch)
  -r, --recipient <ADDRESS>    # Recipient address (default: wallet)
doli rewards history           # No-op (use 'doli history')
  -l, --limit <N>              # Max entries (default: 20)
doli rewards info              # Current epoch info
```

**Note:** Currently, `list`, `claim`, `claim-all`, and `history` print informational messages redirecting to `doli balance`, because rewards are paid automatically once per epoch from the reward pool and no manual claiming is needed. Only `rewards info` queries live epoch data.

### 5.2. Show Epoch Info

Display current epoch status and configuration.

```bash
doli rewards info
```

**Output:**
```
Reward Epoch Information
------------------------------------------------------------
Current Height:      2950
Current Epoch:       8
Last Complete Epoch: 7
Blocks per Epoch:    360
Blocks Remaining:    290
Block Reward:        1.00000000 DOLI
------------------------------------------------------------
```

---

## 6. Signing & Verification

### 6.1 Sign a Message

Create a cryptographic signature for a message.

```bash
doli sign [OPTIONS] <MESSAGE>

Arguments:
  <MESSAGE>    Message to sign

Options:
  -a, --address <ADDRESS>    Address to sign with
```

**Example:**
```bash
doli sign "Hello, world!" --address a1b2c3d4...
```

---

### 6.2 Verify a Signature

Verify a message signature.

```bash
doli verify <MESSAGE> <SIGNATURE> <PUBKEY>

Arguments:
  <MESSAGE>      Message that was signed
  <SIGNATURE>    Signature (hex)
  <PUBKEY>       Public key (hex)
```

**Example:**
```bash
doli verify "Hello, world!" 3045... c455c65d3e17...
```

---

## 7. Producer Keys as Wallets

Producer key files (`.json`) have the same format as wallet files and can be used with `-w` to query balances, send coins, or perform any wallet operation.

### 7.1 Key File Locations

Producer key files follow a consistent path pattern per network:

| Network | Pattern | Example |
|---------|---------|---------|
| Mainnet | `/mainnet/n{N}/keys/producer.json` | `/mainnet/n1/keys/producer.json` |
| Testnet | `/testnet/nt{N}/keys/producer.json` | `/testnet/nt1/keys/producer.json` |

Mainnet producers N1-N12 are on ai2. Testnet producers NT1-NT12 are on ai1. See the ops skill for server details.

### 7.2 Key File Format

**Version 1 (legacy — existing producer keys):**
```json
{
  "name": "producer_1",
  "version": 1,
  "addresses": [
    {
      "address": "f66686eb...",
      "public_key": "202047256a8072a8...",
      "private_key": "3f34d5fda9877fba..."
    }
  ]
}
```

**Version 2 (new wallets — BIP-39 derived key):**
```json
{
  "name": "default",
  "version": 2,
  "addresses": [
    {
      "address": "a1b2c3d4...",
      "public_key": "c455c65d3e17...",
      "private_key": "3f34d5fda9877fba..."
    }
  ]
}
```

| Field | Description |
|-------|-------------|
| `version` | 1 = legacy, 2 = BIP-39 derived key |
| `address` | Truncated 20-byte address (40 hex chars) |
| `public_key` | Ed25519 public key (64 hex chars) — used as producer identity |
| `private_key` | Ed25519 private key — **never share this** |

In v2 wallets, the primary key is derived from a BIP-39 seed phrase: `Ed25519_seed = BIP39_seed("")[:32]`. The seed phrase is **not stored** in the wallet file — it is written to a separate `.seed.txt` file at creation time. Write it down on paper, then delete the file. Additional addresses are random (not seed-derived).

The **pubkey hash** used for balance queries is derived from `public_key` via domain-separated BLAKE3: `BLAKE3(le32(12) || "DOLI_ADDR_V1" || pubkey_bytes)`.

### 7.3 Querying Producer Balances

**IMPORTANT:** A wallet-scoped balance (`doli balance`, `doli balance --all`) reads the wallet file, so
it needs `-w` whenever the wallet is not at the auto-detected path — otherwise the CLI fails with
`wallet not found` / `cannot read wallet`. A `--address` query does **not** read the wallet at all
(INC-I-161), so it needs neither `-w` nor read access to the producer key.

```bash
# Query balance using a producer key file as wallet
doli -w /path/to/producer.json balance

# Query from a remote node
doli -w /path/to/producer.json -r http://127.0.0.1:8546 balance

# Query a specific address — no wallet read, no -w needed
doli balance --address <64-char-pubkey-hash-or-bech32>
```

**Example — check all producers from omegacortex:**

```bash
for i in 1 2 3; do
  echo "=== P$i ==="
  doli -w ~/.doli/mainnet/keys/producer_$i.json balance
done
```

**Example — check an external address:**

```bash
doli balance --address doli1abc...
```

### 7.4 Sending From a Producer Wallet

These are producer **wallets** for balance/send, not the maintainer release-signing keys — those
are the rotated wallets at `~/.ssh/doli/maintainer-{1,2,3}.json` (see `docs/releases.md`).

Producer keys are full wallets. You can send coins directly (sends immediately, no confirmation):

```bash
doli -w ~/.doli/mainnet/keys/producer_1.json send doli1recipient... 100
```

### 7.5 Batch Scripting Pattern

When scripting multiple CLI calls, always use `-w` and check for errors:

```bash
CLI=~/repos/doli/target/release/doli
W=~/.doli/mainnet/keys/producer_1.json

# Send to multiple addresses (2s delay between for mempool propagation)
for addr in doli1aaa... doli1bbb... doli1ccc...; do
  $CLI -w $W send "$addr" 11 2>&1
  sleep 2
done

# Check balances for external addresses (no wallet read — -w not needed)
for addr in doli1aaa... doli1bbb...; do
  $CLI balance --address "$addr" 2>&1
done
```

---

## 8. Complete Workflow Examples

### 8.1 New User Workflow

```bash
# 1. Create wallet (write down the 24 recovery words!)
doli new --name "my_doli_wallet"

# 2. Write down the seed phrase, then delete the seed file
rm ~/.doli/wallet.seed.txt

# 3. Generate receiving address
doli address --label "main"

# 4. View address
doli addresses

# 5. After receiving funds, check balance
doli balance
```

### 8.2 Becoming a Producer

```bash
# 1. Ensure you have enough DOLI (10 per bond on mainnet, 1 per bond on testnet)
doli balance

# 2. Register with 1 bond
doli producer register --bonds 1

# 3. Check registration status
doli producer status

# 4. Later, add more bonds for more block slots
doli producer add-bond --count 4
```

### 8.3 Exiting as a Producer

```bash
# 1. Check current status and bond vesting
doli producer status

# 2. Preview withdrawal penalty (dry run)
doli producer simulate-withdrawal --count 2

# 3. Withdraw bonds (no prompt; FIFO; the penalty is burned;
#    from mainnet height 806,859 the payout is locked for 60,480 blocks)
doli producer request-withdrawal --count 2

# 4. Or exit completely
doli producer exit
```

### 8.4 Reporting Equivocation

If you observe double production (same producer, same slot, different blocks):

```bash
# 1. Identify the conflicting blocks (both should be for same slot)
# You'll need the block hashes from your node logs or explorer

# 2. Check the evidence (the command submits nothing)
doli producer slash \
  --block1 a1b2c3d4... \
  --block2 e5f6a7b8...

# The malicious producer's bond will be burned
```

---

## 9. Node Commands (doli-node)

The `doli-node` binary provides node management, update voting, and maintainer operations.

### 9.1 Running the Node

```bash
doli-node run [OPTIONS]

Options:
  --producer               Enable block production
  --producer-key <PATH>    Path to producer key file (required with --producer)
  --no-auto-update         Opt out of automatic updates (default: ON)
  --update-notify-only     Only notify about updates, don't apply
  --p2p-port <PORT>        P2P listen port
  --rpc-port <PORT>        RPC listen port
  --bootstrap <ADDR>       Bootstrap node multiaddr
  --no-dht                 Disable DHT discovery
  --chainspec <PATH>       Path to chainspec JSON file
```

**Example:**
```bash
# Run a non-producing node
doli-node --network testnet run

# Run a producing node
doli-node --network testnet run --producer --producer-key wallet.json
```

### 9.2 Node Management

```bash
# Initialize data directory
doli-node init --network mainnet

# Show node status
doli-node status

# Import blocks from file
doli-node import <path>

# Export blocks to file
doli-node export <path> --from 0 --to 1000

# Rebuild height index from block headers (fixes corrupt index)
doli-node reindex

# Recover chain state from blocks (rebuild UTXO/producers/state)
doli-node recover [--yes]

# Remove the top N blocks of a STOPPED node with undo data (max 100). Restores the UTXO set,
# the producer set, the chain state and the epoch state of the new tip
doli-node --network NETWORK --data-dir /path/to/data truncate --blocks N [--yes]

# Full repair pipeline (corrupt state with intact blocks):
#   reindex rebuilds height_index → recover replays blocks → start node
doli-node --network NETWORK --data-dir /path/to/data reindex
doli-node --network NETWORK --data-dir /path/to/data recover --yes

# Check a STOPPED node's persisted producer set against a block replay (read-only)
doli-node --network NETWORK --data-dir /path/to/data check-producer-set

# List a STOPPED node's Exited producers that still own Bond UTXOs (read-only)
doli-node --network NETWORK --data-dir /path/to/data exited-bond-census

# List producer records not backed by their Bond UTXOs (read-only; separate binary; a checkpoint dir works)
doli-bond-backing-census --network NETWORK --data-dir /path/to/data [--allowed-keys FILE]
```

`--network` and `--data-dir` are global flags: they work before or after the subcommand
(`doli-node check-producer-set --network testnet --data-dir /path/to/data` is the same command).
`--log-level` and `--config` go before the subcommand.

**`check-producer-set`** (no flags of its own).
It replays heights `1..=best_height` of the block store through `apply_block(Replay)` on a
headless node in a scratch directory under the temp dir (`TMPDIR`), then compares the rebuilt
ProducerSet (canonical bytes and the ordered pending queue) with the persisted one.

- **Read-only:** it opens `state_db` and `blocks` with RocksDB read-only opens (no copy). They take
  no lock and write no file in the data directory; any RocksDB info log goes to the scratch directory.
  It probes each `LOCK` file with a non-blocking fcntl write lock that it releases at once, and it
  never creates or writes that file.
- **Scratch cleanup:** the scratch copy (`doli-check-producer-set-<pid>-<nanos>` under the temp dir)
  is removed on every normal and error exit and on SIGINT/SIGTERM (exit 1). An abort that cannot
  run cleanup (`kill -9`, a panic in a release build, power loss) leaves a directory that the next
  run removes: on start the command removes such directories whose `<pid>` is not a live process.
- **Cost:** the replay takes about as long as `recover`. The scratch directory needs free space
  of about the size of `blocks/` plus `state_db/`.
- **Chainspec:** the replay node uses the chainspec and the genesis producer set that `run` uses on a fresh start: the embedded one on mainnet
  and testnet; on devnet `<data-dir>/chainspec.json` when present (read from the data directory,
  not the scratch directory), else the built-in devnet parameters.
- **Output:** one verdict line, then one `key=value` summary line:

| Verdict | Summary line | Exit |
|---------|--------------|------|
| `EQUAL` | `height=<h> producers=<n> pending=<k>` | 0 |
| `DIFFERS` | `height=<h> producers=<p>/<r> status_mismatches=<n> pending=<p>/<r>` (`p` persisted, `r` rebuilt) | 2 |
| `NOT-CHECKABLE` | `reason=snap_sync_height` \| `reason=holed_block_store` \| `reason=lock_held` | 3 |

`status_mismatches` counts producers whose status differs, including a producer present on one
side only. Any error (for example a missing `state_db`, or a replayed tip hash that is not the
persisted best hash) exits 1 with the message on stderr. What to do with each verdict:
[troubleshooting.md §1.14](./troubleshooting.md#114-producer-set-residue-check-check-producer-set-inc-i-261).

**`exited-bond-census`** (no flags of its own). It reads the persisted producer set and, for each
`Exited` producer, the Bond UTXOs owned by its bond owner (one owner-index lookup per producer, no
full UTXO scan). It uses the same loader as `check-producer-set`: the same `LOCK` probe, a scratch
directory under the temp dir for the RocksDB info log, and a read-only `state_db` open. It writes
nothing in the data directory and does no replay.

- **Output:** one JSON line per `Exited` producer that owns at least one Bond UTXO (sorted by key),
  then one `key=value` summary line:

```
{"key":"<pubkey hex>","status":"Exited","bond_count":2,"total":300000000,"bonds":[{"outpoint":"<tx hash hex>:0","amount":100000000},{"outpoint":"<tx hash hex>:1","amount":200000000}]}
height=<h> exited_with_bonds=<n> bond_utxos=<m> total=<sum of all listed amounts>
```

- **Exit:** 0 when the census ran (also with no record). 1 on any error; a `LOCK` held by another
  process (a running node) is an error: no record is printed and the message names the lock.

**`doli-bond-backing-census`** (a separate binary of the `doli-node` package, built by
`cargo build --release -p doli-node` to `target/release/doli-bond-backing-census`; flags `--network`,
`--data-dir`, and the optional `--allowed-keys FILE`). It probes the `state_db` `LOCK` the same way as
`exited-bond-census` and opens `state_db` read-only with the RocksDB info log in a scratch dir under the
temp dir, so `--data-dir` can be a stopped node's data dir or a `createCheckpoint` directory
(`<data>/checkpoints/h<height>-<ts>/`). It writes nothing in the data directory. For every
producer record it sums the Bond UTXOs owned by the record's bond owner and lists the record when
the stored `bond_amount` differs from that sum, or the stored `bond_count` differs from the number
of those UTXOs. `FILE` holds producer keys in hex, one per line; blank lines and `#` comments are
skipped; any other line is an error.

- **Output:** one line per listed record (sorted by key), then one summary line:

```
MISMATCH key=<hex> differs=bond_amount|bond_count|bond_amount,bond_count status=<s> bond_count=<n> bond_amount=<a> bond_outputs=<k> bond_value=<v> withdrawal_pending_count=<w> delegated_to=<hex|-> delegated_bonds=<d> received_delegations=<r> pending_updates=<p> allowed=yes|no[ ignored: <reason>]
height=<h> hash=<best hash hex> producers=<n> listed=<m> not_allowed=<k> ignored=<i> blocking=<b>
```

- **Blocking row:** a listed record blocks when all three hold: its status can hold weight
  (`Active` or `Unbonding`), its stored `bond_amount` is above the Bond UTXO value or its stored
  `bond_count` is above the number of Bond UTXOs, and its key is not in `FILE`. Any other listed
  row ends with ` ignored: status cannot hold weight` (`Slashed`, `Exited`) or
  ` ignored: not credited above backing` (stored values not above the Bond UTXOs) and never
  changes the exit code. `blocking` counts the blocking rows; `ignored` counts the marked rows.
- **Exit:** 0 when `blocking` is 0; 3 when `blocking` > 0; 1 on any error (missing `state_db`, a
  held `LOCK`, a bad `FILE`), with no `MISMATCH` line; 2 on a bad command line (clap usage error).
- A record with a queued update (`pending_updates` > 0, for example an AddBond or a withdrawal in the
  current epoch) is listed too; read the row before acting.
  Use a checkpoint taken at an epoch-boundary height: the boundary block applies the queued updates,
  so honest records with queued work match there and are not listed.

---

## 10. Update Commands (doli update)

The update system uses 3/5 maintainer multisig (via SIGNATURES.json in GitHub Releases) with a 2-epoch (~2h) veto period and 40% threshold.

### 10.1 Check for Updates

```bash
doli update check
```

### 10.2 View Update Status

```bash
doli update status
```

### 10.3 Vote on Updates

Producers can vote to approve or veto pending updates.

```bash
doli update vote --approve --version <VERSION>
doli update vote --veto --version <VERSION>
```

**WHITEPAPER Reference:** Section 15 (Governance). Note: the code implements a 40% veto threshold by producer HEAD COUNT — one active producer, one vote. The weighted variant the WHITEPAPER describes was never reachable from production code and was deleted in INC-I-172.

### 10.4 View Vote Status

```bash
doli update votes --version <VERSION>
```

### 10.5 Apply Update

```bash
doli update apply
```

### 10.6 Rollback

```bash
doli update rollback
```

---

## 11. Maintainer Commands (doli maintainer)

Genesis seeded the maintainer set from the first 5 registered producers. Both networks have since rotated it by governance. A node that replays the chain derives the current set from that history; a snap-synced node takes the set a peer quorum agrees on (INC-I-248). Changes require 3/5 multisig.

### 11.1 List Maintainers

```bash
doli maintainer list
```

**WHITEPAPER Reference:** Section 15.1 (Maintainer Bootstrap) - First 5 producers become maintainers.

---

## 12. NFT Operations

All NFT commands live under `doli nft` with action flags.

### 12.1. List NFTs

```bash
doli nft --list
doli nft -l
```

Shows all NFTs owned by the wallet (token ID, content, UTXO reference). The list
also includes **encrypted content** items: `doli nft --mint` produces an
EncryptedContent output (private, encrypted) rather than a plain `nft` output, so
those items are shown in a separate "Encrypted content" section with their content
hash, MIME type, and a `doli nft --export` decrypt hint. (Only `doli nft --batch`
mints plain `nft` outputs.)

### 12.2. NFT Info

```bash
doli nft --info <UTXO>
doli nft -i 7e445810be1e5ecc...:0
```

Displays token ID, content hash/URI, owner address, value, and spending condition.

### 12.3. Mint NFT

```bash
doli nft --mint <CONTENT> [OPTIONS]

Options:
  -c, --condition <COND>    Spending condition (default: signature of minter)
  -a, --amount <DOLI>       DOLI value to attach (default: 0)
      --royalty <PERCENT>   Royalty for the creator (e.g. 5 = 5%)
      --data <HEX>          Raw binary data (hex) to embed on-chain
```

**Example:**
```bash
doli nft -m "ipfs://QmMyArtwork"
doli nft -m "hello-world" --amount 0.01 --royalty 5
doli nft -m "my-art" --data "deadbeef..."
```

Creates a new unique NFT. Content can be an IPFS CID, HTTP URL, hex hash, or plain text.
Default condition: signature of the minter (only minter can transfer).

### 12.4. Transfer NFT

```bash
doli nft --transfer <UTXO> --to <ADDRESS>
doli nft -t 7e445810be1e5ecc...:0 --to tdoli1abc...
```

Transfers an NFT to a new owner. Fee is auto-included from wallet's spendable UTXOs.

### 12.5. Sell NFT (Create Offer)

```bash
doli nft --sell <UTXO> --price <DOLI> -o <FILE>
doli nft -s 7e445810be1e5ecc...:0 --price 10.0 -o my_nft.offer
```

Creates a JSON offer file with the NFT details and asking price. Share this file with potential buyers.

### 12.6. Buy NFT (Direct)

```bash
doli nft --buy <UTXO> --price <DOLI> --seller-wallet <PATH>
doli nft -b 7e445810be1e5ecc...:0 --price 10.0 --seller-wallet /path/to/seller.json
```

Atomic purchase: single transaction with NFT transfer + payment. Both buyer and seller sign.
Requires both wallets to be accessible on the same machine (for testing/internal use).

### 12.7. Buy NFT (From Offer)

```bash
doli nft --from <FILE> --seller-wallet <PATH>
doli nft --from my_nft.offer --seller-wallet /path/to/seller.json
```

Completes a purchase from a sell offer file. The offer provides UTXO, price, and token details.
If the offer is a signed PSBT (`--sell-sign` was used), no `--seller-wallet` is needed.

### 12.8. Sell-Sign NFT (PSBT)

Create a pre-signed sell offer. The seller signs their NFT input; the buyer completes later without needing the seller's wallet.

```bash
doli nft --sell-sign <UTXO> --price <DOLI> --to <BUYER_ADDRESS> -o <FILE>
```

### 12.9. Export NFT Content

Extract on-chain NFT content to a file.

```bash
doli nft --export <UTXO> -o <FILE>
```

### 12.10. Batch Mint NFTs

Mint multiple NFTs from a JSON manifest file.

```bash
doli nft --batch-mint <MANIFEST_FILE> [--yes]
```

---

## 13. Fungible Token Operations

### 13.1. Issue Token

Issue a new fungible token (meme coin, stablecoin, etc.) with a fixed supply.

```bash
doli issue-token <TICKER> [OPTIONS]

Arguments:
  <TICKER>    Token ticker (e.g. DOGEOLI, max 16 chars)

Options:
      --supply <SUPPLY>       Total supply (fixed at issuance, in token units)
  -c, --condition <COND>      Optional spending condition (default: signature of issuer)
```

**Example:**
```bash
doli issue-token DOGEOLI --supply 1000000000
```

**Asset ID.** The command derives the `asset_id` from the first input it selects:
`compute_asset_id(inputs[0].prev_tx_hash, inputs[0].output_index)`. This makes the issuance
valid at and above `inc_i_234_activation_height` (see `specs/protocol.md` §3.22.1). Above that
height, a node rejects an issuance whose `asset_id` is not anchored on input 0
(`[ERRTX-AUTH004]`). Tokens issued earlier keep their ids and remain transferable.

---

### 13.2. Token Info

Show metadata for a fungible asset UTXO.

```bash
doli token-info <UTXO>

Arguments:
  <UTXO>    UTXO containing the fungible asset: txhash:output_index
```

**Example:**
```bash
doli token-info abcd1234...:0
```

---

## 14. Pool Operations (AMM)

### 14.1. Create Pool

Create a new AMM pool with initial liquidity.

```bash
doli pool create [OPTIONS]

Options:
      --asset <ASSET>     FungibleAsset ID (hex) for the token side
      --doli <AMOUNT>     Initial DOLI amount
      --tokens <AMOUNT>   Initial token amount (raw token units)
      --fee <BPS>         Fee in basis points (default: 30 = 0.3%)
      --yes               Skip confirmation
```

**Example:**
```bash
doli pool create --asset abcd... --doli 100 --tokens 1000000 --fee 30 --yes
```

---

### 14.2. Swap

Swap assets through a pool.

```bash
doli pool swap [OPTIONS]

Options:
      --pool <POOL_ID>       Pool ID (hex)
      --amount <AMOUNT>      Amount to swap
      --direction <DIR>      Direction: a2b (DOLI->token) or b2a (token->DOLI)
      --min-out <AMOUNT>     Minimum output (slippage protection)
      --yes                  Skip confirmation
```

**Example:**
```bash
doli pool swap --pool abcd... --amount 10 --direction a2b --min-out 9000 --yes
```

---

### 14.3. Add Liquidity

```bash
doli pool add [OPTIONS]

Options:
      --pool <POOL_ID>     Pool ID (hex)
      --doli <AMOUNT>      DOLI amount to add
      --tokens <AMOUNT>    Token amount to add (raw units)
      --yes                Skip confirmation
```

---

### 14.4. Remove Liquidity

```bash
doli pool remove [OPTIONS]

Options:
      --pool <POOL_ID>         Pool ID (hex)
      --shares <AMOUNT>        LP shares to burn (raw units)
      --min-doli <AMOUNT>      Minimum DOLI to receive
      --min-tokens <AMOUNT>    Minimum tokens to receive
      --yes                    Skip confirmation
```

---

### 14.5. List Pools

```bash
doli pool list
```

---

### 14.6. Pool Info

```bash
doli pool info <POOL_ID>
doli pool info --pool <POOL_ID>   # flag form, consistent with swap/add/remove

Arguments:
  <POOL_ID>    Pool ID (hex) — positional form
Options:
  --pool <POOL_ID>   Pool ID (hex) — flag form (mutually exclusive with positional)
```

The pool id may be given either positionally or via `--pool`, matching the
`swap`/`add`/`remove` subcommands which use `--pool`.

> Note: `pool create` refuses to create a pool that already exists for the same
> asset pair and fee tier (a duplicate `CreatePool` would otherwise be rejected
> on-chain *after* the deposit is spent, burning your funds). Use `pool add` to
> deposit into an existing pool.

---

## 16. Payment Channel Operations

### 16.1. Open Channel

Open a payment channel with a counterparty.

```bash
doli channel open <PEER> <CAPACITY> [OPTIONS]

Arguments:
  <PEER>        Counterparty address (doli1... or hex pubkey_hash)
  <CAPACITY>    Channel capacity in DOLI

Options:
  -f, --fee <FEE>    Fee for the funding transaction (default: auto)
```

---

### 16.2. Channel Pay

Send a payment through a channel.

```bash
doli channel pay <CHANNEL> <AMOUNT>

Arguments:
  <CHANNEL>    Channel ID (hex, first 16 chars sufficient)
  <AMOUNT>     Amount to send in DOLI
```

A channel must be `Active` to pay. A freshly opened channel sits in
`FundingBroadcast` until its funding transaction confirms on-chain. `pay`
refreshes this lazily: it queries the funding tx's confirmation count and,
once it reaches the configured depth (testnet 1, mainnet 3), advances the
channel to `Active` before sending. If the node is unreachable the command
warns and leaves the channel unconfirmed (the payment is still rejected).

---

### 16.3. Close Channel (cooperative — two steps)

A cooperative close spends the channel's 2-of-2 funding output, so it needs
**both** parties' signatures. This is a one-shot PSBT-style handoff (the same
pattern as `doli nft --sell-sign` / `--from`):

1. **Initiator** builds the close tx, signs their half, and writes an offer file:

```bash
doli channel close <CHANNEL> [OPTIONS]

Arguments:
  <CHANNEL>    Channel ID (hex)

Options:
  -f, --fee <FEE>          Fee for the close transaction (default: 1 sat)
  -o, --out <FILE>         Offer output file (default: close-<id>.json)
      --force              NOT SUPPORTED in this build (see note below)
```

2. **Counterparty** verifies the initiator's signature, co-signs, and broadcasts:

```bash
doli channel close-finish <FILE>

Arguments:
  <FILE>    Path to the cooperative-close offer file from step 1
```

The offer file is written with owner-only permissions (`0600` on Unix). Only the
channel's two funding parties can finalize it; any other wallet is rejected with
an explanatory `[MPTX007]` message.

> **`--force` (unilateral close) is not supported in this build.** DOLI settles
> on-chain in ~10s at a flat fee, so cooperative close is the supported path.
> Trustless unilateral force-close (pre-signed commitments, revocation,
> penalty/watchtower — i.e. the Lightning/Raiden machinery) is a deliberate
> roadmap item gated on a concrete use case plus economic review, not a CLI gap.
> Passing `--force` returns a clear error pointing to the cooperative flow.

---

### 16.4. List Channels

```bash
doli channel list [OPTIONS]

Options:
  -a, --all    Show all channels including closed
```

---

### 16.5. Channel Info

```bash
doli channel info <CHANNEL>

Arguments:
  <CHANNEL>    Channel ID (hex)
```

---

## 17. Bridge Operations (Cross-Chain Atomic Swaps)

### 17.1. Bridge Swap

Initiate a complete cross-chain atomic swap. Generates a preimage and locks DOLI in a BridgeHTLC.

```bash
doli bridge-swap <AMOUNT> [OPTIONS]

Arguments:
  <AMOUNT>    Amount of DOLI to lock

Options:
      --chain <CHAIN>              Target chain: bitcoin, ethereum, monero, litecoin, cardano, bsc
      --to <ADDRESS>               Recipient address on the target chain
      --counter-rpc <URL>          Counter-chain RPC endpoint
      --confirmations <N>          Required confirmations on counter-chain (default: 6 BTC, 12 ETH)
```

---

### 17.2. Bridge Status

Check the status of a bridge swap.

```bash
doli bridge-status <SWAP_ID> [OPTIONS]

Arguments:
  <SWAP_ID>    Swap ID: txhash:output_index

Options:
      --btc-rpc <URL>     Bitcoin Core RPC endpoint
      --eth-rpc <URL>     Ethereum RPC endpoint
      --auto              Auto-claim/refund when conditions are met
```

---

### 17.3. Bridge Buy

Buy into an existing bridge swap (counterparty side).

```bash
doli bridge-buy <SWAP_ID> [OPTIONS]

Arguments:
  <SWAP_ID>    Swap ID: txhash:output_index

Options:
      --preimage <HEX>     Preimage (64 hex chars) if already known
      --btc-rpc <URL>      Bitcoin Core RPC for auto-detecting preimage
      --eth-rpc <URL>      Ethereum RPC for auto-detecting preimage
      --to <ADDRESS>       Send claimed DOLI to this address
      --yes                Skip confirmation
```

---

### 17.4. Bridge List

List active bridge HTLC swaps on-chain.

```bash
doli bridge-list [OPTIONS]

Options:
      --chain <CHAIN>    Filter by target chain
      --blocks <N>       Number of recent blocks to scan (default: 100)
```

---

### 17.5. Bridge Lock (Advanced)

Lock DOLI in a bridge HTLC manually.

```bash
doli bridge-lock <AMOUNT> [OPTIONS]

Arguments:
  <AMOUNT>    Amount of DOLI to lock

Options:
      --hash <HEX>                   BLAKE3 hashlock hash (64 hex chars)
      --preimage <HEX>               Preimage (auto-computes hash)
      --lock <HEIGHT>                Lock height (claim available after)
      --expiry <HEIGHT>              Expiry height (refund available after)
      --chain <CHAIN>                Target chain
      --to <ADDRESS>                 Recipient on target chain
      --counter-hash <HEX>           Counter-chain hash
      --multisig-threshold <N>       Multisig threshold
      --multisig-keys <KEYS>         Comma-separated multisig key addresses
      --yes                          Skip confirmation
```

---

### 17.6. Bridge Claim

Claim a bridge HTLC with the preimage (receiver side).

```bash
doli bridge-claim <UTXO> [OPTIONS]

Arguments:
  <UTXO>    UTXO: txhash:output_index

Options:
      --preimage <HEX>    Preimage (64 hex chars)
      --to <ADDRESS>      Send claimed funds to this address
      --yes               Skip confirmation
```

---

### 17.7. Bridge Refund

Refund a bridge HTLC after expiry (sender side).

```bash
doli bridge-refund <UTXO> [--yes]

Arguments:
  <UTXO>    UTXO: txhash:output_index
```

A refund spends the HTLC's **signed-refund** branch
(`And(Sig(refund_key), TimelockExpiry)`, per AUDIT-BRIDGE-001). It succeeds only
when **both** hold: (1) you run it with the **creator's wallet** (the refund key
baked into the covenant), and (2) the chain is at or past the **expiry** height.
Otherwise the node returns an explanatory `[MPTX007]`. A claim, symmetrically,
needs the correct preimage **and** the chain at or past the **lock** height.

---

## 18. Upgrade

Upgrade doli binaries to the latest release.

```bash
doli upgrade [OPTIONS]

Options:
      --version <VERSION>           Target version (default: latest)
  -y, --yes                         Skip confirmation
      --doli-node-path <PATH>       Custom path to doli-node binary
      --service <NAME>              Restart only this systemd service
      --data-dir <PATH>             Node data directory holding maintainer_state.bin
                                    (default: the platform node data dir)
      --from-staged <DIR>           Install a release the node staged into <DIR>
                                    (normally <data-dir>/updates) after re-verifying it
```

**Example:**
```bash
# Upgrade to latest
doli upgrade --yes

# Upgrade to specific version
doli upgrade --version v1.1.12 --yes
```

### 18.0. Where agent skills are installed

Every upgrade path (`doli upgrade`, `doli upgrade --from-staged`, the node auto-updater)
also refreshes the agent-skills tree, best-effort: a skills failure never fails an upgrade
whose binary is already installed. The destination is resolved in this order:

1. `DOLI_SKILLS_DIR`, used verbatim.
2. Under `sudo`, the **invoking operator's** home + `.doli/skills` — not root's.
3. Otherwise `$HOME` (or `%USERPROFILE%`) + `.doli/skills`.

The command prints the directory it actually used. An existing directory keeps its owner
across the re-install; a new one created under `sudo` is chowned to `SUDO_UID:SUDO_GID`.
Files are written 0644 and directories 0755, regardless of the caller's umask.

### 18.1. Which keys authorise the install

`doli upgrade` runs as root and refuses to install a release that is not signed by the
trust root of THIS host. It resolves that root from `<data-dir>/maintainer_state.bin`,
the same file the node uses, and prints the provenance before installing:

```
Trust root: OnChain (5 key(s), threshold 3, mainnet) from /var/lib/doli/mainnet
```

- `OnChain` — the host's on-chain maintainer set is authoritative.
- `Bootstrap` — the host has never established an on-chain set (fresh install). The
  compile-time keys are used. If you see this on a node that was previously synced, its
  data directory was wiped or `maintainer_state.bin` was deleted.
- If the file exists but cannot be decoded, the command ABORTS. It never falls back to
  the compiled keys.
- An `OnChain` root that holds one of the 5 retired mainnet genesis keys is not usable
  (INC-I-248): the command refuses every release with `Trust root unavailable`. Do not
  delete `maintainer_state.bin` and do not run `doli snap` to fix it. Upgrade the node to
  a release with the INC-I-248 fix; the node repairs its trust root from its peers at
  start (`docs/troubleshooting.md` §5.4).

### 18.2. `--network` is NOT a security boundary (known gap)

`--network` selects which compile-time key array is used when — and only when — this host
has no on-chain maintainer set. **It does not bind a signature to a network.** The reason
is unchanged: the signed release message is `{version}:{sha256(CHECKSUMS.txt)}` — it
carries **no network term**.

The two bootstrap key arrays were byte-identical until the INC-I-196 mainnet cutover and
are now disjoint (`crates/updater/src/constants.rs`). That narrows who can replay across
networks; it does not close the gap. Verification asks only "is this signer in the
resolved array?", so any holder of a testnet bootstrap key still authorizes a **mainnet**
release on any host that resolves the testnet array, and any signer appearing in both
arrays crosses freely in either direction.

Do not treat `--network` — or the arrays being disjoint — as a control that prevents
cross-network release replay. Closing this requires putting the network into the signed
bytes, which invalidates every already-published `SIGNATURES.json` and therefore needs its
own coordinated rollout (INC-I-172 AUDIT-P2-012, deferred).

### 18.3. `--from-staged <DIR>` — install a release the node staged

A node whose unit cannot write the install directory does not install its own updates. It
verifies the release and stages it under `<data-dir>/updates`. This command is the
privileged half: run it as root to install what the node staged.

```bash
sudo doli --network mainnet upgrade \
  --from-staged /var/lib/doli/mainnet/updates \
  --data-dir /var/lib/doli/mainnet \
  --service doli-mainnet --yes
```

`--network` is a global flag and must precede the `upgrade` subcommand. The command is
non-interactive: it never prompts, and it exits non-zero on any refusal.

It trusts nothing in `<DIR>` on sight. In order it:

1. Reads `ready`, `release.tar.gz`, `CHECKSUMS.txt` and `SIGNATURES.json` from `<DIR>`,
   and refuses when the `ready` version and the manifest version disagree.
2. Resolves the trust root from `<data-dir>/maintainer_state.bin` and prints its
   provenance, key count, threshold and `last_derived_height`. A file that exists but
   cannot be decoded ABORTS — it never falls back to the compiled keys.
3. Re-runs the full L1–L4 release gate over the staged bytes, with the threshold read
   from that trust root, and prints the DISTINCT signer count found.
4. Refuses a staged version that is not newer than the running CLI.
5. Refuses when the `doli-node` target directory is not writable, and names the fix.

Then it backs the target up as `<target>.backup`, installs `doli-node`, installs the
`doli` CLI when the tarball carries one and its own target is writable, and restarts the
service.

**Clean-up contract** — every exit disarms the `ready` marker so the watcher unit cannot
retrigger:

| Outcome | `<DIR>` | Exit |
|---------|---------|------|
| Installed and restarted | removed | 0 |
| Installed, restart failed | `ready` → `ready.installed`, files kept | non-zero |
| Any refusal (nothing installed) | `ready` → `ready.rejected`, files kept as evidence | non-zero |

A refusal leaves the installed binaries byte-identical.

When the target is not writable the command prints:

```
Cannot write /usr/bin/doli-node: its directory is not writable by this process.
  Try: sudo doli upgrade --from-staged /var/lib/doli/mainnet/updates --yes
```

---

## 19. Release Management

### 19.1. Release Sign

Sign a release (maintainer workflow). Signs the message `{version}:{sha256(CHECKSUMS.txt)}` with a producer key.

```bash
doli release sign [OPTIONS]

Options:
      --version <VERSION>    Release version to sign (e.g., v1.0.27)
      --key <PATH>           Path to producer key file (overrides -w wallet)
```

---

### 19.2. Release Verify

Verify a release manifest against this host's maintainer trust root. Runs the same
version binding, CHECKSUMS.txt binding, and k-of-n distinct-signer checks that gate
`doli upgrade`, installs nothing, and exits non-zero on any failure (INC-I-202).

```bash
doli release verify [OPTIONS] --version <VERSION>

Options:
      --version <VERSION>    Release version to verify (e.g., v6.26.3)
      --dir <DIR>            Directory holding SIGNATURES.json + CHECKSUMS.txt.
                             Required for a DRAFT release: the unauthenticated
                             GitHub API cannot see one.
      --data-dir <DATA_DIR>  Node data directory used to resolve the on-chain
                             maintainer set (default: the platform data dir for
                             --network; falls back to the compiled bootstrap root)
```

The trust root line printed first names the provenance (`OnChain` or `Bootstrap`), the
key count, and the threshold. The success line reports the DISTINCT signer count that
was actually found, never the threshold constant.

`scripts/publish-release.sh <version>` is the operator entry point: it downloads the
draft release assets, runs this command over them, and only then promotes the release
with `gh release edit --draft=false --latest`.

---

## 20. Protocol Activation

### 20.1. Protocol Sign

Sign a protocol activation (one maintainer at a time).

```bash
doli protocol sign [OPTIONS]

Options:
      --version <VERSION>    Protocol version to activate (e.g., 2)
      --epoch <EPOCH>        Epoch at which activation occurs
      --key <PATH>           Path to producer key file
```

---

### 20.2. Protocol Activate

Submit a protocol activation transaction (requires 3/5 signatures).

```bash
doli protocol activate [OPTIONS]

Options:
      --version <VERSION>           Protocol version to activate
      --epoch <EPOCH>               Activation epoch
      --description <DESC>          Description of consensus changes
      --signatures <PATH>           Path to JSON file with collected signatures
```

---

## 21. Service Management

Manage the doli-node system service (systemd on Linux, launchd on macOS).

### 21.1. Install Service

```bash
doli service install [OPTIONS]

Options:
  -n, --network <NETWORK>          Network (default: mainnet)
      --name <NAME>                Custom service name (default: doli-{network})
      --data-dir <PATH>            Data directory
      --producer-key <PATH>        Path to producer key file
      --p2p-port <PORT>            P2P listen port
      --rpc-port <PORT>            RPC listen port
```

The generated systemd unit carries `Environment=DOLI_SKILLS_DIR=<operator home>/.doli/skills`
and adds that path to `ReadWritePaths=`. Under `ProtectSystem=full` a path absent from that
list is not merely the wrong one — it is unwritable, and the auto-updater's skills install
fails silently. `doli service install` pre-creates the directory and chowns it to the
service user.

On Linux this also writes, reloads and enables two root helper units next to the node
unit, named after the resolved service name (default `doli-{network}`):

| Unit | Role |
|------|------|
| `{service}-upgrade.path` | Watches `PathExists=<data-dir>/updates/ready`, triggers the unit below. Enabled at boot. |
| `{service}-upgrade.service` | `Type=oneshot`, runs `doli --network <net> upgrade --from-staged <data-dir>/updates --data-dir <data-dir> --service <service> --yes` as root. Path-triggered only, never boot-enabled. |

So a mainnet host with the default name gets `doli-mainnet-upgrade.path` and
`doli-mainnet-upgrade.service`. Without them a sandboxed node stages every approved
update and nothing ever installs it.

Hosts installed before this existed get the pair from any root install path (INC-I-222):
`sudo doli service refresh-helpers [--name <NAME>] [--data-dir <PATH>]`, a **root**
`doli upgrade`, `install.sh`, or the `.deb` / `.rpm` post-install script. Each rewrites
both units when `/etc/systemd/system/{service}.service` is present and the content
differs, then reloads and enables the watcher. Off Linux, as non-root, or without that
unit it does nothing. `install.sh` and the post-install scripts run it for `mainnet` and
`testnet`. Re-running `doli service install` is also safe — both writes are plain
overwrites.

### 21.2. Uninstall Service

```bash
doli service uninstall [--name <NAME>]
```

This also disables and deletes `{service}-upgrade.path` and `{service}-upgrade.service`.

### 21.3. Start/Stop/Restart

```bash
doli service start [--name <NAME>]
doli service stop [--name <NAME>]
doli service restart [--name <NAME>]
```

### 21.4. Service Status

```bash
doli service status [--name <NAME>]
```

### 21.5. Service Logs

```bash
doli service logs [OPTIONS]

Options:
      --name <NAME>        Custom service name
  -f, --follow             Follow log output (like tail -f)
  -n, --lines <N>          Number of lines to show (default: 50)
```

---

## 22. Snap Sync

Fast-sync: wipe chain data and download a verified state snapshot from the network.

```bash
doli snap [OPTIONS]

Options:
  -d, --data-dir <PATH>     Data directory (for multi-node setups)
      --seed <URL>           Custom seed RPC endpoint(s) (can specify multiple)
      --no-restart           Skip service stop/restart
      --trust                Trust a single seed without consensus verification
```

**Example:**
```bash
# Snap sync from network defaults
doli -n testnet snap

# Snap sync from a specific seed
doli snap --seed http://127.0.0.1:8500 --trust
```

**Maintainer state (INC-I-248):** `doli snap` always writes `maintainer_state.bin`. After the download, the seeds vote on the snapshot's maintainer digest with `getMaintainerSet.maintainer_set_digest` (only on-chain, non-empty answers count) by the state-root rule: with 2 or more configured seeds and no `--trust`, at least 2 seeds must answer that digest, so a silent seed counts against it. The snapshot's `maintainerState` is installed only when its recomputed digest equals both the field digest and the agreed digest, and it holds no genesis key retired at the snapshot height (mainnet: above 331_457). Otherwise the file holds an EMPTY set at the snapshot height (fail closed) and the node repairs it from its peers. A maintainer disagreement never aborts the snap.

---

## 23. Wipe

Wipe chain data for a fresh resync (preserves keys/ and .env).

```bash
doli wipe [OPTIONS]

Options:
  -n, --network <NETWORK>    Network (default: mainnet)
  -d, --data-dir <PATH>      Data directory (overrides network default)
      --yes                   Skip confirmation prompt
```

**Example:**
```bash
doli wipe --network testnet --yes
```

`doli wipe` also deletes `maintainer_state.bin`, the release trust root. A full resync from
genesis rebuilds it from the governance history. A node that snap-syncs instead holds an
EMPTY root (it refuses every release) until a peer quorum agrees on the set, and then
adopts it (INC-I-248).

---

## 24. WHITEPAPER Operations Mapping

| WHITEPAPER Section | CLI Command |
|--------------------|-------------|
| 2. Transactions | `doli send`, `doli spend`, `doli history` |
| 4.2 Time Structure | `doli chain`, `doli chain-verify` |
| 6. Producer Registration | `doli producer register` |
| 6.2 Activation Bond | `doli producer register --bonds N` |
| 6.3 Bond Stacking | `doli producer add-bond`, `doli producer bonds` |
| 6.4 Bond Lifecycle | `doli producer exit`, `doli producer request-withdrawal`, `doli producer simulate-withdrawal` |
| 7. Producer Selection | `doli producer status`, `doli producer list` |
| 9.1 Emission/Rewards | `doli balance`, `doli rewards info` |
| 10.3 Double Production | `doli producer slash` |
| 12. NFTs/Covenants | `doli nft --mint`, `doli nft --transfer`, `doli nft --buy`, `doli nft --sell` |
| 12. Fungible Tokens | `doli issue-token`, `doli token-info` |
| 13. AMM Pools | `doli pool create`, `doli pool swap`, `doli pool add`, `doli pool remove` |
| 13. Lending | `doli loan create`, `doli loan repay`, `doli loan liquidate` |
| 13. Payment Channels | `doli channel open`, `doli channel pay`, `doli channel close`, `doli channel close-finish` |
| 14. Cross-Chain Bridge | `doli bridge-swap`, `doli bridge-buy`, `doli bridge-claim` |
| 14. Privacy (new keys) | `doli address` |
| 15. Governance | `doli update vote`, `doli maintainer list`, `doli protocol activate` |

---

## 26. Environment Variables

| Variable | Description | Default |
|----------|-------------|---------|
| `DOLI_WALLET_FILE` | Default wallet file path | Auto-detected from network |
| `DOLI_RPC_URL` | Default RPC endpoint | Auto-detected from network |
| `DOLI_NETWORK` | Network (mainnet, testnet, devnet) | `mainnet` |
| `DOLI_MAX_PEERS` | Maximum peer connections (node) | `50` |
| `DOLI_EVICTION_GRACE_SECS` | Peer eviction grace period in seconds (node) | `30` |
| `DOLI_DATA_DIR` | Override data directory (node) | Platform-specific |
| `DOLI_SKILLS_DIR` | Override the agent-skills install directory, used verbatim | `<home>/.doli/skills` |

---

## 27. Exit Codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | General error |
| 2 | Invalid arguments |
| 3 | Network/RPC error |
| 4 | Wallet error |

---

## Gotchas

Common pitfalls that cause silent failures or unexpected behavior:

| Trap | Detail |
|------|--------|
| `--wallet` position | Must go BEFORE subcommand: `doli --wallet f.json send ...` not `doli send --wallet f.json ...` |
| `doli send` confirmation | Prompts for confirmation by default. Use `--yes` to skip. |
| `register` vs `add-bond` | `register --bonds N` vs `add-bond --count N` — different flag names |
| RPC balance fields | Use `confirmed`, `immature`, `total`, `unconfirmed`. NOT `balance` or `spendable` |
| `getProducer` address | Returns `addressHash` — use THAT for `getBalance`, not `publicKey` |
| Raw values | Divide raw RPC values by 1e8 for DOLI display |
| BLS key | `Option<BlsKeyPair>` — node starts without it but attestation signing fails silently |

---

## See Also

- [WHITEPAPER.md](/WHITEPAPER.md) - Protocol specification
- [running_a_node.md](./running_a_node.md) - Node operation guide
- [becoming_a_producer.md](./becoming_a_producer.md) - Detailed producer guide
- [rpc_reference.md](./rpc_reference.md) - RPC API documentation

---

*Last updated: May 2026*
