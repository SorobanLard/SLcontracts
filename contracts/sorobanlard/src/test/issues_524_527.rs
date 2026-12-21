// ============================================================
// ARBITRATION: TIMEOUT BOUNDARY, QUERY FILTERING, RE-ESCALATION (#524-#527)
// ============================================================

use super::*;

const FZ_FEE: i128 = 10_000_000;

/// Registers and approves `course_id` for `instructor` (fee must already be set).
fn fz_course(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
) {
    register_and_approve_course(env, client, token_id, admin, instructor, course_id, 1_000_000_000);
}

/// Creates a funded student enrolled in `course_id`.
fn fz_student(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    course_id: &str,
) -> Address {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    client.enroll(&student, &String::from_str(env, course_id));
    student
}

fn fz_set_ledger(env: &Env, sequence: u32) {
    env.ledger().with_mut(|l| {
        l.sequence_number = sequence;
    });
}

// ── #527: claim_arbitration_timeout around the timeout ledger ─────────────────

/// Before the timeout ledger the claim is rejected and nothing moves; at the
/// timeout ledger it succeeds and the fee returns to the escalating student.
#[test]
fn test_fz_527_claim_rejected_before_and_allowed_at_timeout_ledger() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-527-A", FZ_FEE,
    );
    let course_id = String::from_str(&env, "FZ-527-A");
    let other = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-527-B", FZ_FEE,
    );
    let other_course = String::from_str(&env, "FZ-527-B");

    client.escalate_to_arbitration(&student, &course_id);
    client.escalate_to_arbitration(&other, &other_course);
    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let timeout_at = case.opened_at_ledger + client.get_arbitration_timeout_ledgers();
    assert_eq!(
        client.get_arbitration_timeout_ledgers(),
        SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS
    );

    let student_before = token_client.balance(&student);
    let contract_before = token_client.balance(&contract_id);

    fz_set_ledger(&env, timeout_at - 1);
    assert!(client
        .try_claim_arbitration_timeout(&student, &course_id)
        .is_err());
    assert_eq!(
        client.get_arbitration_case(&student, &course_id).unwrap().status,
        DisputeStatus::Open
    );
    assert_eq!(token_client.balance(&student), student_before);
    assert_eq!(token_client.balance(&contract_id), contract_before);

    fz_set_ledger(&env, timeout_at);
    env.mock_all_auths_allowing_non_root_auth();
    client.claim_arbitration_timeout(&student, &course_id);

    assert_eq!(
        client.get_arbitration_case(&student, &course_id).unwrap().status,
        DisputeStatus::AutoRefunded
    );
    assert_eq!(token_client.balance(&student), student_before + FZ_FEE);
    assert_eq!(token_client.balance(&contract_id), contract_before - FZ_FEE);

    // The unrelated case is untouched.
    assert_eq!(
        client.get_arbitration_case(&other, &other_course).unwrap().status,
        DisputeStatus::Open
    );
}

/// One ledger after the timeout ledger the claim still succeeds and the
/// refund goes to the student, not the instructor.
#[test]
fn test_fz_527_claim_allowed_after_timeout_ledger() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-527-C", FZ_FEE,
    );
    let course_id = String::from_str(&env, "FZ-527-C");

    client.escalate_to_arbitration(&student, &course_id);
    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let student_before = token_client.balance(&student);
    let instructor_before = token_client.balance(&instructor);

    let after_timeout =
        case.opened_at_ledger + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS + 1;
    fz_set_ledger(&env, after_timeout);
    env.mock_all_auths_allowing_non_root_auth();
    client.claim_arbitration_timeout(&student, &course_id);

    let after = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(after.status, DisputeStatus::AutoRefunded);
    assert_eq!(after.fee_paid, FZ_FEE);
    assert_eq!(token_client.balance(&student), student_before + FZ_FEE);
    assert_eq!(token_client.balance(&instructor), instructor_before);
}

/// Claims for a missing case are rejected even far past any timeout, and a
/// resolved case cannot be claimed after the timeout.
#[test]
fn test_fz_527_claim_rejected_for_missing_or_resolved_case() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-527-D", FZ_FEE,
    );
    let course_id = String::from_str(&env, "FZ-527-D");
    let stranger = Address::generate(&env);

    client.escalate_to_arbitration(&student, &course_id);
    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let timeout_at = case.opened_at_ledger + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS;

    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &student,
        &course_id,
        &false,
        &String::from_str(&env, "INSTRUCTOR_WON"),
    );

    fz_set_ledger(&env, timeout_at + 1_000);
    assert!(client
        .try_claim_arbitration_timeout(&stranger, &course_id)
        .is_err());
    assert!(client
        .try_claim_arbitration_timeout(&student, &course_id)
        .is_err());
    assert_eq!(
        client.get_arbitration_case(&student, &course_id).unwrap().status,
        DisputeStatus::ResolvedForInstructor
    );
}
