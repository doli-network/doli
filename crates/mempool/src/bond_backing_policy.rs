//! Bond-backing node policy, shared by mempool admission and the block builder.
//! From `bond_backing_activation_height` a RequestWithdrawal may not take
//! delegated bonds and a DelegateBond may not delegate more than the producer
//! holds undelegated. Node policy only, not a block-validation rule.

use doli_core::transaction::{Transaction, TxType};
use doli_core::BlockHeight;
use storage::ProducerSet;

use crate::holdings::{of_producer_set, HoldingsLookup};

/// The producer key the policy reads for `tx`, if the policy applies to it.
pub fn policy_producer(tx: &Transaction) -> Option<crypto::PublicKey> {
    match tx.tx_type {
        TxType::RequestWithdrawal => tx.withdrawal_request_data().map(|d| d.producer_pubkey),
        TxType::DelegateBond => tx.delegate_bond_data().map(|d| d.delegator),
        _ => None,
    }
}

/// `Err` refuses `tx`. `lookup` is the holdings of [`policy_producer`]. A
/// lookup that cannot answer refuses: the check is never skipped.
pub fn bond_backing_verdict(
    tx: &Transaction,
    lookup: &HoldingsLookup,
    height: BlockHeight,
    activation: BlockHeight,
) -> Result<(), String> {
    if height < activation || policy_producer(tx).is_none() {
        return Ok(());
    }
    let h = match lookup {
        HoldingsLookup::Found(h) => *h,
        HoldingsLookup::Unregistered { .. } => return Ok(()),
        HoldingsLookup::Unavailable => {
            return Err(format!(
                "[BOND_BACKING_STATE_UNAVAILABLE] {:?} at height={height}: producer state busy",
                tx.tx_type
            ))
        }
    };
    let (asked, limit) = match tx.tx_type {
        TxType::RequestWithdrawal => (
            tx.withdrawal_request_data().map_or(0, |d| d.bond_count),
            h.allowance().saturating_sub(h.delegated),
        ),
        _ => (
            tx.delegate_bond_data().map_or(0, |d| d.bond_count),
            h.bond_count
                .saturating_sub(h.delegated)
                .saturating_sub(h.withdrawal_pending),
        ),
    };
    // A full exit takes every bond not already pending; block apply accepts it
    // and queues a revoke of the delegation, so the policy admits it too.
    let full_exit = tx.tx_type == TxType::RequestWithdrawal && asked == h.allowance();
    if asked > limit && !full_exit {
        return Err(format!(
            "[BOND_BACKING_DELEGATED] {:?} at height={height} asks {asked} bonds but only \
             {limit} are held undelegated (bond_count={}, delegated={}, withdrawal_pending={})",
            tx.tx_type, h.bond_count, h.delegated, h.withdrawal_pending
        ));
    }
    Ok(())
}

/// Builder form: the verdict against a held `ProducerSet` guard.
pub fn bond_backing_verdict_in(
    set: &ProducerSet,
    tx: &Transaction,
    height: BlockHeight,
    activation: BlockHeight,
) -> Result<(), String> {
    let Some(pk) = policy_producer(tx) else {
        return Ok(());
    };
    bond_backing_verdict(tx, &of_producer_set(set, &pk), height, activation)
}
