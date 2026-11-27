//! Bond-backing mempool refusal when producer state cannot be read: when it
//! fires, per node population, and what a submitter sees.
//!
//! World: `bond_backing_readers::build_e` (gate H = 40, armed in a child
//! process). E registers 4/4 after H and delegates 3 to B; the probe tx is E's
//! RequestWithdrawal of 3 Bond outputs (3 > 1 held undelegated).
//! "Busy" = this test holds the node's `producer_set` write guard across the
//! admission call, the state every apply/rollback/reorg/install writer creates.
//!
// OUTPUT CONTRACT: fn Mempool::add_transaction(tx, &UtxoSet, height, slot) -> Result<AddTransactionResult, MempoolError>
//                  (via the node's admission lane; refusal text from bond_backing_verdict)
//                  fn zero_flow_mined::admit_zero_flow(..) -> Result<Hash, MempoolError>  (DelegateBond lane)
//                  fn bond_backing_verdict(tx, &HoldingsLookup, height, activation) -> Result<(), String>
//   O1: none (no mutable params)
//   O2: mempool residency of the tx (receiver); node.mempool_producer_holdings (published snapshot, read only)
//   O3: Result — Ok admits; Err text ([BOND_BACKING_STATE_UNAVAILABLE] | [BOND_BACKING_DELEGATED] | other),
//       MempoolError::error_code() + to_structured_json() (the RPC `data` object)
//   O4: none (admission writes no store)
// PATHS: P1 steady state (snapshot refreshed by apply_block) | P2a restart through Node::new |
//        P2b rebuild_producer_set_from_blocks under the write guard | P2c tip below H |
//        P3 fresh node right after apply_snap_snapshot, before / after the next applied block |
//        P4 rollback_one_block (reorg primitive) | P5 tx types and heights | P6 zero-flow DelegateBond lane
// MATRIX:
//   P1 x O2,O3 -> bond_backing_unavailable_live_fleet_snapshot_answers_while_busy
//   P2a x O2,O3 -> bond_backing_unavailable_restart_seeds_snapshot_before_first_block
//   P2b x O2,O3 -> bond_backing_unavailable_rebuild_from_blocks_snapshot_answers
//   P2c x O3 -> bond_backing_unavailable_needs_tip_at_or_after_gate
//   P3 x O2,O3 -> bond_backing_unavailable_after_snapshot_install_until_next_block
//   P4 x O2,O3 -> bond_backing_unavailable_rollback_keeps_published_snapshot
//   P5 x O3 -> bond_backing_unavailable_refusal_scope_is_policy_types_after_gate
//   P6 x O2,O3 -> bond_backing_unavailable_zero_flow_delegation_never_reports_busy_state
//   P4' execute_reorg x O2,O3 -> bond_backing_unavailable_execute_reorg_keeps_published_snapshot (GAP 5)
//   P2d Node::new on an empty data dir x O2,O3 -> bond_backing_unavailable_fresh_node_new_before_first_block (GAP 3)
//   P3' non-fresh node installs a snapshot x O2,O3 -> bond_backing_unavailable_nonfresh_install_keeps_old_snapshot (GAP 4)
// INPUT PARTITIONS: snapshot empty | populated; live set free | write-held; tip < H | tip >= H.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crypto::{Hash, KeyPair};
use doli_core::transaction::{DelegateBondData, Transaction, TxType};
use doli_node::node::{Node, RollbackAuthority};
use mempool::bond_backing_policy::bond_backing_verdict;
use mempool::{HoldingsLookup, MempoolError, ProducerHoldings};
use network::sync::ReorgResult;
use network::VerifiedSnapshot;
use storage::ProducerSet;

use super::bond_backing_readers::{
    blank_rig, build_e, in_child, run_child_in, withdrawal, World, FEE, H,
};
use super::inc_i_255_m2_common::{bond_outpoints_of, Rig};
use super::inc_i_255_m4_common::admit_at;

const MOD: &str = "bond_backing_state_unavailable::";
const UNAV: &str = "[BOND_BACKING_STATE_UNAVAILABLE]";
const DELEG: &str = "[BOND_BACKING_DELEGATED]";

macro_rules! t {
    ($name:ident, $body:expr) => {
        #[tokio::test]
        async fn $name() {
            if !in_child() {
                run_child_in(MOD, stringify!($name), true, &[]);
                return;
            }
            $body;
        }
    };
}

// ---------------------------------------------------------------- helpers

fn metric(line: String) {
    println!("BOND_BACKING_METRIC unavailable {line}");
}

fn text<T>(r: &Result<T, MempoolError>) -> String {
    match r {
        Ok(_) => "Ok".to_string(),
        Err(e) => e.to_string(),
    }
}

fn published(node: &Node) -> Vec<(crypto::PublicKey, ProducerHoldings)> {
    node.mempool_producer_holdings
        .read()
        .expect("published snapshot lock")
        .clone()
}

async fn wd_tx(x: &World, e: &KeyPair) -> Transaction {
    wd_tx_on(&x.r, e).await
}

/// E's withdrawal of 3 Bond outputs, its unbonding lock judged at `r`'s tip.
async fn wd_tx_on(r: &Rig, e: &KeyPair) -> Transaction {
    let ops = bond_outpoints_of(&r.node, e.public_key()).await[..3].to_vec();
    withdrawal(r, e, &ops, 3 * r.unit() - FEE, 0).await
}

fn delegation(from: &KeyPair, to: crypto::PublicKey, n: u32) -> Transaction {
    let mut data = DelegateBondData::new(*from.public_key(), to, n);
    data.signature = crypto::signature::sign_hash(&data.signing_message(), from.private_key());
    Transaction::new_delegate_bond(data)
}

/// Admission as `sendTransaction` runs it (height = local best_height); `busy`
/// holds the producer-set write guard across the call.
async fn submit(node: &Node, tx: &Transaction, busy: bool) -> (Result<(), MempoolError>, bool) {
    let h = node.chain_state.read().await.best_height;
    let res = if busy {
        let _guard = node.producer_set.write().await;
        admit_at(node, tx, h).await
    } else {
        admit_at(node, tx, h).await
    };
    let resident = node.mempool.read().await.contains(&tx.hash());
    (res, resident)
}

/// The node's own state at its tip, as a peer would serve it.
async fn served(x: &Rig) -> VerifiedSnapshot {
    served_with(x, |_| {}).await
}

/// `served`, with `edit` applied to a copy of the producer set first.
async fn served_with(x: &Rig, edit: impl FnOnce(&mut ProducerSet)) -> VerifiedSnapshot {
    let node = &x.node;
    let cs = node.chain_state.read().await;
    let utxo = node.utxo_set.read().await;
    let mut ps = node.producer_set.read().await.clone();
    edit(&mut ps);
    let base = storage::StateSnapshot::create(&cs, &utxo, &ps).expect("create");
    let mut s = VerifiedSnapshot {
        block_hash: base.block_hash,
        block_height: base.block_height,
        chain_state: base.chain_state_bytes,
        utxo_set: base.utxo_set_bytes,
        utxo_staged: None,
        producer_set: base.producer_set_bytes,
        state_root: Hash::ZERO,
        block_header_bytes: None,
        epoch_bond_snapshot_bytes: None,
        epoch_accumulators_bytes: None,
        epoch_state_bytes: Some(node.epoch_state.serialize()),
    };
    let ah = node
        .config
        .network
        .params()
        .inc_i_181_pending_root_activation_height;
    s.state_root = storage::compute_state_root_from_bytes_gated(
        &s.chain_state,
        &s.utxo_set,
        &s.producer_set,
        ah,
    )
    .expect("root over the served bytes");
    s
}

/// Drop the node and reopen its data dir through the production constructor.
async fn restart(mut r: Rig) -> Rig {
    let config = r.node.config.clone();
    let key = r.keys.honest.clone();
    drop(r.node);
    let mut node = Node::new(config, Some(key), None, None, None, None)
        .await
        .expect("Node::new reopens the data dir");
    node.params.blocks_per_era = 100_000;
    node.params.genesis_time = 0;
    r.node = node;
    r
}

/// A fresh node that installed `x`'s tip snapshot; also returns x's next block.
async fn installed(x: &World) -> (Rig, doli_core::Block, usize, Result<(), String>) {
    let snap = served(&x.r).await;
    let next = x.r.next_block(Vec::new(), 0).await;
    let mut y = blank_rig().await;
    let before = published(&y.node).len();
    let res = y
        .node
        .apply_snap_snapshot(snap)
        .await
        .map_err(|e| format!("{e:#}"));
    (y, next, before, res)
}

// ---------------------------------------------------------------- P1 live fleet

// Owner ruling P2 row "live fleet" (Must) — Decision: a failure means a steady-state node refuses RequestWithdrawal as "state busy" whenever a writer holds the producer set, so live-fleet users see spurious refusals.
t!(
    bond_backing_unavailable_live_fleet_snapshot_answers_while_busy,
    {
        let (x, e) = build_e().await;
        let tx = wd_tx(&x, &e).await;
        let n = published(&x.r.node).len();
        let (free, _) = submit(&x.r.node, &tx, false).await;
        let (busy, resident) = submit(&x.r.node, &tx, true).await;
        metric(format!(
            "live h={} published={n} free={} busy={} resident={resident}",
            x.r.best().await.0,
            text(&free),
            text(&busy)
        ));
        assert!(n > 0, "PRECONDITION: apply_block published the snapshot");
        assert!(
            text(&free).contains(DELEG),
            "PRECONDITION: uncontended verdict is the policy refusal: {}",
            text(&free)
        );
        assert!(
            text(&busy) == text(&free) && !text(&busy).contains(UNAV) && !resident,
            "steady state, set write-held: the published snapshot answers with the same verdict: \
         free={} busy={}",
            text(&free),
            text(&busy)
        );
    }
);

// ---------------------------------------------------------------- P2 rebuild / restart

// Owner ruling P2 row "node rebuilding from blocks" (Must) — Decision: a failure means a node reopened through Node::new starts with an empty published snapshot, so every contended policy tx is refused until its first block.
t!(
    bond_backing_unavailable_restart_seeds_snapshot_before_first_block,
    {
        let (x, e) = build_e().await;
        let tx = wd_tx(&x, &e).await;
        let r = restart(x.r).await;
        let n = published(&r.node).len();
        let (busy, resident) = submit(&r.node, &tx, true).await;
        metric(format!(
            "restart h={} published={n} busy={} resident={resident}",
            r.best().await.0,
            text(&busy)
        ));
        assert!(
            n > 0,
            "Node::new seeds the published snapshot from the reopened set"
        );
        assert!(
            text(&busy).contains(DELEG) && !text(&busy).contains(UNAV) && !resident,
            "after restart, set write-held, before any block: snapshot answers: {}",
            text(&busy)
        );
    }
);

// Owner ruling P2 row "node rebuilding from blocks" (Must) — Decision: a failure means a rebuild that holds the write guard (rollback / reorg fallback) makes admission refuse as "state busy" for the whole replay.
t!(
    bond_backing_unavailable_rebuild_from_blocks_snapshot_answers,
    {
        let (x, e) = build_e().await;
        let tx = wd_tx(&x, &e).await;
        let node = &x.r.node;
        let h = node.chain_state.read().await.best_height;
        let before = published(node);
        let mut guard = node.producer_set.write().await;
        let rebuilt = node
            .rebuild_producer_set_from_blocks(&mut guard, h)
            .map_err(|e| format!("{e:#}"));
        let busy = admit_at(node, &tx, h).await;
        drop(guard);
        let after = published(node);
        metric(format!(
            "rebuild h={h} rebuilt={rebuilt:?} published_before={} unchanged={} busy={}",
            before.len(),
            before == after,
            text(&busy)
        ));
        assert!(
            rebuilt.is_ok(),
            "PRECONDITION: replay completes: {rebuilt:?}"
        );
        assert!(
            !before.is_empty() && text(&busy).contains(DELEG) && !text(&busy).contains(UNAV),
            "during a rebuild under the write guard the published snapshot answers: {}",
            text(&busy)
        );
    }
);

// Owner ruling P2 row "node rebuilding from blocks" (Should) — Decision: a failure means a node syncing below H can refuse as "state busy", or that the busy refusal is unreachable even at H (vacuous gate).
t!(bond_backing_unavailable_needs_tip_at_or_after_gate, {
    let (x, e) = build_e().await;
    let tx = wd_tx(&x, &e).await;
    let node = &x.r.node;
    let tip = node.chain_state.read().await.best_height;
    *node.mempool_producer_holdings.write().expect("lock") = Vec::new();
    let guard = node.producer_set.write().await;
    let at = admit_at(node, &tx, tip).await;
    let below = admit_at(node, &tx, H - 1).await;
    drop(guard);
    metric(format!(
        "gate tip={tip} H={H} at_tip={} below_H={}",
        text(&at),
        text(&below)
    ));
    assert!(
        text(&at).contains(UNAV),
        "control: empty snapshot + write-held set at tip >= H refuses as busy: {}",
        text(&at)
    );
    assert!(
        !text(&below).contains(UNAV),
        "tip < H never reaches the busy refusal: {}",
        text(&below)
    );
});

// ---------------------------------------------------------------- P3 snapshot install

// Owner ruling P2 row "external producer after snap-sync" (Must) — Decision: a failure means the window after a snapshot install is wider than "until the next applied block", or the refusal text / RPC data differs from what the trace reports.
t!(
    bond_backing_unavailable_after_snapshot_install_until_next_block,
    {
        let (x, e) = build_e().await;
        let tx = wd_tx(&x, &e).await;
        let (mut y, next, n_fresh, inst) = installed(&x).await;
        assert!(inst.is_ok(), "PRECONDITION: snapshot installs: {inst:?}");
        let n_installed = published(&y.node).len();
        let (free, _) = submit(&y.node, &tx, false).await;
        let (busy, resident) = submit(&y.node, &tx, true).await;
        let wire = busy.as_ref().err().map(|e| {
            (
                e.error_code().to_string(),
                e.to_structured_json().to_string(),
            )
        });
        let applied = y.apply(next).await.map_err(|e| format!("{e:#}"));
        let n_after = published(&y.node).len();
        let tx2 = wd_tx_on(&y, &e).await;
        let (busy2, resident2) = submit(&y.node, &tx2, true).await;
        metric(format!(
        "install h={} published fresh={n_fresh} after_install={n_installed} after_next_block={n_after} \
         free={} busy={} resident={resident} wire={wire:?} next_block={applied:?} busy_after_block={} resident2={resident2}",
        y.best().await.0,
        text(&free),
        text(&busy),
        text(&busy2)
    ));
        assert_eq!(n_fresh, 0, "PRECONDITION: a fresh node publishes nothing");
        assert!(
            applied.is_ok(),
            "PRECONDITION: next block applies: {applied:?}"
        );
        assert_eq!(
            n_installed, 0,
            "apply_snap_snapshot does not republish: the published snapshot stays empty"
        );
        assert!(
            text(&free).contains(DELEG),
            "uncontended, the live set answers right after install: {}",
            text(&free)
        );
        assert!(
            text(&busy).contains(UNAV) && !resident,
            "after install, before the next block, set write-held: refused as busy, not stored: {}",
            text(&busy)
        );
        assert!(
            n_after > 0 && text(&busy2).contains(DELEG) && !text(&busy2).contains(UNAV),
            "the next applied block republishes; busy refusal gone: published={n_after} busy={}",
            text(&busy2)
        );
    }
);

// ---------------------------------------------------------------- P4 reorg

// Owner ruling P2 row "node during a reorg" (Must) — Decision: a failure means rolling back a block clears the published snapshot, so a contended policy tx during a reorg is refused as busy.
t!(
    bond_backing_unavailable_rollback_keeps_published_snapshot,
    {
        let (mut x, e) = build_e().await;
        let before = published(&x.r.node);
        let rb =
            x.r.node
                .rollback_one_block(RollbackAuthority::CoordinatorApproved { depth: 1 })
                .await
                .map(|_| ())
                .map_err(|e| format!("{e:#}"));
        let after = published(&x.r.node);
        let tx = wd_tx(&x, &e).await;
        let (busy, resident) = submit(&x.r.node, &tx, true).await;
        metric(format!(
        "rollback h={} rb={rb:?} published_before={} after={} unchanged={} busy={} resident={resident}",
        x.r.best().await.0,
        before.len(),
        after.len(),
        before == after,
        text(&busy)
    ));
        assert!(rb.is_ok(), "PRECONDITION: rollback runs: {rb:?}");
        assert!(
            !after.is_empty() && !text(&busy).contains(UNAV),
            "after a rollback the published snapshot still answers: {}",
            text(&busy)
        );
    }
);

// ---------------------------------------------------------------- P5 scope

// Owner ruling P2 scope (Must) — Decision: a failure means the busy refusal reaches tx types other than RequestWithdrawal/DelegateBond, or fires below the gate.
#[test]
fn bond_backing_unavailable_refusal_scope_is_policy_types_after_gate() {
    const ACT: u64 = 100;
    let pk = *KeyPair::from_seed([0x31; 32]).public_key();
    let pk2 = *KeyPair::from_seed([0x32; 32]).public_key();
    let wd = Transaction::new_request_withdrawal(Vec::new(), pk, 1, Hash::from_bytes([9; 32]), 0);
    let dg = Transaction::new_delegate_bond(DelegateBondData::new(pk, pk2, 1));
    let u = HoldingsLookup::Unavailable;
    for tx in [&wd, &dg] {
        let below = bond_backing_verdict(tx, &u, ACT - 1, ACT);
        let at = bond_backing_verdict(tx, &u, ACT, ACT);
        println!("{:?} below={below:?} at={at:?}", tx.tx_type);
        assert!(below.is_ok(), "{:?} below the gate: {below:?}", tx.tx_type);
        assert!(
            at.as_ref().is_err_and(|m| m.contains(UNAV)),
            "{:?} at the gate refuses as busy: {at:?}",
            tx.tx_type
        );
    }
    for ty in [
        TxType::Transfer,
        TxType::AddBond,
        TxType::Exit,
        TxType::Registration,
        TxType::RevokeDelegation,
        TxType::ClaimReward,
        TxType::SlashProducer,
    ] {
        let mut tx = wd.clone();
        tx.tx_type = ty;
        let v = bond_backing_verdict(&tx, &u, ACT + 1, ACT);
        assert!(v.is_ok(), "{ty:?} is never refused by this policy: {v:?}");
    }
}

// ---------------------------------------------------------------- P6 DelegateBond lane

// Owner ruling P2 scope (Must) — Decision: a failure means a standard (0-in/0-out) DelegateBond submitted while state is busy gets the busy refusal, which changes the user-facing row for DelegateBond.
t!(
    bond_backing_unavailable_zero_flow_delegation_never_reports_busy_state,
    {
        let (x, e) = build_e().await;
        let (y, _next, _n, inst) = installed(&x).await;
        assert!(inst.is_ok(), "PRECONDITION: snapshot installs: {inst:?}");
        let b = *KeyPair::from_seed([0x55; 32]).public_key();
        let d = delegation(&e, b, 2);
        assert!(
            d.is_zero_flow(),
            "PRECONDITION: standard DelegateBond is 0-in/0-out"
        );
        let h = y.node.chain_state.read().await.best_height;
        let normal_lane = admit_at(&y.node, &d, h).await;
        let lane = || {
            mempool::zero_flow_mined::admit_zero_flow(
                &y.node.mempool,
                d.clone(),
                h,
                y.node.maintainer_state.as_ref(),
                Some(&y.node.producer_set),
                &y.node.block_store,
            )
        };
        let busy = {
            let _guard = y.node.producer_set.write().await;
            tokio::time::timeout(Duration::from_secs(2), lane()).await
        };
        let busy_txt = match &busy {
            Ok(r) => text(r),
            Err(_) => "WAITED>2s".to_string(),
        };
        let free = lane().await;
        metric(format!(
            "delegate h={h} published={} normal_lane={} zero_flow_busy={busy_txt} zero_flow_free={}",
            published(&y.node).len(),
            text(&normal_lane),
            text(&free)
        ));
        assert!(
            !busy_txt.contains(UNAV) && !text(&free).contains(UNAV),
            "the 0-in/0-out DelegateBond lane never runs the bond-backing verdict: busy={busy_txt} free={}",
            text(&free)
        );
    }
);

// ---------------------------------------------------------------- GAP 5 execute_reorg

/// Samples the node's handles while `execute_reorg` runs: when the live set is
/// write-held, records the published length and the admission verdict.
#[derive(Default, Debug)]
struct Watch {
    polls: u64,
    held: u64,
    min_published_held: Option<usize>,
    verdicts: std::collections::BTreeSet<String>,
}

fn watcher(
    node: &Node,
    tx: Transaction,
    h: u64,
    slot: u32,
    started: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<Watch> {
    let (pool, utxo, ps, pubd) = (
        node.mempool.clone(),
        node.utxo_set.clone(),
        node.producer_set.clone(),
        node.mempool_producer_holdings.clone(),
    );
    std::thread::spawn(move || {
        let mut w = Watch::default();
        while !stop.load(Ordering::Relaxed) {
            if !started.load(Ordering::Relaxed) {
                std::hint::spin_loop();
                continue;
            }
            w.polls += 1;
            if ps.try_read().is_err() {
                w.held += 1;
                let n = pubd.read().expect("published lock").len();
                w.min_published_held = Some(w.min_published_held.map_or(n, |m| m.min(n)));
                if let (Ok(mut p), Ok(u)) = (pool.try_write(), utxo.try_read()) {
                    if ps.try_read().is_err() {
                        let v = p.add_transaction(tx.clone(), &u, h, slot).map(|_| ());
                        w.verdicts.insert(text(&v).chars().take(48).collect());
                    }
                }
            }
        }
        w
    })
}

// Trace GAP 5 (Must) — Decision: a failure means a real execute_reorg clears or empties the published snapshot (during or after), so a contended RequestWithdrawal is refused as busy on a node mid-reorg.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bond_backing_unavailable_execute_reorg_keeps_published_snapshot() {
    if !in_child() {
        run_child_in(
            MOD,
            "bond_backing_unavailable_execute_reorg_keeps_published_snapshot",
            true,
            &[],
        );
        return;
    }
    let (mut x, e) = build_e().await;
    let tx = wd_tx(&x, &e).await;
    let (top, slot) = {
        let cs = x.r.node.chain_state.read().await;
        (cs.best_height, cs.best_slot)
    };
    let low = top - 8;
    let at = |h: u64| {
        x.r.node
            .block_store
            .get_block_by_height(h)
            .expect("block store")
            .expect("FIXTURE: block at height")
    };
    let replay: Vec<doli_core::Block> = ((low + 1)..=top).map(at).collect();
    let reorg = ReorgResult {
        rollback: replay.iter().map(|b| b.hash()).collect(),
        common_ancestor: at(low).hash(),
        new_blocks: Vec::new(),
        weight_delta: 1,
    };
    let tip = at(top);
    let before = published(&x.r.node);
    let (started, stop) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let w = watcher(
        &x.r.node,
        tx.clone(),
        top,
        slot,
        started.clone(),
        stop.clone(),
    );
    started.store(true, Ordering::Relaxed);
    let res =
        x.r.node
            .execute_reorg(reorg, tip)
            .await
            .map_err(|e| format!("{e:#}"));
    stop.store(true, Ordering::Relaxed);
    let w = w.join().expect("watcher");
    let h_after = x.r.best().await.0;
    let after = published(&x.r.node);
    let (busy, resident) = submit(&x.r.node, &tx, true).await;
    for b in replay {
        x.r.apply(b).await.expect("FIXTURE: re-apply");
    }
    let refreshed = published(&x.r.node);
    let (busy2, resident2) = submit(&x.r.node, &tx, true).await;
    metric(format!(
        "reorg top={top} low={low} res={res:?} h_after={h_after} published_before={} during={w:?} \
         after={} unchanged={} busy_after={} resident={resident} reapplied_h={} published_reapplied={} busy_reapplied={} resident2={resident2}",
        before.len(),
        after.len(),
        before == after,
        text(&busy),
        x.r.best().await.0,
        refreshed.len(),
        text(&busy2)
    ));
    assert!(
        res.is_ok() && h_after == low,
        "PRECONDITION: reorg back to {low}: {res:?} h={h_after}"
    );
    assert!(
        w.min_published_held.is_none_or(|m| m > 0) && !w.verdicts.iter().any(|v| v.contains(UNAV)),
        "during execute_reorg the published snapshot is never empty while the set is write-held: {w:?}"
    );
    assert!(
        !after.is_empty() && before == after,
        "execute_reorg does not write the published snapshot (stale, not empty): before={} after={}",
        before.len(),
        after.len()
    );
    assert!(
        text(&busy).contains(DELEG) && !resident,
        "after the reorg, set write-held: the (stale) snapshot answers: {}",
        text(&busy)
    );
    assert!(
        !refreshed.is_empty() && text(&busy2).contains(DELEG),
        "after re-apply the snapshot is republished and answers: {}",
        text(&busy2)
    );
}

// ---------------------------------------------------------------- GAP 3 Node::new fresh

// Trace GAP 3 (Must) — Decision: a failure means a production node opened on an empty data dir publishes a non-empty snapshot or refuses a submission as busy before its first block.
t!(
    bond_backing_unavailable_fresh_node_new_before_first_block,
    {
        let (x, e) = build_e().await;
        let tx = wd_tx(&x, &e).await;
        let tmp = tempfile::TempDir::new().expect("tmp");
        let mut config = x.r.node.config.clone();
        config.data_dir = tmp.path().to_path_buf();
        let fresh = Node::new(
            config,
            Some(x.r.keys.honest.clone()),
            None,
            None,
            None,
            None,
        )
        .await
        .map_err(|e| format!("{e:#}"));
        let fresh = fresh.expect("Node::new opens an empty data dir");
        let tip = fresh.chain_state.read().await.best_height;
        let n = published(&fresh).len();
        let live = fresh.producer_set.read().await.all_producers().len();
        let (free, _) = submit(&fresh, &tx, false).await;
        let (busy, resident) = submit(&fresh, &tx, true).await;
        let probe_busy = {
            let _g = fresh.producer_set.write().await;
            admit_at(&fresh, &tx, H).await
        };
        metric(format!(
        "fresh_new tip={tip} H={H} published={n} live_producers={live} free={} busy={} resident={resident} probe_at_H_busy={}",
        text(&free),
        text(&busy),
        text(&probe_busy)
    ));
        assert_eq!(
            n, 0,
            "Node::new on an empty data dir publishes an empty snapshot"
        );
        assert!(
            tip < H,
            "PRECONDITION: a fresh node starts below the gate: tip={tip}"
        );
        assert!(
            !text(&free).contains(UNAV) && !text(&busy).contains(UNAV) && !resident,
            "before its first block (tip < H) a fresh node never refuses as busy: free={} busy={}",
            text(&free),
            text(&busy)
        );
    }
);

// ---------------------------------------------------------------- GAP 4 non-fresh install

// Trace GAP 4 (Should) — Decision: a failure means a non-fresh node that installs a snapshot republishes at install (or empties the snapshot), instead of answering from its old snapshot until the next block.
t!(
    bond_backing_unavailable_nonfresh_install_keeps_old_snapshot,
    {
        let (mut x, e) = build_e().await;
        let tx = wd_tx(&x, &e).await;
        let old = published(&x.r.node);
        let snap = served_with(&x.r, |ps| {
            ps.get_by_pubkey_mut(e.public_key())
                .expect("E registered")
                .delegated_bonds = 0;
        })
        .await;
        let inst =
            x.r.node
                .apply_snap_snapshot(snap)
                .await
                .map_err(|e| format!("{e:#}"));
        let live_dg =
            x.r.node
                .producer_set
                .read()
                .await
                .get_by_pubkey(e.public_key())
                .map(|i| i.delegated_bonds);
        let after_install = published(&x.r.node);
        let (busy, resident) = submit(&x.r.node, &tx, true).await;
        let next = x.r.next_block(Vec::new(), 0).await;
        let applied = x.r.apply(next).await.map_err(|e| format!("{e:#}"));
        let after_block = published(&x.r.node);
        let ops = bond_outpoints_of(&x.r.node, e.public_key()).await[..3].to_vec();
        let tx2 = withdrawal(&x.r, &e, &ops, 3 * x.r.unit() - FEE, 1).await;
        let (busy2, resident2) = submit(&x.r.node, &tx2, true).await;
        metric(format!(
        "nonfresh_install inst={inst:?} live_E_delegated={live_dg:?} published_old={} after_install={} unchanged={} \
         busy={} resident={resident} next_block={applied:?} after_block_changed={} busy_after_block={} resident2={resident2}",
        old.len(),
        after_install.len(),
        old == after_install,
        text(&busy),
        after_block != old,
        text(&busy2)
    ));
        assert!(inst.is_ok(), "PRECONDITION: snapshot installs: {inst:?}");
        assert_eq!(live_dg, Some(0), "PRECONDITION: the installed set is live");
        assert!(
            applied.is_ok(),
            "PRECONDITION: next block applies: {applied:?}"
        );
        assert!(
            !after_install.is_empty() && after_install == old,
            "install does not republish: the old snapshot stays published"
        );
        assert!(
            text(&busy).contains(DELEG) && !text(&busy).contains(UNAV),
            "after install, set write-held: the OLD snapshot answers (stale verdict): {}",
            text(&busy)
        );
        assert!(
            after_block != old && text(&busy2) == "Ok" && resident2,
            "the next block republishes from the installed set: {}",
            text(&busy2)
        );
    }
);
