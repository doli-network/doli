//! `doli-bond-backing-census`: offline, read-only list of the ProducerSet
//! records of a stopped node (or of a `createCheckpoint` dir) whose stored
//! `bond_amount` differs from the value of the Bond UTXOs the producer owns, or
//! whose stored `bond_count` differs from the number of those UTXOs.
//! `state_db` is opened read-only with its RocksDB info log in a scratch dir
//! under the temp dir; nothing is written to the data dir.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use crypto::PublicKey;
use doli_core::transaction::OutputType;
use doli_core::validation::bond_owner;
use storage::{ProducerInfo, ProducerStatus, StateDb};

const EXIT_NOT_ALLOWED: i32 = 3;

/// List producer records not backed by their Bond UTXOs (read-only).
///
/// Exit code: 0 no blocking row, 3 a blocking row, 1 error. A row blocks when
/// its status can hold weight (Active, Unbonding), its stored bond_amount or
/// bond_count is above its Bond UTXOs, and its key is not allowed.
#[derive(Parser)]
#[command(name = "doli-bond-backing-census", version)]
struct Args {
    /// Network of the data dir
    #[arg(long, value_parser = ["mainnet", "testnet", "devnet"])]
    network: String,
    /// Stopped node data dir or checkpoint dir (holds `state_db/` and `blocks/`)
    #[arg(long)]
    data_dir: PathBuf,
    /// File of allowed producer keys (hex, one per line, `#` comments)
    #[arg(long)]
    allowed_keys: Option<PathBuf>,
}

fn main() {
    let args = Args::parse();
    let _ = &args.network;
    match census(&args.data_dir, args.allowed_keys.as_deref()) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("Error: {e:#}");
            std::process::exit(1);
        }
    }
}

/// Scratch dir `<temp>/doli-bond-backing-census-<pid>-<nanos>`, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn create() -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "doli-bond-backing-census-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Prints one `MISMATCH` line per differing record (sorted by key); a row that
/// cannot block ends with ` ignored: <reason>`. Then
/// `height= hash= producers= listed= not_allowed= ignored= blocking=`.
/// Returns 3 when `blocking` > 0, 0 otherwise; read errors are `Err`.
fn census(data_dir: &Path, allowed_keys: Option<&Path>) -> Result<i32> {
    let allowed = match allowed_keys {
        Some(p) => read_allowed(p)?,
        None => HashSet::new(),
    };
    let state_path = data_dir.join("state_db");
    if !state_path.is_dir() {
        bail!("{} not found", state_path.display());
    }
    if lock_held(&state_path)? {
        bail!("lock held on the store by another process (stop the node or use a checkpoint)");
    }
    let scratch = Scratch::create()?;
    let db = StateDb::open_read_only(&state_path, &scratch.0)?;
    let cs = db
        .get_chain_state()
        .ok_or_else(|| anyhow!("state_db holds no chain state"))?;
    let ps = db.load_producer_set();
    let mut records: Vec<&ProducerInfo> = ps.all_producers();
    records.sort_by(|a, b| a.public_key.as_bytes().cmp(b.public_key.as_bytes()));

    let mut out = std::io::stdout().lock();
    let (mut listed, mut not_allowed) = (0usize, 0usize);
    let (mut ignored, mut blocking) = (0usize, 0usize);
    for p in &records {
        let bonds: Vec<u64> = db
            .get_utxos_by_pubkey(&bond_owner(&p.public_key))
            .into_iter()
            .filter(|(_, e)| e.output.output_type == OutputType::Bond)
            .map(|(_, e)| e.output.amount)
            .collect();
        let value = bonds
            .iter()
            .try_fold(0u64, |acc, v| acc.checked_add(*v))
            .ok_or_else(|| anyhow!("Bond value overflow for {}", p.public_key.to_hex()))?;
        let differs = match (value != p.bond_amount, bonds.len() != p.bond_count as usize) {
            (false, false) => continue,
            (true, false) => "bond_amount",
            (false, true) => "bond_count",
            (true, true) => "bond_amount,bond_count",
        };
        let ok = allowed.contains(&p.public_key);
        listed += 1;
        if !ok {
            not_allowed += 1;
        }
        let above = p.bond_amount > value || p.bond_count as usize > bonds.len();
        let ignore = if !can_hold_weight(&p.status) {
            Some(" ignored: status cannot hold weight")
        } else if !above {
            Some(" ignored: not credited above backing")
        } else {
            None
        };
        match ignore {
            Some(_) => ignored += 1,
            None if !ok => blocking += 1,
            None => {}
        }
        writeln!(
            out,
            "MISMATCH key={} differs={differs} status={} bond_count={} bond_amount={} \
             bond_outputs={} bond_value={} withdrawal_pending_count={} delegated_to={} \
             delegated_bonds={} received_delegations={} pending_updates={} allowed={}{}",
            p.public_key.to_hex(),
            status_name(&p.status),
            p.bond_count,
            p.bond_amount,
            bonds.len(),
            value,
            p.withdrawal_pending_count,
            p.delegated_to
                .map_or_else(|| "-".to_string(), |k| k.to_hex()),
            p.delegated_bonds,
            p.received_delegations.len(),
            ps.pending_updates_for(&p.public_key).len(),
            if ok { "yes" } else { "no" },
            ignore.unwrap_or(""),
        )?;
    }
    writeln!(
        out,
        "height={} hash={} producers={} listed={listed} not_allowed={not_allowed} \
         ignored={ignored} blocking={blocking}",
        cs.best_height,
        cs.best_hash.to_hex(),
        records.len()
    )?;
    out.flush()?;
    Ok(if blocking == 0 { 0 } else { EXIT_NOT_ALLOWED })
}

/// True for the statuses that can hold weight (scheduler, producer list,
/// rewards, fork choice all gate on `ProducerInfo::is_active`). A Slashed or
/// Exited record holds none and never returns to Active: re-registration of
/// an Exited key replaces the record.
fn can_hold_weight(s: &ProducerStatus) -> bool {
    matches!(s, ProducerStatus::Active | ProducerStatus::Unbonding { .. })
}

/// Hex producer keys, one per line; blank lines and `#` comments are skipped.
fn read_allowed(path: &Path) -> Result<HashSet<PublicKey>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read allowed-keys file {}", path.display()))?;
    let mut keys = HashSet::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let key = PublicKey::from_hex(line)
            .map_err(|e| anyhow!("{} line {}: not a producer key: {e}", path.display(), n + 1))?;
        keys.insert(key);
    }
    Ok(keys)
}

fn status_name(s: &ProducerStatus) -> &'static str {
    match s {
        ProducerStatus::Active => "Active",
        ProducerStatus::Unbonding { .. } => "Unbonding",
        ProducerStatus::Exited => "Exited",
        ProducerStatus::Slashed { .. } => "Slashed",
    }
}

/// True when another process holds the RocksDB `LOCK` file of `db_dir`.
///
/// Probes with a non-blocking fcntl write lock (the lock kind RocksDB takes)
/// and releases it at once. Never creates or writes the file.
#[cfg(unix)]
fn lock_held(db_dir: &Path) -> Result<bool> {
    use std::os::unix::io::AsRawFd;
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(db_dir.join("LOCK"))
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    // SAFETY: `flock` is plain data; all-zero is the whole-file range.
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_WRLCK as _;
    fl.l_whence = libc::SEEK_SET as _;
    // SAFETY: `file` is an open descriptor and `fl` outlives the call.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &fl) } == -1 {
        let err = std::io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(libc::EAGAIN) | Some(libc::EACCES) => Ok(true),
            _ => Err(err.into()),
        };
    }
    fl.l_type = libc::F_UNLCK as _;
    // SAFETY: as above.
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &fl) };
    Ok(false)
}

#[cfg(not(unix))]
fn lock_held(_db_dir: &Path) -> Result<bool> {
    bail!("doli-bond-backing-census needs a unix host for its LOCK probe")
}
