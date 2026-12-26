// ============================================================
// CERTIFICATE READS AFTER REVOCATION (#540)
// ============================================================
//
// `get_certificate` keeps returning a revoked certificate to its student, the
// course instructor, and the admin, and rejects everyone else. Each successful
// read extends the record's persistent TTL. Reads and the revocation itself
// must leave every unrelated record and every balance untouched.

use super::*;

const COURSE: &str = "COURSE-540";
/// Matches the challenge period configured by `setup()`.
const CHALLENGE_PERIOD: u32 = 17_280;

/// Enrolls `student` in `COURSE`, completes it, and issues `cert_id` to them.
fn certify(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    student: &Address,
    cert_id: &str,
) {
    token::StellarAssetClient::new(env, token_id).mint(student, &100_000_000_000);
    let course_id = String::from_str(env, COURSE);
    client.enroll(student, &course_id);
    client.mark_completed(admin, student, &course_id, &None);
    client.issue_certificate(
        admin,
        student,
        &course_id,
        &String::from_str(env, cert_id),
        &String::from_str(env, "Course Title"),
        &get_enrollment_ref(env, client, student, COURSE),
        &None,
        &None,
    );
}

fn revoke(env: &Env, client: &SorobanLardContractClient, admin: &Address, cert_id: &str) {
    client.revoke_certificate(
        admin,
        &String::from_str(env, cert_id),
        &String::from_str(env, "ACADEMIC_DISHONESTY"),
    );
}

// ── Success path ────────────────────────────────────────────────────────────

/// The student reads back the revoked record with every revocation field set.
#[test]
fn test_540_student_reads_revoked_certificate_with_revocation_fields() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        COURSE,
        100_000_000,
    );
    let student = Address::generate(&env);
    certify(&env, &client, &token_id, &admin, &student, "CERT-540-A");

    revoke(&env, &client, &admin, "CERT-540-A");
    let revoked_at = env.ledger().sequence();

    let cert = client.get_certificate(&student, &String::from_str(&env, "CERT-540-A"));
    assert_eq!(cert.id, String::from_str(&env, "CERT-540-A"));
    assert_eq!(cert.student, student);
    assert!(cert.revoked);
    assert_eq!(cert.revoked_by, Some(admin.clone()));
    assert_eq!(cert.revocation_ledger, Some(revoked_at));
    assert_eq!(
        cert.revocation_reason,
        Some(String::from_str(&env, "ACADEMIC_DISHONESTY"))
    );
    assert_eq!(cert.revocation_deadline, Some(revoked_at + CHALLENGE_PERIOD));
}

/// The admin and the course instructor can both read a revoked certificate.
#[test]
fn test_540_admin_and_instructor_can_read_revoked_certificate() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        COURSE,
        100_000_000,
    );
    let student = Address::generate(&env);
    certify(&env, &client, &token_id, &admin, &student, "CERT-540-A");
    revoke(&env, &client, &admin, "CERT-540-A");

    let id = String::from_str(&env, "CERT-540-A");
    assert!(client.get_certificate(&admin, &id).revoked);
    assert!(client.get_certificate(&instructor, &id).revoked);
}

/// A read after revocation extends the record's TTL: the record outlives the
/// expiry it had before the read.
#[test]
fn test_540_read_after_revocation_extends_record_ttl() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        COURSE,
        100_000_000,
    );
    let student = Address::generate(&env);
    certify(&env, &client, &token_id, &admin, &student, "CERT-540-A");
    let id = String::from_str(&env, "CERT-540-A");

    // Issuance extends the record out to `PERSISTENT_TTL_EXTEND_TO` ledgers.
    let issued_at = env.ledger().sequence();
    let original_expiry = issued_at + SorobanLardContract::PERSISTENT_TTL_EXTEND_TO;
    revoke(&env, &client, &admin, "CERT-540-A");

    // Move inside the renewal window: remaining TTL is now below the threshold,
    // so the read must extend it. Refresh the instance too, so the contract
    // itself is still live at the later ledgers.
    env.ledger().with_mut(|l| {
        l.sequence_number = issued_at + 1_000_000;
    });
    client.set_revocation_challenge_period(&admin, &CHALLENGE_PERIOD);
    assert!(client.get_certificate(&student, &id).revoked);

    // Past the original expiry, the record is still readable.
    env.ledger().with_mut(|l| {
        l.sequence_number = original_expiry + 1;
    });
    let cert = client.get_certificate(&student, &id);
    assert!(cert.revoked);
    assert_eq!(cert.id, id);
}

// ── Boundary values ─────────────────────────────────────────────────────────

/// The revoked record stays readable on the challenge deadline and after it.
#[test]
fn test_540_revoked_certificate_readable_at_and_after_challenge_deadline() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        COURSE,
        100_000_000,
    );
    let student = Address::generate(&env);
    certify(&env, &client, &token_id, &admin, &student, "CERT-540-A");
    let id = String::from_str(&env, "CERT-540-A");
    revoke(&env, &client, &admin, "CERT-540-A");

    let deadline = client
        .get_certificate(&admin, &id)
        .revocation_deadline
        .unwrap();

    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });
    assert!(client.get_certificate(&student, &id).revoked);

    env.ledger().with_mut(|l| {
        l.sequence_number = deadline + 1;
    });
    let cert = client.get_certificate(&student, &id);
    assert!(cert.revoked);
    assert_eq!(cert.revocation_deadline, Some(deadline));
}

/// A certificate ID that was never issued is still not found after a revocation.
#[test]
#[should_panic(expected = "certificate not found")]
fn test_540_unknown_id_is_not_found_after_revocation() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        COURSE,
        100_000_000,
    );
    let student = Address::generate(&env);
    certify(&env, &client, &token_id, &admin, &student, "CERT-540-A");
    revoke(&env, &client, &admin, "CERT-540-A");

    client.get_certificate(&admin, &String::from_str(&env, "CERT-540-MISSING"));
}

// ── Authorization ───────────────────────────────────────────────────────────

/// A stranger cannot read a revoked certificate.
#[test]
#[should_panic(expected = "unauthorized")]
fn test_540_stranger_cannot_read_revoked_certificate() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        COURSE,
        100_000_000,
    );
    let student = Address::generate(&env);
    certify(&env, &client, &token_id, &admin, &student, "CERT-540-A");
    revoke(&env, &client, &admin, "CERT-540-A");

    let stranger = Address::generate(&env);
    client.get_certificate(&stranger, &String::from_str(&env, "CERT-540-A"));
}

/// A stranger cannot revoke, so the certificate stays valid and the read shows it.
#[test]
fn test_540_stranger_cannot_revoke_and_certificate_stays_valid() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        COURSE,
        100_000_000,
    );
    let student = Address::generate(&env);
    certify(&env, &client, &token_id, &admin, &student, "CERT-540-A");
    let id = String::from_str(&env, "CERT-540-A");

    let stranger = Address::generate(&env);
    let res = client.try_revoke_certificate(
        &stranger,
        &id,
        &String::from_str(&env, "ACADEMIC_DISHONESTY"),
    );
    assert!(res.is_err(), "a non-admin revocation must be refused");

    let cert = client.get_certificate(&student, &id);
    assert!(!cert.revoked);
    assert_eq!(cert.revoked_by, None);
    assert_eq!(cert.revocation_ledger, None);
    assert_eq!(cert.revocation_deadline, None);
}

// ── Unrelated state ─────────────────────────────────────────────────────────

/// Revoking one certificate and reading it leaves a sibling certificate, the
/// sibling's enrollment, the course index, and every balance unchanged.
#[test]
fn test_540_revocation_and_read_leave_unrelated_records_and_balances_unchanged() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        COURSE,
        100_000_000,
    );
    let revoked_student = Address::generate(&env);
    let sibling = Address::generate(&env);
    certify(&env, &client, &token_id, &admin, &revoked_student, "CERT-540-A");
    certify(&env, &client, &token_id, &admin, &sibling, "CERT-540-B");

    let token = token::TokenClient::new(&env, &token_id);
    let balances = || {
        [
            token.balance(&revoked_student),
            token.balance(&sibling),
            token.balance(&instructor),
            token.balance(&treasury),
            token.balance(&contract_id),
        ]
    };
    let balances_before = balances();

    let course_id = String::from_str(&env, COURSE);
    let sibling_id = String::from_str(&env, "CERT-540-B");
    let sibling_before = client.get_certificate(&admin, &sibling_id);
    let enrollment_before = client.get_enrollment(&sibling, &sibling, &course_id).unwrap();
    let index_before = client.get_course_certificates(&course_id);

    revoke(&env, &client, &admin, "CERT-540-A");
    client.get_certificate(&revoked_student, &String::from_str(&env, "CERT-540-A"));

    let sibling_after = client.get_certificate(&admin, &sibling_id);
    assert!(!sibling_after.revoked);
    assert_eq!(sibling_after.revoked_by, None);
    assert_eq!(sibling_after.revocation_ledger, None);
    assert_eq!(sibling_after.revocation_deadline, None);
    assert_eq!(sibling_after.id, sibling_before.id);
    assert_eq!(sibling_after.student, sibling_before.student);
    assert_eq!(sibling_after.course_id, sibling_before.course_id);
    assert_eq!(sibling_after.issued_at_ledger, sibling_before.issued_at_ledger);

    let enrollment_after = client.get_enrollment(&sibling, &sibling, &course_id).unwrap();
    assert_eq!(enrollment_after.completed, enrollment_before.completed);
    assert_eq!(
        enrollment_after.certificate_issued,
        enrollment_before.certificate_issued
    );
    assert_eq!(enrollment_after.certificate_id, enrollment_before.certificate_id);
    assert_eq!(client.get_course_certificates(&course_id), index_before);

    assert_eq!(balances(), balances_before);
}
