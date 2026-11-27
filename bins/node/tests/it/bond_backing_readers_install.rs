//! Bond-backing rule: snapshot install after the gate (full, legacy, staged).
//! World and process control come from `bond_backing_readers`.
//!
// OUTPUT CONTRACT: fn Node::apply_snap_snapshot(&mut self, VerifiedSnapshot) -> Result<()>  (snapshot install,
//   armed with set_core clamp_bond_counts_to_locked at H)
//   O1: the VerifiedSnapshot (consumed)
//   O2: node.producer_set, node.chain_state, node.utxo_set
//   O3: Result (refused or installed)
//   O4: state_db producer set (load_producer_set)
// PATHS: P1 full payload (epoch state) | P2 legacy payload (no epoch state) | P3 staged UTXO arm
//        | P4 backed set (control)
// MATRIX:
//   P1 x O3/O2/O4 -> bond_backing_install_refuses_unbacked_set_full
//   P2 x O3/O2/O4 -> bond_backing_install_refuses_unbacked_set_legacy
//   P3 x O3/O2/O4 -> bond_backing_install_refuses_unbacked_set_staged
//   P4 x O3/O2/O4 -> bond_backing_install_accepts_backed_set
// INPUT PARTITIONS: credited > locked (3000 vs 1) | credited == locked (1 vs 1); install height 42 >= H 40.

use crypto::{Hash, KeyPair, PublicKey};
use doli_core::transaction::Output;
use network::sync::StagedUtxoMarker;
use network::VerifiedSnapshot;
use storage::{Outpoint, ProducerSet};

use super::bond_backing_readers::{blank_rig, build, in_child, run_child_in, A_DECLARED, H_END};
use super::inc_i_255_m2_common::{addr, Rig};

const MOD: &str = "bond_backing_readers_install::";

macro_rules! t {
    ($name:ident, $armed:expr, $body:expr) => {
        #[tokio::test]
        async fn $name() {
            if !in_child() {
                run_child_in(MOD, stringify!($name), $armed, &[]);
                return;
            }
            $body;
        }
    };
}

fn ghost() -> PublicKey {
    *KeyPair::from_seed([0x99; 32]).public_key()
}

fn snap_root(r: &Rig, s: &VerifiedSnapshot) -> Hash {
    let ah = r
        .node
        .config
        .network
        .params()
        .inc_i_181_pending_root_activation_height;
    storage::compute_state_root_from_bytes_gated(&s.chain_state, &s.utxo_set, &s.producer_set, ah)
        .expect("root over the wire bytes")
}

/// The node's own state at its tip plus one Bond output of 1 unit for `ghost()`.
/// `forge`: the ProducerSet credits `ghost()` 3000 bonds. Root over the served bytes.
async fn snapshot_of(r: &Rig, forge: bool, epoch_state: bool) -> VerifiedSnapshot {
    let node = &r.node;
    let cs = node.chain_state.read().await;
    let utxo = node.utxo_set.read().await;
    let ps = node.producer_set.read().await;
    let base = storage::StateSnapshot::create(&cs, &utxo, &ps).expect("create");
    let mut set = storage::UtxoSet::deserialize_canonical(&base.utxo_set_bytes).expect("decode");
    set.insert(
        Outpoint::new(Hash::from_bytes([0xED; 32]), 0),
        storage::UtxoEntry {
            output: Output::bond(r.unit(), addr(&ghost()), u64::MAX, 0),
            height: 1,
            is_coinbase: false,
            is_epoch_reward: false,
        },
    )
    .expect("ghost bond");
    let mut pset: ProducerSet = bincode::deserialize(&base.producer_set_bytes).expect("ps");
    if forge {
        pset.register_genesis_producer(ghost(), A_DECLARED, r.unit())
            .expect("forged record");
    } else {
        pset.register_genesis_producer(ghost(), 1, r.unit())
            .expect("backed record");
    }
    let mut s = VerifiedSnapshot {
        block_hash: base.block_hash,
        block_height: base.block_height,
        chain_state: base.chain_state_bytes,
        utxo_set: set.serialize_canonical(),
        utxo_staged: None,
        producer_set: bincode::serialize(&pset).expect("ps encode"),
        state_root: Hash::ZERO,
        block_header_bytes: None,
        epoch_bond_snapshot_bytes: None,
        epoch_accumulators_bytes: None,
        epoch_state_bytes: epoch_state.then(|| node.epoch_state.serialize()),
    };
    s.state_root = snap_root(r, &s);
    s
}

fn to_staged(r: &Rig, mut s: VerifiedSnapshot) -> VerifiedSnapshot {
    let set = storage::UtxoSet::deserialize_canonical(&s.utxo_set).expect("image decodes");
    let digest = set.canonical_digest().expect("digest");
    let count = set.utxo_count();
    let sink = doli_node::node::StateDbChunkSink::new(r.node.state_db.clone());
    network::sync::UtxoChunkSink::clear(&sink).expect("clear staging");
    for body in s.utxo_set[8..].chunks(1500) {
        network::sync::UtxoChunkSink::stage(&sink, body).expect("stage");
    }
    s.utxo_set = Vec::new();
    s.utxo_staged = Some(StagedUtxoMarker {
        utxo_hash: digest,
        utxo_count: count,
    });
    s
}

async fn install_case(forge: bool, mode: &str) -> (Result<(), String>, Option<u32>, Option<u32>) {
    let x = build(false, false, H_END).await;
    let s = snapshot_of(&x.r, forge, mode != "legacy").await;
    let mut y = blank_rig().await;
    let s = if mode == "staged" {
        to_staged(&y, s)
    } else {
        s
    };
    let res = y
        .node
        .apply_snap_snapshot(s)
        .await
        .map_err(|e| format!("{e:#}"));
    let mem = y
        .node
        .producer_set
        .read()
        .await
        .get_by_pubkey(&ghost())
        .map(|i| i.bond_count);
    let disk = y
        .node
        .state_db
        .load_producer_set()
        .get_by_pubkey(&ghost())
        .map(|i| i.bond_count);
    println!(
        "BOND_BACKING_METRIC install forge={forge} mode={mode} at_h={H_END} result={res:?} ghost_mem={mem:?} ghost_disk={disk:?}"
    );
    (res, mem, disk)
}

async fn assert_refused(mode: &str) {
    let (res, mem, disk) = install_case(true, mode).await;
    assert!(
        res.is_err() && mem.is_none_or(|c| c <= 1) && disk.is_none_or(|c| c <= 1),
        "after H an install whose set credits 3000 where 1 unit is locked is refused ({mode}): \
         result={res:?} ghost_mem={mem:?} ghost_disk={disk:?}"
    );
}

// H-4 (Could) — Decision: a failure means a node that installs a snapshot after H (full payload) adopts a producer set with unbacked bond_count.
t!(
    bond_backing_install_refuses_unbacked_set_full,
    true,
    assert_refused("full").await
);
// H-4 (Could) — Decision: a failure means the legacy payload (no epoch state) install after H adopts unbacked bond_count.
t!(
    bond_backing_install_refuses_unbacked_set_legacy,
    true,
    assert_refused("legacy").await
);
// H-4 (Could) — Decision: a failure means the staged UTXO install arm after H adopts unbacked bond_count.
t!(
    bond_backing_install_refuses_unbacked_set_staged,
    true,
    assert_refused("staged").await
);

// H-4 (Could) — Decision: a failure means the install check also refuses a correctly backed set (a fix that over-refuses).
t!(bond_backing_install_accepts_backed_set, true, {
    let (res, mem, disk) = install_case(false, "full").await;
    assert!(
        res.is_ok() && mem == Some(1) && disk == Some(1),
        "a backed set installs: result={res:?} mem={mem:?} disk={disk:?}"
    );
});
