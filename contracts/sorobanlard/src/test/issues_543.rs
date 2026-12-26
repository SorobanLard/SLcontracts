// ============================================================
// GET UPGRADE TIMELOCK AFTER AN AUTHORIZED UPDATE (#543)
// ============================================================
//
// `get_upgrade_timelock` must return the value stored by the most recent
// successful `set_upgrade_timelock`. A refused update must leave the stored
// value, any pending proposal, and unrelated state exactly as they were.

use super::*;

/// A window longer than the minimum, so there is room to move in both directions.
const LONG_TIMELOCK: u32 = 50_000;

// ── Success path ────────────────────────────────────────────────────────────

/// Before any update, the getter returns the default window.
#[test]
fn test_543_default_timelock_before_any_update() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(
        client.get_upgrade_timelock(),
        SorobanLardContract::DEFAULT_UPGRADE_TIMELOCK_LEDGERS
    );
}

/// An authorized update is visible to the getter straight away.
#[test]
fn test_543_authorized_update_is_returned_by_getter() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);

    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
}

/// Both orders of the two admins are authorized, and both store the value.
#[test]
fn test_543_either_order_of_admins_updates_the_getter() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&sec_admin, &admin, &LONG_TIMELOCK);
    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);

    client.set_upgrade_timelock(&admin, &sec_admin, &(LONG_TIMELOCK + 1));
    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK + 1);
}

/// The most recent successful update wins, including a move back to the default.
#[test]
fn test_543_latest_authorized_update_wins() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.set_upgrade_timelock(
        &admin,
        &sec_admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );
    assert_eq!(
        client.get_upgrade_timelock(),
        SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS
    );

    client.set_upgrade_timelock(
        &admin,
        &sec_admin,
        &SorobanLardContract::DEFAULT_UPGRADE_TIMELOCK_LEDGERS,
    );
    assert_eq!(
        client.get_upgrade_timelock(),
        SorobanLardContract::DEFAULT_UPGRADE_TIMELOCK_LEDGERS
    );
}

// ── Boundary values ─────────────────────────────────────────────────────────

/// The largest representable window is accepted and returned unchanged.
#[test]
fn test_543_maximum_u32_is_accepted_and_returned() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &u32::MAX);

    assert_eq!(client.get_upgrade_timelock(), u32::MAX);
}

/// One ledger below the floor is refused, and the stored value is untouched.
#[test]
fn test_543_value_one_below_minimum_is_rejected_and_getter_unchanged() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);

    let res = client.try_set_upgrade_timelock(
        &admin,
        &sec_admin,
        &(SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS - 1),
    );
    assert!(res.is_err(), "a value below the minimum must be refused");
    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
}

/// Zero is refused, and the stored value is untouched.
#[test]
fn test_543_zero_is_rejected_and_getter_unchanged() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);

    let res = client.try_set_upgrade_timelock(&admin, &sec_admin, &0u32);
    assert!(res.is_err(), "a zero time-lock must be refused");
    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
}

// ── Authorization ───────────────────────────────────────────────────────────

/// A stranger in either slot is refused, and the stored value is untouched.
#[test]
fn test_543_stranger_in_either_slot_is_rejected_and_getter_unchanged() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    let random = Address::generate(&env);

    let res = client.try_set_upgrade_timelock(
        &random,
        &sec_admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );
    assert!(res.is_err(), "a stranger in the first slot must be refused");

    let res = client.try_set_upgrade_timelock(
        &admin,
        &random,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );
    assert!(res.is_err(), "a stranger in the second slot must be refused");

    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
}

/// One admin passing themselves twice is refused, and the stored value is untouched.
#[test]
fn test_543_single_admin_twice_is_rejected_and_getter_unchanged() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);

    let res = client.try_set_upgrade_timelock(
        &admin,
        &admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );
    assert!(res.is_err(), "a single admin must not update the time-lock");
    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
}

// ── Unrelated state ─────────────────────────────────────────────────────────

/// A successful update changes only the time-lock: the platform fee, the
/// treasury balance and the absence of a pending proposal are all unchanged.
#[test]
fn test_543_authorized_update_leaves_unrelated_state_alone() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let fee_before = client.get_platform_fee(&admin);
    let treasury_balance_before = token_client.balance(&treasury);
    let contract_balance_before = token_client.balance(&contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);

    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
    assert_eq!(client.get_platform_fee(&admin), fee_before);
    assert_eq!(token_client.balance(&treasury), treasury_balance_before);
    assert_eq!(token_client.balance(&contract_id), contract_balance_before);
    assert!(client.get_pending_upgrade().is_none());
}

/// An authorized update does not rewrite an existing proposal.
#[test]
fn test_543_authorized_update_leaves_pending_proposal_alone() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let before = client.get_pending_upgrade().unwrap();

    client.set_upgrade_timelock(&admin, &sec_admin, &(LONG_TIMELOCK + 1));

    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK + 1);
    assert_eq!(client.get_pending_upgrade().unwrap(), before);
}
