# Changelog

All notable changes to DOLI releases. Full release notes for each version are in
`docs/release-notes/`.

## [6.46.4] - 2026-11-30

**Mandatory upgrade for every producer and every node operator.** Upgrade as soon as this
release is published, before mainnet block **1,071,720** (estimated 2026-11-30, about
19:50 UTC).

### Changed (consensus, from mainnet block 1,071,720)
- Producer weight counts only bonds that are backed by locked bond outputs.
- A node that still runs an older version after block 1,071,720 keeps running, but it holds
  wrong producer and reward state. Its owner may not notice. Upgrade before the block.

### Known issue
- Do not run `doli-node recover` or `doli-node restore`. A fix comes in a later version.

Release notes: [docs/release-notes/v6.46.4.md](docs/release-notes/v6.46.4.md)
