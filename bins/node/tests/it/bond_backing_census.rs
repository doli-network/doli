//! `doli-bond-backing-census`: read-only list of ProducerSet records whose
//! stored `bond_amount` differs from the value of the Bond outputs the producer owns.
//!
// covers: doli-bond-backing-census.rs cli.md
//
// OUTPUT CONTRACT: bin `doli-bond-backing-census --network devnet --data-dir <D>
//                      [--allowed-keys <FILE>]`
//   O3 exit code: 0 no blocking row | 3 a blocking row: status Active or Unbonding (the
//      statuses that can hold weight) AND stored bond_amount > Bond value or stored
//      bond_count > Bond output count AND key not allowed | 1 read error (no state_db,
//      lock held, bad allowed-keys file)
//   O6 stdout: one `MISMATCH key=<hex> differs=<fields> ... bond_amount=<a> ... bond_value=<v> ... allowed=yes|no`
//      line per record whose bond_amount != Bond value OR bond_count != Bond output count
//      (sorted by key); a row that can never block ends with
//      ` ignored: status cannot hold weight` (Slashed, Exited) or
//      ` ignored: not credited above backing` (stored values not above the Bond outputs);
//      then ONE summary line
//      `height=<h> hash=<hex> producers=<n> listed=<m> not_allowed=<k> ignored=<i> blocking=<b>`
//   O4 data dir: every file byte-identical, none added or removed
// PATHS: P-EMPTY honest records | P-BLOCK listed key not allowed | P-ALLOW listed key allowed
//        | P-IGN-STATUS Slashed/Exited over-credited row | P-IGN-UNDER under-credited row
//        | P-ERR missing state_db | P-ERR malformed allowed-keys file
// INPUT PARTITIONS:
//   honest: 2 records, bond_amount == sum(Bond outputs) (2 bonds, 1 bond)
//   over-stored: + 1 record, stored 3 units, one Bond output of 1 unit
//   over-counted: + 1 record, stored 1 unit and bond_count 3, one Bond output of 1 unit
//   burned: + 1 record, stored 1 unit and bond_count 1, no Bond output
//   under: + 1 record, stored 1 unit and bond_count 1, two Bond outputs of 1 unit
//   status of the extra record: Active | Unbonding | Slashed | Exited
//   allow list: file with a comment line, a blank line, and the over-stored key
// MATRIX: O3+O6 x {honest, over-stored, over-counted, over-stored+allowed}
//   + O3 x {no state_db, bad file} + O4 x {over-stored}
//   + O3+O6 x {burned+Slashed, over-stored+Exited, over-stored+Unbonding,
//              over-stored+Active, under+Active} = 11 tests

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crypto::{Hash, KeyPair, PublicKey};
use doli_core::transaction::Output;
use doli_core::validation::bond_owner;
use storage::{ChainState, Outpoint, ProducerSet, ProducerStatus, StateDb, UtxoEntry};
use tempfile::TempDir;

const UNIT: u64 = 1_000;
const HEIGHT: u64 = 720;

struct Fx {
    _tmp: TempDir,
    root: PathBuf,
    data: PathBuf,
    hash: Hash,
    honest: Vec<PublicKey>,
    over: Option<PublicKey>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Honest,
    Amount,
    Count,
    /// Stored 1 unit and bond_count 1, no Bond output (bonds burned).
    Burned,
    /// Stored 1 unit and bond_count 1, two Bond outputs of 1 unit.
    Under,
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn bond(db: &StateDb, owner: &PublicKey, seed: u8, index: u32, amount: u64) {
    let op = Outpoint::new(Hash::from_bytes([seed; 32]), index);
    let entry = UtxoEntry {
        output: Output::bond(amount, bond_owner(owner), u64::MAX, 0),
        height: 1,
        is_coinbase: false,
        is_epoch_reward: false,
    };
    db.insert_utxo(&op, &entry)
        .expect("FIXTURE: insert Bond output");
}

/// A stopped node's data dir: `state_db` with chain state, producers and Bond
/// outputs, plus an empty `blocks` dir. `Amount` adds a record storing 3 units;
/// `Count` adds one storing 1 unit and bond_count 3; each owns one 1-unit Bond output.
fn build(kind: Kind) -> Fx {
    build_with(kind, ProducerStatus::Active)
}

/// As `build`, with `status` set on the extra (non-honest) record.
fn build_with(kind: Kind, status: ProducerStatus) -> Fx {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_path_buf();
    let data = root.join("data");
    std::fs::create_dir_all(data.join("blocks")).unwrap();
    let db = StateDb::open(&data.join("state_db")).expect("FIXTURE: open state_db");

    let hash = Hash::from_bytes([0xab; 32]);
    let mut cs = ChainState::new(Hash::from_bytes([0x01; 32]));
    cs.best_height = HEIGHT;
    cs.best_hash = hash;
    db.put_chain_state(&cs).expect("FIXTURE: chain state");

    let mut ps = ProducerSet::new();
    let honest: Vec<PublicKey> = (0..2).map(|_| *KeyPair::generate().public_key()).collect();
    for (i, pk) in honest.iter().enumerate() {
        let n = 2 - i as u32;
        ps.register_genesis_producer(*pk, n, UNIT).unwrap();
        for b in 0..n {
            bond(&db, pk, 0x10 + i as u8, b, UNIT);
        }
    }
    let over_key = (kind != Kind::Honest).then(|| *KeyPair::generate().public_key());
    if let Some(pk) = over_key {
        let outputs = match kind {
            Kind::Amount => {
                ps.register_genesis_producer(pk, 1, UNIT).unwrap();
                ps.get_by_pubkey_mut(&pk).unwrap().bond_amount = 3 * UNIT;
                1
            }
            Kind::Count => {
                ps.register_genesis_producer(pk, 3, UNIT).unwrap();
                ps.get_by_pubkey_mut(&pk).unwrap().bond_amount = UNIT;
                1
            }
            Kind::Burned | Kind::Under => {
                ps.register_genesis_producer(pk, 1, UNIT).unwrap();
                if kind == Kind::Burned {
                    0
                } else {
                    2
                }
            }
            Kind::Honest => unreachable!(),
        };
        ps.get_by_pubkey_mut(&pk).unwrap().status = status;
        for b in 0..outputs {
            bond(&db, &pk, 0x30, b, UNIT);
        }
    }
    db.write_producer_set(&ps).expect("FIXTURE: producer set");
    drop(db);

    let fx = Fx {
        _tmp: tmp,
        root,
        data,
        hash,
        honest,
        over: over_key,
    };
    let reread = StateDb::open(&fx.data.join("state_db")).unwrap();
    assert_eq!(
        reread.load_producer_set().all_producers().len(),
        2 + usize::from(kind != Kind::Honest),
        "PRECONDITION: producer records persisted"
    );
    fx
}

fn run(fx: &Fx, allowed: Option<&Path>) -> Run {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_doli-bond-backing-census"));
    for (k, _) in std::env::vars() {
        if k.starts_with("DOLI_") {
            cmd.env_remove(k);
        }
    }
    cmd.env("TMPDIR", &fx.root)
        .current_dir(&fx.root)
        .args(["--network", "devnet", "--data-dir"])
        .arg(&fx.data);
    if let Some(p) = allowed {
        cmd.arg("--allowed-keys").arg(p);
    }
    let out = cmd.output().expect("spawn doli-node");
    Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn mismatch_lines(r: &Run) -> Vec<&str> {
    r.stdout
        .lines()
        .filter(|l| l.starts_with("MISMATCH "))
        .collect()
}

/// `counts` = (producers, listed, not_allowed, ignored, blocking).
fn summary(r: &Run, fx: &Fx, counts: (usize, usize, usize, usize, usize)) {
    let (producers, listed, not_allowed, ignored, blocking) = counts;
    let want = format!(
        "height={HEIGHT} hash={} producers={producers} listed={listed} \
         not_allowed={not_allowed} ignored={ignored} blocking={blocking}",
        fx.hash.to_hex()
    );
    assert_eq!(
        r.stdout.lines().last(),
        Some(want.as_str()),
        "summary line; stdout={} stderr={}",
        r.stdout,
        r.stderr
    );
}

fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut m = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            m.extend(tree(&p));
        } else {
            m.insert(p.clone(), std::fs::read(&p).unwrap());
        }
    }
    m
}

#[test]
fn bond_backing_census_honest_records_list_nothing_exit_0() {
    let fx = build(Kind::Honest);
    let r = run(&fx, None);
    assert_eq!(r.code, Some(0), "stdout={} stderr={}", r.stdout, r.stderr);
    assert!(mismatch_lines(&r).is_empty(), "stdout={}", r.stdout);
    summary(&r, &fx, (2, 0, 0, 0, 0));
}

#[test]
fn bond_backing_census_over_stored_record_listed_exit_3() {
    let fx = build(Kind::Amount);
    let before = tree(&fx.data);
    let r = run(&fx, None);
    assert_eq!(r.code, Some(3), "stdout={} stderr={}", r.stdout, r.stderr);
    let lines = mismatch_lines(&r);
    assert_eq!(lines.len(), 1, "stdout={}", r.stdout);
    let key = fx.over.unwrap().to_hex();
    let line = lines[0];
    assert!(
        line.contains(&format!("key={key} differs=bond_amount ")),
        "{line}"
    );
    assert!(
        line.contains(&format!(" bond_amount={} ", 3 * UNIT)),
        "{line}"
    );
    assert!(line.contains(&format!(" bond_value={UNIT} ")), "{line}");
    assert!(line.contains(" bond_count=1 "), "{line}");
    assert!(line.ends_with(" allowed=no"), "{line}");
    for h in &fx.honest {
        assert!(!r.stdout.contains(&h.to_hex()), "honest key listed");
    }
    summary(&r, &fx, (3, 1, 1, 0, 1));
    assert_eq!(before, tree(&fx.data), "data dir must stay byte-identical");
}

#[test]
fn bond_backing_census_allowed_key_shown_exit_0() {
    let fx = build(Kind::Amount);
    let key = fx.over.unwrap().to_hex();
    let file = fx.root.join("allowed.txt");
    std::fs::write(&file, format!("# known records\n\n{key}\n")).unwrap();
    let r = run(&fx, Some(&file));
    assert_eq!(r.code, Some(0), "stdout={} stderr={}", r.stdout, r.stderr);
    let lines = mismatch_lines(&r);
    assert_eq!(lines.len(), 1, "stdout={}", r.stdout);
    assert!(lines[0].contains(&format!("key={key} ")), "{}", lines[0]);
    assert!(lines[0].ends_with(" allowed=yes"), "{}", lines[0]);
    summary(&r, &fx, (3, 1, 0, 0, 0));
}

#[test]
fn bond_backing_census_missing_state_db_exit_1() {
    let fx = build(Kind::Honest);
    std::fs::remove_dir_all(fx.data.join("state_db")).unwrap();
    let r = run(&fx, None);
    assert_eq!(r.code, Some(1), "stdout={} stderr={}", r.stdout, r.stderr);
    assert!(mismatch_lines(&r).is_empty());
}

#[test]
fn bond_backing_census_malformed_allowed_keys_exit_1() {
    let fx = build(Kind::Amount);
    let file = fx.root.join("allowed.txt");
    std::fs::write(&file, "not-a-key\n").unwrap();
    let r = run(&fx, Some(&file));
    assert_eq!(r.code, Some(1), "stdout={} stderr={}", r.stdout, r.stderr);
    assert!(mismatch_lines(&r).is_empty(), "stdout={}", r.stdout);
}

#[test]
fn bond_backing_census_over_counted_record_listed_exit_3() {
    let fx = build(Kind::Count);
    let r = run(&fx, None);
    assert_eq!(r.code, Some(3), "stdout={} stderr={}", r.stdout, r.stderr);
    let lines = mismatch_lines(&r);
    assert_eq!(lines.len(), 1, "stdout={}", r.stdout);
    let key = fx.over.unwrap().to_hex();
    let line = lines[0];
    assert!(
        line.contains(&format!("key={key} differs=bond_count ")),
        "{line}"
    );
    assert!(line.contains(" bond_count=3 "), "{line}");
    assert!(line.contains(&format!(" bond_amount={UNIT} ")), "{line}");
    assert!(line.contains(" bond_outputs=1 "), "{line}");
    assert!(line.contains(&format!(" bond_value={UNIT} ")), "{line}");
    summary(&r, &fx, (3, 1, 1, 0, 1));
}

const IGN_STATUS: &str = " ignored: status cannot hold weight";
const IGN_UNDER: &str = " ignored: not credited above backing";

/// The single MISMATCH line of `r`, which must name the extra record.
fn only_row<'a>(r: &'a Run, fx: &Fx) -> &'a str {
    let lines = mismatch_lines(r);
    assert_eq!(lines.len(), 1, "stdout={} stderr={}", r.stdout, r.stderr);
    let key = fx.over.unwrap().to_hex();
    assert!(lines[0].contains(&format!("key={key} ")), "{}", lines[0]);
    lines[0]
}

#[test]
fn bond_backing_census_slashed_over_credited_record_ignored_exit_0() {
    // The local testnet shape: Slashed, stored 1 bond, bonds burned (no Bond output).
    let fx = build_with(Kind::Burned, ProducerStatus::Slashed { slashed_at: 700 });
    let r = run(&fx, None);
    assert_eq!(r.code, Some(0), "stdout={} stderr={}", r.stdout, r.stderr);
    let line = only_row(&r, &fx);
    assert!(line.contains(" status=Slashed "), "{line}");
    assert!(line.contains(" bond_count=1 "), "{line}");
    assert!(line.contains(" bond_outputs=0 "), "{line}");
    assert!(
        line.ends_with(&format!(" allowed=no{IGN_STATUS}")),
        "{line}"
    );
    summary(&r, &fx, (3, 1, 1, 1, 0));
}

#[test]
fn bond_backing_census_exited_over_credited_record_ignored_exit_0() {
    let fx = build_with(Kind::Amount, ProducerStatus::Exited);
    let r = run(&fx, None);
    assert_eq!(r.code, Some(0), "stdout={} stderr={}", r.stdout, r.stderr);
    let line = only_row(&r, &fx);
    assert!(line.contains(" status=Exited "), "{line}");
    assert!(
        line.ends_with(&format!(" allowed=no{IGN_STATUS}")),
        "{line}"
    );
    summary(&r, &fx, (3, 1, 1, 1, 0));
}

#[test]
fn bond_backing_census_unbonding_over_credited_record_blocks_exit_3() {
    let fx = build_with(Kind::Amount, ProducerStatus::Unbonding { started_at: 700 });
    let r = run(&fx, None);
    assert_eq!(r.code, Some(3), "stdout={} stderr={}", r.stdout, r.stderr);
    let line = only_row(&r, &fx);
    assert!(line.contains(" status=Unbonding "), "{line}");
    assert!(line.ends_with(" allowed=no"), "{line}");
    summary(&r, &fx, (3, 1, 1, 0, 1));
}

#[test]
fn bond_backing_census_active_over_credited_record_blocks_exit_3() {
    let fx = build_with(Kind::Count, ProducerStatus::Active);
    let r = run(&fx, None);
    assert_eq!(r.code, Some(3), "stdout={} stderr={}", r.stdout, r.stderr);
    let line = only_row(&r, &fx);
    assert!(line.contains(" status=Active "), "{line}");
    assert!(line.ends_with(" allowed=no"), "{line}");
    summary(&r, &fx, (3, 1, 1, 0, 1));
}

#[test]
fn bond_backing_census_under_credited_active_record_ignored_exit_0() {
    let fx = build_with(Kind::Under, ProducerStatus::Active);
    let r = run(&fx, None);
    assert_eq!(r.code, Some(0), "stdout={} stderr={}", r.stdout, r.stderr);
    let line = only_row(&r, &fx);
    assert!(line.contains(" bond_count=1 "), "{line}");
    assert!(line.contains(" bond_outputs=2 "), "{line}");
    assert!(line.ends_with(&format!(" allowed=no{IGN_UNDER}")), "{line}");
    summary(&r, &fx, (3, 1, 1, 1, 0));
}
