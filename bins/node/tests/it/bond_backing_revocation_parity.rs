// OUTPUT CONTRACT: fn Node::apply_block(block, Light) [state_update; the correction at the
//   deferred flush calls ProducerSet::clamp_bond_counts_to_locked in set_backing, which
//   revokes every delegation received by a record at 0 bonds],
//   fn Node::rebuild_producer_set_from_blocks, fn Node::apply_snap_snapshot.
//   O1: state root per height 1..=END on each node.
//   O2: ProducerSet canonical bytes at END (live vs rebuilt).
//   O3: apply_snap_snapshot Result for a snapshot taken at H, H+10, NEXT.
//   O4: A record at H and END: own bonds, received delegations.
//   PATHS: P1 second live node applying the same blocks, P2 rebuild from blocks,
//          P3 snapshot install (full | legacy no epoch state | staged UTXO) then blocks,
//          P4 replay of the same blocks by a binary without the correction (reader).
//   INPUT PARTITIONS: A holds 0 own bonds from H and 1 bond received from C (revoked at H).
//   MATRIX: O1 x P1, O4 -> bond_backing_revocation_second_live_node_same_roots
//           O1,O2 x P2 -> bond_backing_revocation_rebuild_same_set_and_root
//           O1,O3 x P3 -> bond_backing_revocation_snapshot_install_then_blocks_same_root
//           O1 x P4 (control on this binary) -> bond_backing_revocation_reader_same_roots
//
// Rig: `bond_backing_paths_rig` (devnet, 360-block epoch, H = 720, NEXT = 1080). A 3000/1,
// B 1/1, C 4/4 register at h=9; C delegates 1 bond to A at h=100; A withdraws its one bond
// at h=600 (flushed at H, corrected to 0 at H, C's delegation revoked). Armed in a child
// process through DOLI_BOND_BACKING_ACTIVATION_HEIGHT.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crypto::{Hash, KeyPair, PublicKey};
use doli_core::transaction::{DelegateBondData, Transaction};
use doli_core::Block;

use crate::bond_backing_paths_rig::*;
use crate::inc_i_255_m2_common::root_of;
use crate::inc_i_255_m6_common::seed_coin;

const MOD: &str = "bond_backing_revocation_parity::";
const CHILD: &str = "BOND_BACKING_REVOCATION_CHILD";
const GATE_ENV: &str = "DOLI_BOND_BACKING_ACTIVATION_HEIGHT";
const EPOCH_ENV: &str = "DOLI_BLOCKS_PER_REWARD_EPOCH";
const GENESIS_ENV: &str = "DOLI_GENESIS_BLOCKS";
const FILE_ENV: &str = "BBRP_FILE";
const RTAG: &str = "BBRP ";
const H_DELEG: u64 = 100;

fn files() -> (String, String) {
    let p = std::env::var(FILE_ENV).expect("file env");
    (p.clone(), format!("{p}.roots"))
}

async fn root_now(r: &R) -> Hash {
    let cs = r.node.chain_state.read().await;
    let utxo = r.node.utxo_set.read().await;
    let ps = r.node.producer_set.read().await;
    root_of(&r.node, &cs, &utxo, &ps)
}

/// Same start as `world_p` before its first block: empty set + the three seed coins.
async fn fresh() -> R {
    let mut r = new_rig(false).await;
    r.node.inc_i_178_attestation_bls_activation_height = AH;
    let unit = r.unit();
    seed_coin(&r.node, kp(0x44).public_key(), A_TAG, unit + FEE).await;
    seed_coin(&r.node, kp(0x55).public_key(), B_TAG, unit + FEE).await;
    seed_coin(&r.node, kp(0x66).public_key(), C_TAG, unit * 4 + FEE).await;
    r
}

/// Helper child: applies the writer's blocks on a fresh node and prints every root that
/// differs from the writer's (no assertion: the orchestrator or the operator decides).
#[tokio::test]
#[ignore = "worker: run by bond_backing_revocation_* tests in a child process"]
async fn bond_backing_revocation_reader() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let (bf, rf) = files();
    let blocks: Vec<Block> = bincode::deserialize(&std::fs::read(bf).expect("read")).expect("dec");
    let want: Vec<[u8; 32]> = bincode::deserialize(&std::fs::read(rf).expect("read")).expect("dec");
    let mut y = fresh().await;
    let (mut differ, mut refused, mut got) = (Vec::new(), None, Vec::new());
    for (i, b) in blocks.into_iter().enumerate() {
        let h = i as u64 + 1;
        if let Err(e) = y.apply(b).await {
            refused = Some(format!("{h}:{}", e.replace(' ', "_")));
            break;
        }
        let root = root_now(&y).await;
        if root.as_bytes() != &want[i] {
            differ.push(h);
        }
        got.push(root);
    }
    let at = |h: u64| {
        got.get(h as usize - 1)
            .map(|r| format!("{r}"))
            .unwrap_or_else(|| "none".into())
    };
    let w = |h: u64| Hash::from_bytes(want[h as usize - 1]).to_string();
    let mut line = format!(
        "{RTAG}reader_gate_env={:?} reader_tip={} reader_first_differ={:?} reader_differ_count={} \
         reader_refused={refused:?}",
        std::env::var(GATE_ENV).ok(),
        y.best().await.0,
        differ.first(),
        differ.len()
    );
    for h in [H - 1, H, H + 10, NEXT, END] {
        line.push_str(&format!(
            " reader_root_{h}={} writer_root_{h}={}",
            at(h),
            w(h)
        ));
    }
    println!("{line}");
}
// FIX-TREE-ONLY-BEGIN

use doli_node::node::Node;
use network::sync::StagedUtxoMarker;
use network::VerifiedSnapshot;
use storage::ProducerSet;

fn spawn(worker: &str, file: &str) -> BTreeMap<String, String> {
    let mut cmd = std::process::Command::new(std::env::current_exe().expect("current exe"));
    let name = format!("{MOD}{worker}");
    cmd.args([
        name.as_str(),
        "--exact",
        "--include-ignored",
        "--test-threads=1",
        "--nocapture",
    ])
    .env(CHILD, "1")
    .env(GENESIS_ENV, "0")
    .env(EPOCH_ENV, EPOCH.to_string())
    .env(GATE_ENV, H.to_string())
    .env(FILE_ENV, file);
    let out = cmd.output().expect("spawn worker");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "FIXTURE: worker {worker} failed:\n{}\n{}",
        stdout.lines().rev().take(40).collect::<Vec<_>>().join("\n"),
        String::from_utf8_lossy(&out.stderr)
            .lines()
            .rev()
            .take(20)
            .collect::<Vec<_>>()
            .join("\n")
    );
    let mut m = BTreeMap::new();
    for l in stdout.lines() {
        if let Some(i) = l.find(RTAG) {
            println!("{}", &l[i..]);
            for kv in l[i + RTAG.len()..].split_whitespace() {
                if let Some((k, v)) = kv.split_once('=') {
                    m.insert(k.to_string(), v.to_string());
                }
            }
        }
    }
    m
}

/// One writer run per process (shared by the tests), then the reader on this binary.
fn metrics() -> &'static BTreeMap<String, String> {
    static RUN: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    RUN.get_or_init(|| {
        let file = std::env::var(FILE_ENV).unwrap_or_else(|_| {
            let dir = std::env::temp_dir().join(format!("bbrp-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("tmp dir");
            dir.join("blocks.bin").to_string_lossy().to_string()
        });
        let mut m = spawn("bond_backing_revocation_writer", &file);
        m.extend(spawn("bond_backing_revocation_reader", &file));
        m
    })
}

fn get(k: &str) -> String {
    metrics()
        .get(k)
        .cloned()
        .unwrap_or_else(|| panic!("FIXTURE: metric {k} missing"))
}

fn delegation(from: &KeyPair, to: PublicKey, n: u32) -> Transaction {
    let mut data = DelegateBondData::new(*from.public_key(), to, n);
    data.signature = crypto::signature::sign_hash(&data.signing_message(), from.private_key());
    Transaction::new_delegate_bond(data)
}

fn a_state(ps: &ProducerSet) -> String {
    let a = ps.get_by_pubkey(kp(0x44).public_key()).expect("FIXTURE: A");
    let c = ps.get_by_pubkey(kp(0x66).public_key()).expect("FIXTURE: C");
    let recv: u64 = a.received_delegations.iter().map(|(_, n)| *n as u64).sum();
    format!("{}/{recv}/c_delegated={}", a.bond_count, c.delegated_bonds)
}

/// Snapshot of the node's own state at its tip; `epoch_state`: false = legacy payload.
async fn served(node: &Node, epoch_state: bool) -> VerifiedSnapshot {
    let cs = node.chain_state.read().await;
    let utxo = node.utxo_set.read().await;
    let ps = node.producer_set.read().await;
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

fn to_staged(node: &Node, mut s: VerifiedSnapshot) -> VerifiedSnapshot {
    let set = storage::UtxoSet::deserialize_canonical(&s.utxo_set).expect("image decodes");
    let digest = set.canonical_digest().expect("digest");
    let count = set.utxo_count();
    let sink = doli_node::node::StateDbChunkSink::new(node.state_db.clone());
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

#[tokio::test]
#[ignore = "worker: run by bond_backing_revocation_* tests in a child process"]
async fn bond_backing_revocation_writer() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut r = world_p(false).await;
    r.node.inc_i_178_attestation_bls_activation_height = AH;
    let mut a = Armed {
        r,
        newcomer: kp(0x44),
        signers: vec![
            (*kp(0x44).public_key(), bls(0x45)),
            (*kp(0x55).public_key(), bls(0x56)),
            (*kp(0x66).public_key(), bls(0x67)),
        ],
    };
    let newcomer = a.newcomer.clone();
    let mut post: Vec<Hash> = Vec::new();
    let mut snaps: Vec<(u64, VerifiedSnapshot)> = Vec::new();
    let mut line = String::from(RTAG);
    while a.r.best().await.0 < END {
        let (h, _, prev) = a.r.best().await;
        if h + 1 == H_AWD {
            mine_withdrawal(&mut a.r, &newcomer).await;
        } else {
            let txs = if h + 1 == H_DELEG {
                vec![delegation(&kp(0x66), *newcomer.public_key(), 1)]
            } else {
                Vec::new()
            };
            let (bf, agg) = if h + 1 >= AH {
                full_presence(&a, h + 1, &prev).await
            } else {
                (Vec::new(), Vec::new())
            };
            a.r.mine(txs, &bf, &agg)
                .await
                .unwrap_or_else(|e| panic!("FIXTURE: h={}: {e}", h + 1));
        }
        let h = h + 1;
        if h >= H {
            post.push(root_now(&a.r).await);
        }
        if [H - 1, H, END].contains(&h) {
            let ps = a.r.node.producer_set.read().await;
            line.push_str(&format!(" a_state_{h}={}", a_state(&ps)));
        }
        if [H, H + 10, NEXT].contains(&h) {
            snaps.push((h, served(&a.r.node, true).await));
        }
    }
    let mut roots: Vec<Hash> =
        a.r.rt
            .chunks(32)
            .map(|c| Hash::from_bytes(c.try_into().expect("32")))
            .collect();
    assert_eq!(roots.len() as u64, H - 1, "FIXTURE: roots below H");
    roots.extend(post);
    let (bf, rf) = files();
    std::fs::write(&bf, bincode::serialize(&a.r.blocks).expect("enc")).expect("write");
    let raw: Vec<[u8; 32]> = roots.iter().map(|h| *h.as_bytes()).collect();
    std::fs::write(&rf, bincode::serialize(&raw).expect("enc")).expect("write");
    let at = |h: u64| roots[h as usize - 1];
    for h in [H - 1, H, H + 10, NEXT, END] {
        line.push_str(&format!(" live_root_{h}={}", at(h)));
    }

    // P1: second live node.
    let mut y = fresh().await;
    let mut differ = Vec::new();
    for (i, b) in a.r.blocks.iter().enumerate() {
        y.apply(b.clone())
            .await
            .unwrap_or_else(|e| panic!("second node refused block {}: {e}", i + 1));
        if root_now(&y).await != roots[i] {
            differ.push(i as u64 + 1);
        }
    }
    line.push_str(&format!(
        " second_differ_count={} second_first_differ={:?} second_root_{END}={} second_a_state_{END}={}",
        differ.len(),
        differ.first(),
        root_now(&y).await,
        a_state(&*y.node.producer_set.read().await)
    ));

    // P2: rebuild from blocks on both nodes.
    for (who, n) in [("live", &a.r), ("second", &y)] {
        let mut rebuilt = ProducerSet::new();
        n.node
            .rebuild_producer_set_from_blocks(&mut rebuilt, END)
            .expect("rebuild");
        let own = n.node.producer_set.read().await.clone();
        let rroot = {
            let cs = n.node.chain_state.read().await;
            let utxo = n.node.utxo_set.read().await;
            root_of(&n.node, &cs, &utxo, &rebuilt)
        };
        line.push_str(&format!(
            " rebuild_{who}_same_set={} rebuild_{who}_root={rroot} rebuild_{who}_set={}",
            rebuilt.serialize_canonical() == own.serialize_canonical(),
            short(&rebuilt.serialize_canonical())
        ));
    }
    line.push_str(&format!(
        " live_set={}",
        short(&a.r.node.producer_set.read().await.serialize_canonical())
    ));

    // P3: install each snapshot on each arm, then follow the blocks to END.
    for (sh, s) in snaps {
        for arm in ["full", "legacy", "staged"] {
            let mut z = fresh().await;
            let s = match arm {
                "full" => s.clone(),
                "legacy" => VerifiedSnapshot {
                    epoch_state_bytes: None,
                    ..s.clone()
                },
                _ => to_staged(&z.node, s.clone()),
            };
            let res = z
                .node
                .apply_snap_snapshot(s)
                .await
                .map_err(|e| format!("{e:#}"));
            let mut follow = "ok".to_string();
            if res.is_ok() {
                for b in &a.r.blocks[sh as usize..] {
                    if let Err(e) = z.apply(b.clone()).await {
                        follow = format!("refused_{}:{}", b.header.slot, e.replace(' ', "_"));
                        break;
                    }
                }
            }
            line.push_str(&format!(
                " install_{arm}_{sh}_result={} install_{arm}_{sh}_follow={follow} \
                 install_{arm}_{sh}_tip={} install_{arm}_{sh}_root={} install_{arm}_{sh}_a_state={}",
                match &res {
                    Ok(_) => "ok".to_string(),
                    Err(e) => e.replace(' ', "_"),
                },
                z.best().await.0,
                root_now(&z).await,
                a_state(&*z.node.producer_set.read().await)
            ));
        }
    }
    println!("{line}");
}

// H-2 (Must) — Decision: a failure means a second node applying the same blocks reaches a
// different state root at some height (H, the first boundary after H, H+10 included), or
// the 0-bond delegatee keeps a received delegation after H.
#[test]
fn bond_backing_revocation_second_live_node_same_roots() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    assert_eq!(
        get(&format!("a_state_{}", H - 1)),
        "3000/1/c_delegated=1",
        "FIXTURE: A credited 3000 declared + 1 received below H"
    );
    assert_eq!(
        get(&format!("a_state_{H}")),
        "0/0/c_delegated=0",
        "A at 0 bonds, delegation revoked at H"
    );
    assert_eq!(
        get(&format!("a_state_{END}")),
        "0/0/c_delegated=0",
        "revocation holds to END"
    );
    assert_eq!(
        get("second_differ_count"),
        "0",
        "second node differs at {}",
        get("second_first_differ")
    );
    assert_eq!(
        get(&format!("second_root_{END}")),
        get(&format!("live_root_{END}"))
    );
    assert_eq!(
        get(&format!("second_a_state_{END}")),
        get(&format!("a_state_{END}"))
    );
}

// H-2 (Must) — Decision: a failure means a node that rebuilds its ProducerSet from blocks
// holds different bytes or a different root than the live node after the revocation.
#[test]
fn bond_backing_revocation_rebuild_same_set_and_root() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    for who in ["live", "second"] {
        assert_eq!(
            get(&format!("rebuild_{who}_same_set")),
            "true",
            "{who} rebuilt set differs"
        );
        assert_eq!(
            get(&format!("rebuild_{who}_root")),
            get(&format!("live_root_{END}")),
            "{who} rebuilt root"
        );
    }
}

// H-2 (Must) — Decision: a failure means a snapshot taken at or after H from this binary is
// refused by the install check, or a node that installs it and follows the blocks reaches
// a root different from the live node, on any install arm.
#[test]
fn bond_backing_revocation_snapshot_install_then_blocks_same_root() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    let mut bad = Vec::new();
    for sh in [H, H + 10, NEXT] {
        for arm in ["full", "legacy", "staged"] {
            let k = |f: &str| get(&format!("install_{arm}_{sh}_{f}"));
            if k("result") != "ok" || k("follow") != "ok" || k("tip") != END.to_string() {
                bad.push(format!(
                    "{arm}@{sh}: result={} follow={} tip={}",
                    k("result"),
                    k("follow"),
                    k("tip")
                ));
            }
            if k("root") != get(&format!("live_root_{END}")) {
                bad.push(format!(
                    "{arm}@{sh}: root {} != live {}",
                    k("root"),
                    get(&format!("live_root_{END}"))
                ));
            }
        }
    }
    assert!(bad.is_empty(), "install parity:\n{}", bad.join("\n"));
}

// H-2 (Must) — Decision: a failure means the reader used for the old-binary replay does
// not reproduce the writer's roots on this binary, so an old-binary diff would prove nothing.
#[test]
fn bond_backing_revocation_reader_same_roots() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    assert_eq!(get("reader_refused"), "None");
    assert_eq!(
        get("reader_differ_count"),
        "0",
        "first differ {}",
        get("reader_first_differ")
    );
    assert_eq!(get("reader_tip"), END.to_string());
}
