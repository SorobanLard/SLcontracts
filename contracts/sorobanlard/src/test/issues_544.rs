// ============================================================
// TIMELOCK REDUCTION DOES NOT SHORTEN A PENDING UPGRADE (#544)
// ============================================================
//
// `set_upgrade_timelock` only governs proposals made after it runs. A pending
// proposal's `effective_ledger` is fixed when it is proposed, so lowering the
// time-lock must not pull that ledger forward. Re-proposing is the only way to
// pick up a new time-lock.

use super::*;

/// A window longer than the minimum, so there is room to reduce it.
const LONG_TIMELOCK: u32 = 50_000;

fn pending_of(env: &Env, contract_id: &Address) -> Option<PendingUpgrade> {
    env.as_contract(contract_id, || {
        env.storage()
            .instance()
            .get::<DataKey, PendingUpgrade>(&DataKey::PendingUpgrade)
    })
}

// ── Success path ────────────────────────────────────────────────────────────

/// Reducing the time-lock to the floor is accepted, and the pending proposal
/// keeps the effective ledger it was given under the longer window.
#[test]
fn test_544_reducing_timelock_keeps_pending_effective_ledger() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    let hash = BytesN::from_array(&env, &[7u8; 32]);
    let proposed_at = env.ledger().sequence();
    client.propose_upgrade(&admin, &sec_admin, &hash);

    client.set_upgrade_timelock(
        &admin,
        &sec_admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );

    assert_eq!(
        client.get_upgrade_timelock(),
        SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS
    );
    let pending = client.get_pending_upgrade().expect("proposal still pending");
    assert_eq!(pending.new_wasm_hash, hash);
    assert_eq!(pending.proposed_at_ledger, proposed_at);
    assert_eq!(pending.effective_ledger, proposed_at + LONG_TIMELOCK);
}

// ── Boundary: the shortened window does not open the upgrade early ──────────

/// Advancing past where the reduced window would have ended is not enough:
/// the upgrade still waits for the original `effective_ledger`.
#[test]
#[should_panic(expected = "upgrade time-lock has not elapsed")]
fn test_544_upgrade_stays_blocked_past_the_reduced_window() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    client.set_upgrade_timelock(
        &admin,
        &sec_admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );

    env.ledger().with_mut(|l| {
        l.sequence_number += SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS;
    });
    client.upgrade_contract(&admin, &sec_admin);
}

/// One ledger before the original `effective_ledger` is still too early.
#[test]
#[should_panic(expected = "upgrade time-lock has not elapsed")]
fn test_544_upgrade_stays_blocked_one_ledger_before_original_effective_ledger() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    client.set_upgrade_timelock(
        &admin,
        &sec_admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );

    let effective_ledger = client.get_pending_upgrade().unwrap().effective_ledger;
    env.ledger().with_mut(|l| {
        l.sequence_number = effective_ledger - 1;
    });
    client.upgrade_contract(&admin, &sec_admin);
}

// ── Authorization and invalid input ─────────────────────────────────────────

/// A stranger cannot reduce the time-lock, and the pending proposal is untouched.
#[test]
fn test_544_unauthorized_reduction_is_rejected_and_pending_is_unchanged() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let before = client.get_pending_upgrade().unwrap();

    let random = Address::generate(&env);
    let res = client.try_set_upgrade_timelock(
        &admin,
        &random,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );
    assert!(res.is_err(), "a non-admin must not reduce the time-lock");

    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
    assert_eq!(client.get_pending_upgrade().unwrap(), before);
}

/// One admin passing themselves twice cannot reduce the time-lock either.
#[test]
fn test_544_single_admin_reduction_is_rejected_and_pending_is_unchanged() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let before = client.get_pending_upgrade().unwrap();

    let res = client.try_set_upgrade_timelock(
        &admin,
        &admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );
    assert!(res.is_err(), "a single admin must not reduce the time-lock");

    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
    assert_eq!(client.get_pending_upgrade().unwrap(), before);
}

/// Going one step below the floor is refused; the time-lock and the pending
/// proposal both stay where they were.
#[test]
fn test_544_reduction_below_the_floor_is_rejected_and_pending_is_unchanged() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let before = client.get_pending_upgrade().unwrap();

    let res = client.try_set_upgrade_timelock(
        &admin,
        &sec_admin,
        &(SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS - 1),
    );
    assert!(res.is_err(), "a time-lock below the floor must be refused");

    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
    assert_eq!(client.get_pending_upgrade().unwrap(), before);
}

// ── Unrelated state and follow-up behaviour ─────────────────────────────────

/// A reduction with nothing pending records no proposal, and does not touch
/// unrelated settings such as the platform fee.
#[test]
fn test_544_reduction_without_pending_creates_no_proposal_and_leaves_fee_alone() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_before = client.get_platform_fee(&admin);

    client.set_upgrade_timelock(
        &admin,
        &sec_admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );

    assert!(client.get_pending_upgrade().is_none());
    assert!(pending_of(&env, &contract_id).is_none());
    assert_eq!(client.get_platform_fee(&admin), fee_before);
}

/// Re-proposing after a reduction is how the new, shorter window takes effect.
#[test]
fn test_544_reproposing_after_reduction_uses_the_reduced_timelock() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    client.set_upgrade_timelock(
        &admin,
        &sec_admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );

    let new_hash = BytesN::from_array(&env, &[8u8; 32]);
    let proposed_at = env.ledger().sequence();
    client.propose_upgrade(&admin, &sec_admin, &new_hash);

    let pending = client.get_pending_upgrade().unwrap();
    assert_eq!(pending.new_wasm_hash, new_hash);
    assert_eq!(pending.proposed_at_ledger, proposed_at);
    assert_eq!(
        pending.effective_ledger,
        proposed_at + SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS
    );
}
