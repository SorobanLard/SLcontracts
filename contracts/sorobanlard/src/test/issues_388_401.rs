// ============================================================
// CERTIFICATE REFERENCE, ADMIN EXPIRY, REJECTION AND REFUND WINDOW
// (#388, #395, #396, #401)
// ============================================================
//
// #388 — a certificate carries the `enrollment_reference` it was issued with.
// #395 — an expired admin is blocked, and `accept_admin` resets the clock.
// #396 — an instructor cannot reject their own course.
// #401 — the refund window passed to `init` is the one refunds are held to.

use super::*;

// ── #388: the enrollment reference on a certificate ─────────────────────────

/// Enroll a fresh student in `course_id`, complete the course and issue
/// `certificate_id` carrying `enrollment_reference`. Returns the student.
fn issue_certificate_with_reference(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    course_id: &String,
    certificate_id: &String,
    enrollment_reference: &String,
) -> Address {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);

    client.enroll(&student, course_id);
    client.mark_completed(admin, &student, course_id, &None);
    client.issue_certificate(
        admin,
        &student,
        course_id,
        certificate_id,
        &String::from_str(env, "Reference Course"),
        enrollment_reference,
        &None,
        &None,
    );

    student
}

/// The backend's reference comes back from `get_certificate`, and it is the
/// caller's value rather than the `enrollment_ref` generated at enrollment.
#[test]
fn test_388_get_certificate_returns_the_enrollment_reference_set_at_issuance() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-388-A",
        1_000_000_000,
    );

    let certificate_id = String::from_str(&env, "CERT-388-A");
    let reference = String::from_str(&env, "backend-enrollment-388");
    let student = issue_certificate_with_reference(
        &env,
        &client,
        &token_id,
        &admin,
        &String::from_str(&env, "COURSE-388-A"),
        &certificate_id,
        &reference,
    );

    let certificate = client.get_certificate(&student, &certificate_id);
    assert_eq!(certificate.enrollment_reference, reference);
    assert_ne!(
        certificate.enrollment_reference,
        get_enrollment_ref(&env, &client, &student, "COURSE-388-A"),
        "the on-chain enrollment ref must not replace the backend's"
    );
}

/// The reference is free-form: case, whitespace, punctuation, non-ASCII text and
/// the full 256-byte maximum all survive storage byte for byte.
#[test]
fn test_388_enrollment_reference_is_returned_unchanged() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-388-B",
        1_000_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-388-B");

    // Distinct ends, so a reference cut short at either side would not match.
    let longest = format!("<{:x>254}>", "");
    assert_eq!(longest.len(), 256);

    for (certificate_id, reference) in [
        ("CERT-388-B1", "550E8400-e29b-41d4-A716-446655440000"),
        ("CERT-388-B2", "  padded / Mixed_Case:#42?  "),
        ("CERT-388-B3", "référence-学习"),
        ("CERT-388-B4", longest.as_str()),
    ] {
        let certificate_id = String::from_str(&env, certificate_id);
        let reference = String::from_str(&env, reference);
        issue_certificate_with_reference(
            &env,
            &client,
            &token_id,
            &admin,
            &course_id,
            &certificate_id,
            &reference,
        );

        assert_eq!(
            client
                .get_certificate(&admin, &certificate_id)
                .enrollment_reference,
            reference
        );
    }
}

// ── #395: the admin expiry ──────────────────────────────────────────────────

/// The expiry is stored, and the admin keeps working up to the last ledger
/// before it.
#[test]
fn test_395_admin_operations_succeed_until_the_expiry_ledger() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let expires_at = env.ledger().sequence() + 100;
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at));
    assert_eq!(client.get_admin_expiry(), Some(expires_at));

    env.ledger().with_mut(|l| l.sequence_number = expires_at - 1);

    client.update_default_fee(&admin, &25u32);
    assert_eq!(client.get_platform_fee(&admin), 25);
}

/// Once the ledger is past the expiry the same call is refused.
#[test]
#[should_panic(expected = "admin role has expired")]
fn test_395_admin_operations_panic_after_the_expiry_ledger() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let expires_at = env.ledger().sequence() + 100;
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at));

    env.ledger().with_mut(|l| l.sequence_number = expires_at + 1);

    client.update_default_fee(&admin, &25u32);
}

/// A pair nominated before the expiry can accept after it, and does not inherit
/// the expiry that blocked the outgoing admin.
#[test]
fn test_395_accept_admin_resets_the_expiry_clock() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let expires_at = env.ledger().sequence() + 100;
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at));

    let new_admin = Address::generate(&env);
    let new_sec_admin = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec_admin);
    assert_eq!(
        client.get_admin_expiry(),
        Some(expires_at),
        "a nomination alone does not reset the clock"
    );

    env.ledger().with_mut(|l| l.sequence_number = expires_at + 1);
    assert!(
        client.try_update_default_fee(&admin, &25u32).is_err(),
        "the outgoing admin has expired"
    );

    client.accept_admin(&new_admin, &new_sec_admin);
    assert_eq!(client.get_admin_expiry(), None);

    client.update_default_fee(&new_admin, &25u32);
    assert_eq!(client.get_platform_fee(&new_admin), 25);
}

// ── #396: rejection is not the instructor's to make ─────────────────────────

/// Register `course_id` for `instructor` and leave it Pending.
fn register_pending_course(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    instructor: &Address,
    course_id: &String,
) {
    client.register_course(
        instructor,
        course_id,
        &1_000_000_000,
        token_id,
        &0u32,
        &None,
        &BytesN::from_array(env, &[1u8; 32]),
        &soroban_sdk::Vec::new(env),
    );
}

/// The instructor signs for themselves, but holds no say in the review.
#[test]
#[should_panic(expected = "unauthorized: reject_course - caller is not admin or approver")]
fn test_396_instructor_cannot_reject_their_own_course() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-396-A");
    register_pending_course(&env, &client, &token_id, &instructor, &course_id);

    client.reject_course(
        &instructor,
        &course_id,
        &String::from_str(&env, "changed my mind"),
    );
}

/// A refused rejection leaves the course where it was, still awaiting review.
#[test]
fn test_396_unauthorized_rejection_leaves_the_course_pending() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-396-B");
    register_pending_course(&env, &client, &token_id, &instructor, &course_id);

    let reason = String::from_str(&env, "not mine to reject");
    for caller in [&instructor, &Address::generate(&env)] {
        assert!(client
            .try_reject_course(caller, &course_id, &reason)
            .is_err());
    }

    let course = client.get_course(&course_id).expect("course exists");
    assert_eq!(course.status, CourseStatus::Pending);
}

/// The admin can reject a pending course whoever registered it.
#[test]
fn test_396_admin_can_reject_any_pending_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let other_instructor = Address::generate(&env);
    for (course_id, owner) in [
        ("COURSE-396-C", &instructor),
        ("COURSE-396-D", &other_instructor),
    ] {
        let course_id = String::from_str(&env, course_id);
        register_pending_course(&env, &client, &token_id, owner, &course_id);

        client.reject_course(&admin, &course_id, &String::from_str(&env, "low quality"));

        let course = client.get_course(&course_id).expect("course exists");
        assert_eq!(course.status, CourseStatus::Rejected);
    }
}

// ── #401: the refund window init was given ──────────────────────────────────

/// Init a contract with `refund_window`, enroll a student in `course_id` and
/// request a refund `elapsed` ledgers later. `setup()` is no use here: it always
/// passes 1000, which is also the fallback when nothing is stored.
fn request_refund_with_init_window(
    refund_window: u32,
    elapsed: u32,
    course_id: &str,
) -> RefundRequest {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(SorobanLardContract, ());
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_id = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();

    let admin = Address::generate(&env);
    client.init(
        &admin,
        &Address::generate(&env),
        &Address::generate(&env),
        &20u32,
        &50u32,
        &refund_window,
        &17_280u32,
    );
    client.add_approved_token(&admin, &token_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &Address::generate(&env),
        course_id,
        1_000_000_000,
    );

    let course_id = String::from_str(&env, course_id);
    client.enroll(&student, &course_id);
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .expect("student is enrolled");
    assert_eq!(
        enrollment.refund_window_ledgers, refund_window,
        "the enrollment records the window passed to init"
    );

    env.ledger().with_mut(|l| l.sequence_number += elapsed);
    client.request_refund(&student, &course_id);

    client
        .get_refund_request(&student, &course_id)
        .expect("a refund request is recorded")
}

/// 1,400 ledgers is past the 1000-ledger fallback, so only the 1,500 passed to
/// init can let this request through.
#[test]
fn test_401_refund_within_the_init_window_succeeds() {
    let request = request_refund_with_init_window(1_500, 1_400, "COURSE-401-A");

    assert_eq!(request.status, RefundStatus::Pending);
}

/// 51 ledgers is well inside the fallback, so only the 50 passed to init can
/// refuse this request.
#[test]
#[should_panic(expected = "refund window has expired")]
fn test_401_refund_outside_the_init_window_panics() {
    request_refund_with_init_window(50, 51, "COURSE-401-B");
}
