# Changelog

All notable changes to DOLI releases. Full release notes for each version are in
`docs/release-notes/`.

## [6.46.4] - 2026-11-28

**Mandatory upgrade for every producer and every node operator.** Upgrade before mainnet
block **1,065,240** (estimated 2026-11-30, about 02:00 UTC).

### Changed (consensus, from mainnet block 1,065,240)
- Producer weight counts only bonds that are backed by locked bond outputs.
- After block 1,065,240, a node that still runs an older version is refused by upgraded peers.
  It does not follow the network until it is upgraded.

### Known issue
- Do not run `doli-node recover` or `doli-node restore`. A fix comes in a later version.

Release notes: [docs/release-notes/v6.46.4.md](docs/release-notes/v6.46.4.md)
