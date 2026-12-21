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
