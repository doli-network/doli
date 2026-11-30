//! ProducerSet bond backing: the epoch-boundary correction and its install check.

use std::collections::{HashMap, HashSet};

use crypto::hash::{hash as crypto_hash, hash_with_domain};
use crypto::{Hash, PublicKey, ADDRESS_DOMAIN};

use super::types::{ProducerInfo, ProducerSet};
use crate::utxo::canonical::parse_record;

fn backed_count(info: &ProducerInfo, bond_unit: u64) -> u32 {
    u32::try_from(info.bond_amount / bond_unit).unwrap_or(u32::MAX)
}

impl ProducerSet {
    /// Lower every record's credited bond count to what its stored
    /// `bond_amount` backs (`bond_amount / bond_unit`). The caller owns the
    /// activation gate and runs this at every epoch boundary at or above it.
    ///
    /// Lower-only: no field is ever raised. Per record:
    /// * `bond_count := min(bond_count, backed)`; when lowered, `bond_amount`,
    ///   `bond_entries` and `additional_bonds` are trimmed to the new count;
    /// * `withdrawal_pending_count := min(.., bond_count)`;
    /// * `delegated_bonds := min(.., bond_count)`, and the delegatee's
    ///   `received_delegations` entry for this delegator is cut by the same
    ///   amount (removed when it reaches 0); a delegator cut to 0 also drops
    ///   `delegated_to` and its whole delegatee entry, as revoke does, so the
    ///   result does not depend on whether unbonding ran first.
    ///
    /// A record at 0 bonds stays in the set and has every received delegation
    /// revoked as `revoke_delegation` does (delegator: `delegated_to = None`,
    /// `delegated_bonds = 0`), so its weight is 0. Records are visited
    /// in key order. Idempotent. Returns the number of records changed.
    pub fn clamp_bond_counts_to_locked(&mut self, bond_unit: u64) -> u64 {
        if bond_unit == 0 {
            return 0;
        }
        let mut keys: Vec<Hash> = self.producers.keys().copied().collect();
        keys.sort();
        let mut adjusted = 0u64;
        let mut cuts: Vec<(PublicKey, Hash, u32, bool)> = Vec::new();
        let mut lowered: HashSet<Hash> = HashSet::new();
        for key in &keys {
            let Some(info) = self.producers.get_mut(key) else {
                continue;
            };
            let backed = backed_count(info, bond_unit);
            let mut changed = false;
            if info.bond_count > backed {
                info.bond_count = backed;
                info.bond_amount = info
                    .bond_amount
                    .min(u64::from(backed).saturating_mul(bond_unit));
                let keep = backed as usize;
                info.bond_entries.truncate(keep);
                info.additional_bonds.truncate(keep.saturating_sub(1));
                changed = true;
            }
            if info.withdrawal_pending_count > info.bond_count {
                info.withdrawal_pending_count = info.bond_count;
                changed = true;
            }
            if info.delegated_bonds > info.bond_count {
                let cut = info.delegated_bonds - info.bond_count;
                info.delegated_bonds = info.bond_count;
                let cleared = info.delegated_bonds == 0;
                if let Some(delegatee) = info.delegated_to {
                    cuts.push((delegatee, *key, cut, cleared));
                }
                if cleared {
                    info.delegated_to = None;
                }
                changed = true;
            }
            if changed {
                adjusted += 1;
                lowered.insert(*key);
            }
        }
        for (delegatee, delegator_hash, cut, cleared) in cuts {
            let Some(target) = self.producers.get_mut(&crypto_hash(delegatee.as_bytes())) else {
                continue;
            };
            if let Some(pos) = target
                .received_delegations
                .iter()
                .position(|(h, _)| *h == delegator_hash)
            {
                let left = target.received_delegations[pos].1.saturating_sub(cut);
                if left == 0 || cleared {
                    target.received_delegations.remove(pos);
                } else {
                    target.received_delegations[pos].1 = left;
                }
            }
        }
        let mut revokes: Vec<(Hash, PublicKey)> = Vec::new();
        for key in &keys {
            let Some(info) = self.producers.get_mut(key) else {
                continue;
            };
            if info.bond_count != 0 || info.received_delegations.is_empty() {
                continue;
            }
            let delegatee = info.public_key;
            for (delegator, _) in std::mem::take(&mut info.received_delegations) {
                revokes.push((delegator, delegatee));
            }
            if lowered.insert(*key) {
                adjusted += 1;
            }
        }
        for (delegator, delegatee) in revokes {
            if let Some(d) = self.producers.get_mut(&delegator) {
                if d.delegated_to == Some(delegatee) {
                    d.delegated_to = None;
                    d.delegated_bonds = 0;
                }
            }
        }
        if adjusted > 0 {
            self.active_cache = None;
        }
        adjusted
    }

    /// First record (in key order) that a snapshot install at or above the
    /// activation gate refuses: `bond_count` above its backed count,
    /// `delegated_bonds` above `bond_count`, or (an active record with no
    /// queued update) `bond_count - withdrawal_pending_count` above the Bond
    /// outputs its address holds. `bond_amounts` maps owner address to the sum
    /// of its Bond output amounts.
    pub fn first_unbacked_record(
        &self,
        bond_unit: u64,
        bond_amounts: &HashMap<Hash, u64>,
    ) -> Option<Hash> {
        if bond_unit == 0 {
            return None;
        }
        let mut bad: Vec<Hash> = self
            .producers
            .iter()
            .filter(|(_, p)| {
                if p.bond_count > backed_count(p, bond_unit) || p.delegated_bonds > p.bond_count {
                    return true;
                }
                if !p.is_active() || !self.pending_updates_for(&p.public_key).is_empty() {
                    return false;
                }
                let owner = hash_with_domain(ADDRESS_DOMAIN, p.public_key.as_bytes());
                let held = bond_amounts.get(&owner).copied().unwrap_or(0) / bond_unit;
                u64::from(p.bond_count.saturating_sub(p.withdrawal_pending_count)) > held
            })
            .map(|(k, _)| *k)
            .collect();
        bad.sort();
        bad.into_iter().next()
    }
}

/// Sum of Bond output amounts per owner address over canonical UTXO bytes
/// (8-byte count header, then records). `None` when the bytes do not parse.
pub fn bond_amounts_by_owner(bytes: &[u8]) -> Option<HashMap<Hash, u64>> {
    let mut pos = 8usize;
    if bytes.len() < pos {
        return None;
    }
    let mut out = HashMap::new();
    while let Some((_, entry, len)) = parse_record(bytes, pos).ok()? {
        if entry.output.output_type == doli_core::OutputType::Bond {
            let e = out.entry(entry.output.pubkey_hash).or_insert(0u64);
            *e = e.saturating_add(entry.output.amount);
        }
        pos += len;
    }
    (pos == bytes.len()).then_some(out)
}
