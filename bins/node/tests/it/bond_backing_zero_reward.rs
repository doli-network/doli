// OUTPUT CONTRACT: fn Node::calculate_epoch_rewards(epoch) [rewards; the same function
//   validate_block_economics calls in validation_checks], the epoch bond snapshot and
//   producer list built at the boundary [post_commit], the correction at the deferred
//   flush [state_update], the 0-bond delegatee revoke [set_backing].
//   O1: EpochReward outputs of the first epoch after H: amount to record A (0 own bonds
//       from H), to B, to C, the total.
//   O2: state root at the tip (NEXT - 1) on each path.
//   O3: EpochReward outputs of the last epoch before H + the per-block roots below H.
//   PATHS: P1 live apply, P2 producer set rebuilt from blocks
//          (rebuild_producer_set_from_blocks), P3 node reopened from its data dir,
//          P4 rule unarmed (u64::MAX) — control below H.
//   INPUT PARTITIONS: I1 A has 0 bonds and no received delegation (weight 0);
//          I2 A has 0 own bonds and 1 received bond from C (weight 1).
//   MATRIX: O1,O2 x {P1,P2,P3} x I1 -> bond_backing_zero_locked_record_paid_nothing_after_h
//           O1,O2 x {P1,P2,P3} x I2 -> bond_backing_zero_own_bond_delegatee_paid_nothing
//           O3 x {P1 armed, P4} x I2 -> bond_backing_zero_reward_below_h_matches_unarmed
//
// Rig: `bond_backing_paths_rig::world_p` (devnet, 360-block epoch, H = 720): A 3000/1,
// B 1/1, C 4/4 registered in blocks with BLS keys, so every record rebuilds from
// blocks. A withdraws its one bond below H (flushed at H, corrected to 0 at H) and keeps
// attesting. Armed in a child process through DOLI_BOND_BACKING_ACTIVATION_HEIGHT.

use std::collections::BTreeMap;

use crypto::{KeyPair, PublicKey};
use doli_core::transaction::{DelegateBondData, Transaction};
use doli_node::node::Node;
use storage::ProducerSet;

use crate::bond_backing_paths_rig::*;
use crate::inc_i_255_m2_common::{addr, root_of};

const MOD: &str = "bond_backing_zero_reward::";
const CHILD: &str = "BOND_BACKING_ZERO_REWARD_CHILD";
const GATE_ENV: &str = "DOLI_BOND_BACKING_ACTIVATION_HEIGHT";
const EPOCH_ENV: &str = "DOLI_BLOCKS_PER_REWARD_EPOCH";
const GENESIS_ENV: &str = "DOLI_GENESIS_BLOCKS";
const DELEG_ENV: &str = "BBZ_DELEG";
const H_DELEG: u64 = 100;
const NAMES: [&str; 4] = ["total", "a", "b", "c"];

fn run(armed: bool, deleg: bool) -> BTreeMap<String, String> {
    let mut cmd = std::process::Command::new(std::env::current_exe().expect("current exe"));
    let name = format!("{MOD}bond_backing_worker_zero_reward");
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
    .env(DELEG_ENV, if deleg { "1" } else { "0" })
    .env_remove(GATE_ENV);
    if armed {
        cmd.env(GATE_ENV, H.to_string());
    }
    let out = cmd.output().expect("spawn worker");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "FIXTURE: worker failed:\n{}\n{}",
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
        if let Some(i) = l.find(TAG) {
            for kv in l[i + TAG.len()..].split_whitespace() {
                if let Some((k, v)) = kv.split_once('=') {
                    m.insert(k.to_string(), v.to_string());
                }
            }
            println!("armed={armed} deleg={deleg} {}", &l[i..]);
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

fn named() -> [(&'static str, PublicKey); 3] {
    [
        ("a", *kp(0x44).public_key()),
        ("b", *kp(0x55).public_key()),
        ("c", *kp(0x66).public_key()),
    ]
}

/// Print `prefix` split of `epoch` + the tip root over `ps` (default: the node's set).
async fn report(node: &Node, prefix: &str, epoch: u64, ps: Option<&ProducerSet>) {
    let outs = node
        .calculate_epoch_rewards(epoch)
        .await
        .expect("calculate_epoch_rewards");
    let total: u64 = outs.iter().map(|(v, _)| v).sum();
    let mut line = format!(
        "{TAG}{prefix}_total={total} {prefix}_outputs={}",
        outs.len()
    );
    for (n, pk) in named() {
        let a = addr(&pk);
        let v: u64 = outs.iter().filter(|(_, h)| *h == a).map(|(v, _)| *v).sum();
        line.push_str(&format!(" {prefix}_{n}={v}"));
    }
    let cs = node.chain_state.read().await.clone();
    let utxo = node.utxo_set.read().await;
    let own = node.producer_set.read().await.clone();
    let root = root_of(node, &cs, &utxo, ps.unwrap_or(&own));
    line.push_str(&format!(" {prefix}_root={root:.16}"));
    println!("{line}");
}

fn delegation(from: &KeyPair, to: PublicKey, n: u32) -> Transaction {
    let mut data = DelegateBondData::new(*from.public_key(), to, n);
    data.signature = crypto::signature::sign_hash(&data.signing_message(), from.private_key());
    Transaction::new_delegate_bond(data)
}

#[tokio::test]
#[ignore = "worker: run by bond_backing_zero_* tests in a child process"]
async fn bond_backing_worker_zero_reward() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let deleg = std::env::var(DELEG_ENV).is_ok_and(|v| v == "1");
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
    for (stop, epoch) in [(H - 1, 1u64), (NEXT - 1, 2u64)] {
        while a.r.best().await.0 < stop {
            let (h, _, prev) = a.r.best().await;
            if h + 1 == H_AWD {
                mine_withdrawal(&mut a.r, &newcomer).await;
                continue;
            }
            let txs = if deleg && h + 1 == H_DELEG {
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
        report(&a.r.node, &format!("e{epoch}"), epoch, None).await;
    }
    let tip = a.r.best().await.0;
    {
        let n = &a.r.node;
        let npk = *newcomer.public_key();
        let ps = n.producer_set.read().await;
        let rec = ps.get_by_pubkey(&npk).expect("FIXTURE: A record");
        let snap = |pk: &PublicKey| n.epoch_state.bond_snapshot.get(&addr(pk)).copied();
        let w: Vec<u64> = named()
            .iter()
            .map(|(_, pk)| snap(pk).unwrap_or(0))
            .collect();
        println!(
            "{TAG}below_h_state_digest={} below_h_root_digest={} a_bonds={} a_received={} \
             a_in_list={} a_snap={:?} snap_a={} snap_b={} snap_c={} snap_epoch={} tip={tip}",
            short(&a.r.st),
            short(&a.r.rt),
            rec.bond_count,
            rec.received_delegations
                .iter()
                .map(|(_, c)| *c as u64)
                .sum::<u64>(),
            n.epoch_state.producer_list.contains(&npk),
            snap(&npk),
            w[0],
            w[1],
            w[2],
            n.epoch_state.epoch
        );
    }

    report(&a.r.node, "live", 2, None).await;

    let mut rebuilt = ProducerSet::new();
    a.r.node
        .rebuild_producer_set_from_blocks(&mut rebuilt, tip)
        .expect("FIXTURE: rebuild");
    let live = std::mem::replace(&mut *a.r.node.producer_set.write().await, rebuilt.clone());
    report(&a.r.node, "rebuilt", 2, Some(&rebuilt)).await;
    *a.r.node.producer_set.write().await = live;

    let config = a.r.node.config.clone();
    let key = a.r.keys.honest.clone();
    drop(a.r.node);
    let mut node = Node::new(config, Some(key), None, None, None, None)
        .await
        .expect("Node::new reopens the data dir");
    node.params.blocks_per_era = 100_000;
    node.params.genesis_time = 0;
    node.inc_i_178_attestation_bls_activation_height = AH;
    report(&node, "restart", 2, None).await;
    a.r.node = node;
}

/// Equal split + root on the three paths; the full pool paid.
fn paths_agree(m: &BTreeMap<String, String>, bad: &mut Vec<String>) {
    for p in ["live", "rebuilt", "restart"] {
        let parts: u64 = ["a", "b", "c"]
            .iter()
            .map(|n| num(m, &format!("{p}_{n}")))
            .sum();
        if parts != num(m, &format!("{p}_total")) {
            bad.push(format!("{p}: outputs outside A/B/C"));
        }
        for n in NAMES.iter().chain(["root"].iter()) {
            let (x, y) = (get(m, &format!("live_{n}")), get(m, &format!("{p}_{n}")));
            if x != y {
                bad.push(format!("{p}_{n}={y} differs from live {x}"));
            }
        }
    }
}

// H-2 (Must) — Decision: a failure means a record with 0 locked bonds (corrected to 0
// at H, no delegation) that still attests is paid in the first epoch after H on some
// path, or the paths disagree on the split or the state root.
#[test]
fn bond_backing_zero_locked_record_paid_nothing_after_h() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    let m = run(true, false);
    assert_eq!(num(&m, "a_bonds"), 0, "FIXTURE: A not at 0 bonds");
    assert!(num(&m, "live_total") > 0, "FIXTURE: epoch 2 pays nothing");
    assert_eq!(
        m.get("a_in_list").map(String::as_str),
        Some("false"),
        "a record with 0 bonds must not be in the epoch producer list from H"
    );
    let mut bad = Vec::new();
    for p in ["live", "rebuilt", "restart"] {
        let v = num(&m, &format!("{p}_a"));
        if v != 0 {
            bad.push(format!("{p}: 0-bond record paid {v}"));
        }
    }
    paths_agree(&m, &mut bad);
    assert!(
        bad.is_empty(),
        "zero means zero for reward:\n{}",
        bad.join("\n")
    );
}

// H-2 (Must) — Decision: a failure means a record with 0 own bonds from H that held 1
// bond received from C is paid anything (fee included) in the first epoch after H, keeps
// the received bond, or C does not get its delegated bond back; on any of three paths.
#[test]
fn bond_backing_zero_own_bond_delegatee_paid_nothing() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    let m = run(true, true);
    assert_eq!(num(&m, "a_bonds"), 0, "FIXTURE: A not at 0 own bonds");
    assert!(num(&m, "live_total") > 0, "FIXTURE: epoch 2 pays nothing");
    let mut bad = Vec::new();
    for (k, want) in [("a_received", "0"), ("a_in_list", "false"), ("snap_c", "4")] {
        if get(&m, k) != want {
            bad.push(format!("{k}={} (want {want})", get(&m, k)));
        }
    }
    for p in ["live", "rebuilt", "restart"] {
        let v = num(&m, &format!("{p}_a"));
        if v != 0 {
            bad.push(format!("{p}: 0-own-bond record paid {v}"));
        }
    }
    paths_agree(&m, &mut bad);
    assert!(
        bad.is_empty(),
        "zero own bonds means zero reward:\n{}",
        bad.join("\n")
    );
}

// H-2 (Must) — Decision: a failure means the armed rule changes the payout or a state
// root below H.
#[test]
fn bond_backing_zero_reward_below_h_matches_unarmed() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    let (armed, unarmed) = (run(true, true), run(false, true));
    let mut bad = Vec::new();
    for k in [
        "below_h_state_digest",
        "below_h_root_digest",
        "e1_outputs",
        "e1_root",
    ]
    .into_iter()
    .map(String::from)
    .chain(NAMES.iter().map(|n| format!("e1_{n}")))
    {
        if get(&armed, &k) != get(&unarmed, &k) {
            bad.push(format!(
                "{k}: armed {} unarmed {}",
                get(&armed, &k),
                get(&unarmed, &k)
            ));
        }
    }
    assert!(num(&armed, "e1_total") > 0, "FIXTURE: epoch 1 pays nothing");
    assert!(
        bad.is_empty(),
        "below H must be unchanged:\n{}",
        bad.join("\n")
    );
}
