// ============================================================
// TESTS FOR #528-#531 (certificate access after revocation, arbitration)
// ============================================================

use super::*;

fn rdj_issue_cert(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course: &str,
    cert: &str,
) -> (Address, String) {
    register_and_approve_course(env, client, token_id, admin, instructor, course, 600_000_000);
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    let course_id = String::from_str(env, course);
    let cert_id = String::from_str(env, cert);
    client.enroll(&student, &course_id);
    client.mark_completed(
        admin,
        &student,
        &course_id,
        &Some(String::from_str(env, "evidence_hash")),
    );
    client.issue_certificate(
        admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(env, "Title"),
        &get_enrollment_ref(env, client, &student, course),
        &None,
        &None,
    );
    (student, cert_id)
}

// ── #531 get_certificate authorization when revoked ──────────────────────────

/// Student, admin and instructor can still read a revoked certificate, and all
/// see it flagged as revoked.
#[test]
fn rdj_531_authorized_parties_can_read_revoked_certificate() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (student, cert_id) =
        rdj_issue_cert(&env, &client, &token_id, &admin, &instructor, "C-531-A", "CERT-531-A");
    let reason = String::from_str(&env, "ISSUED_IN_ERROR");
    client.revoke_certificate(&admin, &cert_id, &reason);

    for reader in [&student, &admin, &instructor] {
        let cert = client.get_certificate(reader, &cert_id);
        assert!(cert.revoked);
        assert_eq!(cert.revoked_by, Some(admin.clone()));
        assert_eq!(cert.revocation_reason, Some(reason.clone()));
        assert_eq!(cert.student, student);
    }
}

/// An unrelated address is rejected for a revoked certificate, both during the
/// challenge period and after the revocation becomes permanent.
#[test]
fn rdj_531_stranger_rejected_for_revoked_certificate() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (_student, cert_id) =
        rdj_issue_cert(&env, &client, &token_id, &admin, &instructor, "C-531-B", "CERT-531-B");
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "R"));

    let stranger = Address::generate(&env);
    assert!(client.try_get_certificate(&stranger, &cert_id).is_err());

    let deadline = client
        .get_certificate(&admin, &cert_id)
        .revocation_deadline
        .unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });
    assert!(client.try_get_certificate(&stranger, &cert_id).is_err());
    assert!(client.get_certificate(&admin, &cert_id).revoked);
}

/// Another student's revoked certificate is not readable by a different
/// student, and revoking one certificate leaves another untouched.
#[test]
fn rdj_531_other_student_rejected_and_other_certificate_unchanged() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let (_s1, cert1) =
        rdj_issue_cert(&env, &client, &token_id, &admin, &instructor, "C-531-C", "CERT-531-C");
    let (s2, cert2) =
        rdj_issue_cert(&env, &client, &token_id, &admin, &instructor, "C-531-D", "CERT-531-D");
    client.revoke_certificate(&admin, &cert1, &String::from_str(&env, "R"));

    assert!(client.try_get_certificate(&s2, &cert1).is_err());
    let other = client.get_certificate(&s2, &cert2);
    assert!(!other.revoked);
    assert_eq!(other.revoked_by, None);
}

/// A missing certificate id is still rejected, even for the admin.
#[test]
fn rdj_531_unknown_certificate_rejected_for_admin() {
    let (env, contract_id, _token_id, admin, _sec, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let missing = String::from_str(&env, "CERT-531-MISSING");
    assert!(client.try_get_certificate(&admin, &missing).is_err());
}
