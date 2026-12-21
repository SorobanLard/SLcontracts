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

// ── #526: get_arbitration_cases_by_student ────────────────────────────────────

/// A student's query returns exactly their own cases in escalation order and
/// none belonging to other students.
#[test]
fn test_fz_526_by_student_returns_only_matching_student_cases() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let alice = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-526-A", FZ_FEE,
    );
    fz_course(&env, &client, &token_id, &admin, &instructor, "FZ-526-B");
    fz_course(&env, &client, &token_id, &admin, &instructor, "FZ-526-C");
    let (a, b, c) = (
        String::from_str(&env, "FZ-526-A"),
        String::from_str(&env, "FZ-526-B"),
        String::from_str(&env, "FZ-526-C"),
    );
    client.enroll(&alice, &b);
    let bob = fz_student(&env, &client, &token_id, "FZ-526-A");
    client.enroll(&bob, &c);
    let carol = fz_student(&env, &client, &token_id, "FZ-526-C");

    client.escalate_to_arbitration(&alice, &a);
    client.escalate_to_arbitration(&bob, &a);
    client.escalate_to_arbitration(&alice, &b);
    client.escalate_to_arbitration(&bob, &c);

    let alice_cases = client.get_arbitration_cases_by_student(&alice);
    assert_eq!(alice_cases.len(), 2);
    assert_eq!(alice_cases.get(0).unwrap().course_id, a);
    assert_eq!(alice_cases.get(1).unwrap().course_id, b);
    for case in alice_cases.iter() {
        assert_eq!(case.caller, alice);
    }

    let bob_cases = client.get_arbitration_cases_by_student(&bob);
    assert_eq!(bob_cases.len(), 2);
    assert_eq!(bob_cases.get(0).unwrap().course_id, a);
    assert_eq!(bob_cases.get(1).unwrap().course_id, c);
    for case in bob_cases.iter() {
        assert_eq!(case.caller, bob);
    }

    // A student who never escalated, and an unknown address, get empty lists.
    assert_eq!(client.get_arbitration_cases_by_student(&carol).len(), 0);
    let nobody = Address::generate(&env);
    assert_eq!(client.get_arbitration_cases_by_student(&nobody).len(), 0);
}

/// The student query is read-only, needs no auth, keeps resolved cases and
/// reflects their new status without disturbing other students' lists.
#[test]
fn test_fz_526_by_student_keeps_resolved_cases_and_leaves_others_unchanged() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let alice = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-526-D", FZ_FEE,
    );
    let course_id = String::from_str(&env, "FZ-526-D");
    let bob = fz_student(&env, &client, &token_id, "FZ-526-D");

    client.escalate_to_arbitration(&alice, &course_id);
    client.escalate_to_arbitration(&bob, &course_id);
    let bob_before = client.get_arbitration_cases_by_student(&bob);

    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &alice,
        &course_id,
        &true,
        &String::from_str(&env, "STUDENT_WON"),
    );

    let alice_cases = client.get_arbitration_cases_by_student(&alice);
    assert_eq!(alice_cases.len(), 1);
    assert_eq!(
        alice_cases.get(0).unwrap().status,
        DisputeStatus::ResolvedForStudent
    );
    assert_eq!(client.get_arbitration_cases_by_student(&bob), bob_before);
    assert_eq!(
        bob_before.get(0).unwrap().status,
        DisputeStatus::Open
    );
}

// ── #525: get_arbitration_cases_by_course ─────────────────────────────────────

/// A course query returns exactly the cases opened for that course, in
/// escalation order, and none from other courses.
#[test]
fn test_fz_525_by_course_returns_only_matching_course_cases() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let alice = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-525-A", FZ_FEE,
    );
    fz_course(&env, &client, &token_id, &admin, &instructor, "FZ-525-B");
    fz_course(&env, &client, &token_id, &admin, &instructor, "FZ-525-C");
    let (a, b, c) = (
        String::from_str(&env, "FZ-525-A"),
        String::from_str(&env, "FZ-525-B"),
        String::from_str(&env, "FZ-525-C"),
    );
    let bob = fz_student(&env, &client, &token_id, "FZ-525-A");
    client.enroll(&alice, &b);
    client.enroll(&bob, &b);

    client.escalate_to_arbitration(&alice, &a);
    client.escalate_to_arbitration(&alice, &b);
    client.escalate_to_arbitration(&bob, &a);
    client.escalate_to_arbitration(&bob, &b);

    let a_cases = client.get_arbitration_cases_by_course(&a);
    assert_eq!(a_cases.len(), 2);
    assert_eq!(a_cases.get(0).unwrap().caller, alice);
    assert_eq!(a_cases.get(1).unwrap().caller, bob);
    for case in a_cases.iter() {
        assert_eq!(case.course_id, a);
    }

    let b_cases = client.get_arbitration_cases_by_course(&b);
    assert_eq!(b_cases.len(), 2);
    assert_eq!(b_cases.get(0).unwrap().caller, alice);
    assert_eq!(b_cases.get(1).unwrap().caller, bob);
    for case in b_cases.iter() {
        assert_eq!(case.course_id, b);
    }

    // A course without disputes and an unknown course give empty lists.
    assert_eq!(client.get_arbitration_cases_by_course(&c).len(), 0);
    let unknown = String::from_str(&env, "FZ-525-NONE");
    assert_eq!(client.get_arbitration_cases_by_course(&unknown).len(), 0);
}

/// Resolving or auto-refunding a case keeps it in the course list with its new
/// status, and cases of other courses are unchanged.
#[test]
fn test_fz_525_by_course_reflects_status_changes_without_touching_other_courses() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let alice = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-525-D", FZ_FEE,
    );
    fz_course(&env, &client, &token_id, &admin, &instructor, "FZ-525-E");
    let (d, e) = (
        String::from_str(&env, "FZ-525-D"),
        String::from_str(&env, "FZ-525-E"),
    );
    let bob = fz_student(&env, &client, &token_id, "FZ-525-D");
    client.enroll(&alice, &e);

    client.escalate_to_arbitration(&alice, &d);
    client.escalate_to_arbitration(&bob, &d);
    client.escalate_to_arbitration(&alice, &e);
    let e_before = client.get_arbitration_cases_by_course(&e);

    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &alice,
        &d,
        &false,
        &String::from_str(&env, "INSTRUCTOR_WON"),
    );
    let opened = client.get_arbitration_case(&bob, &d).unwrap().opened_at_ledger;
    fz_set_ledger(
        &env,
        opened + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS,
    );
    client.claim_arbitration_timeout(&bob, &d);

    let d_cases = client.get_arbitration_cases_by_course(&d);
    assert_eq!(d_cases.len(), 2);
    assert_eq!(d_cases.get(0).unwrap().status, DisputeStatus::ResolvedForInstructor);
    assert_eq!(d_cases.get(1).unwrap().status, DisputeStatus::AutoRefunded);
    assert_eq!(client.get_arbitration_cases_by_course(&e), e_before);
    assert_eq!(e_before.get(0).unwrap().status, DisputeStatus::Open);
}

// ── #524: re-escalation after a prior case is resolved ────────────────────────
//
// `escalate_to_arbitration` only rejects a duplicate while the existing case is
// `Open`. After resolution (or auto-refund) the same (caller, course) may
// escalate again: the record is overwritten and the indexes stay de-duplicated.

/// While a case is open a second escalation is rejected and charges nothing.
#[test]
fn test_fz_524_duplicate_escalation_rejected_while_open() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-524-A", FZ_FEE,
    );
    let course_id = String::from_str(&env, "FZ-524-A");

    client.escalate_to_arbitration(&student, &course_id);
    let balance = token_client.balance(&student);

    assert!(client
        .try_escalate_to_arbitration(&student, &course_id)
        .is_err());
    assert_eq!(token_client.balance(&student), balance);
    assert_eq!(client.get_arbitration_cases_by_student(&student).len(), 1);
}

/// After resolution the same student may escalate again: a fresh Open case
/// replaces the old record, a second fee is charged, and no duplicate index
/// entries appear. Other students' cases are unchanged.
#[test]
fn test_fz_524_reescalation_allowed_after_resolution_overwrites_record() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-524-B", FZ_FEE,
    );
    let course_id = String::from_str(&env, "FZ-524-B");
    let other = fz_student(&env, &client, &token_id, "FZ-524-B");

    client.escalate_to_arbitration(&student, &course_id);
    client.escalate_to_arbitration(&other, &course_id);
    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &student,
        &course_id,
        &true,
        &String::from_str(&env, "STUDENT_WON"),
    );
    assert_eq!(
        client.get_arbitration_case(&student, &course_id).unwrap().status,
        DisputeStatus::ResolvedForStudent
    );

    let balance = token_client.balance(&student);
    let other_case = client.get_arbitration_case(&other, &course_id).unwrap();
    fz_set_ledger(&env, 500);
    client.escalate_to_arbitration(&student, &course_id);

    let reopened = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(reopened.status, DisputeStatus::Open);
    assert_eq!(reopened.opened_at_ledger, 500);
    assert_eq!(reopened.fee_paid, FZ_FEE);
    assert_eq!(reopened.resolved_by, None);
    assert_eq!(token_client.balance(&student), balance - FZ_FEE);

    assert_eq!(client.get_arbitration_cases_by_student(&student).len(), 1);
    assert_eq!(client.get_arbitration_cases_by_course(&course_id).len(), 2);
    assert_eq!(client.get_arbitration_case(&other, &course_id).unwrap(), other_case);

    // The reopened case is open again, so a further duplicate is rejected.
    assert!(client
        .try_escalate_to_arbitration(&student, &course_id)
        .is_err());
}

/// An auto-refunded case can likewise be escalated again.
#[test]
fn test_fz_524_reescalation_allowed_after_auto_refund() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "FZ-524-C", FZ_FEE,
    );
    let course_id = String::from_str(&env, "FZ-524-C");

    client.escalate_to_arbitration(&student, &course_id);
    let opened = client.get_arbitration_case(&student, &course_id).unwrap().opened_at_ledger;
    let timeout_at = opened + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS;
    fz_set_ledger(&env, timeout_at);
    env.mock_all_auths_allowing_non_root_auth();
    client.claim_arbitration_timeout(&student, &course_id);

    client.escalate_to_arbitration(&student, &course_id);
    let reopened = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(reopened.status, DisputeStatus::Open);
    assert_eq!(reopened.opened_at_ledger, timeout_at);
    assert_eq!(client.get_arbitration_cases_by_course(&course_id).len(), 1);
}
