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
//
// OUTPUT CONTRACT (rebuild call coverage): the rebuild loop at one flush height
//   (fn Node::rebuild_producer_set_from_blocks, rewards.rs) runs the inline clamp
//   (before process_unbonding) and the shared apply_bond_backing_correction (after it).
//   Both call ProducerSet::clamp_bond_counts_to_locked with the same gate and unit.
//   O4: ProducerSet canonical bytes and state root after the flush height.
//   O5: records changed by the shared call when the inline clamp already ran.
// PATHS: C1 both calls, C2 inline clamp only, C3 shared call only.
// MATRIX:
//   C1,C2,C3 x O4, C1 x O5 on named fixtures -> rebuild_calls_same_result_named_fixtures
//   C1,C2,C3 x O4, C1 x O5 on seeded states -> rebuild_calls_same_result_seeded_states
// INPUT PARTITIONS: over-declared record; 0-own-bond delegatee; unbonding due at the
//   flush height (over-declared, delegating and receiving); unbonding not yet due;
//   delegation cut partly and cut to 0 (revoked); 0-bond record with a received delegation.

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

// --- Rebuild call coverage: inline clamp vs shared correction at one flush height ---

mod rebuild_calls {
    use crypto::{Hash, KeyPair, PublicKey};
    use storage::{ChainState, ProducerInfo, ProducerSet, UtxoSet};

    const UNIT: u64 = 1_000;
    const UNBOND: u64 = 100;
    const FLUSH: u64 = 720;
    const NEXT: u64 = 1_080;

    #[derive(Clone, Copy, Debug)]
    enum Calls {
        Both,
        InlineOnly,
        SharedOnly,
    }

    /// The rebuild loop at one flush height after `apply_pending_updates_with_cap`
    /// (rewards.rs): inline clamp, `process_unbonding`, shared correction.
    /// Returns the records changed by the shared call.
    fn flush(ps: &mut ProducerSet, calls: Calls, h: u64) -> u64 {
        if matches!(calls, Calls::Both | Calls::InlineOnly) {
            ps.clamp_bond_counts_to_locked(UNIT);
        }
        ps.process_unbonding(h, UNBOND);
        if matches!(calls, Calls::Both | Calls::SharedOnly) {
            return ps.clamp_bond_counts_to_locked(UNIT);
        }
        0
    }

    fn root(ps: &ProducerSet) -> (Vec<u8>, Hash) {
        let cs = ChainState::new(Hash::from_bytes([0x01; 32]));
        let r = storage::compute_state_root(&cs, &UtxoSet::new(), ps).expect("state root");
        (ps.serialize_canonical(), r)
    }

    fn pk(seed: u8) -> PublicKey {
        *KeyPair::from_seed([seed; 32]).public_key()
    }

    fn rec(ps: &mut ProducerSet, seed: u8, count: u32, amount: u64, pending: u32) {
        let n = count.max(1);
        let mut info = ProducerInfo::new_with_bonds(
            pk(seed),
            1,
            u64::from(n) * UNIT,
            (Hash::from_bytes([seed; 32]), 0),
            0,
            n,
        );
        info.bond_count = count;
        info.bond_amount = amount;
        info.withdrawal_pending_count = pending;
        ps.register(info, 1).expect("FIXTURE: register");
    }

    /// Delegation written into the set directly, also for an unbonding record
    /// (the INC-I-056 state that `process_unbonding` cleans).
    fn delegate(ps: &mut ProducerSet, from: u8, to: u8, n: u32) {
        let from_hash = crypto::hash::hash(pk(from).as_bytes());
        let d = ps.get_by_pubkey_mut(&pk(from)).expect("FIXTURE: delegator");
        d.delegated_to = Some(pk(to));
        d.delegated_bonds = n;
        let t = ps.get_by_pubkey_mut(&pk(to)).expect("FIXTURE: delegatee");
        t.received_delegations.push((from_hash, n));
    }

    /// Runs the three call sets over FLUSH then NEXT; fails on any difference
    /// in canonical bytes or state root, or when the shared call changes a
    /// record that the inline clamp already corrected.
    fn check(name: &str, ps: &ProducerSet) -> Vec<String> {
        let mut bad = Vec::new();
        let mut sets = [ps.clone(), ps.clone(), ps.clone()];
        for h in [FLUSH, NEXT] {
            let mut out = Vec::new();
            for (s, calls) in
                sets.iter_mut()
                    .zip([Calls::Both, Calls::InlineOnly, Calls::SharedOnly])
            {
                let shared = flush(s, calls, h);
                if matches!(calls, Calls::Both) && shared != 0 {
                    bad.push(format!(
                        "{name} h={h}: shared call changed {shared} record(s)"
                    ));
                }
                out.push(root(s));
            }
            if out[0] != out[1] {
                bad.push(format!("{name} h={h}: both != inline only"));
            }
            if out[0] != out[2] {
                bad.push(format!("{name} h={h}: both != shared only"));
            }
        }
        bad
    }

    fn fixtures() -> Vec<(&'static str, ProducerSet)> {
        let mut over = ProducerSet::new();
        rec(&mut over, 1, 3, UNIT, 2);
        rec(&mut over, 2, 2, 2 * UNIT, 0);

        let mut zero = ProducerSet::new();
        rec(&mut zero, 0x44, 1, 0, 0);
        rec(&mut zero, 0x66, 4, 4 * UNIT, 0);
        delegate(&mut zero, 0x66, 0x44, 1);

        let mut unbond = ProducerSet::new();
        rec(&mut unbond, 7, 3, UNIT, 3);
        rec(&mut unbond, 8, 2, 2 * UNIT, 0);
        rec(&mut unbond, 9, 2, 2 * UNIT, 0);
        rec(&mut unbond, 10, 2, UNIT, 0);
        unbond
            .request_exit(&pk(7), FLUSH - UNBOND)
            .expect("FIXTURE: exit due at FLUSH");
        unbond
            .request_exit(&pk(10), FLUSH - UNBOND + 1)
            .expect("FIXTURE: exit due after FLUSH");
        delegate(&mut unbond, 7, 8, 3);
        delegate(&mut unbond, 9, 7, 2);
        delegate(&mut unbond, 10, 8, 2);

        let mut revoke = ProducerSet::new();
        rec(&mut revoke, 11, 3, UNIT, 0);
        rec(&mut revoke, 12, 1, UNIT, 0);
        rec(&mut revoke, 13, 2, 0, 0);
        rec(&mut revoke, 14, 0, 0, 0);
        rec(&mut revoke, 15, 1, UNIT, 0);
        delegate(&mut revoke, 11, 12, 3);
        delegate(&mut revoke, 13, 12, 2);
        delegate(&mut revoke, 15, 14, 1);

        vec![
            ("over_declared", over),
            ("zero_own_bond_delegatee", zero),
            ("unbonding_at_flush", unbond),
            ("delegation_revocation", revoke),
        ]
    }

    // G-6 (Must) — Decision: a failure means the inline clamp and the shared correction on the rebuild path give different results, so one of them is not redundant.
    #[test]
    fn bond_backing_rebuild_calls_same_result_named_fixtures() {
        let mut bad = Vec::new();
        for (name, ps) in fixtures() {
            let mut probe = ps.clone();
            assert!(
                probe.clamp_bond_counts_to_locked(UNIT) > 0,
                "PRECONDITION: fixture {name} has a record the correction changes"
            );
            bad.extend(check(name, &ps));
        }
        let (_, ps) = fixtures().swap_remove(2);
        let mut done = ps.clone();
        flush(&mut done, Calls::Both, FLUSH);
        assert!(
            done.get_by_pubkey(&pk(7)).expect("U").status == storage::ProducerStatus::Exited,
            "PRECONDITION: the unbonding record exits at FLUSH"
        );
        assert!(bad.is_empty(), "rebuild call sets differ: {bad:#?}");
    }

    fn next(s: &mut u64) -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    }

    // G-6 (Must) — Decision: a failure means a reachable shape exists where the shared correction after process_unbonding changes what the inline clamp before it left.
    #[test]
    fn bond_backing_rebuild_calls_same_result_seeded_states() {
        let mut bad = Vec::new();
        let mut changed = 0u32;
        let mut exits = 0u32;
        for case in 0..2_000u64 {
            let mut s = 0x9E37_79B9_7F4A_7C15 ^ (case + 1);
            let mut ps = ProducerSet::new();
            let n = 2 + (next(&mut s) % 5) as u8;
            let mut counts = Vec::new();
            for i in 0..n {
                let count = (next(&mut s) % 5) as u32;
                let amount = (next(&mut s) % u64::from(count + 2)) * UNIT
                    + if next(&mut s).is_multiple_of(4) {
                        UNIT / 2
                    } else {
                        0
                    };
                let pending = (next(&mut s) % u64::from(count + 2)) as u32;
                rec(&mut ps, 0x20 + i, count, amount, pending);
                counts.push(count);
            }
            for i in 0..n {
                match next(&mut s) % 6 {
                    0 | 1 => {
                        let _ = ps.request_exit(&pk(0x20 + i), FLUSH - UNBOND);
                        exits += 1;
                    }
                    2 => {
                        let _ = ps.request_exit(&pk(0x20 + i), FLUSH - UNBOND + 1);
                    }
                    _ => {}
                }
            }
            for i in 0..n {
                if next(&mut s).is_multiple_of(2) {
                    let to = (next(&mut s) % u64::from(n)) as u8;
                    if to != i {
                        let k = 1 + (next(&mut s) % u64::from(counts[i as usize] + 2)) as u32;
                        delegate(&mut ps, 0x20 + i, 0x20 + to, k);
                    }
                }
            }
            if ps.clone().clamp_bond_counts_to_locked(UNIT) > 0 {
                changed += 1;
            }
            bad.extend(check(&format!("case {case}"), &ps));
        }
        assert!(
            changed > 1_000 && exits > 1_000,
            "PRECONDITION: the seeded states exercise the correction ({changed}) and exits ({exits})"
        );
        assert!(bad.is_empty(), "rebuild call sets differ: {bad:#?}");
    }
}
