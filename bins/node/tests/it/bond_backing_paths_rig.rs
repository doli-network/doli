//! Fixtures for `bond_backing_paths`: a devnet node with a 360-block reward
//! epoch, Light-mode blocks by a fixed key, a pure-block world and a seeded
//! world with BLS presence.
//!
//! OUTPUT CONTRACT: N/A — fixture file. INPUT PARTITIONS: N/A — fixture file.

use crypto::{bls_aggregate, bls_sign, BlsKeyPair, Hash, KeyPair, PublicKey};
use doli_core::attestation::bls_attest_msg;
use doli_core::transaction::{Input, Output, OutputType, RegistrationData, Transaction};
use doli_core::validation::ValidationMode;
use doli_core::Block;
use doli_node::node::Node;
use storage::{Outpoint, ProducerSet, UtxoEntry};
use tempfile::TempDir;

use crate::block_sig::sign_header;
use crate::inc_i_156_m1_harness::{
    build_block_with_txs, coinbase_for, install_production_utxo_backend,
};
use crate::inc_i_255_m2_common::{addr, producer_auth, root_of, Keys};
use crate::inc_i_255_m6_common::seed_coin;

pub const TAG: &str = "BBP ";
pub const EPOCH: u64 = 360;
pub const H: u64 = 720;
pub const NEXT: u64 = 1080;
pub const END: u64 = NEXT + 10;
pub const CHECK: [u64; 7] = [719, 720, 721, 730, 1079, 1080, 1090];
pub const AH: u64 = 25;
pub const H_REG: u64 = 9;
pub const H_AWD: u64 = 600;
pub const DECLARED: u32 = 3000;
pub const BOND_LOCK: u64 = 1_000_000;
pub const FEE: u64 = 100_000;
pub const A_TAG: u8 = 0xA1;
pub const B_TAG: u8 = 0xB1;
pub const C_TAG: u8 = 0xC1;
pub const N_TAG: u8 = 0x9A;

// ------------------------------------------------------------ rig

pub fn kp(seed: u8) -> KeyPair {
    KeyPair::from_seed([seed; 32])
}

pub fn fixed_keys() -> Keys {
    Keys {
        honest: kp(0x11),
        accused: kp(0x12),
        delegator: kp(0x13),
    }
}

pub struct R {
    pub node: Node,
    pub keys: Keys,
    pub blocks: Vec<Block>,
    pub st: Vec<u8>,
    pub rt: Vec<u8>,
    _tmp: TempDir,
}

impl R {
    pub fn unit(&self) -> u64 {
        self.node.config.network.bond_unit()
    }
    pub async fn best(&self) -> (u64, u32, Hash) {
        let st = self.node.chain_state.read().await;
        (st.best_height, st.best_slot, st.best_hash)
    }
    pub async fn apply(&mut self, b: Block) -> Result<(), String> {
        let r = self
            .node
            .apply_block(b.clone(), ValidationMode::Light)
            .await;
        r.map_err(|e| format!("{e:#}"))?;
        self.blocks.push(b);
        if (self.blocks.len() as u64) < H {
            let cs = self.node.chain_state.read().await.clone();
            let utxo = self.node.utxo_set.read().await;
            let ps = self.node.producer_set.read().await;
            self.st.extend_from_slice(&ps.serialize_canonical());
            self.st
                .extend_from_slice(utxo.canonical_digest().expect("digest").as_bytes());
            let root = root_of(&self.node, &cs, &utxo, &ps);
            self.rt.extend_from_slice(root.as_bytes());
        }
        Ok(())
    }
    /// Next block by the honest key; presence fields from the node's BLS gate.
    pub fn block(
        &self,
        h: u64,
        slot: u32,
        prev: Hash,
        txs: Vec<Transaction>,
        bf: &[u8],
        agg: &[u8],
    ) -> Block {
        let p = &self.node.params;
        let mut all = vec![coinbase_for(h, slot, p)];
        all.extend(txs);
        let plain = build_block_with_txs(slot, prev, &self.keys.honest, p, all);
        let ah = self.node.inc_i_178_attestation_bls_activation_height;
        if h < ah {
            return plain;
        }
        let mut header = plain.header.clone();
        header.presence_root = doli_core::presence_root_at(ah, h, bf, agg);
        sign_header(&mut header, &self.keys.honest);
        let mut b = Block::new(header, plain.transactions.clone());
        b.attestation_bitfield = bf.to_vec();
        b.aggregate_bls_signature = agg.to_vec();
        b
    }
    pub async fn mine(
        &mut self,
        txs: Vec<Transaction>,
        bf: &[u8],
        agg: &[u8],
    ) -> Result<Block, String> {
        let (h, s, prev) = self.best().await;
        let b = self.block(h + 1, s + 1, prev, txs, bf, agg);
        self.apply(b.clone()).await?;
        Ok(b)
    }
    pub async fn step(&mut self) -> Block {
        let h = self.best().await.0 + 1;
        self.mine(Vec::new(), &[], &[])
            .await
            .unwrap_or_else(|e| panic!("FIXTURE: empty block at h={h}: {e}"))
    }
    pub async fn to(&mut self, h: u64) {
        while self.best().await.0 < h {
            self.step().await;
        }
    }
}

pub fn entry(output: Output) -> UtxoEntry {
    UtxoEntry {
        output,
        height: 0,
        is_coinbase: false,
        is_epoch_reward: false,
    }
}

/// `genesis_set`: true = three seeded producers (2, 3, 2 bonds; 1 delegated
/// 0x12->0x11 and 1 delegated 0x13->0x12) with Bond UTXOs; false = empty set.
pub async fn new_rig(genesis_set: bool) -> R {
    let tmp = TempDir::new().unwrap();
    let keys = fixed_keys();
    let mut node = Node::new_for_test(
        tmp.path().to_path_buf(),
        vec![
            keys.honest.clone(),
            keys.accused.clone(),
            keys.delegator.clone(),
        ],
    )
    .await
    .expect("Node::new_for_test");
    node.params.blocks_per_era = 100_000;
    assert_eq!(
        node.config.network.blocks_per_reward_epoch(),
        EPOCH,
        "FIXTURE: 360-block epoch"
    );
    install_production_utxo_backend(&node).await;
    let unit = node.config.network.bond_unit();
    let (h, a, d) = (
        *keys.honest.public_key(),
        *keys.accused.public_key(),
        *keys.delegator.public_key(),
    );
    let mut ps = ProducerSet::new();
    if genesis_set {
        ps.register_genesis_producer(h, 2, unit).unwrap();
        ps.register_genesis_producer(a, 3, unit).unwrap();
        ps.register_genesis_producer(d, 2, unit).unwrap();
        ps.delegate_bonds(&a, &h, 1).expect("FIXTURE: delegation");
        ps.delegate_bonds(&d, &a, 1).expect("FIXTURE: delegation");
        let mut utxo = node.utxo_set.write().await;
        for (owner, tag, n) in [(a, 0xA0u8, 3u32), (d, 0xD0, 2), (h, 0xB0, 2)] {
            for i in 0..n {
                let op = Outpoint::new(Hash::from_bytes([tag; 32]), i);
                utxo.insert(op, entry(Output::bond(unit, addr(&owner), u64::MAX, 0)))
                    .expect("FIXTURE: seed bond");
            }
        }
    } else {
        node.epoch_state = doli_core::EpochState::genesis();
        node.producer_liveness.clear();
    }
    node.state_db
        .write_producer_set(&ps)
        .expect("FIXTURE: persist set");
    *node.producer_set.write().await = ps;
    R {
        node,
        keys,
        blocks: Vec::new(),
        st: Vec::new(),
        rt: Vec::new(),
        _tmp: tmp,
    }
}

pub fn reg_tx(
    unit: u64,
    k: &KeyPair,
    bls: &BlsKeyPair,
    tag: u8,
    declared: u32,
    locked: u32,
) -> Transaction {
    let pk = *k.public_key();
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
        bls_pop: bls.proof_of_possession().expect("PoP").as_bytes().to_vec(),
    };
    tx.extra_data = bincode::serialize(&data).expect("FIXTURE: encode registration");
    for i in 0..tx.inputs.len() {
        tx.inputs[i].public_key = Some(pk);
        let msg = tx.signing_message_for_input(i);
        tx.inputs[i].signature = crypto::signature::sign_hash(&msg, k.private_key());
    }
    producer_auth(tx, k)
}

pub fn bls(seed: u8) -> BlsKeyPair {
    BlsKeyPair::from_seed(&[seed; 32]).expect("FIXTURE: BLS seed")
}

/// One-bond withdrawal by `k` (Unbonding payout), tried at two payout sizes.
pub async fn mine_withdrawal(r: &mut R, k: &KeyPair) {
    let pk = *k.public_key();
    let op = {
        let utxo = r.node.utxo_set.read().await;
        utxo.get_bond_entries(&addr(&pk))[0].0
    };
    let unit = r.unit();
    let mut res = Err("none".to_string());
    for net in [unit - FEE, unit / 4] {
        let n = r.best().await.0 + 1;
        let lock = n + r.node.config.network.params().unbonding_period;
        let mut input = Input::new(op.tx_hash, op.index);
        input.public_key = Some(pk);
        let mut tx = Transaction::new_request_withdrawal(vec![input], pk, 1, addr(&pk), net);
        tx.outputs = vec![Output {
            output_type: OutputType::Unbonding,
            amount: net,
            pubkey_hash: addr(&pk),
            lock_until: lock,
            extra_data: Vec::new(),
        }];
        let msg = tx.signing_message_for_input(0);
        tx.inputs[0].signature = crypto::signature::sign_hash(&msg, k.private_key());
        res = r
            .mine(vec![producer_auth(tx, k)], &[], &[])
            .await
            .map(|_| ());
        if res.is_ok() {
            break;
        }
    }
    res.unwrap_or_else(|e| panic!("FIXTURE: one-bond withdrawal applies: {e}"));
}

/// Pure-block world: A registers 3000 declared / 1 locked, B 1/1, C 4/4 at h=9
/// (below H). With `wd`, A withdraws its one Bond at h=600 (queued to 720).
pub async fn world_p(wd: bool) -> R {
    let mut r = new_rig(false).await;
    let unit = r.unit();
    seed_coin(&r.node, kp(0x44).public_key(), A_TAG, unit + FEE).await;
    seed_coin(&r.node, kp(0x55).public_key(), B_TAG, unit + FEE).await;
    seed_coin(&r.node, kp(0x66).public_key(), C_TAG, unit * 4 + FEE).await;
    r.to(H_REG - 1).await;
    let regs = vec![
        reg_tx(unit, &kp(0x44), &bls(0x45), A_TAG, DECLARED, 1),
        reg_tx(unit, &kp(0x55), &bls(0x56), B_TAG, 1, 1),
        reg_tx(unit, &kp(0x66), &bls(0x67), C_TAG, 4, 4),
    ];
    r.mine(regs, &[], &[])
        .await
        .expect("FIXTURE: registrations apply below H");
    if wd {
        r.to(H_AWD - 1).await;
        mine_withdrawal(&mut r, &kp(0x44)).await;
    }
    r
}

pub fn a_count(ps: &ProducerSet) -> u64 {
    ps.get_by_pubkey(kp(0x44).public_key())
        .map(|i| u64::from(i.bond_count))
        .unwrap_or(0)
}

/// Print live / rebuilt / disk ProducerSet + state root at the current tip `h`.
pub async fn report_paths(r: &R, h: u64) {
    let cs = r.node.chain_state.read().await.clone();
    let utxo = r.node.utxo_set.read().await;
    let live = r.node.producer_set.read().await.clone();
    let mut rebuilt = ProducerSet::new();
    r.node
        .rebuild_producer_set_from_blocks(&mut rebuilt, h)
        .expect("FIXTURE: rebuild");
    let disk = r.node.state_db.load_producer_set();
    for (name, ps) in [("live", &live), ("rebuilt", &rebuilt), ("disk", &disk)] {
        println!(
            "{TAG}{name}_a_{h}={} {name}_ps_{h}={} {name}_root_{h}={:.16}",
            a_count(ps),
            short(&ps.serialize_canonical()),
            root_of(&r.node, &cs, &utxo, ps)
        );
    }
}

pub struct Armed {
    pub r: R,
    pub newcomer: KeyPair,
    pub signers: Vec<(PublicKey, BlsKeyPair)>,
}

/// Seeded-producer world with BLS keys; the newcomer registers 3000 / 1 at h=9.
pub async fn armed_world() -> Armed {
    let mut r = new_rig(true).await;
    r.node.inc_i_178_attestation_bls_activation_height = AH;
    let keys = r.keys.clone();
    let mut signers = vec![
        (*keys.honest.public_key(), bls(0x51)),
        (*keys.accused.public_key(), bls(0x52)),
        (*keys.delegator.public_key(), bls(0x53)),
    ];
    {
        let mut ps = r.node.producer_set.write().await;
        for (pk, b) in &signers {
            ps.get_by_pubkey_mut(pk)
                .expect("FIXTURE: member")
                .bls_pubkey = b.public_key().as_bytes().to_vec();
        }
        r.node
            .state_db
            .write_producer_set(&ps)
            .expect("FIXTURE: persist set");
    }
    for start in r.node.state_db.epoch_table_starts() {
        let mut t = r
            .node
            .state_db
            .get_epoch_table(start)
            .expect("FIXTURE: table");
        let mut set = t.producer_set().expect("FIXTURE: table set");
        for (pk, b) in &signers {
            if let Some(p) = set.get_by_pubkey_mut(pk) {
                p.bls_pubkey = b.public_key().as_bytes().to_vec();
            }
        }
        t.producers = bincode::serialize(&set).expect("FIXTURE: set bytes");
        r.node.state_db.put_epoch_table(&t);
    }
    let newcomer = kp(0x44);
    let nbls = bls(0x45);
    let unit = r.unit();
    seed_coin(&r.node, newcomer.public_key(), N_TAG, unit + FEE).await;
    r.to(H_REG - 1).await;
    let tx = reg_tx(unit, &newcomer, &nbls, N_TAG, DECLARED, 1);
    r.mine(vec![tx], &[], &[])
        .await
        .expect("FIXTURE: registration applies below H");
    r.to(AH - 1).await;
    signers.push((*newcomer.public_key(), nbls));
    Armed {
        r,
        newcomer,
        signers,
    }
}

/// Bitfield + aggregate of every signer in the attestation universe of `h`.
pub async fn full_presence(a: &Armed, h: u64, parent: &Hash) -> (Vec<u8>, Vec<u8>) {
    let active: Vec<PublicKey> = (a.r.node.producer_set.read().await)
        .active_producers_at_height(h)
        .iter()
        .map(|p| p.public_key)
        .collect();
    let uni = doli_core::attestation_universe(&a.r.node.epoch_state.producer_list, &active);
    let mut idx = Vec::new();
    let mut sigs = Vec::new();
    let msg = bls_attest_msg(parent);
    for (pk, b) in &a.signers {
        if let Some(i) = uni.iter().position(|u| u == pk) {
            idx.push(i);
            sigs.push(bls_sign(&msg, b.secret_key()).expect("BLS sign"));
        }
    }
    let agg = bls_aggregate(&sigs)
        .expect("BLS aggregate")
        .as_bytes()
        .to_vec();
    (
        doli_core::encode_attestation_bitfield_vec(&idx, uni.len()),
        agg,
    )
}

pub async fn print_split(a: &Armed, epoch: u64) {
    let outs =
        a.r.node
            .calculate_epoch_rewards(epoch)
            .await
            .expect("calculate_epoch_rewards");
    let keys = a.r.keys.clone();
    let named = [
        ("honest", *keys.honest.public_key()),
        ("accused", *keys.accused.public_key()),
        ("delegator", *keys.delegator.public_key()),
        ("newcomer", *a.newcomer.public_key()),
    ];
    let total: u64 = outs.iter().map(|(v, _)| v).sum();
    let mut line = format!(
        "{TAG}e{epoch}_total={total} e{epoch}_outputs={}",
        outs.len()
    );
    for (n, pk) in named {
        let v: u64 = outs
            .iter()
            .filter(|(_, h)| *h == addr(&pk))
            .map(|(v, _)| *v)
            .sum();
        line.push_str(&format!(" e{epoch}_{n}={v}"));
    }
    println!("{line}");
}

pub async fn live_weights(r: &R, pk: &PublicKey, h: u64) -> (u64, u64) {
    let audit = r
        .node
        .config
        .network
        .params()
        .security_audit_activation_height;
    let ps = r.node.producer_set.read().await;
    let mine = ps
        .get_by_pubkey(pk)
        .map(|p| p.selection_weight_at(h, audit))
        .unwrap_or(0);
    let total = ps
        .active_producers_at_height(h)
        .iter()
        .map(|p| p.selection_weight_at(h, audit))
        .sum();
    (mine, total)
}

pub fn short(bytes: &[u8]) -> String {
    format!("{:.16}", crypto::hash::hash(bytes))
}
