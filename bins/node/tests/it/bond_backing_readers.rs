//! Bond-backing rule: what every reader holds after the epoch-boundary
//! correction (delegation sides, zero-locked records, snapshot install, and
//! parity below the gate).
//!
//! Pure-block world, 4-block reward epoch (rig default), gate H = 40 (an epoch boundary).
//!   h=9   A registers declaring 3000 bonds, locks 1 (accepted: below H);
//!         B registers 1/1; C registers 4/4.
//!   h=25  A delegates 2000 bonds to B; C delegates 3 to B.
//!   h=33  C withdraws 3 Bond outputs (delegated ones) — below H.
//!   h=38  D registers 1/1 (a pending update for the boundary at H).
//!   h=34  (variant `wd`) A withdraws its one Bond output.
//! Armed runs set DOLI_BOND_BACKING_ACTIVATION_HEIGHT=40 in a child process
//! (NetworkParams are process-static); unarmed runs leave it at u64::MAX.
//!
// OUTPUT CONTRACT: fn ProducerSet::clamp_bond_counts_to_locked (set_core) as called by
//   Node::apply_block epoch flush (state_update), Node::rebuild_producer_set_from_blocks (rewards),
//   Node::apply_snap_snapshot (snapshot install), Mempool::add_transaction (mempool) for a
//   RequestWithdrawal (withdrawal) of delegated bonds.
//   O1: none
//   O2: node.producer_set (delegator bond_count/delegated_bonds, delegatee received_delegations),
//       node.epoch_state.bond_snapshot, node.chain_state, node.mempool residency
//   O3: apply/admit/install Result
//   O4: state_db producer set + chain state (snapshot install), state root per height
// PATHS: P1 armed flush with over-declared delegator | P2 armed flush after a block that spends
//        delegated bonds | P3 armed flush of a record with 0 locked | P4 armed install after H of a
//        set with bond_count > locked (full, legacy, staged) | P5 unarmed (u64::MAX) | P6 armed vs
//        unarmed below H
// MATRIX:
//   P1 x O2 delegatee received/weight/scheduling weight/bond snapshot -> boundary_cuts_delegatee_weight
//   P2 x O3 block Result, O2 delegator+delegatee after next flush -> withdrawal_of_delegated_bonds_leaves_no_unbacked_weight
//   P2 x O3 mempool Result + residency -> mempool_refuses_withdrawal_of_delegated_bonds
//   P3 x O2 bond_count/weight/scheduling/received -> zero_locked_record_has_zero_weight
//   P4 x O3 install Result, O2/O4 memory holds no unbacked record -> bond_backing_readers_install.rs
//   P5 x O2/O3 released values -> unarmed_keeps_released_state, unarmed_withdrawal_of_delegated_bonds_accepted
//   P6 x O4 state root at every h < H equal -> armed_roots_below_h_equal_unarmed_roots
// INPUT PARTITIONS: locked 0 | 0 < locked < credited | locked == credited; below H | at/after H.

use crypto::{BlsKeyPair, Hash, KeyPair, PublicKey};
use doli_core::transaction::{
    DelegateBondData, Input, Output, OutputType, RegistrationData, Transaction,
};
use doli_core::Block;
use storage::{Outpoint, ProducerSet};

use super::inc_i_255_m2_common::{
    addr, bond_outpoints_of, outpoints, producer_auth, rig, root_of, Keys, Rig, ACCUSED_BONDS,
    ACCUSED_TAG, COIN_TAG, DELEGATOR_BONDS, DELEGATOR_TAG, HONEST_BONDS, HONEST_TAG,
};
use super::inc_i_255_m4_common::admit_at;
use super::inc_i_255_m6_common::seed_coin;
use super::inc_i_256_m2_common::GENESIS_ENV;

const MOD: &str = "bond_backing_readers::";
const CHILD_ENV: &str = "BOND_BACKING_READERS_CHILD";
const GATE_ENV: &str = "DOLI_BOND_BACKING_ACTIVATION_HEIGHT";
const FILE_ENV: &str = "BOND_BACKING_READERS_FILE";
const A_TAG: u8 = 0xA1;
const B_TAG: u8 = 0xB1;
const C_TAG: u8 = 0xC1;
const E_TAG: u8 = 0xE1;
const D_TAG: u8 = 0xD1;
const BOND_LOCK: u64 = 1_000_000;
pub(super) const FEE: u64 = 100_000;
const EPOCH: u64 = 4;
pub(super) const H: u64 = 40;
pub(super) const H_END: u64 = 42;
pub(super) const A_DECLARED: u32 = 3000;
const A_DELEGATES: u32 = 2000;

// ---------------------------------------------------------------- process control

pub(super) fn in_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

/// Re-exec `test` alone; `armed` sets the gate to H. Returns the child stdout;
/// re-raises the child's panic text.
fn run_child(test: &str, armed: bool, extra: &[(&str, String)]) -> String {
    run_child_in(MOD, test, armed, extra)
}

pub(super) fn run_child_in(
    module: &str,
    test: &str,
    armed: bool,
    extra: &[(&str, String)],
) -> String {
    let mut cmd = std::process::Command::new(std::env::current_exe().expect("current exe"));
    cmd.args([
        &format!("{module}{test}"),
        "--exact",
        "--include-ignored",
        "--test-threads=1",
        "--nocapture",
    ])
    .env(CHILD_ENV, "1")
    .env(GENESIS_ENV, "0")
    .env_remove("DOLI_BLOCKS_PER_REWARD_EPOCH");
    for k in [
        GATE_ENV,
        "DOLI_UNBONDING_PERIOD",
        "DOLI_INC_I_255_SLASHING_ACTIVATION_HEIGHT",
        "DOLI_INC_I_257_UNBONDING_ACTIVATION_HEIGHT",
        "DOLI_INC_I_182_PRODUCER_AUTH_ACTIVATION_HEIGHT",
    ] {
        cmd.env_remove(k);
    }
    if armed {
        cmd.env(GATE_ENV, H.to_string());
    }
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn child");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr);
    for l in stdout
        .lines()
        .filter_map(|l| l.find("BOND_BACKING_METRIC").map(|i| &l[i..]))
    {
        println!("{l}");
    }
    if out.status.success() && stdout.contains("1 passed") {
        return stdout;
    }
    let why: Vec<&str> = stderr
        .lines()
        .chain(stdout.lines())
        .skip_while(|l| !l.contains("panicked at"))
        .skip(1)
        .take_while(|l| !l.starts_with("note: run with"))
        .collect();
    if why.is_empty() {
        panic!("child {test} failed or did not run:\n{stdout}\n{stderr}");
    }
    panic!("{}", why.join("\n"));
}

macro_rules! t {
    ($name:ident, $armed:expr, $body:expr) => {
        #[tokio::test]
        async fn $name() {
            if !in_child() {
                run_child(stringify!($name), $armed, &[]);
                return;
            }
            $body;
        }
    };
}

// ---------------------------------------------------------------- world

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Rec {
    credited: Option<u32>,
    locked: u64,
    delegated: u32,
    received: u64,
    weight: u64,
}

pub(super) struct Cap {
    root: Hash,
    recs: Vec<Rec>,
    epoch: u64,
    snap_total: u64,
}

async fn cap(r: &Rig, keys: &[PublicKey]) -> Cap {
    let unit = r.unit();
    let node = &r.node;
    let cs = node.chain_state.read().await;
    let utxo = node.utxo_set.read().await;
    let ps = node.producer_set.read().await;
    let audit = node
        .config
        .network
        .params()
        .security_audit_activation_height;
    let recs = keys
        .iter()
        .map(|k| {
            let i = ps.get_by_pubkey(k);
            Rec {
                credited: i.map(|i| i.bond_count),
                locked: utxo
                    .get_bond_entries(&addr(k))
                    .iter()
                    .map(|(_, _, v)| *v)
                    .sum::<u64>()
                    / unit,
                delegated: i.map(|i| i.delegated_bonds).unwrap_or(0),
                received: i
                    .map(|i| {
                        i.received_delegations
                            .iter()
                            .map(|(_, c)| u64::from(*c))
                            .sum()
                    })
                    .unwrap_or(0),
                weight: i
                    .map(|i| i.selection_weight_at(cs.best_height, audit))
                    .unwrap_or(0),
            }
        })
        .collect();
    Cap {
        root: root_of(node, &cs, &utxo, &ps),
        recs,
        epoch: node.epoch_state.epoch,
        snap_total: node.epoch_state.bond_snapshot.values().sum(),
    }
}

pub(super) fn line(c: &Cap) -> String {
    let r: Vec<String> = c
        .recs
        .iter()
        .zip(["A", "B", "C", "D", "E"])
        .map(|(r, n)| {
            format!(
                "{n}(cr={:?} lk={} dg={} rc={} w={})",
                r.credited, r.locked, r.delegated, r.received, r.weight
            )
        })
        .collect();
    format!(
        "{} snap(epoch={} total={}) root={:.16}",
        r.join(" "),
        c.epoch,
        c.snap_total,
        c.root
    )
}

/// Every credited bond, every delegated bond and every unit of weight is backed.
pub(super) fn unbacked(c: &Cap) -> Vec<String> {
    let mut bad = Vec::new();
    let locked: u64 = c.recs.iter().map(|r| r.locked).sum();
    for (r, n) in c.recs.iter().zip(["A", "B", "C", "D", "E"]) {
        if let Some(cr) = r.credited {
            if u64::from(cr) > r.locked {
                bad.push(format!("{n} credited {cr} > locked {}", r.locked));
            }
        }
        if u64::from(r.delegated) > r.locked {
            bad.push(format!(
                "{n} delegated {} > locked {}",
                r.delegated, r.locked
            ));
        }
    }
    let dg: u64 = c.recs.iter().map(|r| u64::from(r.delegated)).sum();
    let rc: u64 = c.recs.iter().map(|r| r.received).sum();
    if rc > dg {
        bad.push(format!("received total {rc} > delegated total {dg}"));
    }
    let weight: u64 = c.recs.iter().map(|r| r.weight).sum();
    if weight > locked {
        bad.push(format!(
            "selection weight total {weight} > locked total {locked}"
        ));
    }
    if c.snap_total > locked {
        bad.push(format!(
            "epoch {} bond snapshot total {} > locked total {locked}",
            c.epoch, c.snap_total
        ));
    }
    bad
}

pub(super) async fn blank_rig() -> Rig {
    let r = rig(&Keys::new()).await;
    let mut r = r;
    let empty = ProducerSet::new();
    r.node
        .state_db
        .write_producer_set(&empty)
        .expect("FIXTURE: persist empty set");
    *r.node.producer_set.write().await = empty;
    {
        let mut utxo = r.node.utxo_set.write().await;
        for (tag, n) in [
            (ACCUSED_TAG, ACCUSED_BONDS),
            (DELEGATOR_TAG, DELEGATOR_BONDS),
            (HONEST_TAG, HONEST_BONDS),
            (COIN_TAG, 1),
        ] {
            for op in outpoints(tag, n) {
                utxo.remove(&op).expect("FIXTURE: remove seed");
            }
        }
    }
    r.node.epoch_state = doli_core::EpochState::genesis();
    r.node.producer_liveness.clear();
    assert_eq!(
        r.node.config.network.blocks_per_reward_epoch(),
        EPOCH,
        "FIXTURE: 4-block epoch"
    );
    r
}

fn kp(seed: u8) -> KeyPair {
    KeyPair::from_seed([seed; 32])
}

async fn seed_world(r: &Rig) {
    let unit = r.unit();
    seed_coin(&r.node, kp(0x44).public_key(), A_TAG, unit + FEE).await;
    seed_coin(&r.node, kp(0x55).public_key(), B_TAG, unit + FEE).await;
    seed_coin(&r.node, kp(0x66).public_key(), C_TAG, unit * 4 + FEE).await;
    seed_coin(&r.node, kp(0x88).public_key(), D_TAG, unit + FEE).await;
}

pub(super) struct World {
    pub(super) r: Rig,
    keys: Vec<PublicKey>,
    blocks: Vec<Block>,
    roots: Vec<Hash>,
}

impl World {
    pub(super) async fn cap(&self) -> Cap {
        cap(&self.r, &self.keys).await
    }
    pub(super) async fn mine(&mut self, txs: Vec<Transaction>) -> Result<(), String> {
        let block = self.r.next_block(txs, 0).await;
        self.r
            .apply(block.clone())
            .await
            .map_err(|e| format!("{e:#}"))?;
        self.blocks.push(block);
        let root = self.cap().await.root;
        self.roots.push(root);
        Ok(())
    }
    pub(super) async fn to(&mut self, height: u64) {
        while self.r.best().await.0 < height {
            let h = self.r.best().await.0 + 1;
            self.mine(Vec::new())
                .await
                .unwrap_or_else(|e| panic!("FIXTURE: empty block at h={h}: {e}"));
        }
    }
}

fn reg_tx(r: &Rig, k: &KeyPair, bls_seed: u8, tag: u8, declared: u32, locked: u32) -> Transaction {
    let pk = *k.public_key();
    let unit = r.unit();
    let bls = BlsKeyPair::from_seed(&[bls_seed; 32]).expect("FIXTURE: BLS seed");
    let mut tx = Transaction::new_registration(
        vec![Input::new(Hash::from_bytes([tag; 32]), 0)],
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
    for i in 0..tx.inputs.len() {
        tx.inputs[i].public_key = Some(pk);
        let msg = tx.signing_message_for_input(i);
        tx.inputs[i].signature = crypto::signature::sign_hash(&msg, k.private_key());
    }
    producer_auth(tx, k)
}

fn delegation(from: &KeyPair, to: PublicKey, n: u32) -> Transaction {
    let mut data = DelegateBondData::new(*from.public_key(), to, n);
    data.signature = crypto::signature::sign_hash(&data.signing_message(), from.private_key());
    Transaction::new_delegate_bond(data)
}

pub(super) async fn withdrawal(
    r: &Rig,
    k: &KeyPair,
    ops: &[Outpoint],
    net: u64,
    lock_extra: u64,
) -> Transaction {
    let pk = *k.public_key();
    let n = r.best().await.0 + 1;
    let lock = n + r.node.config.network.params().unbonding_period + lock_extra;
    let inputs: Vec<Input> = ops
        .iter()
        .map(|o| {
            let mut i = Input::new(o.tx_hash, o.index);
            i.public_key = Some(pk);
            i
        })
        .collect();
    let mut tx = Transaction::new_request_withdrawal(inputs, pk, ops.len() as u32, addr(&pk), net);
    tx.outputs = vec![Output {
        output_type: OutputType::Unbonding,
        amount: net,
        pubkey_hash: addr(&pk),
        lock_until: lock,
        extra_data: Vec::new(),
    }];
    for i in 0..tx.inputs.len() {
        let msg = tx.signing_message_for_input(i);
        tx.inputs[i].signature = crypto::signature::sign_hash(&msg, k.private_key());
    }
    producer_auth(tx, k)
}

/// Mine a withdrawal of `n` Bond outputs; tries a fee-sized and a quarter payout.
async fn mine_withdrawal(x: &mut World, who: u8, n: usize) -> Result<(), String> {
    let k = kp(who);
    let ops: Vec<Outpoint> = bond_outpoints_of(&x.r.node, k.public_key()).await[..n].to_vec();
    let unit = x.r.unit();
    let mut res = Err("no payout tried".to_string());
    for net in [n as u64 * unit - FEE, n as u64 * unit / 4] {
        let tx = withdrawal(&x.r, &k, &ops, net, 0).await;
        res = x.mine(vec![tx]).await;
        if res.is_ok() {
            break;
        }
    }
    res
}

/// History to `stop`. `dels`: the h=25 delegations and the h=33 C withdrawal.
/// `wd`: A withdraws its one Bond output at h=34.
pub(super) async fn build(dels: bool, wd: bool, stop: u64) -> World {
    build_with(dels, wd, true, stop).await
}

/// `trigger`: D registers 1/1 at H-2, so the boundary at H has a pending update.
async fn build_with(dels: bool, wd: bool, trigger: bool, stop: u64) -> World {
    let r = blank_rig().await;
    seed_world(&r).await;
    let (a, b, c) = (kp(0x44), kp(0x55), kp(0x66));
    let keys = vec![
        *a.public_key(),
        *b.public_key(),
        *c.public_key(),
        *kp(0x88).public_key(),
    ];
    let mut x = World {
        r,
        keys,
        blocks: Vec::new(),
        roots: Vec::new(),
    };
    let r0 = x.cap().await.root;
    x.roots.push(r0);
    x.to(8).await;
    let regs = vec![
        reg_tx(&x.r, &a, 0x45, A_TAG, A_DECLARED, 1),
        reg_tx(&x.r, &b, 0x56, B_TAG, 1, 1),
        reg_tx(&x.r, &c, 0x67, C_TAG, 4, 4),
    ];
    x.mine(regs)
        .await
        .expect("FIXTURE: registrations apply below H");
    if dels {
        x.to(24).await;
        let d = vec![
            delegation(&a, *b.public_key(), A_DELEGATES),
            delegation(&c, *b.public_key(), 3),
        ];
        x.mine(d).await.expect("FIXTURE: delegations apply");
        x.to(32).await;
        mine_withdrawal(&mut x, 0x66, 3)
            .await
            .expect("FIXTURE: C withdrawal below H applies");
    }
    if wd && stop >= 34 {
        x.to(33).await;
        mine_withdrawal(&mut x, 0x44, 1)
            .await
            .expect("FIXTURE: A withdrawal applies");
    }
    if trigger && stop >= H - 2 {
        x.to(H - 3).await;
        let d = reg_tx(&x.r, &kp(0x88), 0x89, D_TAG, 1, 1);
        x.mine(vec![d])
            .await
            .expect("FIXTURE: D registers 1/1 below H");
    }
    x.to(stop).await;
    x
}

/// World to 42, then E registers 4/4 (after H) at 43, delegates 3 to B at 82,
/// and the delegation is flushed before 121. Stops at 121.
pub(super) async fn build_e() -> (World, KeyPair) {
    let mut x = build(false, false, H_END).await;
    let e = kp(0x77);
    let unit = x.r.unit();
    seed_coin(&x.r.node, e.public_key(), E_TAG, unit * 4 + FEE).await;
    x.mine(vec![reg_tx(&x.r, &e, 0x78, E_TAG, 4, 4)])
        .await
        .expect("FIXTURE: E registers 4/4 after H");
    x.keys.push(*e.public_key());
    x.to(2 * H + 1).await;
    x.mine(vec![delegation(&e, *kp(0x55).public_key(), 3)])
        .await
        .expect("FIXTURE: E delegates 3 to B");
    x.to(3 * H + 1).await;
    let (cr, dg) = {
        let ps = x.r.node.producer_set.read().await;
        let i = ps.get_by_pubkey(e.public_key()).expect("E registered");
        (i.bond_count, i.delegated_bonds)
    };
    assert_eq!((cr, dg), (4, 3), "PRECONDITION: E credited 4, delegated 3");
    (x, e)
}

/// `lock_extra`: blocks added to the Unbonding lock (the mempool judges the tx
/// one height later than block apply does, so it needs one more block of lock).
async fn e_withdraw_tx(x: &World, e: &KeyPair, lock_extra: u64) -> Transaction {
    let ops: Vec<Outpoint> = bond_outpoints_of(&x.r.node, e.public_key()).await[..3].to_vec();
    withdrawal(&x.r, e, &ops, 3 * x.r.unit() - FEE, lock_extra).await
}

pub(super) async fn received_from(r: &Rig, delegatee: &PublicKey, from: &PublicKey) -> u64 {
    let h = crypto::hash::hash(from.as_bytes());
    let ps = r.node.producer_set.read().await;
    ps.get_by_pubkey(delegatee)
        .map(|i| {
            i.received_delegations
                .iter()
                .filter(|(k, _)| *k == h)
                .map(|(_, c)| u64::from(*c))
                .sum()
        })
        .unwrap_or(0)
}

async fn sched(r: &Rig, pk: &PublicKey) -> u64 {
    r.node
        .bond_weights_for_scheduling(vec![*pk])
        .await
        .iter()
        .map(|(_, w)| *w)
        .sum()
}

// ---------------------------------------------------------------- H-3 delegation

// H-3 (Must) — Decision: a failure means after the armed boundary the delegatee still draws slots, rewards and fork-choice weight from delegated bonds that nobody locked.
t!(bond_backing_boundary_cuts_delegatee_weight, true, {
    let x = build(true, false, H_END).await;
    let (a, b, c) = (x.keys[0], x.keys[1], x.keys[2]);
    let cap_end = x.cap().await;
    let got = (
        received_from(&x.r, &b, &a).await,
        received_from(&x.r, &b, &c).await,
        cap_end.recs[1].weight,
        sched(&x.r, &b).await,
    );
    println!(
        "BOND_BACKING_METRIC boundary_cuts_delegatee h={H_END} {}",
        line(&cap_end)
    );
    println!("BOND_BACKING_METRIC boundary_cuts_delegatee (B.recv_from_A, B.recv_from_C, B.weight, B.sched)={got:?}");
    let bad = unbacked(&cap_end);
    // A and C each lock 1 unit after the boundary: B may hold 1 own + 1 + 1.
    assert!(
        got.0 <= 1 && got.1 <= 1 && got.2 <= 3 && got.3 <= 3 && bad.is_empty(),
        "after the boundary no delegatee holds unbacked weight: got={got:?} unbacked={bad:#?}"
    );
});

// H-3 (Must) — Decision: a failure means a block that spends delegated bonds after H leaves the delegatee weight unbacked once the deferred mutation is flushed.
t!(
    bond_backing_withdrawal_of_delegated_bonds_leaves_no_unbacked_weight,
    true,
    {
        let (mut x, e) = build_e().await;
        let tx = e_withdraw_tx(&x, &e, 0).await;
        let res = x.mine(vec![tx]).await;
        let at = x.r.best().await.0;
        println!("BOND_BACKING_METRIC wd_delegated block_at_h={at} result={res:?}");
        if res.is_err() {
            println!("BOND_BACKING_METRIC wd_delegated outcome=consensus_refusal");
            return;
        }
        x.to(4 * H + 1).await;
        let b = x.keys[1];
        let ek = *e.public_key();
        let c = x.cap().await;
        let er = c.recs[4].clone();
        let recv = received_from(&x.r, &b, &ek).await;
        println!(
            "BOND_BACKING_METRIC wd_delegated after_flush_h={} {}",
            4 * H + 1,
            line(&c)
        );
        println!(
        "BOND_BACKING_METRIC wd_delegated (E.credited, E.locked, E.delegated, B.recv_from_E, B.sched)={:?}",
        (er.credited, er.locked, er.delegated, recv, sched(&x.r, &b).await)
    );
        assert!(
        u64::from(er.delegated) <= er.locked && recv <= er.locked,
        "accepted withdrawal of delegated bonds must leave no unbacked delegated weight after the flush: \
         E.locked={} E.delegated={} B.recv_from_E={recv}",
        er.locked,
        er.delegated
    );
    }
);

// H-3 (Should) — Decision: a failure means the mempool after H admits a withdrawal that spends bonds the producer has delegated, so policy builders include it.
t!(
    bond_backing_mempool_refuses_withdrawal_of_delegated_bonds,
    true,
    {
        let (x, e) = build_e().await;
        let tx = e_withdraw_tx(&x, &e, 1).await;
        let h = x.r.best().await.0 + 1;
        let pool = admit_at(&x.r.node, &tx, h).await;
        let resident = x.r.node.mempool.read().await.contains(&tx.hash());
        println!(
            "BOND_BACKING_METRIC mempool_wd_delegated h={h} admit={pool:?} resident={resident}"
        );
        assert!(
        pool.is_err() && !resident,
        "after H the mempool refuses a withdrawal of delegated bonds: admit={pool:?} resident={resident}"
    );
    }
);

// H-3/H-4 (Must) — Decision: a failure means the correction runs only at a boundary that has queued producer updates, so an over-declared record keeps its credit through an empty boundary.
t!(
    bond_backing_boundary_without_pending_updates_corrects_credit,
    true,
    {
        let x = build_with(false, false, false, H_END).await;
        let c = x.cap().await;
        let ar = c.recs[0].clone();
        println!("BOND_BACKING_METRIC no_pending h={H_END} {}", line(&c));
        assert_eq!(ar.locked, 1, "PRECONDITION: A locks 1 unit");
        assert_eq!(
            (ar.credited, ar.weight),
            (Some(1), 1),
            "after the armed boundary H={H} with no queued update A is credited only what it locks"
        );
    }
);

// ---------------------------------------------------------------- H-4 zero

// H-4 (Must) — Decision: a failure means a record with no locked bond keeps weight 1 (slots, rewards) after the armed boundary.
t!(bond_backing_zero_locked_record_has_zero_weight, true, {
    let x = build(true, true, H_END).await;
    let a = x.keys[0];
    let c = x.cap().await;
    let ar = c.recs[0].clone();
    let got = (
        ar.locked,
        ar.credited,
        ar.weight,
        sched(&x.r, &a).await,
        received_from(&x.r, &x.keys[1], &a).await,
    );
    println!("BOND_BACKING_METRIC zero_locked h={H_END} {}", line(&c));
    println!("BOND_BACKING_METRIC zero_locked (A.locked, A.credited, A.weight, A.sched, B.recv_from_A)={got:?}");
    assert_eq!(got.0, 0, "PRECONDITION: A holds no Bond output");
    assert!(
        got.1.unwrap_or(0) == 0 && got.2 == 0 && got.3 == 0 && got.4 == 0,
        "zero locked means zero credited, zero weight, zero delegated weight: {got:?}"
    );
});

// ---------------------------------------------------------------- H-5 controls

// H-5 (Must) — Decision: a failure means the unarmed build (u64::MAX) changed released behavior for over-declared and delegating records.
t!(bond_backing_unarmed_keeps_released_state, false, {
    let x = build(true, false, H_END).await;
    let c = x.cap().await;
    println!("BOND_BACKING_METRIC unarmed h={H_END} {}", line(&c));
    let got = (c.recs[0].credited, c.recs[0].delegated, c.recs[1].received);
    assert_eq!(
        got,
        (Some(A_DECLARED), A_DELEGATES, u64::from(A_DELEGATES) + 3),
        "unarmed: released values kept after the boundary at {H}"
    );
});

// H-5 (Must) — Decision: a failure means the unarmed build refuses a withdrawal of delegated bonds that the released code accepts (and proves the armed probe tx is otherwise valid).
t!(
    bond_backing_unarmed_withdrawal_of_delegated_bonds_accepted,
    false,
    {
        let (mut x, e) = build_e().await;
        let tx = e_withdraw_tx(&x, &e, 1).await;
        let h = x.r.best().await.0 + 1;
        let pool = admit_at(&x.r.node, &tx, h).await;
        x.r.node
            .mempool
            .write()
            .await
            .remove_transaction(&tx.hash());
        let res = x.mine(vec![tx]).await;
        println!("BOND_BACKING_METRIC unarmed_wd_delegated h={h} admit={pool:?} block={res:?}");
        assert!(
            pool.is_ok() && res.is_ok(),
            "unarmed: admit={pool:?} block={res:?}"
        );
    }
);

/// Helper child: unarmed writer of blocks + roots for h=0..=42.
#[tokio::test]
#[ignore = "child helper of bond_backing_armed_roots_below_h_equal_unarmed_roots"]
async fn bond_backing_parity_writer() {
    let x = build(true, false, H_END).await;
    let path = std::env::var(FILE_ENV).expect("file env");
    std::fs::write(&path, bincode::serialize(&x.blocks).expect("enc")).expect("write");
    let roots: Vec<[u8; 32]> = x.roots.iter().map(|h| *h.as_bytes()).collect();
    std::fs::write(
        format!("{path}.roots"),
        bincode::serialize(&roots).expect("enc"),
    )
    .expect("write roots");
}

/// Helper child: armed reader; applies the writer's blocks and compares roots.
#[tokio::test]
#[ignore = "child helper of bond_backing_armed_roots_below_h_equal_unarmed_roots"]
async fn bond_backing_parity_reader() {
    let path = std::env::var(FILE_ENV).expect("file env");
    let blocks: Vec<Block> =
        bincode::deserialize(&std::fs::read(&path).expect("read")).expect("dec");
    let want: Vec<[u8; 32]> =
        bincode::deserialize(&std::fs::read(format!("{path}.roots")).expect("read")).expect("dec");
    let mut y = blank_rig().await;
    seed_world(&y).await;
    let keys = vec![
        *kp(0x44).public_key(),
        *kp(0x55).public_key(),
        *kp(0x66).public_key(),
        *kp(0x88).public_key(),
    ];
    let mut differ = Vec::new();
    if cap(&y, &keys).await.root.as_bytes() != &want[0] {
        differ.push(0u64);
    }
    for (i, b) in blocks.into_iter().enumerate() {
        let h = i as u64 + 1;
        y.apply(b)
            .await
            .unwrap_or_else(|e| panic!("armed reader refused block {h}: {e:#}"));
        if cap(&y, &keys).await.root.as_bytes() != &want[h as usize] {
            differ.push(h);
        }
    }
    let below: Vec<u64> = differ.iter().copied().filter(|h| *h < H).collect();
    println!(
        "BOND_BACKING_METRIC parity heights_compared={} differ_below_h={below:?} first_differ_at_or_above_h={:?}",
        want.len(),
        differ.iter().find(|h| **h >= H)
    );
    assert!(
        below.is_empty(),
        "armed roots below H equal unarmed roots; differ at {below:?}"
    );
    assert!(
        differ.contains(&H),
        "non-vacuity: the armed correction changes the root at the boundary H={H}"
    );
}

// H-5 (Must) — Decision: a failure means arming the rule changes a state root below H, so the release splits nodes before the gate.
#[tokio::test]
async fn bond_backing_armed_roots_below_h_equal_unarmed_roots() {
    if in_child() {
        return;
    }
    let dir = tempfile::tempdir().expect("tmp");
    let file = dir.path().join("blocks.bin").to_string_lossy().to_string();
    run_child(
        "bond_backing_parity_writer",
        false,
        &[(FILE_ENV, file.clone())],
    );
    run_child("bond_backing_parity_reader", true, &[(FILE_ENV, file)]);
}
