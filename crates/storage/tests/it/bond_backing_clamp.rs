//! Bond-backing clamp: storage-level contract of the epoch-boundary correction.
//!
//! covers: set_core.rs, set_backing.rs (ProducerSet::clamp_bond_counts_to_locked)
//!
// OUTPUT CONTRACT: fn ProducerSet::clamp_bond_counts_to_locked(&mut self, bond_unit: u64) -> u64  (set_core)
//   O1: none (bond_unit is by value)
//   O2: self.producers[*].{bond_count, bond_amount, delegated_bonds, bond_entries,
//       additional_bonds, received_delegations}, self.active_cache
//   O3: return = number of records reduced
//   O4/O5/O6: none (caller persists the set)
// PATHS: P1 over-declared delegator (locked >= 1) | P2 over-declared record with 0 locked
//        | P3 honest record (credited == backed) | P4 bond_unit == 0 (not exercised: caller passes the network unit)
// MATRIX:
//   P1 x O2 delegator bond_count/delegated_bonds + delegatee received_delegations + delegatee weight -> clamp_cuts_both_delegation_sides
//   P1 x O3 -> clamp_cuts_both_delegation_sides (adjusted == 1)
//   P2 x O2 bond_count/bond_amount/selection weight -> clamp_zero_locked_record_has_zero_weight
//   P2 x O3 -> clamp_zero_locked_record_has_zero_weight (adjusted == 1)
//   P3 x O2 every honest record byte-identical -> clamp_leaves_honest_records_bit_identical
//   P3 x O3 -> clamp_leaves_honest_records_bit_identical (adjusted == 1, only the over-declared one)
// INPUT PARTITIONS: locked == 0 | 0 < locked < credited | locked == credited.
// ORDER: P5 delegator cut to 0 while its delegatee completes unbonding at the same height
//   P5 x O2 serialized set equal for clamp(unbond(S)) and clamp(unbond(clamp(S))) -> clamp_commutes_with_unbonding

use crypto::{Hash, KeyPair, PublicKey};
use storage::{ProducerInfo, ProducerSet};

const UNIT: u64 = storage::producer::BOND_UNIT;
const HEIGHT: u64 = 2000;

#[allow(deprecated)]
fn record(seed: u8, bond_amount: u64, credited: u32) -> (PublicKey, ProducerInfo) {
    let kp = KeyPair::from_seed([seed; 32]);
    let pk = *kp.public_key();
    let info = ProducerInfo::new_with_bonds(
        pk,
        1000,
        bond_amount,
        (Hash::from_bytes([seed; 32]), 0),
        0,
        credited,
    );
    (pk, info)
}

fn add(set: &mut ProducerSet, seed: u8, bond_amount: u64, credited: u32) -> PublicKey {
    let (pk, info) = record(seed, bond_amount, credited);
    set.register(info, 1000).expect("FIXTURE: register");
    pk
}

fn received_from(set: &ProducerSet, delegatee: &PublicKey, from: &PublicKey) -> u64 {
    let from_hash = crypto::hash::hash(from.as_bytes());
    set.get_by_pubkey(delegatee)
        .expect("delegatee present")
        .received_delegations
        .iter()
        .filter(|(h, _)| *h == from_hash)
        .map(|(_, c)| u64::from(*c))
        .sum()
}

fn received_total(set: &ProducerSet, delegatee: &PublicKey) -> u64 {
    set.get_by_pubkey(delegatee)
        .expect("delegatee present")
        .received_delegations
        .iter()
        .map(|(_, c)| u64::from(*c))
        .sum()
}

fn weight(set: &ProducerSet, pk: &PublicKey) -> u64 {
    set.get_by_pubkey(pk)
        .expect("record present")
        .selection_weight_at(HEIGHT, 0)
}

// H-3 (Must) — Decision: a failure means the correction trims the delegator but leaves the delegatee drawing slots and rewards for bonds nobody locked.
#[test]
fn bond_backing_clamp_cuts_both_delegation_sides() {
    let mut set = ProducerSet::new();
    let a = add(&mut set, 0x44, UNIT, 3000);
    let b = add(&mut set, 0x55, UNIT, 1);
    set.delegate_bonds(&a, &b, 2000)
        .expect("FIXTURE: delegate 2000");
    assert_eq!(received_from(&set, &b, &a), 2000, "PRECONDITION");
    assert_eq!(
        weight(&set, &b),
        2001,
        "PRECONDITION: B weight 1 own + 2000"
    );

    let adjusted = set.clamp_bond_counts_to_locked(UNIT);
    let ai = set.get_by_pubkey(&a).expect("A");
    let got = (
        adjusted,
        ai.bond_count,
        ai.delegated_bonds,
        received_from(&set, &b, &a),
        received_total(&set, &b),
        weight(&set, &b),
    );
    println!("BOND_BACKING_METRIC clamp_cuts_both (adjusted, A.bond_count, A.delegated, B.recv_from_A, B.recv_total, B.weight)={got:?}");
    // A locks 1 unit: it can back at most 1 delegated bond. B: 1 own + 1 backed = 2.
    assert_eq!(
        got,
        (1, 1, 1, 1, 1, 2),
        "after the clamp the delegatee must hold only the backed delegated bonds"
    );
}

// H-4 (Must) — Decision: a failure means a record with no locked bond unit keeps selection weight 1 after the correction.
#[test]
fn bond_backing_clamp_zero_locked_record_has_zero_weight() {
    let mut set = ProducerSet::new();
    let z = add(&mut set, 0x46, UNIT - 1, 5);
    assert_eq!(set.get_by_pubkey(&z).unwrap().bond_count, 5, "PRECONDITION");
    let adjusted = set.clamp_bond_counts_to_locked(UNIT);
    let zi = set.get_by_pubkey(&z).expect("Z");
    let got = (adjusted, zi.bond_count, zi.bond_amount, weight(&set, &z));
    println!("BOND_BACKING_METRIC zero_locked (adjusted, bond_count, bond_amount, weight)={got:?}");
    // UNIT-1 locked backs 0 whole bonds: count 0, backed amount 0, weight 0.
    assert_eq!(
        got,
        (1, 0, 0, 0),
        "a record with less than one locked bond unit must keep zero weight"
    );
}

// H-1 (Should) — Decision: a failure means an unbonding that matures at the
// activation boundary gives a different set when the correction runs before vs
// after `process_unbonding` (the live and rebuild paths reach the correction
// with different flush/unbond orders).
#[test]
fn bond_backing_clamp_commutes_with_unbonding_maturing_at_h() {
    const PERIOD: u64 = 100;
    let mut set = ProducerSet::new();
    let a = add(&mut set, 0x47, UNIT, 3000);
    let b = add(&mut set, 0x57, UNIT, 1);
    set.delegate_bonds(&a, &b, 2000)
        .expect("FIXTURE: delegate 2000");
    set.request_exit(&a, HEIGHT - PERIOD)
        .expect("FIXTURE: A starts unbonding");

    let mut clamp_first = set.clone();
    clamp_first.clamp_bond_counts_to_locked(UNIT);
    let done_1 = clamp_first.process_unbonding(HEIGHT, PERIOD).len();

    let mut unbond_first = set.clone();
    let done_2 = unbond_first.process_unbonding(HEIGHT, PERIOD).len();
    unbond_first.clamp_bond_counts_to_locked(UNIT);

    println!(
        "BOND_BACKING_METRIC unbond_at_h matured=({done_1},{done_2}) B.recv_total=({},{})",
        received_total(&clamp_first, &b),
        received_total(&unbond_first, &b)
    );
    assert_eq!((done_1, done_2), (1, 1), "NON-VACUITY: A matures at H");
    assert_eq!(
        clamp_first.serialize_canonical(),
        unbond_first.serialize_canonical(),
        "the correction and an unbonding maturing at H commute"
    );
    assert_eq!(
        received_total(&unbond_first, &b),
        0,
        "no unbacked delegated weight left"
    );
}

// H-5 (Must) — Decision: a failure means the correction changes a correctly-backed record and so moves state roots of honest producers.
#[test]
fn bond_backing_clamp_leaves_honest_records_bit_identical() {
    let mut set = ProducerSet::new();
    let h1 = add(&mut set, 0x61, UNIT, 1);
    let h2 = add(&mut set, 0x62, 4 * UNIT, 4);
    let h3 = add(&mut set, 0x63, 3000 * UNIT, 3000);
    let h4 = add(&mut set, 0x64, 2 * UNIT, 2);
    let cheat = add(&mut set, 0x65, UNIT, 50);
    set.delegate_bonds(&h2, &h3, 3)
        .expect("FIXTURE: honest delegation");
    set.delegate_bonds(&h4, &h1, 1)
        .expect("FIXTURE: honest delegation");
    let honest = [h1, h2, h3, h4];
    let before: Vec<Vec<u8>> = honest
        .iter()
        .map(|k| bincode::serialize(set.get_by_pubkey(k).unwrap()).unwrap())
        .collect();
    let w_before: Vec<u64> = honest.iter().map(|k| weight(&set, k)).collect();

    let adjusted = set.clamp_bond_counts_to_locked(UNIT);
    let after: Vec<Vec<u8>> = honest
        .iter()
        .map(|k| bincode::serialize(set.get_by_pubkey(k).unwrap()).unwrap())
        .collect();
    let w_after: Vec<u64> = honest.iter().map(|k| weight(&set, k)).collect();
    println!("BOND_BACKING_METRIC honest adjusted={adjusted} weights_before={w_before:?} after={w_after:?}");
    assert_eq!(adjusted, 1, "only the over-declared record is touched");
    assert_eq!(
        set.get_by_pubkey(&cheat).unwrap().bond_count,
        1,
        "non-vacuity: the clamp ran"
    );
    assert_eq!(w_before, vec![2, 1, 3003, 1], "PRECONDITION weights");
    assert_eq!(
        after, before,
        "honest records are bit-identical after the clamp"
    );
    assert_eq!(w_after, w_before, "honest weights unchanged");
}

// H-5 (Must) — Decision: a failure means the rebuild order (correction before unbonding) and the live order (unbonding before correction) serialize different sets.
#[test]
fn bond_backing_clamp_commutes_with_unbonding() {
    let period = doli_core::consensus::UNBONDING_PERIOD;
    let exit_at = 1000u64;
    let boundary = exit_at + period;
    let mut s = ProducerSet::new();
    let d = add(&mut s, 0x61, UNIT - 1, 3);
    let k = add(&mut s, 0x62, UNIT, 1);
    s.request_exit(&k, exit_at).expect("FIXTURE: K exits");
    // A delegation left on K during its unbonding window (the state unbonding cleans).
    let d_hash = crypto::hash::hash(d.as_bytes());
    {
        let di = s.get_by_pubkey_mut(&d).expect("D");
        di.delegated_to = Some(k);
        di.delegated_bonds = 2;
    }
    s.get_by_pubkey_mut(&k)
        .expect("K")
        .received_delegations
        .push((d_hash, 2));

    let mut live = s.clone();
    live.process_unbonding(boundary, period);
    live.clamp_bond_counts_to_locked(UNIT);

    let mut rebuild = s.clone();
    rebuild.clamp_bond_counts_to_locked(UNIT);
    rebuild.process_unbonding(boundary, period);
    rebuild.clamp_bond_counts_to_locked(UNIT);

    let dl = live.get_by_pubkey(&d).expect("D").delegated_to;
    let dr = rebuild.get_by_pubkey(&d).expect("D").delegated_to;
    println!(
        "BOND_BACKING_METRIC commute (live D.delegated_to, rebuild D.delegated_to)=({:?}, {:?})",
        dl.is_some(),
        dr.is_some()
    );
    assert!(
        live.serialize_canonical() == rebuild.serialize_canonical(),
        "correction and unbonding must commute: live D.delegated_to set={}, rebuild set={}",
        dl.is_some(),
        dr.is_some()
    );
}

// OUTPUT CONTRACT (set_backing, 0-bond delegatee): fn ProducerSet::clamp_bond_counts_to_locked
//   O2: 0-bond record received_delegations + weight; each delegator delegated_to /
//       delegated_bonds / bond_count / weight.
//   PATHS: P6 record lowered to 0 while it holds received delegations
//          | P7 a delegation to a 0-bond record flushed at a later boundary
//          | P8 P6 while one delegator completes unbonding at the same boundary
//   MATRIX: P6 x O2 -> clamp_zero_record_drops_received_delegations
//           P7 x O2 -> clamp_revokes_delegation_to_zero_record_each_boundary
//           P8 x O2 serialized set, both orders -> clamp_zero_delegatee_commutes_with_unbonding

// H-2 (Must) — Decision: a failure means a record with 0 bonds keeps weight from bonds
// it received, so it stays scheduled and paid; or a delegator loses its own bonds.
#[test]
fn bond_backing_clamp_zero_record_drops_received_delegations() {
    let mut s = ProducerSet::new();
    let z = add(&mut s, 0x71, UNIT, 3000);
    let d = add(&mut s, 0x72, 4 * UNIT, 4);
    s.delegate_bonds(&d, &z, 1).expect("FIXTURE: D -> Z");
    s.get_by_pubkey_mut(&z).expect("Z").bond_amount = 0;
    s.clamp_bond_counts_to_locked(UNIT);
    let zi = s.get_by_pubkey(&z).expect("Z");
    let di = s.get_by_pubkey(&d).expect("D");
    let got = (
        zi.bond_count,
        received_total(&s, &z),
        weight(&s, &z),
        di.delegated_to.is_some(),
        di.delegated_bonds,
        di.bond_count,
        weight(&s, &d),
    );
    println!("BOND_BACKING_METRIC zero_delegatee (Z.count, Z.recv, Z.weight, D.to, D.delegated, D.count, D.weight)={got:?}");
    assert_eq!(
        got,
        (0, 0, 0, false, 0, 4, 4),
        "a 0-bond record holds no received bonds; its delegator keeps its own 4"
    );
}

// H-2 (Must) — Decision: a failure means a delegation to a 0-bond record that is flushed
// at a later boundary survives that boundary's correction.
#[test]
fn bond_backing_clamp_revokes_delegation_to_zero_record_each_boundary() {
    let mut s = ProducerSet::new();
    let z = add(&mut s, 0x73, UNIT - 1, 5);
    let d = add(&mut s, 0x74, 2 * UNIT, 2);
    s.clamp_bond_counts_to_locked(UNIT);
    assert_eq!(s.get_by_pubkey(&z).unwrap().bond_count, 0, "PRECONDITION");
    s.delegate_bonds(&d, &z, 1)
        .expect("FIXTURE: later delegation to Z");
    assert_eq!(weight(&s, &z), 1, "PRECONDITION: Z weight from D");
    let adjusted = s.clamp_bond_counts_to_locked(UNIT);
    let di = s.get_by_pubkey(&d).expect("D");
    let got = (
        adjusted,
        weight(&s, &z),
        di.delegated_to.is_some(),
        di.delegated_bonds,
        weight(&s, &d),
    );
    println!("BOND_BACKING_METRIC zero_delegatee_later (adjusted, Z.weight, D.to, D.delegated, D.weight)={got:?}");
    assert_eq!(
        got,
        (1, 0, false, 0, 2),
        "revoked again at the later boundary"
    );
}

// H-2 (Must) — Decision: a failure means the live order (unbonding, then correction) and
// the rebuild order (correction, unbonding, correction) differ for a 0-bond delegatee.
#[test]
fn bond_backing_clamp_zero_delegatee_commutes_with_unbonding() {
    let period = doli_core::consensus::UNBONDING_PERIOD;
    let exit_at = 1000u64;
    let boundary = exit_at + period;
    let mut s = ProducerSet::new();
    let z = add(&mut s, 0x75, UNIT, 3000);
    let d = add(&mut s, 0x76, 2 * UNIT, 2);
    let e = add(&mut s, 0x77, UNIT, 1);
    s.delegate_bonds(&d, &z, 1).expect("FIXTURE: D -> Z");
    s.delegate_bonds(&e, &z, 1).expect("FIXTURE: E -> Z");
    s.request_exit(&e, exit_at).expect("FIXTURE: E exits");
    s.get_by_pubkey_mut(&z).expect("Z").bond_amount = 0;

    let mut live = s.clone();
    live.process_unbonding(boundary, period);
    live.clamp_bond_counts_to_locked(UNIT);

    let mut rebuild = s.clone();
    rebuild.clamp_bond_counts_to_locked(UNIT);
    rebuild.process_unbonding(boundary, period);
    rebuild.clamp_bond_counts_to_locked(UNIT);

    let z_w = (weight(&live, &z), weight(&rebuild, &z));
    println!("BOND_BACKING_METRIC zero_delegatee_commute Z.weight(live, rebuild)={z_w:?}");
    assert!(
        live.serialize_canonical() == rebuild.serialize_canonical(),
        "correction and unbonding must commute for a 0-bond delegatee"
    );
    assert_eq!(z_w, (0, 0), "Z keeps no received weight on either order");
}
