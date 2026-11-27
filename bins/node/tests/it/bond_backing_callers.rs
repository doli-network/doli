//! Bond-backing rule through its callers: mempool admission and block
//! validation, for Registration and AddBond, below and at/after the gate.
//!
//! Pure-block world, 4-block reward epoch, gate H = 40 (an epoch boundary),
//! armed by env in a child process (NetworkParams are process-static).
//!   h=9   P registers 1/1 (the AddBond owner).
//! Mempool admission runs on the tip height (`handle_new_transaction` passes
//! `best_height`); block validation runs on the block height (tip + 1).
//!
// OUTPUT CONTRACT: fn check_bond_backing (bond_backing) as called by
//   validate_registration_data (registration) and the AddBond arm of validate_transaction
//   (transaction), reached through Mempool::add_transaction and Node::apply_block.
//   O1: none
//   O2: node.chain_state best height/hash (block refused => tip unchanged)
//   O3: admission Result (MempoolError::Validation(BondBackingMismatch) + error_code and
//       fields), apply Result (error text names the mismatch)
//   O4: none asserted (a refused block writes nothing; covered by the tip check)
// PATHS: P1 Registration over-declared at tip >= H | P2 Registration over-declared below H |
//        P3 Registration exact at tip >= H | P4 AddBond declared > locked at tip >= H |
//        P5 AddBond declared > locked below H | P6 AddBond exact at tip >= H |
//        P7 boundary: mempool tip H-1 vs H, block height H-1 vs H
// MATRIX:
//   P1 x O3 admission + apply, O2 tip -> bond_backing_registration_refused_at_h
//   P2 x O3 admission + apply -> bond_backing_registration_accepted_below_h
//   P3 x O3 admission + apply, O2 tip moves -> bond_backing_registration_refused_at_h (control)
//   P4 x O3 admission + apply, O2 tip -> bond_backing_add_bond_refused_at_h
//   P5 x O3 admission + apply -> bond_backing_add_bond_accepted_below_h
//   P6 x O3 admission + apply, O2 tip moves -> bond_backing_add_bond_refused_at_h (control)
//   P7 x O3 admission + apply, O2 tip -> bond_backing_boundary_height
// INPUT PARTITIONS: declared*unit > locked | == locked; height H-1 | H | > H.
// AddBond outputs are one unit each (per-output rule), so a mismatch is a count mismatch.

use crypto::{BlsKeyPair, Hash, KeyPair};
use doli_core::transaction::{AddBondData, Input, RegistrationData, Transaction};
use doli_core::validation::ValidationError;
use mempool::MempoolError;

use super::bond_backing_readers::{blank_rig, in_child, run_child_in, FEE, H};
use super::inc_i_255_m2_common::{producer_auth, Rig};
use super::inc_i_255_m4_common::admit_at;
use super::inc_i_255_m6_common::seed_coin;

const MOD: &str = "bond_backing_callers::";
const BOND_LOCK: u64 = 1_000_000;
const DECLARED: u32 = 3;
const P_SEED: u8 = 0x70;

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

fn kp(seed: u8) -> KeyPair {
    KeyPair::from_seed([seed; 32])
}

fn sign_inputs(mut tx: Transaction, k: &KeyPair) -> Transaction {
    for i in 0..tx.inputs.len() {
        tx.inputs[i].public_key = Some(*k.public_key());
        let msg = tx.signing_message_for_input(i);
        tx.inputs[i].signature = crypto::signature::sign_hash(&msg, k.private_key());
    }
    producer_auth(tx, k)
}

/// Registration by `kp(seed)` spending coin `[seed;32]:0`, declaring `declared`
/// and locking `locked` units.
async fn reg(r: &Rig, seed: u8, declared: u32, locked: u32) -> Transaction {
    let k = kp(seed);
    let pk = *k.public_key();
    let unit = r.unit();
    seed_coin(&r.node, &pk, seed, unit * u64::from(locked) + FEE).await;
    let bls = BlsKeyPair::from_seed(&[seed ^ 0x5A; 32]).expect("FIXTURE: BLS seed");
    let mut tx = Transaction::new_registration(
        vec![Input::new(Hash::from_bytes([seed; 32]), 0)],
        pk,
        unit * u64::from(locked),
        BOND_LOCK,
        locked,
    );
    let data = RegistrationData {
        public_key: pk,
        epoch: 0,
        vdf_output: vec![0x11; 32],
        vdf_proof: Vec::new(),
        prev_registration_hash: Hash::ZERO,
        sequence_number: 0,
        bond_count: declared,
        bls_pubkey: bls.public_key().as_bytes().to_vec(),
        bls_pop: bls
            .proof_of_possession()
            .expect("FIXTURE: PoP")
            .as_bytes()
            .to_vec(),
    };
    tx.extra_data = bincode::serialize(&data).expect("FIXTURE: encode registration");
    sign_inputs(tx, &k)
}

/// AddBond by P spending coin `[tag;32]:0`: `outputs` Bond outputs of one unit
/// each (the per-output rule), with `declared` written as its `bond_count`.
async fn add_bond(r: &Rig, tag: u8, declared: u32, outputs: u32) -> Transaction {
    let k = kp(P_SEED);
    let pk = *k.public_key();
    let unit = r.unit();
    seed_coin(&r.node, &pk, tag, unit * u64::from(outputs) + FEE).await;
    let mut tx = Transaction::new_add_bond(
        vec![Input::new(Hash::from_bytes([tag; 32]), 0)],
        pk,
        outputs,
        unit * u64::from(outputs),
        BOND_LOCK,
    );
    tx.extra_data = AddBondData::new(pk, declared).to_bytes();
    sign_inputs(tx, &k)
}

/// Rig with P registered 1/1 at h=9, advanced to tip `tip`.
async fn world(tip: u64) -> Rig {
    let mut r = blank_rig().await;
    r.advance_to(8).await;
    let p = reg(&r, P_SEED, 1, 1).await;
    let b = r.next_block(vec![p], 0).await;
    r.apply(b).await.expect("FIXTURE: P registers below H");
    r.advance_to(tip).await;
    r
}

async fn admit(r: &Rig, tx: &Transaction) -> Result<(), MempoolError> {
    let tip = r.best().await.0;
    admit_at(&r.node, tx, tip).await
}

/// Mine `tx` in the next block; on refusal the tip must not move.
async fn mine(r: &mut Rig, tx: Transaction) -> Result<(), String> {
    let before = r.best().await;
    let b = r.next_block(vec![tx], 0).await;
    let res = r.apply(b).await.map_err(|e| format!("{e:#}"));
    let after = r.best().await;
    if res.is_err() {
        assert_eq!(after, before, "a refused block must not move the tip");
    } else {
        assert_eq!(after.0, before.0 + 1, "an accepted block moves the tip");
    }
    res
}

/// Admission refused with BOND_BACKING_MISMATCH carrying the caller's inputs.
fn assert_admission_mismatch(res: Result<(), MempoolError>, declared: u32, locked: u64, unit: u64) {
    match res {
        Err(MempoolError::Validation(e)) => {
            assert_eq!(e.error_code(), "BOND_BACKING_MISMATCH", "wrong code: {e:?}");
            match e {
                ValidationError::BondBackingMismatch {
                    declared_bond_count,
                    bond_unit,
                    locked_total,
                    expected_locked,
                } => {
                    assert_eq!(declared_bond_count, declared);
                    assert_eq!(bond_unit, unit);
                    assert_eq!(locked_total, locked);
                    assert_eq!(expected_locked, u64::from(declared) * unit);
                }
                other => panic!("wrong variant: {other:?}"),
            }
        }
        other => panic!("admission must refuse with BOND_BACKING_MISMATCH, got {other:?}"),
    }
}

fn assert_block_mismatch(res: Result<(), String>, declared: u32) {
    let e = res.expect_err("block holding an unbacked bond_count must be refused");
    assert!(
        e.contains("bond backing mismatch")
            && e.contains(&format!("declared_bond_count={declared} ")),
        "block refused for the wrong reason: {e}"
    );
}

// Requirement: bond-backing caller wiring (Must) — Decision: a failure means the
// Registration path through mempool or block validation no longer enforces the rule at/after H
// (dropped call, or wrong height/unit/total passed).
t!(bond_backing_registration_refused_at_h, {
    let mut r = world(H).await;
    let unit = r.unit();
    let over = reg(&r, 0x71, DECLARED, 1).await;
    assert_admission_mismatch(admit(&r, &over).await, DECLARED, unit, unit);
    assert_block_mismatch(mine(&mut r, over).await, DECLARED);
    let exact = reg(&r, 0x72, 2, 2).await;
    admit(&r, &exact)
        .await
        .expect("exactly backed Registration admitted at tip H");
    mine(&mut r, exact)
        .await
        .expect("exactly backed Registration mined at H+1");
});

// Requirement: bond-backing caller wiring (Must) — Decision: a failure means the rule leaks
// below H through a caller, breaking replay of historical blocks.
t!(bond_backing_registration_accepted_below_h, {
    let mut r = world(H - 3).await;
    let over = reg(&r, 0x73, DECLARED, 1).await;
    admit(&r, &over)
        .await
        .expect("over-declared Registration admitted below H");
    mine(&mut r, over)
        .await
        .expect("over-declared Registration mined below H");
});

// Requirement: bond-backing caller wiring (Must) — Decision: a failure means the AddBond arm of
// validate_transaction no longer enforces value backing at/after H through mempool or block.
t!(bond_backing_add_bond_refused_at_h, {
    let mut r = world(H).await;
    let unit = r.unit();
    // One Bond output (one unit) declared as three bonds.
    let short = add_bond(&r, 0x74, DECLARED, 1).await;
    assert_admission_mismatch(admit(&r, &short).await, DECLARED, unit, unit);
    assert_block_mismatch(mine(&mut r, short).await, DECLARED);
    let exact = add_bond(&r, 0x75, 2, 2).await;
    admit(&r, &exact)
        .await
        .expect("exactly backed AddBond admitted at tip H");
    mine(&mut r, exact)
        .await
        .expect("exactly backed AddBond mined at H+1");
});

// Requirement: bond-backing caller wiring (Must) — Decision: a failure means the AddBond rule
// leaks below H through a caller.
t!(bond_backing_add_bond_accepted_below_h, {
    let mut r = world(H - 3).await;
    let short = add_bond(&r, 0x76, DECLARED, 1).await;
    admit(&r, &short)
        .await
        .expect("over-declared AddBond admitted below H");
    mine(&mut r, short)
        .await
        .expect("over-declared AddBond mined below H");
});

// Requirement: bond-backing caller wiring (Must) — Decision: a failure means a caller passes a
// shifted height (off by one either way) or the gate comparison moved.
t!(bond_backing_boundary_height, {
    let mut r = world(H - 2).await;
    let unit = r.unit();
    // Block height H-1 (tip H-2): accepted.
    let a = reg(&r, 0x77, DECLARED, 1).await;
    mine(&mut r, a).await.expect("block at H-1 accepts");
    assert_eq!(r.best().await.0, H - 1);
    // Mempool tip H-1: accepted. Block height H: refused.
    let b = reg(&r, 0x78, DECLARED, 1).await;
    admit(&r, &b).await.expect("admission at tip H-1 accepts");
    assert_block_mismatch(mine(&mut r, b).await, DECLARED);
    let ab = add_bond(&r, 0x79, DECLARED, 1).await;
    admit(&r, &ab).await.expect("AddBond admission at tip H-1");
    assert_block_mismatch(mine(&mut r, ab).await, DECLARED);
    // Mempool tip H: refused.
    r.advance_to(H).await;
    let c = reg(&r, 0x7A, DECLARED, 1).await;
    assert_admission_mismatch(admit(&r, &c).await, DECLARED, unit, unit);
    let ab2 = add_bond(&r, 0x7B, DECLARED, 1).await;
    assert_admission_mismatch(admit(&r, &ab2).await, DECLARED, unit, unit);
});
