// ============================================================
// PLATFORM PAUSE / UNPAUSE (#452)
// ============================================================
//
// `pause_platform` blocks enrollment; `unpause_platform` restores it.

use super::*;

fn enroll_setup() -> (Env, Address, Address, Address, Address, Address) {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PAUSE",
        100_000_000,
    );
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    (env, contract_id, token_id, admin, instructor, student)
}

/// Pause then unpause: enrollment is blocked, then works again.
#[test]
fn test_452_pause_blocks_and_unpause_restores_enrollment() {
    let (env, contract_id, _token_id, admin, _instructor, student) = enroll_setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course = String::from_str(&env, "COURSE-PAUSE");

    client.pause_platform(&admin);
    assert!(client.try_enroll(&student, &course).is_err());
    assert!(!client.is_enrolled(&student, &course));

    client.unpause_platform(&admin);
    client.enroll(&student, &course);
    assert!(client.is_enrolled(&student, &course));
}

/// Pausing twice and unpausing twice are both harmless.
#[test]
fn test_452_pause_and_unpause_are_idempotent() {
    let (env, contract_id, _token_id, admin, _instructor, student) = enroll_setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course = String::from_str(&env, "COURSE-PAUSE");

    client.pause_platform(&admin);
    client.pause_platform(&admin);
    assert!(client.try_enroll(&student, &course).is_err());

    client.unpause_platform(&admin);
    client.unpause_platform(&admin);
    client.enroll(&student, &course);
    assert!(client.is_enrolled(&student, &course));
}

/// Unpausing a platform that was never paused leaves enrollment working.
#[test]
fn test_452_unpause_without_pause_keeps_enrollment_open() {
    let (env, contract_id, _token_id, admin, _instructor, student) = enroll_setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course = String::from_str(&env, "COURSE-PAUSE");

    client.unpause_platform(&admin);
    client.enroll(&student, &course);
    assert!(client.is_enrolled(&student, &course));
}

/// A non-admin cannot pause the platform.
#[test]
fn test_452_non_admin_cannot_pause() {
    let (env, contract_id, _token_id, _admin, instructor, student) = enroll_setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course = String::from_str(&env, "COURSE-PAUSE");

    assert!(client.try_pause_platform(&instructor).is_err());
    assert!(client.try_pause_platform(&student).is_err());

    // Still open for enrollment.
    client.enroll(&student, &course);
    assert!(client.is_enrolled(&student, &course));
}

/// A non-admin cannot unpause; the platform stays paused.
#[test]
fn test_452_non_admin_cannot_unpause() {
    let (env, contract_id, _token_id, admin, instructor, student) = enroll_setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course = String::from_str(&env, "COURSE-PAUSE");

    client.pause_platform(&admin);
    assert!(client.try_unpause_platform(&instructor).is_err());
    assert!(client.try_unpause_platform(&student).is_err());
    assert!(client.try_enroll(&student, &course).is_err());
}

/// Rejected enrollment during a pause moves no funds and writes no record.
#[test]
fn test_452_pause_leaves_balances_and_records_unchanged() {
    let (env, contract_id, token_id, admin, _instructor, student) = enroll_setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course = String::from_str(&env, "COURSE-PAUSE");
    let token = token::Client::new(&env, &token_id);

    let student_before = token.balance(&student);
    let contract_before = token.balance(&contract_id);

    client.pause_platform(&admin);
    assert!(client.try_enroll(&student, &course).is_err());

    assert_eq!(token.balance(&student), student_before);
    assert_eq!(token.balance(&contract_id), contract_before);
    assert!(!client.is_enrolled(&student, &course));

    // Unpausing alone does not move funds or create enrollments either.
    client.unpause_platform(&admin);
    assert_eq!(token.balance(&student), student_before);
    assert_eq!(token.balance(&contract_id), contract_before);
    assert!(!client.is_enrolled(&student, &course));
}

/// An enrollment made before the pause survives pause and unpause intact.
#[test]
fn test_452_existing_enrollment_survives_pause_cycle() {
    let (env, contract_id, token_id, admin, _instructor, student) = enroll_setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course = String::from_str(&env, "COURSE-PAUSE");
    let token = token::Client::new(&env, &token_id);

    client.enroll(&student, &course);
    let student_after_enroll = token.balance(&student);
    let contract_after_enroll = token.balance(&contract_id);

    client.pause_platform(&admin);
    assert!(client.is_enrolled(&student, &course));
    assert_eq!(token.balance(&student), student_after_enroll);
    assert_eq!(token.balance(&contract_id), contract_after_enroll);

    client.unpause_platform(&admin);
    assert!(client.is_enrolled(&student, &course));
    assert_eq!(token.balance(&student), student_after_enroll);
    assert_eq!(token.balance(&contract_id), contract_after_enroll);
}

/// Batch enrollment is blocked while paused and works after unpause.
#[test]
fn test_452_batch_enroll_blocked_while_paused_then_restored() {
    let (env, contract_id, _token_id, admin, _instructor, student) = enroll_setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course = String::from_str(&env, "COURSE-PAUSE");
    let courses = Vec::from_array(&env, [course.clone()]);

    client.pause_platform(&admin);
    assert!(client.try_batch_enroll(&student, &courses).is_err());
    assert!(!client.is_enrolled(&student, &course));

    client.unpause_platform(&admin);
    client.batch_enroll(&student, &courses);
    assert!(client.is_enrolled(&student, &course));
}
