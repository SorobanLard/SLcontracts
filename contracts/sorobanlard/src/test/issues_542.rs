// ============================================================
// GET PENDING UPGRADE AFTER A PROPOSAL IS CANCELLED (#542)
// ============================================================
//
// `cancel_upgrade` removes the pending proposal. `get_pending_upgrade` must
// then return `None`, a refused cancel must leave the proposal exactly as it
// was, and nothing unrelated may change.

use super::*;

/// A window longer than the minimum, so the effective ledger is clearly in the future.
const LONG_TIMELOCK: u32 = 50_000;

// ── Success path ────────────────────────────────────────────────────────────

/// Once an authorized cancel runs, the getter reports no pending upgrade.
#[test]
fn test_542_getter_returns_none_after_authorized_cancel() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    assert!(client.get_pending_upgrade().is_some());

    client.cancel_upgrade(&admin, &sec_admin);

    assert!(client.get_pending_upgrade().is_none());
}

/// Both orders of the two admins are authorized to cancel, and both clear the getter.
#[test]
fn test_542_either_order_of_admins_clears_the_getter() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    client.cancel_upgrade(&sec_admin, &admin);
    assert!(client.get_pending_upgrade().is_none());

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[8u8; 32]));
    client.cancel_upgrade(&admin, &sec_admin);
    assert!(client.get_pending_upgrade().is_none());
}

/// A proposal made after a cancel is reported fresh, not the cancelled one.
#[test]
fn test_542_new_proposal_after_cancel_is_reported_not_the_cancelled_one() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    client.cancel_upgrade(&admin, &sec_admin);

    let new_hash = BytesN::from_array(&env, &[8u8; 32]);
    let proposed_at = env.ledger().sequence();
    client.propose_upgrade(&admin, &sec_admin, &new_hash);

    let pending = client.get_pending_upgrade().unwrap();
    assert_eq!(pending.new_wasm_hash, new_hash);
    assert_eq!(pending.proposed_at_ledger, proposed_at);
    assert_eq!(pending.effective_ledger, proposed_at + LONG_TIMELOCK);
}

// ── Boundary values ─────────────────────────────────────────────────────────

/// A second cancel on the now-empty state is refused, and the getter stays `None`.
#[test]
fn test_542_second_cancel_is_refused_and_getter_stays_none() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    client.cancel_upgrade(&admin, &sec_admin);

    let res = client.try_cancel_upgrade(&admin, &sec_admin);
    assert!(res.is_err(), "cancelling with nothing pending must be refused");
    assert!(client.get_pending_upgrade().is_none());
}

/// Advancing past the original effective ledger does not resurrect a cancelled proposal.
#[test]
fn test_542_getter_stays_none_past_the_original_effective_ledger() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let effective_ledger = client.get_pending_upgrade().unwrap().effective_ledger;
    client.cancel_upgrade(&admin, &sec_admin);

    env.ledger().with_mut(|l| {
        l.sequence_number = effective_ledger;
    });

    assert!(client.get_pending_upgrade().is_none());
}

/// Executing an upgrade after a cancel is refused even once the time-lock has elapsed.
#[test]
#[should_panic(expected = "no pending upgrade")]
fn test_542_upgrade_after_cancel_is_refused_past_the_timelock() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let effective_ledger = client.get_pending_upgrade().unwrap().effective_ledger;
    client.cancel_upgrade(&admin, &sec_admin);

    env.ledger().with_mut(|l| {
        l.sequence_number = effective_ledger;
    });
    client.upgrade_contract(&admin, &sec_admin);
}

// ── Authorization ───────────────────────────────────────────────────────────

/// A stranger in either slot cannot cancel, and the pending proposal is untouched.
#[test]
fn test_542_stranger_in_either_slot_is_rejected_and_proposal_kept() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let before = client.get_pending_upgrade().unwrap();
    let random = Address::generate(&env);

    let res = client.try_cancel_upgrade(&random, &sec_admin);
    assert!(res.is_err(), "a stranger in the first slot must be refused");

    let res = client.try_cancel_upgrade(&admin, &random);
    assert!(res.is_err(), "a stranger in the second slot must be refused");

    assert_eq!(client.get_pending_upgrade().unwrap(), before);
}

/// One admin passing themselves twice cannot cancel, and the proposal is kept.
#[test]
fn test_542_single_admin_twice_is_rejected_and_proposal_kept() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let before = client.get_pending_upgrade().unwrap();

    let res = client.try_cancel_upgrade(&admin, &admin);
    assert!(res.is_err(), "a single admin must not cancel a proposal");

    assert_eq!(client.get_pending_upgrade().unwrap(), before);
}

// ── Unrelated state ─────────────────────────────────────────────────────────

/// A cancel changes only the pending proposal: the time-lock, the platform fee,
/// and the treasury and contract balances are all unchanged.
#[test]
fn test_542_cancel_leaves_unrelated_state_alone() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &LONG_TIMELOCK);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));

    let fee_before = client.get_platform_fee(&admin);
    let treasury_balance_before = token_client.balance(&treasury);
    let contract_balance_before = token_client.balance(&contract_id);

    client.cancel_upgrade(&admin, &sec_admin);

    assert!(client.get_pending_upgrade().is_none());
    assert_eq!(client.get_upgrade_timelock(), LONG_TIMELOCK);
    assert_eq!(client.get_platform_fee(&admin), fee_before);
    assert_eq!(token_client.balance(&treasury), treasury_balance_before);
    assert_eq!(token_client.balance(&contract_id), contract_balance_before);
}
