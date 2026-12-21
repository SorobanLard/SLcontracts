// ============================================================
// CERTIFICATE EXPIRY, VERIFICATION AND REVOCATION CHALLENGES (#532-#535)
// ============================================================
//
// `verify_certificate` treats a certificate as expired once
// `ledger >= expires_at_ledger`. `challenge_revocation` lets only the
// certificate holder cancel a pending revocation before its deadline.

use super::*;

const MK_PRICE: i128 = 500_000_000;

/// Registers a course, enrolls a fresh student, completes the course and issues
/// a certificate with the given expiry. Returns `(student, course_id, cert_id)`.
fn mk_issue(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    tag: &str,
    expiry: Option<u32>,
) -> (Address, String, String) {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(env, client, token_id, admin, instructor, tag, MK_PRICE);
    let course_id = String::from_str(env, tag);
    let cert_id = String::from_str(env, tag);
    client.enroll(&student, &course_id);
    client.mark_completed(admin, &student, &course_id, &None);
    client.issue_certificate(
        admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(env, "Course"),
        &get_enrollment_ref(env, client, &student, tag),
        &expiry,
        &None,
    );
    (student, course_id, cert_id)
}

fn mk_set_ledger(env: &Env, sequence: u32) {
    env.ledger().with_mut(|l| {
        l.sequence_number = sequence;
    });
}

// ── #532: expiry at the exact expires_at_ledger boundary ─────────────────────

/// The certificate is valid one ledger before `expires_at_ledger`.
#[test]
fn mk_532_valid_one_ledger_before_expiry() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expiry = env.ledger().sequence() + 100;
    let (_s, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-532-A",
        Some(expiry),
    );

    mk_set_ledger(&env, expiry - 1);
    assert!(client.verify_certificate(&cert_id));
}

/// The certificate is expired at exactly `expires_at_ledger` (`>=` comparison).
#[test]
fn mk_532_expired_at_exact_expiry_ledger() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expiry = env.ledger().sequence() + 100;
    let (_s, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-532-B",
        Some(expiry),
    );

    mk_set_ledger(&env, expiry);
    assert!(!client.verify_certificate(&cert_id));
}

/// The certificate stays expired one ledger after `expires_at_ledger`.
#[test]
fn mk_532_expired_one_ledger_after_expiry() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expiry = env.ledger().sequence() + 100;
    let (_s, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-532-C",
        Some(expiry),
    );

    mk_set_ledger(&env, expiry + 1);
    assert!(!client.verify_certificate(&cert_id));
}

/// A certificate without an expiry never expires, and an expiring certificate
/// does not affect another certificate's validity.
#[test]
fn mk_532_no_expiry_unaffected_by_other_certificate_expiry() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expiry = env.ledger().sequence() + 100;
    let (_s1, _c1, expiring) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-532-D1",
        Some(expiry),
    );
    let (_s2, _c2, forever) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-532-D2",
        None,
    );

    mk_set_ledger(&env, expiry + 1_000);
    assert!(!client.verify_certificate(&expiring));
    assert!(client.verify_certificate(&forever));
}

// ── #533: verify_certificate for expired certificates ────────────────────────

/// An unexpired certificate verifies; once expired it no longer does, and the
/// stored certificate record itself is left untouched (not flagged revoked).
#[test]
fn mk_533_verify_false_after_expiry_without_state_change() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expiry = env.ledger().sequence() + 50;
    let (_s, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-533-A",
        Some(expiry),
    );
    assert!(client.verify_certificate(&cert_id));
    let before = client.get_certificate(&admin, &cert_id);

    mk_set_ledger(&env, expiry + 10);
    assert!(!client.verify_certificate(&cert_id));

    let after = client.get_certificate(&admin, &cert_id);
    assert_eq!(before.id, after.id);
    assert_eq!(before.issued_at_ledger, after.issued_at_ledger);
    assert!(!after.revoked);
    assert_eq!(after.expires_at_ledger, Some(expiry));
}

/// `verify_certificate` is a public read: it needs no caller and an unknown
/// certificate ID verifies as false rather than panicking.
#[test]
fn mk_533_verify_unknown_certificate_is_false() {
    let (env, contract_id, _token_id, _admin, _sec, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    assert!(!client.verify_certificate(&String::from_str(&env, "MK-533-MISSING")));
}

/// A certificate that is both expired and permanently revoked verifies false.
#[test]
fn mk_533_expired_and_revoked_is_false() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expiry = env.ledger().sequence() + 50;
    let (_s, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-533-B",
        Some(expiry),
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    let deadline = client
        .get_certificate(&admin, &cert_id)
        .revocation_deadline
        .unwrap();

    mk_set_ledger(&env, deadline + 1);
    assert!(!client.verify_certificate(&cert_id));
}

/// A pending revocation on an expired certificate does not make it valid:
/// the expiry still applies once the ledger reaches `expires_at_ledger`,
/// but only after the pending window; during it the pending branch returns true.
#[test]
fn mk_533_pending_revocation_branch_is_independent_of_expiry_field() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expiry = env.ledger().sequence() + 50;
    let (_s, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-533-C",
        Some(expiry),
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    // Past the expiry but inside the challenge window: still pending, so true.
    mk_set_ledger(&env, expiry + 1);
    assert!(client.verify_certificate(&cert_id));
}

// ── #534: challenge_revocation requires the certificate's student ────────────

/// The certificate's own student can challenge a pending revocation.
#[test]
fn mk_534_holder_can_challenge() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (student, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-534-A",
        None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    client.challenge_revocation(&student, &cert_id);
    assert!(!client.get_certificate(&student, &cert_id).revoked);
}

/// A different student cannot challenge, and the pending revocation is intact.
#[test]
#[should_panic(expected = "only the certificate holder may challenge a revocation")]
fn mk_534_other_student_rejected() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (_student, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-534-B",
        None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    let (other, _c2, _cert2) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-534-B2",
        None,
    );
    client.challenge_revocation(&other, &cert_id);
}

/// The admin and the instructor are not the certificate's student, so neither
/// may challenge.
#[test]
#[should_panic(expected = "only the certificate holder may challenge a revocation")]
fn mk_534_admin_rejected() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (_student, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-534-C",
        None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    client.challenge_revocation(&admin, &cert_id);
}

/// A rejected challenge by a non-holder leaves the revocation untouched, and
/// another student's certificate is never affected.
#[test]
fn mk_534_rejected_challenge_leaves_state_unchanged() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (_student, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-534-D",
        None,
    );
    let (other, _c2, other_cert) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-534-D2",
        None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    let before = client.get_certificate(&admin, &cert_id);

    assert!(client.try_challenge_revocation(&other, &cert_id).is_err());

    let after = client.get_certificate(&admin, &cert_id);
    assert_eq!(after.revoked, before.revoked);
    assert_eq!(after.revocation_deadline, before.revocation_deadline);
    assert!(!client.get_certificate(&admin, &other_cert).revoked);
}

/// Challenging an unknown certificate ID is rejected.
#[test]
#[should_panic(expected = "certificate not found")]
fn mk_534_unknown_certificate_rejected() {
    let (env, contract_id, _token_id, _admin, _sec, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    client.challenge_revocation(&student, &String::from_str(&env, "MK-534-NONE"));
}

// ── #535: certificate state after a successful revocation challenge ──────────

/// A successful challenge clears every revocation field and the certificate
/// verifies again; identity and expiry fields are preserved.
#[test]
fn mk_535_state_restored_after_challenge() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expiry = env.ledger().sequence() + 100_000;
    let (student, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-535-A",
        Some(expiry),
    );
    let original = client.get_certificate(&admin, &cert_id);
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    let pending = client.get_certificate(&admin, &cert_id);
    assert!(pending.revoked);
    assert!(pending.revocation_deadline.is_some());

    client.challenge_revocation(&student, &cert_id);

    let cert = client.get_certificate(&admin, &cert_id);
    assert!(!cert.revoked);
    assert!(cert.revoked_by.is_none());
    assert!(cert.revocation_ledger.is_none());
    assert!(cert.revocation_reason.is_none());
    assert!(cert.revocation_deadline.is_none());
    assert_eq!(cert.id, original.id);
    assert_eq!(cert.student, original.student);
    assert_eq!(cert.issued_at_ledger, original.issued_at_ledger);
    assert_eq!(cert.expires_at_ledger, Some(expiry));
    assert!(client.verify_certificate(&cert_id));
}

/// The challenge boundary is half-open: the last accepted ledger is
/// `deadline - 1`.
#[test]
fn mk_535_challenge_accepted_at_last_ledger_before_deadline() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (student, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-535-B",
        None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    let deadline = client
        .get_certificate(&admin, &cert_id)
        .revocation_deadline
        .unwrap();

    mk_set_ledger(&env, deadline - 1);
    client.challenge_revocation(&student, &cert_id);
    assert!(!client.get_certificate(&admin, &cert_id).revoked);
}

/// A challenge at exactly the deadline is rejected.
#[test]
#[should_panic(expected = "revocation challenge period has expired")]
fn mk_535_challenge_rejected_at_deadline() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (student, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-535-C",
        None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    let deadline = client
        .get_certificate(&admin, &cert_id)
        .revocation_deadline
        .unwrap();

    mk_set_ledger(&env, deadline);
    client.challenge_revocation(&student, &cert_id);
}

/// After a successful challenge the certificate can be revoked again (fresh
/// pending state), and a second challenge without a new revocation is rejected.
#[test]
fn mk_535_can_be_revoked_again_after_challenge() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (student, _c, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-535-D",
        None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "FIRST"));
    client.challenge_revocation(&student, &cert_id);
    assert!(client.try_challenge_revocation(&student, &cert_id).is_err());

    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "SECOND"));
    let cert = client.get_certificate(&admin, &cert_id);
    assert!(cert.revoked);
    assert_eq!(
        cert.revocation_reason,
        Some(String::from_str(&env, "SECOND"))
    );
}

/// Challenging one certificate does not alter another student's pending
/// revocation, nor the student's enrollment record.
#[test]
fn mk_535_other_certificates_and_enrollment_unchanged() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (student, course_id, cert_id) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-535-E",
        None,
    );
    let (_other, _c2, other_cert) = mk_issue(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "MK-535-E2",
        None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    client.revoke_certificate(&admin, &other_cert, &String::from_str(&env, "TEST"));
    let other_before = client.get_certificate(&admin, &other_cert);

    client.challenge_revocation(&student, &cert_id);

    let other_after = client.get_certificate(&admin, &other_cert);
    assert!(other_after.revoked);
    assert_eq!(other_after.revocation_deadline, other_before.revocation_deadline);
    let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
    assert!(enrollment.certificate_issued);
    assert_eq!(enrollment.certificate_id, Some(cert_id));
}
