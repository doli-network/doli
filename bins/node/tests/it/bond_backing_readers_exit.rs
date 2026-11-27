//! Bond-backing rule: a full exit by a producer with an active delegation.
//! World and process control come from `bond_backing_readers`.
//!
//! covers: bond_backing_policy.rs (mempool admission), set_backing.rs (boundary correction)
//!
// OUTPUT CONTRACT: fn Mempool::add_transaction (bond_backing_policy) and fn Node::apply_block
//   with the set_backing correction at each boundary after H
//   O2: node.producer_set (delegator + delegatee after the flush), mempool residency
//   O3: admission Result, block Result
// PATHS: P1 full exit (every bond not yet pending) with delegated > 0, armed
// MATRIX:
//   P1 x O3 mempool + block, O2 after the next flush -> full_exit_with_delegation_admitted_and_backed
// INPUT PARTITIONS: asked == bond_count - withdrawal_pending, delegated 3 of 4.

use storage::Outpoint;

use super::bond_backing_readers::{
    build_e, in_child, line, received_from, run_child_in, unbacked, withdrawal, FEE, H,
};
use super::inc_i_255_m2_common::bond_outpoints_of;
use super::inc_i_255_m4_common::admit_at;

const MOD: &str = "bond_backing_readers_exit::";

// H-3 (Must) — Decision: a failure means a full exit with an active delegation is refused by the mempool, refused in a block, or leaves unbacked delegated weight after the flush.
#[tokio::test]
async fn bond_backing_full_exit_with_delegation_admitted_and_backed() {
    if !in_child() {
        run_child_in(
            MOD,
            "bond_backing_full_exit_with_delegation_admitted_and_backed",
            true,
            &[],
        );
        return;
    }
    let (mut x, e) = build_e().await;
    let ops: Vec<Outpoint> = bond_outpoints_of(&x.r.node, e.public_key()).await;
    assert_eq!(ops.len(), 4, "PRECONDITION: E holds 4 Bond outputs");
    let tx = withdrawal(&x.r, &e, &ops, 4 * x.r.unit() - FEE, 1).await;
    let h = x.r.best().await.0 + 1;
    let pool = admit_at(&x.r.node, &tx, h).await;
    x.r.node
        .mempool
        .write()
        .await
        .remove_transaction(&tx.hash());
    let res = x.mine(vec![tx]).await;
    println!("BOND_BACKING_METRIC full_exit h={h} admit={pool:?} block={res:?}");
    assert!(
        pool.is_ok() && res.is_ok(),
        "a full exit with an active delegation is admitted and applied: admit={pool:?} block={res:?}"
    );
    x.to(4 * H + 1).await;
    let c = x.cap().await;
    let b = *crypto::KeyPair::from_seed([0x55; 32]).public_key();
    let recv = received_from(&x.r, &b, e.public_key()).await;
    println!("BOND_BACKING_METRIC full_exit after_flush {}", line(&c));
    let bad = unbacked(&c);
    assert!(
        recv == 0 && bad.is_empty(),
        "after the flush no delegated weight stays unbacked: B.recv_from_E={recv} unbacked={bad:#?}"
    );
}
