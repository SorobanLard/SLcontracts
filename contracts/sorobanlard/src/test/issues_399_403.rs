// ============================================================
// PAUSED COURSES, INIT LIMITS AND ENROLLMENT COUNTER (#399–#403)
// ============================================================
//
// #399 — a Paused course only returns to Active through `unpause_course`.
// #400 — `max_courses_per_instructor` given to `init` is the cap enforced.
// #402 — `revocation_challenge_period` given to `init` sets the deadline.
// #403 — `total_enrollments` counts successful enrollments and nothing else.

use super::*;

/// Initialise a contract with the given limits. `setup()` uses the same values
/// the contract falls back to when nothing is stored, so it cannot show that
/// the `init` arguments themselves are applied.
///
/// Returns `(env, contract_id, token_id, admin, instructor)`.
fn setup_with_limits(
    max_courses_per_instructor: u32,
    revocation_challenge_period: u32,
) -> (Env, Address, Address, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(SorobanLardContract, ());
    let token_id = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);
    let treasury = Address::generate(&env);
    let instructor = Address::generate(&env);

    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.init(
        &admin,
        &sec_admin,
        &treasury,
        &20u32,
        &max_courses_per_instructor,
        &1000u32,
        &revocation_challenge_period,
    );
    client.add_approved_token(&admin, &token_id);

    (env, contract_id, token_id, admin, instructor)
}

/// Create a student holding enough of the token to enroll.
fn funded_student(env: &Env, token_id: &Address) -> Address {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &1_000_000_000);
    student
}

/// Register a course, panicking if the contract rejects it.
fn register(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    instructor: &Address,
    course_id: &str,
) {
    client.register_course(
        instructor,
        &String::from_str(env, course_id),
        &100_000_000,
        token_id,
        &0u32,
        &None,
        &BytesN::from_array(env, &[1u8; 32]),
        &soroban_sdk::Vec::new(env),
    );
}

/// Attempt the same registration as `register` and report whether it succeeded.
fn can_register(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    instructor: &Address,
    course_id: &str,
) -> bool {
    client
        .try_register_course(
            instructor,
            &String::from_str(env, course_id),
            &100_000_000,
            token_id,
            &0u32,
            &None,
            &BytesN::from_array(env, &[1u8; 32]),
            &soroban_sdk::Vec::new(env),
        )
        .is_ok()
}

// ── #399: leaving the Paused state ───────────────────────────────────────────

/// Time passing does not reactivate a Paused course; `unpause_course` does.
#[test]
fn test_399_paused_course_stays_paused_until_unpaused() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "PAUSED-399-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "PAUSED-399-A",
        100_000_000,
    );
    client.pause_course(&instructor, &course_id);

    for _ in 0..3 {
        env.ledger().with_mut(|l| l.sequence_number += 500);
        assert_eq!(
            client.get_course(&course_id).unwrap().status,
            CourseStatus::Paused
        );
    }

    client.unpause_course(&instructor, &course_id);
    assert_eq!(
        client.get_course(&course_id).unwrap().status,
        CourseStatus::Active
    );
}

/// Enrollment is refused right after the pause and again later. The same
/// student gets in once the course is unpaused, so the pause was the only
/// thing in the way.
#[test]
fn test_399_enrollment_fails_until_course_is_unpaused() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = funded_student(&env, &token_id);

    let course_id = String::from_str(&env, "PAUSED-399-B");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "PAUSED-399-B",
        100_000_000,
    );
    client.pause_course(&instructor, &course_id);

    assert!(client.try_enroll(&student, &course_id).is_err());

    env.ledger().with_mut(|l| l.sequence_number += 1_000);
    assert!(client.try_enroll(&student, &course_id).is_err());
    assert_eq!(
        client.get_course(&course_id).unwrap().status,
        CourseStatus::Paused
    );

    client.unpause_course(&instructor, &course_id);
    client.enroll(&student, &course_id);
    assert!(client
        .get_enrollment(&student, &student, &course_id)
        .is_some());
}

/// After ledger advancement the rejection is still the status check.
#[test]
#[should_panic(expected = "course is not available for enrollment")]
fn test_399_enroll_on_paused_course_panics_after_ledger_advancement() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = funded_student(&env, &token_id);

    let course_id = String::from_str(&env, "PAUSED-399-C");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "PAUSED-399-C",
        100_000_000,
    );
    client.pause_course(&instructor, &course_id);

    env.ledger().with_mut(|l| l.sequence_number += 1_000);
    client.enroll(&student, &course_id);
}

// ── #400: the course cap given to init ───────────────────────────────────────

/// An instructor can fill the cap configured at `init` exactly.
#[test]
fn test_400_registering_exactly_the_init_cap_succeeds() {
    let (env, contract_id, token_id, _admin, instructor) = setup_with_limits(3, 17_280);
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(client.get_max_courses_limit(), 3);

    register(&env, &client, &token_id, &instructor, "CAP-400-A1");
    register(&env, &client, &token_id, &instructor, "CAP-400-A2");
    register(&env, &client, &token_id, &instructor, "CAP-400-A3");

    assert_eq!(client.get_instructor_course_count(&instructor), 3);
}

/// One registration past the cap configured at `init` is rejected.
#[test]
#[should_panic(expected = "instructor has reached the maximum number of course registrations")]
fn test_400_registering_past_the_init_cap_panics() {
    let (env, contract_id, token_id, _admin, instructor) = setup_with_limits(3, 17_280);
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register(&env, &client, &token_id, &instructor, "CAP-400-B1");
    register(&env, &client, &token_id, &instructor, "CAP-400-B2");
    register(&env, &client, &token_id, &instructor, "CAP-400-B3");
    register(&env, &client, &token_id, &instructor, "CAP-400-B4");
}

/// Raising the cap after `init` opens exactly the added room.
#[test]
fn test_400_init_cap_can_be_raised() {
    let (env, contract_id, token_id, admin, instructor) = setup_with_limits(1, 17_280);
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register(&env, &client, &token_id, &instructor, "CAP-400-C1");
    assert!(!can_register(
        &env,
        &client,
        &token_id,
        &instructor,
        "CAP-400-C2",
    ));

    client.update_max_courses_limit(&admin, &2u32);
    assert_eq!(client.get_max_courses_limit(), 2);

    assert!(can_register(
        &env,
        &client,
        &token_id,
        &instructor,
        "CAP-400-C2",
    ));
    assert!(!can_register(
        &env,
        &client,
        &token_id,
        &instructor,
        "CAP-400-C3",
    ));
}

/// Lowering the cap after `init` blocks a registration `init` would allow.
#[test]
#[should_panic(expected = "instructor has reached the maximum number of course registrations")]
fn test_400_init_cap_can_be_lowered() {
    let (env, contract_id, token_id, admin, instructor) = setup_with_limits(3, 17_280);
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register(&env, &client, &token_id, &instructor, "CAP-400-D1");

    client.update_max_courses_limit(&admin, &1u32);
    assert_eq!(client.get_max_courses_limit(), 1);

    register(&env, &client, &token_id, &instructor, "CAP-400-D2");
}

// ── #402: the challenge period given to init ─────────────────────────────────

/// The period from `init` sets the deadline, and a challenge on the last
/// ledger before it restores the certificate.
#[test]
fn test_402_challenge_within_init_period_succeeds() {
    let (env, contract_id, token_id, admin, instructor) = setup_with_limits(50, 25);
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(client.get_revocation_challenge_period(), 25);

    let (student, cert_id) = issue_test_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-402-A",
        "CERT-402-A",
    );

    let revoke_ledger = env.ledger().sequence();
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    assert_eq!(
        client.get_certificate(&admin, &cert_id).revocation_deadline,
        Some(revoke_ledger + 25)
    );

    env.ledger()
        .with_mut(|l| l.sequence_number = revoke_ledger + 24);
    client.challenge_revocation(&student, &cert_id);

    assert!(!client.get_certificate(&admin, &cert_id).revoked);
    assert!(client.verify_certificate(&cert_id));
}

/// Once the period from `init` has elapsed the challenge is refused, long
/// before the 17_280-ledger default would have expired.
#[test]
#[should_panic(expected = "revocation challenge period has expired")]
fn test_402_challenge_outside_init_period_panics() {
    let (env, contract_id, token_id, admin, instructor) = setup_with_limits(50, 25);
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let (student, cert_id) = issue_test_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-402-B",
        "CERT-402-B",
    );

    let revoke_ledger = env.ledger().sequence();
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    env.ledger()
        .with_mut(|l| l.sequence_number = revoke_ledger + 25);
    client.challenge_revocation(&student, &cert_id);
}

// ── #403: the enrollment counter ─────────────────────────────────────────────

/// The counter starts at 0 and moves by one for each student who enrolls.
#[test]
fn test_403_total_enrollments_increments_by_one_per_student() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COUNT-403-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COUNT-403-A",
        100_000_000,
    );
    assert_eq!(client.get_course(&course_id).unwrap().total_enrollments, 0);

    for expected in 1..=3u32 {
        let student = funded_student(&env, &token_id);
        client.enroll(&student, &course_id);
        assert_eq!(
            client.get_course(&course_id).unwrap().total_enrollments,
            expected
        );
    }
}

/// Neither a repeat enrollment nor a student who cannot pay is counted.
#[test]
fn test_403_failed_enrollment_does_not_increment_total_enrollments() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COUNT-403-B");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COUNT-403-B",
        100_000_000,
    );

    // No balance: the token transfer fails.
    let unfunded = Address::generate(&env);
    assert!(client.try_enroll(&unfunded, &course_id).is_err());
    assert_eq!(client.get_course(&course_id).unwrap().total_enrollments, 0);

    let student = funded_student(&env, &token_id);
    client.enroll(&student, &course_id);
    assert_eq!(client.get_course(&course_id).unwrap().total_enrollments, 1);

    // Already enrolled: validation rejects the second attempt.
    assert!(client.try_enroll(&student, &course_id).is_err());
    assert_eq!(client.get_course(&course_id).unwrap().total_enrollments, 1);
}
