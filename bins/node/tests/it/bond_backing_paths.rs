// OUTPUT CONTRACT: fn Node::apply_block(block, Light) [apply_block/state_update
//   track_finality_and_apply_deferred -> ProducerSet::clamp_bond_counts_to_locked
//   (set_core)], fn Node::rebuild_producer_set_from_blocks(&mut set, h) [rewards],
//   fn Node::execute_reorg(reorg, block), fn StateDb::load_producer_set(),
//   fn Node::calculate_epoch_rewards(epoch) [rewards], fn Node::on_new_attestation.
//   O1: ProducerSet (canonical bytes + a record's bond_count) after each path at h.
//   O2: state root over (chain state, UTXO set, that ProducerSet) at h.
//   O3: weight readers of the epoch after the gate: epoch table bonds (fork-choice
//       support), scheduler weight, finality numerator/denominator and
//       sync_manager.last_finalized_height(), calculate_epoch_rewards split.
//   PATHS: P1 live apply (boundary with / without queued work), P2 rebuild loop,
//          P3 reorg undo arm (execute_reorg + re-apply), P4 reload from disk,
//          P5 rule unarmed (u64::MAX).
//   MATRIX: O1 x {P1,P2,P3,P4} at H, H+1, H+10, next boundary, next+10;
//           O2 x {P1,P2,P3,P4} same heights; O1/O2 x P5 at every h < H (control);
//           O3 x P1 in the first epoch after H (corrected weight) and the last
//           epoch before H (reward split equals the unarmed run).
//   INPUT PARTITIONS: record credited 3000 / locked 1 with no queued work at the
//           boundary; same record with one queued unbond flushed at the boundary;
//           correctly backed records 1/1 and 4/4 (never changed).
//
// Rig: devnet, 360-block reward epoch, rule armed at H = 720 (a boundary) through
// DOLI_BOND_BACKING_ACTIVATION_HEIGHT in a child process (params live in a
// per-process OnceLock). Each public test spawns ignored worker tests, reads their
// `BBP key=value` lines and asserts on them.

use std::collections::BTreeMap;

use crypto::Hash;
use doli_core::Attestation;
use doli_core::Block;
use network::sync::ReorgResult;
use network::PeerId;

use crate::bond_backing_paths_rig::*;
use crate::inc_i_255_m2_common::root_of;

const MOD: &str = "bond_backing_paths::";
const CHILD: &str = "BOND_BACKING_PATHS_CHILD";
const GATE_ENV: &str = "DOLI_BOND_BACKING_ACTIVATION_HEIGHT";
const EPOCH_ENV: &str = "DOLI_BLOCKS_PER_REWARD_EPOCH";
const GENESIS_ENV: &str = "DOLI_GENESIS_BLOCKS";
const AH_178_ENV: &str = "DOLI_INC_I_178_ATTESTATION_BLS_ACTIVATION_HEIGHT";
const WD_ENV: &str = "BBP_UNBOND";

// ------------------------------------------------------------ child runner

fn armed() -> Vec<(&'static str, String)> {
    let mut e = unarmed();
    e.push((GATE_ENV, H.to_string()));
    e
}

fn unarmed() -> Vec<(&'static str, String)> {
    vec![(GENESIS_ENV, "0".into()), (EPOCH_ENV, EPOCH.to_string())]
}

fn with(
    mut e: Vec<(&'static str, String)>,
    k: &'static str,
    v: &str,
) -> Vec<(&'static str, String)> {
    e.push((k, v.to_string()));
    e
}

fn in_worker() -> bool {
    std::env::var_os(CHILD).is_some()
}

/// Run one ignored worker alone with `env`; return its `BBP` metrics.
fn run(worker: &str, env: &[(&'static str, String)]) -> BTreeMap<String, String> {
    let mut cmd = std::process::Command::new(std::env::current_exe().expect("current exe"));
    let name = format!("{MOD}{worker}");
    cmd.args([
        name.as_str(),
        "--exact",
        "--include-ignored",
        "--test-threads=1",
        "--nocapture",
    ])
    .env(CHILD, "1");
    for k in [GATE_ENV, EPOCH_ENV, GENESIS_ENV, AH_178_ENV, WD_ENV] {
        cmd.env_remove(k);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn worker");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "FIXTURE: worker {worker} failed:\n{}\n{}",
        stdout.lines().rev().take(40).collect::<Vec<_>>().join("\n"),
        stderr.lines().rev().take(20).collect::<Vec<_>>().join("\n")
    );
    let mut m = BTreeMap::new();
    for l in stdout.lines() {
        if let Some(i) = l.find(TAG) {
            for kv in l[i + TAG.len()..].split_whitespace() {
                if let Some((k, v)) = kv.split_once('=') {
                    m.insert(k.to_string(), v.to_string());
                }
            }
            println!("{}", &l[i..]);
        }
    }
    m
}

fn get(m: &BTreeMap<String, String>, k: &str) -> String {
    m.get(k)
        .cloned()
        .unwrap_or_else(|| panic!("FIXTURE: metric {k} missing"))
}

fn num(m: &BTreeMap<String, String>, k: &str) -> u64 {
    get(m, k)
        .parse()
        .unwrap_or_else(|_| panic!("FIXTURE: metric {k} not a number"))
}

// ------------------------------------------------------------ workers

#[tokio::test]
#[ignore = "worker: run by bond_backing_* tests in a child process"]
async fn bond_backing_worker_paths() {
    if !in_worker() {
        return;
    }
    let wd = std::env::var(WD_ENV).is_ok_and(|v| v == "1");
    let mut r = world_p(wd).await;
    while r.best().await.0 < END {
        r.step().await;
        let h = r.best().await.0;
        if CHECK.contains(&h) {
            report_paths(&r, h).await;
        }
    }
    println!("{TAG}block1={:.16}", r.blocks[0].hash());
    println!(
        "{TAG}below_h_state_digest={} below_h_root_digest={} below_h_heights={}",
        short(&r.st),
        short(&r.rt),
        r.rt.len() / 32
    );
}

#[tokio::test]
#[ignore = "worker: run by bond_backing_* tests in a child process"]
async fn bond_backing_worker_reorg() {
    if !in_worker() {
        return;
    }
    let (low, top) = (H - 3, H + 5);
    let mut r = world_p(false).await;
    r.to(top).await;
    let live_low = r.node.producer_set.read().await.serialize_canonical();
    let at = |h: u64| r.blocks[h as usize - 1].clone();
    let rollback: Vec<Hash> = ((low + 1)..=top).map(|h| at(h).hash()).collect();
    let reorg = ReorgResult {
        rollback,
        common_ancestor: at(low).hash(),
        new_blocks: Vec::new(),
        weight_delta: 1,
    };
    let tip = at(top);
    let replay: Vec<Block> = ((low + 1)..=top).map(at).collect();
    let res = r
        .node
        .execute_reorg(reorg, tip)
        .await
        .map_err(|e| format!("{e:#}"));
    let h_after = r.best().await.0;
    assert!(
        res.is_ok() && h_after == low,
        "FIXTURE: reorg back to {low}: {res:?} h={h_after}"
    );
    let _ = live_low;
    r.blocks.truncate(low as usize);
    for b in replay {
        r.apply(b)
            .await
            .unwrap_or_else(|e| panic!("FIXTURE: re-apply: {e}"));
        let h = r.best().await.0;
        if h == H || h == top {
            let cs = r.node.chain_state.read().await.clone();
            let utxo = r.node.utxo_set.read().await;
            let ps = r.node.producer_set.read().await.clone();
            println!(
                "{TAG}reorged_a_{h}={} reorged_ps_{h}={} reorged_root_{h}={:.16}",
                a_count(&ps),
                short(&ps.serialize_canonical()),
                root_of(&r.node, &cs, &utxo, &ps)
            );
            drop(utxo);
            report_paths(&r, h).await;
        }
    }
}

#[tokio::test]
#[ignore = "worker: run by bond_backing_* tests in a child process"]
async fn bond_backing_worker_rewards() {
    if !in_worker() {
        return;
    }
    let mut a = armed_world().await;
    let npk = *a.newcomer.public_key();
    for (stop, epoch) in [(H - 1, 1u64), (NEXT - 1, 2u64)] {
        while a.r.best().await.0 < stop {
            let (h, _, prev) = a.r.best().await;
            let (bf, agg) = full_presence(&a, h + 1, &prev).await;
            a.r.mine(Vec::new(), &bf, &agg)
                .await
                .unwrap_or_else(|e| panic!("FIXTURE: h={}: {e}", h + 1));
            if h + 1 == H + 5 {
                let table =
                    a.r.node
                        .state_db
                        .get_epoch_table(H)
                        .expect("FIXTURE: epoch table at H");
                let t_new = table
                    .bonds
                    .iter()
                    .find(|(k, _)| *k == npk)
                    .map(|(_, w)| *w)
                    .unwrap_or(0);
                let t_total: u64 = table.bonds.iter().map(|(_, w)| *w).sum();
                let sched = a.r.node.bond_weights_for_scheduling(vec![npk]).await[0].1;
                let snap_total: u64 = a.r.node.epoch_state.bond_snapshot.values().sum();
                println!("{TAG}table_newcomer={t_new} table_total={t_total} sched_newcomer={sched} snapshot_total={snap_total}");
            }
        }
        print_split(&a, epoch).await;
    }
}

#[tokio::test]
#[ignore = "worker: run by bond_backing_* tests in a child process"]
async fn bond_backing_worker_finality() {
    if !in_worker() {
        return;
    }
    let mut a = armed_world().await;
    a.r.node.producer_key = None;
    a.r.to(H + 5).await;
    let b = a.r.step().await;
    let target = a.r.best().await.0;
    let npk = *a.newcomer.public_key();
    let (w_new, total) = live_weights(&a.r, &npk, target).await;
    a.r.step().await;
    a.r.step().await;
    let nbls = a
        .signers
        .iter()
        .find(|(k, _)| *k == npk)
        .expect("newcomer BLS")
        .1
        .clone();
    let sk = a.newcomer.private_key();
    let att = Attestation::new_with_bls(b.hash(), b.header.slot, target, 1, sk, npk, &nbls)
        .expect("FIXTURE: dual signing");
    let _ =
        a.r.node
            .on_new_attestation(att.to_bytes(), PeerId::random())
            .await;
    let mid = a.r.node.sync_manager.read().await.last_finalized_height();
    a.r.step().await;
    let after =
        a.r.node
            .sync_manager
            .read()
            .await
            .last_finalized_height()
            .max(mid);
    let finalized = after.is_some_and(|h| h >= target);
    println!("{TAG}target={target} newcomer_weight={w_new} total_weight={total} finalized={finalized} last_final={after:?}");
}

// ------------------------------------------------------------ H-1: one corrected state on every path

fn assert_paths(m: &BTreeMap<String, String>, heights: &[u64], paths: &[&str], what: &str) {
    assert_paths_want(m, heights, paths, what, 1);
}

fn assert_paths_want(
    m: &BTreeMap<String, String>,
    heights: &[u64],
    paths: &[&str],
    what: &str,
    want: u64,
) {
    let mut bad = Vec::new();
    for &h in heights {
        for p in paths {
            let a = num(m, &format!("{p}_a_{h}"));
            if a != want {
                bad.push(format!("h={h} {p} bond_count={a} want {want}"));
            }
        }
        for field in ["ps", "root"] {
            let vals: Vec<String> = paths
                .iter()
                .map(|p| get(m, &format!("{p}_{field}_{h}")))
                .collect();
            if vals.iter().any(|v| *v != vals[0]) {
                bad.push(format!("h={h} {field} differs across {paths:?}: {vals:?}"));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{what}: one corrected state on every path; got {bad:#?}"
    );
}

// REQ-BB-H1 — Decision: a failure means the rebuild loop and live apply clamp at different boundaries, so a rebuilt node holds a different ProducerSet / state root after H.
#[tokio::test]
async fn bond_backing_rebuild_vs_live_parity_across_h() {
    if in_worker() {
        return;
    }
    let m = run("bond_backing_worker_paths", &armed());
    assert_eq!(
        num(&m, "live_a_719"),
        u64::from(DECLARED),
        "NON-VACUITY: credited 3000 below H"
    );
    assert_paths(
        &m,
        &[H, H + 1, H + 10, NEXT, END],
        &["live", "rebuilt"],
        "rebuild vs live",
    );
}

// REQ-BB-H1 — Decision: a failure means a boundary flush with queued work (an unbond) gives live and rebuild different bond_count and state roots.
#[tokio::test]
async fn bond_backing_unbond_rebuild_vs_live_parity() {
    if in_worker() {
        return;
    }
    let m = run("bond_backing_worker_paths", &with(armed(), WD_ENV, "1"));
    // A withdrew its only locked bond: backed = 0, so credited is lowered to 0.
    assert_paths_want(
        &m,
        &[H, H + 10, NEXT, END],
        &["live", "rebuilt"],
        "unbond: rebuild vs live",
        0,
    );
}

// REQ-BB-H1 — Decision: a failure means a restarted node (ProducerSet loaded from disk) does not hold the corrected set the rebuild path holds.
#[tokio::test]
async fn bond_backing_restart_reload_parity() {
    if in_worker() {
        return;
    }
    let m = run("bond_backing_worker_paths", &armed());
    assert_paths(
        &m,
        &[H, H + 10, NEXT, END],
        &["disk", "live", "rebuilt"],
        "reload from disk",
    );
}

// REQ-BB-H1 — Decision: a failure means the reorg undo arm re-applied across H gives a ProducerSet / root unlike the rebuild path or unclamped.
#[tokio::test]
async fn bond_backing_reorg_undo_parity_across_h() {
    if in_worker() {
        return;
    }
    let m = run("bond_backing_worker_reorg", &armed());
    assert_paths(
        &m,
        &[H, H + 5],
        &["reorged", "live", "rebuilt"],
        "reorg undo arm across H",
    );
}

// REQ-BB-H1 — Decision: a failure means the unarmed build (u64::MAX) differs from the armed one below H, i.e. the gate leaks below its height.
#[tokio::test]
async fn bond_backing_control_unarmed_equals_armed_below_h() {
    if in_worker() {
        return;
    }
    let a = run("bond_backing_worker_paths", &armed());
    let u = run("bond_backing_worker_paths", &unarmed());
    assert_eq!(
        get(&a, "block1"),
        get(&u, "block1"),
        "FIXTURE: identical blocks in both runs"
    );
    assert_eq!(
        get(&a, "below_h_state_digest"),
        get(&u, "below_h_state_digest"),
        "set+UTXO at every h < H"
    );
    assert_eq!(
        get(&a, "below_h_root_digest"),
        get(&u, "below_h_root_digest"),
        "state root at every h < H"
    );
    assert_eq!(
        get(&a, "live_root_719"),
        get(&u, "live_root_719"),
        "state root at H-1"
    );
}

// ------------------------------------------------------------ H-2: no unbacked weight from H

// REQ-BB-H2 — Decision: a failure means fork-choice support (epoch table of the first epoch after H) and the scheduler still read the credited 3000.
#[tokio::test]
async fn bond_backing_fork_choice_weight_first_epoch_after_h() {
    if in_worker() {
        return;
    }
    let m = run(
        "bond_backing_worker_rewards",
        &with(armed(), AH_178_ENV, &AH.to_string()),
    );
    // Locked: honest 2+1 received, accused 3-1+1, delegator 2-1, newcomer 1 => 3+3+1+1 = 8.
    let got = (
        num(&m, "table_newcomer"),
        num(&m, "table_total"),
        num(&m, "sched_newcomer"),
    );
    assert_eq!(
        got,
        (1, 8, 1),
        "epoch table at H (newcomer, total) and scheduler weight of newcomer"
    );
}

// REQ-BB-H2 — Decision: a failure means one key with 1 locked bond finalizes a block alone in the first epoch after H.
#[tokio::test]
async fn bond_backing_finality_first_epoch_after_h() {
    if in_worker() {
        return;
    }
    let m = run(
        "bond_backing_worker_finality",
        &with(armed(), AH_178_ENV, &AH.to_string()),
    );
    let got = (
        num(&m, "newcomer_weight"),
        num(&m, "total_weight"),
        get(&m, "finalized"),
    );
    let at = get(&m, "target");
    assert_eq!(
        got,
        (1, 8, "false".to_string()),
        "finality weight / total / verdict at h={at}"
    );
}

// REQ-BB-H2 — Decision: a failure means the reward of the first epoch after H still pays the 3000 credited weight.
#[tokio::test]
async fn bond_backing_reward_first_epoch_after_h_uses_locked_weight() {
    if in_worker() {
        return;
    }
    let m = run(
        "bond_backing_worker_rewards",
        &with(armed(), AH_178_ENV, &AH.to_string()),
    );
    let (total, new) = (num(&m, "e2_total"), num(&m, "e2_newcomer"));
    assert!(total > 0, "FIXTURE: epoch 2 pays");
    // Newcomer weight 1 of 8 => total / 8; dust bound = outputs count.
    let want = total / 8;
    let dust = num(&m, "e2_outputs");
    assert!(
        new.abs_diff(want) <= dust,
        "epoch 2 newcomer reward {new} want {want} (= {total} / 8, +-{dust} dust)"
    );
}

// REQ-BB-H2 — Decision: a failure means arming the rule changed the reward of the last epoch before H.
#[tokio::test]
async fn bond_backing_reward_last_epoch_before_h_unchanged() {
    if in_worker() {
        return;
    }
    let ah = AH.to_string();
    let a = run(
        "bond_backing_worker_rewards",
        &with(armed(), AH_178_ENV, &ah),
    );
    let u = run(
        "bond_backing_worker_rewards",
        &with(unarmed(), AH_178_ENV, &ah),
    );
    assert_eq!(num(&a, "e1_total"), num(&u, "e1_total"), "epoch 1 total");
    assert!(num(&a, "e1_total") > 0, "FIXTURE: epoch 1 pays");
    let dust = num(&a, "e1_outputs");
    for k in ["honest", "accused", "delegator", "newcomer"] {
        let (x, y) = (num(&a, &format!("e1_{k}")), num(&u, &format!("e1_{k}")));
        assert!(
            x.abs_diff(y) <= dust,
            "epoch 1 {k}: armed {x} unarmed {y} (dust bound {dust})"
        );
    }
}
