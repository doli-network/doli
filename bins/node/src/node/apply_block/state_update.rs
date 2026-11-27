use super::*;

impl Node {
    /// Add newly registered producers to known_producers for bootstrap round-robin.
    pub async fn update_known_producers(&mut self, new_registrations: Vec<PublicKey>, height: u64) {
        let genesis_active = self.config.network.is_in_genesis(height);
        if !new_registrations.is_empty()
            && (self.config.network == Network::Testnet
                || self.config.network == Network::Devnet
                || genesis_active)
        {
            let mut known = self.known_producers.write().await;
            let mut added_any = false;
            for pubkey in new_registrations {
                if !known.contains(&pubkey) {
                    known.push(pubkey);
                    added_any = true;
                    let pubkey_hash = crypto_hash(pubkey.as_bytes());
                    info!(
                        "Added registered producer to known_producers: {} (now {} known)",
                        &pubkey_hash.to_hex()[..16],
                        known.len()
                    );
                }
            }
            // Sort for deterministic ordering (all nodes compute same order)
            known.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));

            // Trigger stability check so round-robin waits for convergence
            if added_any {
                self.last_producer_list_change = Some(std::time::Instant::now());
            }
        }
    }

    /// Update chain state after transaction processing.
    ///
    /// Handles: height/hash/slot update, snap sync clear, protocol activation,
    /// and genesis timestamp. State-root caching is NOT done here (M2): the
    /// root is served lazily and memoized by `serve_state_root()`.
    pub async fn update_chain_state_for_block(
        &mut self,
        block: &Block,
        block_hash: Hash,
        height: u64,
        pending_protocol_activation_data: Option<(u32, u64)>,
    ) {
        // INC-I-248: stamp the snap-synced EMPTY trust root before the snap marker is cleared.
        self.hold_snap_root_empty(height).await;

        // Phase 1: brief write lock for chain_state metadata only.
        // chain_state.write() is released before the expensive compute_state_root()
        // so concurrent RPC readers (e.g. getChainInfo) are not blocked. Block-apply
        // is serialized by the single-threaded event loop, so no concurrent writer
        // can interleave between phases.
        let (_new_best_hash, _new_best_height) = {
            let mut state = self.chain_state.write().await;
            state.update(block_hash, height, block.header.slot);
            // Clear snap sync marker: block store now has at least one real block,
            // so the next restart's integrity check will find it normally.
            state.clear_snap_sync();

            // Apply deferred protocol activation (verified during tx processing)
            let blocks_per_epoch = self.config.network.blocks_per_reward_epoch();
            if let Some((version, activation_epoch)) = pending_protocol_activation_data {
                let current_epoch = height / blocks_per_epoch;
                if activation_epoch > current_epoch && version > state.active_protocol_version {
                    state.pending_protocol_activation = Some((version, activation_epoch));
                    info!(
                        "[PROTOCOL] Scheduled activation: v{} at epoch {} (current epoch {})",
                        version, activation_epoch, current_epoch
                    );
                } else {
                    warn!(
                        "[PROTOCOL] Rejected activation: v{} at epoch {} (current v{}, epoch {})",
                        version, activation_epoch, state.active_protocol_version, current_epoch
                    );
                }
            }

            // Check pending protocol activation at epoch boundaries
            if doli_core::EpochSnapshot::is_epoch_boundary_with(height, blocks_per_epoch) {
                if let Some((version, activation_epoch)) = state.pending_protocol_activation {
                    let current_epoch = height / blocks_per_epoch;
                    if current_epoch >= activation_epoch {
                        state.active_protocol_version = version;
                        state.pending_protocol_activation = None;
                        info!(
                            "[PROTOCOL] Activated protocol version {} at epoch {} (height {})",
                            version, current_epoch, height
                        );
                    }
                }
            }

            // For devnet: set genesis_timestamp from first block if not already set from chainspec
            // When chainspec has a fixed genesis time, we MUST use it (all nodes must agree)
            // Only fall back to deriving from block timestamp if no chainspec genesis was provided
            if state.genesis_timestamp == 0 && height <= 1 {
                // Check if we have a chainspec genesis time override
                if let Some(override_time) = self.config.genesis_time_override {
                    // Use the chainspec genesis time (already set in params)
                    state.genesis_timestamp = override_time;
                    info!(
                        "Genesis timestamp set from chainspec: {} (block {} received)",
                        state.genesis_timestamp, height
                    );
                } else {
                    // No chainspec override - derive from block timestamp (legacy behavior)
                    let block_timestamp = block.header.timestamp;
                    let new_genesis_time =
                        block_timestamp - (block_timestamp % self.params.slot_duration);
                    state.genesis_timestamp = new_genesis_time;

                    // Also update params.genesis_time for devnet so slot calculations use synced value
                    if self.config.network == Network::Devnet
                        && self.params.genesis_time != new_genesis_time
                    {
                        info!(
                            "Devnet genesis time synced from block {}: {} (was {})",
                            height, new_genesis_time, self.params.genesis_time
                        );
                        self.params.genesis_time = new_genesis_time;
                    } else {
                        info!(
                            "Genesis timestamp set from block {}: {}",
                            height, state.genesis_timestamp
                        );
                    }
                }
            }

            (state.best_hash, state.best_height)
        };

        // State-Root Lazy Tier-0 (M2): the eager per-block compute+publish is
        // REMOVED. The root is now fully lazy — computed only on
        // `serve_state_root()` (memoized since M1) for the live GetStateRoot
        // handler, and freshly recomputed by snap-sync build/install. Nothing on
        // the block-apply hot path needs the eager publish.
    }

    /// Track block for finality and apply deferred producer updates at epoch boundaries.
    ///
    /// Returns whether a full producer write is needed for the batch.
    pub async fn track_finality_and_apply_deferred(
        &mut self,
        block_hash: Hash,
        height: u64,
        block_slot: u32,
    ) -> bool {
        // Track this block for finality (attestation-based finality gadget).
        // The total_weight is the sum of all active producer bonds at this height.
        {
            let producers = self.producer_set.read().await;
            let total_weight: u64 = producers
                .active_producers_at_height(height)
                .iter()
                .map(|p| {
                    p.selection_weight_at(
                        height,
                        self.config
                            .network
                            .params()
                            .security_audit_activation_height,
                    )
                })
                .sum();
            drop(producers);

            if total_weight > 0 {
                let mut sync = self.sync_manager.write().await;
                sync.track_block_for_finality(block_hash, height, block_slot, total_weight);
            }
        }

        // Apply deferred producer updates at epoch boundaries.
        // During epoch 0, apply every block so genesis producers work immediately.
        // After epoch 0, apply only at epoch boundaries.
        let mut needs_full_producer_write = false;
        let blocks_per_epoch = self.config.network.blocks_per_reward_epoch();
        {
            let is_epoch_0 = height < blocks_per_epoch;
            let is_boundary =
                doli_core::EpochSnapshot::is_epoch_boundary_with(height, blocks_per_epoch);
            if is_epoch_0 || is_boundary {
                let mut producers = self.producer_set.write().await;
                if producers.has_pending_updates() {
                    let count = producers.pending_update_count();
                    let rotations = producers.pending_rotation_count();
                    // INC-I-078: pass the height-gated received-delegation cap
                    // as the defensive layer for queued DelegateBond entries.
                    // Pre-activation OR cap==u64::MAX: `cap=0` disables the
                    // check (matches historical behavior). The primary check
                    // at tx_processing.rs already rejects over-cap DelegateBonds
                    // BEFORE they reach the queue — this defensive layer
                    // exists for the same-epoch race only (spec §2.3).
                    let params = self.config.network.params();
                    let cap = if height >= params.received_delegation_cap_activation_height
                        && params.received_delegation_cap != u64::MAX
                    {
                        params.received_delegation_cap
                    } else {
                        0
                    };
                    producers.apply_pending_updates_with_cap(cap);
                    // Bond-backing state migration (height-gated). Idempotent,
                    // so running it on every boundary >= the gate converges
                    // every node to the same ProducerSet. Closes the exploit
                    // for producers that over-declared BELOW the gate: their
                    // bond_count is trimmed to the collateral they actually
                    // locked, so they stop drawing slots and rewards for unbonded
                    // weight. A correctly-backed producer is never touched.
                    if height >= params.bond_backing_activation_height {
                        let adjusted =
                            producers.clamp_bond_counts_to_locked(self.config.network.bond_unit());
                        if adjusted > 0 {
                            info!(
                                "[BOND_BACKING] clamped {} over-declared producer(s) to locked bond_count at height {}",
                                adjusted, height
                            );
                        }
                    }
                    crate::metrics::BLS_ROTATIONS_APPLIED.inc_by(rotations);
                    needs_full_producer_write = true; // Many producers may have changed
                    info!(
                        "Applied {} deferred producer updates at height {} (epoch_0={}, boundary={}, delegation_cap={})",
                        count, height, is_epoch_0, is_boundary, cap
                    );
                }
                // Must stay outside the pending-updates guard: the rebuild path
                // runs it at every such height (rewards.rs), and disk must match.
                // The call inside the guard above is idempotent with it.
                if self.apply_bond_backing_correction(&mut producers, height) > 0 {
                    needs_full_producer_write = true;
                }
            }
        }

        // Bootstrap maintainer set once we have enough producers.
        // Must run after apply_pending_updates so newly registered producers are visible.
        self.maybe_bootstrap_maintainer_set(height).await;

        needs_full_producer_write
    }

    /// Bond-backing correction, shared by the live apply path and the rebuild
    /// path. The caller invokes it at each deferred-flush height (every block in
    /// epoch 0, then each epoch boundary), after the flush and after
    /// `process_unbonding`. No-op below `bond_backing_activation_height`.
    /// Returns the number of records changed.
    pub(crate) fn apply_bond_backing_correction(
        &self,
        producers: &mut ProducerSet,
        height: u64,
    ) -> u64 {
        if height < self.config.network.params().bond_backing_activation_height {
            return 0;
        }
        let adjusted = producers.clamp_bond_counts_to_locked(self.config.network.bond_unit());
        if adjusted > 0 {
            info!(
                "[BOND_BACKING] lowered {} record(s) to their backed bond count at height {}",
                adjusted, height
            );
        }
        adjusted
    }

    /// Keys in `pks` that are absent from the epoch bond snapshot and whose
    /// record has selection weight 0. Empty unless the snapshot was built at a
    /// boundary at or above `bond_backing_activation_height`, so the default
    /// weight 1 for a key missing from the snapshot is kept below the gate.
    pub(crate) async fn zero_weight_outside_snapshot(
        &self,
        pks: &[PublicKey],
    ) -> std::collections::HashSet<PublicKey> {
        let params = self.config.network.params();
        let boundary = self
            .epoch_state
            .epoch
            .saturating_mul(self.config.network.blocks_per_reward_epoch());
        let mut out = std::collections::HashSet::new();
        if boundary < params.bond_backing_activation_height {
            return out;
        }
        let missing: Vec<&PublicKey> = pks
            .iter()
            .filter(|pk| {
                let h = hash_with_domain(ADDRESS_DOMAIN, pk.as_bytes());
                !self.epoch_state.bond_snapshot.contains_key(&h)
            })
            .collect();
        if missing.is_empty() {
            return out;
        }
        let producers = self.producer_set.read().await;
        for pk in missing {
            let zero = producers.get_by_pubkey(pk).is_some_and(|p| {
                p.selection_weight_at(boundary, params.security_audit_activation_height) == 0
            });
            if zero {
                out.insert(*pk);
            }
        }
        out
    }
}
