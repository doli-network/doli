//! Bond-backing policy: a full exit with an active delegation.
//!
//! covers: bond_backing_policy.rs (bond_backing_verdict, bond_backing_verdict_in)
//!
// OUTPUT CONTRACT: fn bond_backing_verdict(tx, lookup, height, activation) -> Result<(), String>
//                  fn bond_backing_verdict_in(set, tx, height, activation) -> Result<(), String>
//   O1/O2/O4/O5/O6: none (pure verdicts)
//   O3: Ok admits / packs, Err refuses
// PATHS: P1 full exit (all bonds not yet pending) with delegated > 0 | P2 partial withdrawal into delegated bonds
// MATRIX:
//   P1 x O3 mempool + builder -> full_exit_with_delegation_admitted
//   P2 x O3 mempool + builder -> partial_withdrawal_into_delegated_refused
// INPUT PARTITIONS: asked == bond_count - withdrawal_pending | delegated < asked < that.

#![allow(deprecated)]

use crypto::{Hash, KeyPair, PublicKey};
use doli_core::transaction::Transaction;
use mempool::bond_backing_policy::{bond_backing_verdict, bond_backing_verdict_in};
use mempool::{HoldingsLookup, ProducerHoldings};
use storage::{ProducerInfo, ProducerSet};

const UNIT: u64 = storage::producer::BOND_UNIT;
const ACT: u64 = 100;
const HEIGHT: u64 = 200;

fn add(set: &mut ProducerSet, seed: u8, bonds: u32) -> PublicKey {
    let pk = *KeyPair::from_seed([seed; 32]).public_key();
    let info = ProducerInfo::new_with_bonds(
        pk,
        1000,
        UNIT * u64::from(bonds),
        (Hash::from_bytes([seed; 32]), 0),
        0,
        bonds,
    );
    set.register(info, 1000).expect("FIXTURE: register");
    pk
}

/// E holds 4 bonds and delegates 3 to K.
fn world() -> (ProducerSet, PublicKey) {
    let mut set = ProducerSet::new();
    let e = add(&mut set, 0x71, 4);
    let k = add(&mut set, 0x72, 1);
    set.delegate_bonds(&e, &k, 3).expect("FIXTURE: delegate 3");
    (set, e)
}

fn withdraw(pk: PublicKey, count: u32) -> Transaction {
    Transaction::new_request_withdrawal(Vec::new(), pk, count, Hash::from_bytes([9; 32]), 0)
}

fn lookup() -> HoldingsLookup {
    HoldingsLookup::Found(ProducerHoldings {
        bond_count: 4,
        pending_addbond: 0,
        withdrawal_pending: 0,
        delegated: 3,
    })
}

// H-3 (Must) — Decision: a failure means the node refuses the full exit the consensus accepts (it queues the revoke), so the exit never reaches a block.
#[test]
fn bond_backing_policy_full_exit_with_delegation_admitted() {
    let (set, e) = world();
    let tx = withdraw(e, 4);
    let pool = bond_backing_verdict(&tx, &lookup(), HEIGHT, ACT);
    let build = bond_backing_verdict_in(&set, &tx, HEIGHT, ACT);
    println!("BOND_BACKING_METRIC full_exit mempool={pool:?} builder={build:?}");
    assert!(
        pool.is_ok() && build.is_ok(),
        "a full exit with an active delegation is admitted and packed: mempool={pool:?} builder={build:?}"
    );
}

// H-3 (Must) — Decision: a failure means a partial withdrawal that takes delegated bonds is admitted.
#[test]
fn bond_backing_policy_partial_withdrawal_into_delegated_refused() {
    let (set, e) = world();
    let tx = withdraw(e, 3);
    let pool = bond_backing_verdict(&tx, &lookup(), HEIGHT, ACT);
    let build = bond_backing_verdict_in(&set, &tx, HEIGHT, ACT);
    println!("BOND_BACKING_METRIC partial_wd mempool={pool:?} builder={build:?}");
    assert!(
        pool.is_err() && build.is_err(),
        "a partial withdrawal into delegated bonds stays refused: mempool={pool:?} builder={build:?}"
    );
}
