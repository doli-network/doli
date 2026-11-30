//! Bond-backing rule: snapshot install of an unbacked producer set, then restart.
//! World and process control come from `bond_backing_readers` (rig H=40, epoch 4).
//!
// OUTPUT CONTRACT: snapshot_install  fn Node::apply_snap_snapshot(&mut self, VerifiedSnapshot) -> Result<()>
//                  set_backing       fn ProducerSet::clamp_bond_counts_to_locked (armed at H)
//                  state_update      fn Node::apply_block(block, Light) + Node::new(config, ..) (reopen)
//   O1: Result of the install (refused or installed; either is allowed, the outcome is what counts)
//   O2: node B after restart: producer set canonical bytes, bond_count + selection weight of A, B, C, D
//   O3: node B state root over (chain state, UTXO set, producer set)
//   O4: node B tip height after restart (the restart restores the tip it held)
// PATHS: P1 full payload | P2 legacy payload (no epoch state) | P3 staged UTXO arm
//        | P4 backed set served (control: the rig itself reaches parity)
// MATRIX: O1..O4 x P1..P4 at h = H_END (right after restart), NEXT (first boundary after H), END = NEXT+10.
//   P1 -> bond_backing_install_restart_matches_rebuild_full
//   P2 -> bond_backing_install_restart_matches_rebuild_legacy
//   P3 -> bond_backing_install_restart_matches_rebuild_staged
//   P4 -> bond_backing_install_restart_backed_set_control
// INPUT PARTITIONS: served set credits A 3000 where 1 unit is locked (A_DECLARED vs 1) | served set
//   equals the history (A 1 vs 1). Install height 42 >= H 40.
// REFERENCE: node C = blank rig + same seed coins + every block 1..=END of the producing node X.

use crypto::{Hash, KeyPair, PublicKey};
use doli_core::Block;
use doli_node::node::Node;
use network::sync::StagedUtxoMarker;
use network::VerifiedSnapshot;
use storage::ProducerSet;

use super::bond_backing_readers::{
    blank_rig, build, in_child, run_child_in, A_DECLARED, FEE, H, H_END,
};
use super::inc_i_255_m2_common::{root_of, Rig};
use super::inc_i_255_m6_common::seed_coin;

const MOD: &str = "bond_backing_install_restart::";
const NEXT: u64 = 44;
const END: u64 = NEXT + 10;
const CHECK: [u64; 3] = [H_END, NEXT, END];
// A 1/1 after the clamp at H, B 1/1, C 4/4, D 1/1 (registrations of `build`).
const BACKED: [Option<u32>; 4] = [Some(1), Some(1), Some(4), Some(1)];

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

fn keys() -> [PublicKey; 4] {
    [0x44, 0x55, 0x66, 0x88].map(|s| *kp(s).public_key())
}

/// Same coins `build` seeds (tags 0xA1/0xB1/0xC1/0xD1), so blocks 1.. validate.
async fn seed(r: &Rig) {
    let unit = r.unit();
    for (s, tag, n) in [
        (0x44, 0xA1, 1),
        (0x55, 0xB1, 1),
        (0x66, 0xC1, 4),
        (0x88, 0xD1, 1),
    ] {
        seed_coin(&r.node, kp(s).public_key(), tag, unit * n + FEE).await;
    }
}

#[derive(Debug, PartialEq)]
struct View {
    height: u64,
    tip: Hash,
    counts: Vec<Option<u32>>,
    weights: Vec<u64>,
    ps: Hash,
    root: Hash,
}

async fn view(node: &Node) -> View {
    let cs = node.chain_state.read().await;
    let utxo = node.utxo_set.read().await;
    let ps = node.producer_set.read().await;
    let audit = node
        .config
        .network
        .params()
        .security_audit_activation_height;
    let k = keys();
    View {
        height: cs.best_height,
        tip: cs.best_hash,
        counts: k
            .iter()
            .map(|p| ps.get_by_pubkey(p).map(|i| i.bond_count))
            .collect(),
        weights: k
            .iter()
            .map(|p| {
                ps.get_by_pubkey(p)
                    .map(|i| i.selection_weight_at(cs.best_height, audit))
                    .unwrap_or(0)
            })
            .collect(),
        ps: crypto::hash::hash(&ps.serialize_canonical()),
        root: root_of(node, &cs, &utxo, &ps),
    }
}

fn block_at(x: &Rig, h: u64) -> Block {
    x.node
        .block_store
        .get_block_by_height(h)
        .expect("FIXTURE: block store read")
        .unwrap_or_else(|| panic!("FIXTURE: producer holds block {h}"))
}

/// X's own state at its tip; `forge`: the set credits A `A_DECLARED` where 1 unit is locked.
async fn served(x: &Rig, forge: bool, epoch_state: bool) -> VerifiedSnapshot {
    let node = &x.node;
    let cs = node.chain_state.read().await;
    let utxo = node.utxo_set.read().await;
    let ps = node.producer_set.read().await;
    let base = storage::StateSnapshot::create(&cs, &utxo, &ps).expect("create");
    let mut pset: ProducerSet = bincode::deserialize(&base.producer_set_bytes).expect("ps");
    let a = pset
        .get_by_pubkey_mut(kp(0x44).public_key())
        .expect("FIXTURE: A registered");
    assert_eq!(a.bond_count, 1, "FIXTURE: the history credits A 1 after H");
    if forge {
        a.bond_count = A_DECLARED;
    }
    let mut s = VerifiedSnapshot {
        block_hash: base.block_hash,
        block_height: base.block_height,
        chain_state: base.chain_state_bytes,
        utxo_set: base.utxo_set_bytes,
        utxo_staged: None,
        producer_set: bincode::serialize(&pset).expect("ps encode"),
        state_root: Hash::ZERO,
        block_header_bytes: None,
        epoch_bond_snapshot_bytes: None,
        epoch_accumulators_bytes: None,
        epoch_state_bytes: epoch_state.then(|| node.epoch_state.serialize()),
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

/// Drop the node and reopen its data dir through the restoring constructor.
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

fn metric(who: &str, v: &View) {
    println!(
        "BOND_BACKING_METRIC {who} h={} counts={:?} weights={:?} ps={:.16} root={:.16}",
        v.height, v.counts, v.weights, v.ps, v.root
    );
}

async fn scenario(mode: &str, forge: bool) {
    let mut x = build(false, false, H_END).await;
    let snap = served(&x.r, forge, mode != "legacy").await;
    x.to(END).await;

    let mut b = blank_rig().await;
    seed(&b).await;
    let snap = if mode == "staged" {
        to_staged(&b, snap)
    } else {
        snap
    };
    let res = b
        .node
        .apply_snap_snapshot(snap)
        .await
        .map_err(|e| format!("{e:#}"));
    println!("BOND_BACKING_METRIC install mode={mode} forge={forge} at_h={H_END} result={res:?}");
    if res.is_err() {
        for h in 1..=H_END {
            b.apply(block_at(&x.r, h))
                .await
                .unwrap_or_else(|e| panic!("B block sync after a refused install, h={h}: {e:#}"));
        }
    }
    let mut b = restart(b).await;

    let mut c = blank_rig().await;
    seed(&c).await;
    for h in 1..=H_END {
        c.apply(block_at(&x.r, h))
            .await
            .unwrap_or_else(|e| panic!("FIXTURE: C replays h={h}: {e:#}"));
    }

    let mut bad = Vec::new();
    for h in H_END..=END {
        if h > H_END {
            let blk = block_at(&x.r, h);
            c.apply(blk.clone())
                .await
                .unwrap_or_else(|e| panic!("FIXTURE: C replays h={h}: {e:#}"));
            if let Err(e) = b.apply(blk).await {
                bad.push(format!("B (restarted) fails to apply h={h}: {e:#}"));
                break;
            }
        }
        if !CHECK.contains(&h) {
            continue;
        }
        let (vb, vc) = (view(&b.node).await, view(&c.node).await);
        metric("B", &vb);
        metric("C", &vc);
        assert_eq!(vc.height, h, "FIXTURE: C at h={h}");
        assert_eq!(
            vc.counts, BACKED,
            "FIXTURE: C holds the backed counts at h={h}"
        );
        if vb.counts != BACKED {
            bad.push(format!(
                "h={h} B counts {:?} != backed {BACKED:?}",
                vb.counts
            ));
        }
        if vb.weights != vc.weights {
            bad.push(format!(
                "h={h} B weights {:?} != C {:?}",
                vb.weights, vc.weights
            ));
        }
        if vb != vc {
            bad.push(format!(
                "h={h} B (height {} ps {:.16} root {:.16}) != C (height {} ps {:.16} root {:.16})",
                vb.height, vb.ps, vb.root, vc.height, vc.ps, vc.root
            ));
        }
    }
    let vx = view(&x.r.node).await;
    assert_eq!(
        view(&c.node).await,
        vx,
        "FIXTURE: C rebuilt from X's blocks equals X at END"
    );
    const _: () = assert!(
        H < H_END && NEXT.is_multiple_of(4),
        "FIXTURE: NEXT is the first boundary after H"
    );
    assert!(
        bad.is_empty(),
        "after installing a served set (mode={mode}, A credited {} where 1 unit is locked) and a \
         restart, node B must hold the backed set and the root of a node rebuilt from blocks; \
         install={res:?}:\n{}",
        if forge { A_DECLARED } else { 1 },
        bad.join("\n")
    );
}

// H-4 (Must) — Decision: a failure means a node that installs an unbacked set (full payload) and restarts keeps unbacked weights or a root unlike a rebuilt node.
t!(
    bond_backing_install_restart_matches_rebuild_full,
    scenario("full", true).await
);
// H-4 (Must) — Decision: a failure means the legacy payload (no epoch state) install + restart keeps unbacked weights or diverges from a rebuilt node.
t!(
    bond_backing_install_restart_matches_rebuild_legacy,
    scenario("legacy", true).await
);
// H-4 (Must) — Decision: a failure means the staged UTXO install arm + restart keeps unbacked weights or diverges from a rebuilt node.
t!(
    bond_backing_install_restart_matches_rebuild_staged,
    scenario("staged", true).await
);
// H-4 (Must) — Decision: a failure means the rig itself cannot reach parity after install + restart, so a red on the unbacked arms proves nothing.
t!(
    bond_backing_install_restart_backed_set_control,
    scenario("full", false).await
);
