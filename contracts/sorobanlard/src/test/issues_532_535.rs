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
