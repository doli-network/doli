//! AddBond builder: the built transaction locks exactly `bond_unit * count`.
//!
//! covers: producer_tx.rs (build_add_bond_tx)
//!
// OUTPUT CONTRACT: fn build_add_bond_tx(spec: &AddBondSpec) -> Transaction  (producer_tx)
//   O1/O2/O4/O5/O6: none (pure builder)
//   O3: return = unsigned AddBond tx; Bond outputs: `count` outputs summing to bond_unit * count
// PATHS: P1 count >= 1 with change | P2 count == 1 without change
// MATRIX:
//   P1 x O3 -> add_bond_outputs_lock_unit_times_count (count 3, change 5)
//   P2 x O3 -> add_bond_outputs_lock_unit_times_count (count 1, change 0)

use crypto::{Hash, KeyPair};
use doli_core::transaction::OutputType;
use doli_producer_tx::producer_tx::{build_add_bond_tx, AddBondSpec};

#[test]
fn producer_tx_add_bond_outputs_lock_unit_times_count() {
    let pk = *KeyPair::from_seed([0x31; 32]).public_key();
    let unit = 1_000_000u64;
    for (count, change) in [(3u32, 5u64), (1, 0)] {
        let spec = AddBondSpec {
            inputs: vec![(Hash::from_bytes([1; 32]), 0)],
            producer: pk,
            count,
            bond_unit: unit,
            lock_until: 0,
            change,
            change_to: Hash::from_bytes([2; 32]),
        };
        let tx = build_add_bond_tx(&spec);
        let bonds: Vec<u64> = tx
            .outputs
            .iter()
            .filter(|o| o.output_type == OutputType::Bond)
            .map(|o| o.amount)
            .collect();
        println!("PRODUCER_TX_METRIC add_bond count={count} bond_outputs={bonds:?}");
        assert_eq!(bonds.len(), count as usize, "one Bond output per bond");
        assert_eq!(
            bonds.iter().sum::<u64>(),
            unit * u64::from(count),
            "Bond outputs lock bond_unit * count"
        );
    }
}
