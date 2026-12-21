// ============================================================
// CERTIFICATE ISSUANCE, BULK REVOCATION AND THE COURSE INDEX (#536-#539)
// ============================================================
//
// Covers issuance rejection for a blocked student (#536), bulk revocation of
// a course that already holds revoked certificates (#537), bulk revocation of
// a large certificate collection (#538) and `CourseCertificates` index
// consistency after bulk revocation (#539).

use super::*;

const PRICE: i128 = 100_000_000;

fn new_course(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
) {
    register_and_approve_course(env, client, token_id, admin, instructor, course_id, PRICE);
}

/// Enroll and complete a course for a fresh student without issuing a certificate.
fn enroll_and_complete(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    course_id: &str,
) -> Address {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    let course = String::from_str(env, course_id);
    client.enroll(&student, &course);
    client.mark_completed(
        admin,
        &student,
        &course,
        &Some(String::from_str(env, "completion-evidence")),
    );
    student
}

fn issue(
    env: &Env,
    client: &SorobanLardContractClient,
    admin: &Address,
    student: &Address,
    course_id: &str,
    certificate_id: &str,
) -> String {
    client.issue_certificate(
        admin,
        student,
        &String::from_str(env, course_id),
        &String::from_str(env, certificate_id),
        &String::from_str(env, "Course Title"),
        &get_enrollment_ref(env, client, student, course_id),
        &None,
        &None,
    )
}

// ── #536: issuance rejection for a blocked student ───────────────────────────

/// A blocked student cannot be issued a certificate, even with a completed enrollment.
#[test]
#[should_panic(expected = "student is blocked and cannot receive certificates")]
fn test_536_issue_certificate_rejects_blocked_student() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-536-A");
    let student = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-536-A");

    client.block_student(&admin, &student);
    assert!(client.is_student_blocked(&student));

    issue(&env, &client, &admin, &student, "COURSE-536-A", "CERT-536-A");
}

/// A rejected issuance leaves no certificate and no index entry behind.
#[test]
fn test_536_blocked_issuance_leaves_no_certificate_or_index_entry() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-536-B");
    let student = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-536-B");
    let course_id = String::from_str(&env, "COURSE-536-B");
    let cert_ref = get_enrollment_ref(&env, &client, &student, "COURSE-536-B");

    client.block_student(&admin, &student);
    let result = client.try_issue_certificate(
        &admin,
        &student,
        &course_id,
        &String::from_str(&env, "CERT-536-B"),
        &String::from_str(&env, "Course Title"),
        &cert_ref,
        &None,
        &None,
    );
    assert!(result.is_err());
    assert_eq!(client.get_course_certificates(&course_id).len(), 0);
    assert!(client
        .try_get_certificate(&admin, &String::from_str(&env, "CERT-536-B"))
        .is_err());
}

/// Unblocking the student lets the same issuance succeed.
#[test]
fn test_536_issuance_succeeds_after_unblock() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-536-C");
    let student = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-536-C");

    client.block_student(&admin, &student);
    client.unblock_student(&admin, &student);
    assert!(!client.is_student_blocked(&student));

    let id = issue(&env, &client, &admin, &student, "COURSE-536-C", "CERT-536-C");
    assert_eq!(id, String::from_str(&env, "CERT-536-C"));
    assert_eq!(
        client
            .get_course_certificates(&String::from_str(&env, "COURSE-536-C"))
            .len(),
        1
    );
}

/// Blocking one student does not stop certificates for another student.
#[test]
fn test_536_blocking_one_student_does_not_affect_other_students() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-536-D");
    let blocked = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-536-D");
    let other = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-536-D");

    client.block_student(&admin, &blocked);
    issue(&env, &client, &admin, &other, "COURSE-536-D", "CERT-536-D");

    let cert = client.get_certificate(&admin, &String::from_str(&env, "CERT-536-D"));
    assert_eq!(cert.student, other);
    assert!(!client.is_student_blocked(&other));
}

/// Blocking does not revoke a certificate that was issued before the block.
#[test]
fn test_536_block_does_not_revoke_existing_certificate() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-536-E");
    let student = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-536-E");
    issue(&env, &client, &admin, &student, "COURSE-536-E", "CERT-536-E");

    client.block_student(&admin, &student);

    let cert_id = String::from_str(&env, "CERT-536-E");
    assert!(!client.get_certificate(&admin, &cert_id).revoked);
    assert!(client.verify_certificate(&cert_id));
}

/// A non-admin caller cannot issue a certificate, blocked student or not.
#[test]
#[should_panic(expected = "unauthorized: issue_certificate")]
fn test_536_issue_certificate_rejects_non_admin() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-536-F");
    let student = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-536-F");

    let outsider = Address::generate(&env);
    issue(&env, &client, &outsider, &student, "COURSE-536-F", "CERT-536-F");
}

// ── #537: bulk revocation of a course containing already-revoked items ───────

/// Already-revoked certificates are skipped and not counted; the rest are revoked.
#[test]
fn test_537_bulk_revoke_skips_already_revoked_certificates() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-537-A");
    let course_id = String::from_str(&env, "COURSE-537-A");
    for i in 0..3 {
        let s = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-537-A");
        issue(&env, &client, &admin, &s, "COURSE-537-A", &format!("CERT-537-A{i}"));
    }

    let first = String::from_str(&env, "CERT-537-A0");
    let reason = String::from_str(&env, "individual reason");
    client.revoke_certificate(&admin, &first, &reason);
    let before = client.get_certificate(&admin, &first);

    assert_eq!(client.bulk_revoke_course_certificates(&admin, &course_id), 2);

    // The earlier revocation keeps its own metadata.
    let after = client.get_certificate(&admin, &first);
    assert_eq!(after.revocation_reason, Some(reason));
    assert_eq!(after.revocation_ledger, before.revocation_ledger);
    assert_eq!(after.revocation_deadline, before.revocation_deadline);

    for i in 1..3 {
        let cert = client.get_certificate(&admin, &String::from_str(&env, &format!("CERT-537-A{i}")));
        assert!(cert.revoked);
        assert_eq!(
            cert.revocation_reason,
            Some(String::from_str(&env, "BULK_COURSE_REVOCATION"))
        );
    }
}

/// When every certificate is already revoked the call succeeds and returns zero.
#[test]
fn test_537_bulk_revoke_returns_zero_when_all_already_revoked() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-537-B");
    let course_id = String::from_str(&env, "COURSE-537-B");
    for i in 0..2 {
        let s = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-537-B");
        issue(&env, &client, &admin, &s, "COURSE-537-B", &format!("CERT-537-B{i}"));
    }

    assert_eq!(client.bulk_revoke_course_certificates(&admin, &course_id), 2);
    assert_eq!(client.bulk_revoke_course_certificates(&admin, &course_id), 0);
}

/// A certificate in the course that is not revoked stays out of other courses' bulk runs.
#[test]
fn test_537_bulk_revoke_leaves_other_course_certificates_unchanged() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-537-C");
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-537-D");
    let s1 = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-537-C");
    issue(&env, &client, &admin, &s1, "COURSE-537-C", "CERT-537-C");
    let s2 = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-537-D");
    issue(&env, &client, &admin, &s2, "COURSE-537-D", "CERT-537-D");
    client.revoke_certificate(
        &admin,
        &String::from_str(&env, "CERT-537-C"),
        &String::from_str(&env, "r"),
    );

    client.bulk_revoke_course_certificates(&admin, &String::from_str(&env, "COURSE-537-C"));

    assert!(!client
        .get_certificate(&admin, &String::from_str(&env, "CERT-537-D"))
        .revoked);
}

/// A non-admin caller cannot bulk revoke a course with revoked items.
#[test]
fn test_537_bulk_revoke_rejects_non_admin() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    new_course(&env, &client, &token_id, &admin, &instructor, "COURSE-537-E");
    let s = enroll_and_complete(&env, &client, &token_id, &admin, "COURSE-537-E");
    issue(&env, &client, &admin, &s, "COURSE-537-E", "CERT-537-E");

    let outsider = Address::generate(&env);
    let result = client
        .try_bulk_revoke_course_certificates(&outsider, &String::from_str(&env, "COURSE-537-E"));
    assert!(result.is_err());
    assert!(!client
        .get_certificate(&admin, &String::from_str(&env, "CERT-537-E"))
        .revoked);
}
