use super::*;
use crate::node::attestation::commit;

impl Node {
    /// Build block content: coinbase, epoch rewards, genesis VDF registration, mempool txs,
    /// attestation bitfield, and header. Returns `None` if build failed (slot monotonicity
    /// violation or slot boundary crossed during assembly).
    /// Returns (header, transactions, body_bitfield) where body_bitfield holds the
    /// attestation bits and `presence_root` holds their BLAKE3 commitment.
    pub async fn build_block_content(
        &mut self,
        prev_hash: Hash,
        prev_slot: u32,
        height: u64,
        current_slot: u32,
        our_pubkey: PublicKey,
    ) -> Result<Option<(BlockHeader, Vec<Transaction>, Vec<u8>)>> {
        // Build the block — single transaction list used for both merkle root and block body.
        // All transactions MUST be added to the builder BEFORE build(), which computes the
        // merkle root from exactly the transactions that will be in the final block.
        let pool_hash = doli_core::consensus::reward_pool_pubkey_hash();
        let fork_id_activation = self.config.network.params().fork_id_activation_height;
        let pauth_gate = self
            .config
            .network
            .params()
            .inc_i_182_producer_auth_activation_height;
        let fork_id = if height >= fork_id_activation {
            self.current_fork_id()
        } else {
            crypto::Hash::ZERO
        };
        let mut builder = BlockBuilder::new(prev_hash, prev_slot, our_pubkey)
            .with_params(self.params.clone())
            .with_fork_id(fork_id);

        // Coinbase is deferred until after mempool tx inclusion, so that
        // per-byte extra fees from user transactions can be routed to the
        // reward pool via an inflated coinbase amount.
        // See add_coinbase_with_extra() call below.

        if !self.config.network.is_in_genesis(height) {
            // POST-GENESIS: distribute pool at epoch boundaries.
            let blocks_per_epoch = self.config.network.blocks_per_reward_epoch();
            if height > 0 && reward_epoch::is_epoch_start_with(height, blocks_per_epoch) {
                let completed_epoch = (height / blocks_per_epoch) - 1;

                // Skip epoch 0: genesis bonds consumed pool funds, remainder carries to E1.
                // Distributing E0 would create coins from nothing (pool drained by bonds).
                if completed_epoch == 0 {
                    info!("Epoch 0 (genesis): pool remainder carries to E1, no distribution");
                } else {
                    info!(
                        "Epoch {} completed at height {}, distributing pool rewards...",
                        completed_epoch, height
                    );

                    let epoch_outputs = match self.calculate_epoch_rewards(completed_epoch).await {
                        Ok(outputs) => outputs,
                        Err(err) => {
                            warn!(
                                "[INC_I_081_SLOT_ABORT] Refusing to produce block at h={} for completed_epoch={}: {}. \
                                 Skipping slot to avoid emitting epoch-boundary block without EpochReward TX.",
                                height, completed_epoch, err
                            );
                            return Ok(None);
                        }
                    };

                    if !epoch_outputs.is_empty() {
                        let total_reward: u64 = epoch_outputs.iter().map(|(amt, _)| *amt).sum();
                        info!(
                            "Distributing {} total reward to {} qualified producers for epoch {}",
                            total_reward,
                            epoch_outputs.len(),
                            completed_epoch
                        );

                        // Post-activation: include explicit pool UTXO inputs (sorted deterministically).
                        // Pre-activation: empty inputs (pool consumed by side-effect in tx_processing).
                        let pool_inputs = if height
                            >= doli_core::consensus::EPOCH_REWARD_EXPLICIT_INPUTS_HEIGHT
                        {
                            let utxo = self.utxo_set.read().await;
                            let pool_utxos = utxo.get_by_pubkey_hash(&pool_hash);
                            let mut outpoints: Vec<(crypto::Hash, u32)> = pool_utxos
                                .iter()
                                .map(|(op, _)| (op.tx_hash, op.index))
                                .collect();
                            outpoints.sort();
                            outpoints
                        } else {
                            Vec::new()
                        };

                        let coinbase = Transaction::new_epoch_reward_coinbase(
                            pool_inputs,
                            epoch_outputs,
                            height,
                            completed_epoch,
                        );
                        builder.add_transaction(coinbase);
                    } else {
                        debug!(
                            "No qualified producers in epoch {} — pool accumulates to next epoch",
                            completed_epoch
                        );
                    }
                } // else completed_epoch != 0
            }
        }

        // During genesis: include VDF proof Registration TX in EVERY block we produce.
        // Idempotent — derive_genesis_producers_from_chain() deduplicates by public key.
        // Must not use a one-shot flag: orphaned blocks would set it permanently,
        // preventing retry in the canonical chain.
        if let Some(vdf_output_bytes) = self.genesis_vdf_output {
            if self.config.network.is_in_genesis(height) {
                let (bls_pubkey_bytes, bls_pop_bytes) = if let Some(ref bls_kp) = self.bls_key {
                    let pop = bls_kp
                        .proof_of_possession()
                        .expect("PoP signing cannot fail");
                    (
                        bls_kp.public_key().as_bytes().to_vec(),
                        pop.as_bytes().to_vec(),
                    )
                } else {
                    (vec![], vec![])
                };
                let reg_data = RegistrationData {
                    public_key: our_pubkey,
                    epoch: 0,
                    vdf_output: vdf_output_bytes.to_vec(),
                    vdf_proof: vec![],
                    prev_registration_hash: Hash::ZERO,
                    sequence_number: 0,
                    bond_count: 0, // Zero bond — handled at genesis end
                    bls_pubkey: bls_pubkey_bytes,
                    bls_pop: bls_pop_bytes,
                };
                let extra_data = bincode::serialize(&reg_data)
                    .expect("RegistrationData serialization cannot fail");
                let mut reg_tx = Transaction {
                    version: 1,
                    tx_type: TxType::Registration,
                    inputs: vec![],
                    outputs: vec![],
                    extra_data,
                };
                if let Some(kp) = self.producer_key.as_ref().filter(|_| height >= pauth_gate) {
                    doli_core::transaction::sign_producer_auth(
                        &mut reg_tx,
                        &self.params.genesis_hash,
                        kp,
                    );
                }
                builder.add_transaction(reg_tx);
                info!(
                    "Included genesis VDF proof Registration TX in block {} for {}",
                    height,
                    hex::encode(&our_pubkey.as_bytes()[..8])
                );
            }
        }

        // Add transactions from mempool (validate covenant conditions before inclusion)
        // REQ-PROD-001: Time-bounded block building — 60% of slot for TX validation,
        // leaving 40% for VDF, signing, and gossip broadcast.
        // Block data budget: builder policy only — NOT consensus. Large txs
        // stay in mempool for the next block. Gated by
        // large_block_activation_height (INC-I-091): before the AH, blocks stay
        // ~1 MB so they fit the legacy 1 MiB gossip cap and propagate to
        // not-yet-upgraded nodes during a one-by-one rollout; at/after the AH
        // (once the fleet carries the raised gossip cap) blocks may grow to
        // ~2 MB → ~300 TPS.
        let large_block_ah = self.config.network.params().large_block_activation_height;
        let (select_budget, max_block_user_data) = if height >= large_block_ah {
            (
                doli_core::consensus::LARGE_BLOCK_SELECT_BUDGET,
                doli_core::consensus::LARGE_BLOCK_USER_DATA_BUDGET,
            )
        } else {
            (
                doli_core::consensus::LEGACY_BLOCK_SELECT_BUDGET,
                doli_core::consensus::LEGACY_BLOCK_USER_DATA_BUDGET,
            )
        };

        let mempool_txs: Vec<Transaction> = {
            let mempool = self.mempool.read().await;
            mempool.select_for_block(select_budget)
        };
        // INC-I-180 M2 / S1: resolve holdings under the PRODUCER guard, drop it,
        // then enter the loop under the UTXO guard. Holding both would join
        // apply's utxo→producers order to rollback's producers→utxo.
        let mut wd_parity = super::withdrawal_holdings::WithdrawalParity::new(
            height
                >= self
                    .config
                    .network
                    .params()
                    .withdrawal_holdings_gate_activation_height,
            self.config
                .network
                .params()
                .addbond_cap_enforcement_activation_height,
            height,
            super::withdrawal_holdings::VestingGate::at(current_slot, self.config.network),
        );
        // INC-I-203: the AddBond arm has its own activation height, so the
        // producer guard is needed when EITHER arm is live.
        if wd_parity.is_active() || wd_parity.addbond_active() {
            let producers = self.producer_set.read().await;
            wd_parity.load(&producers, &mempool_txs);
            drop(producers);
        }
        let backing_ah = self.config.network.params().bond_backing_activation_height;
        if height >= backing_ah {
            let producers = self.producer_set.read().await;
            wd_parity.load_backing(&producers, &mempool_txs, backing_ah);
        }
        let slash_targets = self.slash_facts(None, height, &mempool_txs).await;
        {
            let deadline = Instant::now() + Duration::from_millis(self.params.slot_duration * 600); // 60% of slot
            let utxo = self.utxo_set.read().await;
            let mut cumulative_user_bytes: usize = 0;
            // self.params has the chainspec overrides (for_network() ignores them)
            let utxo_ctx = validation::ValidationContext::new(
                self.params.clone(),
                self.config.network,
                0,
                height,
            )
            .with_sig_verification_height(self.config.network.params().sig_verification_height)
            .with_encrypted_content_activation_height(
                self.config
                    .network
                    .params()
                    .encrypted_content_activation_height,
            )
            .with_encrypted_content_v2_activation_height(
                self.config
                    .network
                    .params()
                    .encrypted_content_v2_activation_height,
            )
            .with_security_audit_activation_height(
                self.config
                    .network
                    .params()
                    .security_audit_activation_height,
            )
            .with_defi_activation_height(self.config.network.params().defi_activation_height)
            .with_amm_activation_height(self.config.network.params().amm_activation_height)
            .with_inc_i_092_activation_height(
                self.config.network.params().inc_i_092_activation_height,
            )
            .with_inc_i_096_activation_height(
                self.config.network.params().inc_i_096_activation_height,
            )
            // INC-I-173: MUST be set at BOTH this builder site and the apply site
            // in apply_block/tx_processing.rs. If only the builder is wired, the
            // apply path keeps the u64::MAX default and rejects the very block
            // this node just produced — a self-fork (spec F2, both-or-neither).
            .with_inc_i_173_activation_height(
                self.config.network.params().inc_i_173_activation_height,
            )
            .with_bls_key_rotation_activation_height(
                self.config
                    .network
                    .params()
                    .bls_key_rotation_activation_height,
            )
            .with_inc_i_234_activation_height(
                self.config.network.params().inc_i_234_activation_height,
            )
            .with_inc_i_236_block_signature_activation_height(
                self.config
                    .network
                    .params()
                    .inc_i_236_block_signature_activation_height,
            )
            .with_inc_i_255_slashing_activation_height(
                self.config
                    .network
                    .params()
                    .effective_slashing_activation_height(),
            )
            .with_inc_i_257_unbonding(
                self.config
                    .network
                    .params()
                    .inc_i_257_unbonding_activation_height,
                self.config.network.params().unbonding_period,
            )
            .with_inc_i_182_producer_auth(pauth_gate)
            .with_prev_slot(prev_slot)
            .with_slash_targets(slash_targets)
            .with_oracle_activation_height(self.config.network.params().oracle_activation_height)
            .with_oracle_sunset_triggered(
                self.oracle_sunset_triggered
                    .load(std::sync::atomic::Ordering::Acquire),
            );
            let total_mempool = mempool_txs.len();
            let mut included_count = 0usize;
            let mut included_txs: Vec<&Transaction> = Vec::new();
            let mut slash_budget = validation::SlashBlockBudget::default();
            for tx in validation::slashes_first(&mempool_txs, &utxo_ctx) {
                if Instant::now() > deadline {
                    warn!(
                        "Block building deadline reached: including {}/{} mempool TXs",
                        included_count, total_mempool
                    );
                    break;
                }
                // INC-I-217 M6: named rotation verdict before the generic one.
                if let Err(reason) = mempool::rotation_filter::rotation_admissible(tx, &utxo_ctx) {
                    warn!(
                        "Skipping mempool tx {} — rotation not admissible: {}",
                        tx.hash(),
                        reason
                    );
                    continue;
                }
                if let Err(e) = validation::validate_slash_target(tx, &utxo_ctx).and_then(|()| {
                    validation::validate_transaction_with_utxos(tx, &utxo_ctx, &*utxo)
                }) {
                    warn!(
                        "Skipping mempool tx {} — UTXO validation failed: {}",
                        tx.hash(),
                        e
                    );
                    continue;
                }
                // Check UniqueIdIndex for NFT/Pool duplicate IDs.
                // validate_transaction_with_utxos doesn't check this — the check
                // only existed in apply_block, causing a fatal mismatch where the
                // builder includes a TX that apply_block rejects, freezing the chain.
                // See: testnet incident 2026-03-25, NFT token_id poisoned mempool.
                let mut unique_conflict = false;
                for output in &tx.outputs {
                    match output.output_type {
                        doli_core::OutputType::NFT => {
                            if let Some((token_id, _)) = output.nft_metadata() {
                                if utxo.has_unique_id(storage::UID_PREFIX_NFT, &token_id) {
                                    warn!(
                                        "Skipping mempool tx {} — NFT token_id {} already exists",
                                        tx.hash(),
                                        token_id.to_hex()
                                    );
                                    unique_conflict = true;
                                    break;
                                }
                            }
                        }
                        doli_core::OutputType::Pool
                            if tx.tx_type == doli_core::TxType::CreatePool =>
                        {
                            if let Some(meta) = output.pool_metadata() {
                                if utxo.has_unique_id(storage::UID_PREFIX_POOL, &meta.pool_id) {
                                    warn!(
                                        "Skipping mempool tx {} — Pool {} already exists",
                                        tx.hash(),
                                        meta.pool_id.to_hex()
                                    );
                                    unique_conflict = true;
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if unique_conflict {
                    continue;
                }
                // Block data budget: skip tx if it would exceed the gated cap
                let tx_size: usize = tx.outputs.iter().map(|o| o.extra_data.len()).sum::<usize>()
                    + bincode::serialized_size(tx).unwrap_or(0) as usize;
                if cumulative_user_bytes + tx_size > max_block_user_data {
                    debug!(
                        "Block data budget: skipping tx {} ({} bytes, budget {}/{})",
                        tx.hash(),
                        tx_size,
                        cumulative_user_bytes,
                        max_block_user_data
                    );
                    continue;
                }
                if !slash_budget.fits(tx, &utxo_ctx) || slash_budget.spends_accused_bond(tx, &*utxo)
                {
                    debug!(
                        "Skipping {:?} {} — slash cap, accused taken, or bond spend by an accused",
                        tx.tx_type,
                        tx.hash()
                    );
                    continue;
                }
                // INC-I-180 M2 / S1 (INV-PROD-003): last skip gate, so the
                // in-block accounting below counts only what was included.
                if let Err(reason) = wd_parity.allow(tx, &utxo) {
                    warn!(
                        "Skipping mempool tx {} at height {} — holdings gate \
                         would reject the block: {}",
                        tx.hash(),
                        wd_parity.height(),
                        reason
                    );
                    continue;
                }
                wd_parity.accept(tx);
                slash_budget.accept(tx, &utxo_ctx);
                cumulative_user_bytes += tx_size;
                included_count += 1;
                included_txs.push(tx);
                builder.add_transaction(tx.clone());
            }

            // Calculate extra fees from included user transactions only.
            // Protocol-generated transactions (coinbase, epoch rewards, registrations)
            // are NOT counted — only mempool TXs contribute per-byte fees.
            // INC-I-233 F4: same per-tx credit as validate_block_economics.
            let exempt_gate_active =
                height >= self.config.network.params().inc_i_233_activation_height;
            let extra_fees: u64 = included_txs
                .iter()
                .map(|tx| {
                    doli_core::validation::coinbase_credit::tx_coinbase_credit(
                        tx,
                        exempt_gate_active,
                    )
                })
                .sum();

            // Now add coinbase with block reward + extra fees.
            // insert(0, ...) places it at position 0 regardless of when called.
            builder.add_coinbase_with_extra(height, current_slot, pool_hash, extra_fees);
        }

        // Recapture timestamp just before building the block.
        // The original `now` can be 1-2 seconds stale due to async work between capture
        // and here (GSet reads, liveness filtering, VDF, etc). If the stale timestamp
        // maps to a different 2s rank window than the one we passed eligibility for,
        // validation rejects our own block as "invalid producer for slot". Using a fresh
        // timestamp ensures the block's header.timestamp matches the rank window we were
        // actually eligible in.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // Sanity: abort if we crossed into a different slot during production
        if self.params.timestamp_to_slot(now) != current_slot {
            warn!(
                "Slot boundary crossed during block production (started slot {}, now slot {}) - aborting",
                current_slot,
                self.params.timestamp_to_slot(now)
            );
            return Ok(None);
        }

        // Attestation body + presence_root (INC-I-178 D5/D6). Pre-AH the bits are
        // minute attendance over `[base | extra sorted]`; post-AH they are the
        // parent-signature pool projected onto the canonical universe.
        let ah = self.inc_i_178_attestation_bls_activation_height;
        let current_minute = attestation_minute(current_slot);
        let attested: Vec<PublicKey> = self
            .minute_tracker
            .attested_in_minute(current_minute)
            .into_iter()
            .copied()
            .collect();
        let universe = if height >= ah || !attested.is_empty() {
            let producers = self.producer_set.read().await;
            let all_active: Vec<PublicKey> = producers
                .active_producers_at_height(height)
                .iter()
                .map(|p| p.public_key)
                .collect();
            drop(producers);
            commit::encoder_universe_at(ah, height, &self.epoch_state.producer_list, &all_active)
        } else {
            Vec::new()
        };
        let commitment = commit::build_attestation_commitment_at(
            ah,
            height,
            &universe,
            &attested,
            &self.parent_sig_pool,
            &prev_hash,
        );
        // Encoder/decoder index parity stays diagnosable from this line paired with
        // [ATTEST_DECODE] in apply_block/post_commit.rs.
        info!(
            "[ATTEST_ENCODE] h={} base_list={} universe={} attested={} body_bytes={} pool_parents={} pool_sigs={}",
            height,
            self.epoch_state.producer_list.len(),
            universe.len(),
            attested.len(),
            commitment.bitfield.len(),
            self.parent_sig_pool.parent_count(),
            self.parent_sig_pool.total_signatures()
        );
        let body_bitfield = commitment.bitfield;
        self.last_built_aggregate = commitment.aggregate;
        let builder = builder.with_presence_root(commitment.presence_root);

        // Compute missed_producers: which producers were scheduled for skipped slots?
        //
        // Two modes, gated by `inc_i_026_scheduler_activation_height`, SYMMETRIC
        // with resolve_epoch_eligibility in production/scheduling.rs so the
        // "who was scheduled for slot X" lookup uses the same denominator as the
        // scheduler itself.
        //
        //   Pre-activation: effective = epoch_producer_list.filter(|pk| !excluded)
        //   Post-activation: effective = epoch_producer_list
        //
        // Header `missed_producers` remains an on-chain accountability record.
        let inc_i_026_active = height
            >= self
                .config
                .network
                .params()
                .inc_i_026_scheduler_activation_height;
        let _ = inc_i_026_active; // kept until env_loader field is removed
        let missed_producers = {
            let mut missed = Vec::new();
            let slot_gap = current_slot.saturating_sub(prev_slot);
            // Gap > 3 slots = collective downtime (restart/deploy), not individual
            // inactivity. Penalizing missed_producers after a cluster restart causes
            // ERRTX070 (exclusion cap exceeded) → block poison → deadlock.
            //
            // Post-INC-I-026: scheduler is a pure function of epoch_producer_list.
            // No exclusion filter — the list was already filtered at epoch boundary.
            if slot_gap > 1 && slot_gap <= 3 && !self.epoch_state.producer_list.is_empty() {
                let effective: Vec<PublicKey> = self.epoch_state.producer_list.clone();
                if !effective.is_empty() {
                    // Safety cap: max 3 exclusions per block (INC-I-017)
                    const MAX_MISSED_PER_BLOCK: usize = 3;
                    let max_total = self.epoch_state.producer_list.len() / 3;

                    for skipped in (prev_slot + 1)..current_slot {
                        if missed.len() >= MAX_MISSED_PER_BLOCK {
                            break;
                        }
                        if missed.len() >= max_total {
                            break;
                        }
                        let idx = (skipped as usize) % effective.len();
                        let pk = effective[idx];
                        if !missed.contains(&pk) {
                            missed.push(pk);
                        }
                    }
                }
            }
            missed
        };
        if !missed_producers.is_empty() {
            let slot_gap = current_slot.saturating_sub(prev_slot);
            debug!(
                "[LIVENESS] missed_producers: slot_gap={} count={} pks={:?}",
                slot_gap,
                missed_producers.len(),
                missed_producers
                    .iter()
                    .map(|pk| hex::encode(&pk.as_bytes()[..4]))
                    .collect::<Vec<_>>()
            );
        }
        let builder = builder.with_missed_producers(missed_producers);

        // Build header + finalized transaction list. The merkle root is computed from
        // exactly these transactions, guaranteeing header-body consistency.
        let (header, transactions) = match builder.build(now) {
            Some(result) => result,
            None => {
                warn!("Failed to build block - slot monotonicity violation");
                return Ok(None);
            }
        };

        Ok(Some((header, transactions, body_bitfield)))
    }

    // =========================================================================
    // DRAIN PENDING BLOCKS: Process all queued network events before VDF
    //
    // This is the key fix for the propagation race bug. The problem:
    // - VDF computation takes ~550-700ms
    // - During this time, the event loop is blocked (we await spawn_blocking)
    // - Blocks from other producers may arrive in the network channel queue
    // - Without draining, we don't see them until after we've already produced
    //
    // Solution: Non-blocking drain of all pending NewBlock events from the
    // network channel BEFORE starting VDF. This ensures we have the latest
    // chain state before committing to production.
    //
    // The try_next_event() method uses try_recv() which returns immediately
    // if no events are queued, so this adds negligible latency.
    // =========================================================================

    /// Drain pending network events before VDF computation.
    /// Returns `true` if chain advanced (caller should abort production).
    pub async fn drain_pending_events(&mut self, prev_slot: u32, height: u64) -> bool {
        // First, collect pending events (releases borrow of self.network quickly)
        let pending_events: Vec<NetworkEvent> = {
            if let Some(ref mut network) = self.network {
                let mut events = Vec::new();
                // Drain ALL pending events (not just 10)
                // With 20+ nodes, limiting to 10 can leave blocks unprocessed
                while let Some(event) = network.try_next_event() {
                    events.push(event);
                }
                events
            } else {
                Vec::new()
            }
        };

        // Now process collected events (self.network borrow is released)
        if !pending_events.is_empty() {
            let mut block_count = 0;
            for event in pending_events {
                if matches!(event, NetworkEvent::NewBlock(..)) {
                    block_count += 1;
                }
                if let Err(e) = self.handle_network_event(event).await {
                    warn!("Error handling drained event: {}", e);
                }
            }

            if block_count > 0 {
                debug!("Drained {} pending block events before VDF", block_count);

                // Check if chain advanced during drain
                let new_state = self.chain_state.read().await;
                if new_state.best_slot > prev_slot || new_state.best_height >= height {
                    debug!(
                        "Chain advanced during drain (new tip after prev_slot={}) - aborting production",
                        prev_slot
                    );
                    return true; // Chain advanced — abort production
                }
            }
        }

        false // Chain did not advance — continue production
    }

    /// Compute VDF proof for the block header.
    /// Uses hash-chain with dynamically calibrated iterations.
    /// For devnet, VDF is disabled to enable rapid development.
    pub async fn compute_block_vdf(
        &mut self,
        prev_hash: &Hash,
        header: &BlockHeader,
    ) -> Result<(VdfOutput, VdfProof)> {
        if self.config.network.vdf_enabled() {
            // Construct VDF input from block context: prev_hash || tx_root || slot || producer_key
            let vdf_input = construct_vdf_input(
                prev_hash,
                &header.merkle_root,
                header.slot,
                &header.producer,
            );

            // Get network-specific fixed iterations (must match validation)
            let iterations = self.config.network.heartbeat_vdf_iterations();
            info!(
                "Computing hash-chain VDF with {} iterations (network={:?})...",
                iterations, self.config.network
            );

            // Use hash-chain VDF with calibrated iterations
            let vdf_input_clone = vdf_input;
            let vdf_start = std::time::Instant::now();
            let output_bytes =
                tokio::task::spawn_blocking(move || hash_chain_vdf(&vdf_input_clone, iterations))
                    .await
                    .map_err(|e| anyhow::anyhow!("VDF task failed: {}", e))?;
            let vdf_duration = vdf_start.elapsed();

            // Record timing for calibration
            self.vdf_calibrator
                .write()
                .await
                .record_timing(iterations, vdf_duration);

            info!("VDF computed in {:?} (target: ~55ms)", vdf_duration);
            Ok((
                VdfOutput {
                    value: output_bytes.to_vec(),
                },
                VdfProof::empty(), // Hash-chain VDF is self-verifying
            ))
        } else {
            // VDF disabled for this network - use placeholder values
            info!(
                "VDF disabled for {:?} network, using placeholder",
                self.config.network
            );
            Ok((
                VdfOutput {
                    value: prev_hash.as_bytes().to_vec(),
                },
                VdfProof::empty(),
            ))
        }
    }
}
