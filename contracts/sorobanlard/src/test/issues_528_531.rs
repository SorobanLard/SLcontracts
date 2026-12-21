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

// ── shared arbitration helpers ───────────────────────────────────────────────

fn rdj_resolve(
    env: &Env,
    client: &SorobanLardContractClient,
    admin: &Address,
    sec: &Address,
    student: &Address,
    course: &str,
    for_student: bool,
) {
    client.resolve_arbitration(
        admin,
        sec,
        student,
        &String::from_str(env, course),
        &for_student,
        &String::from_str(env, "ruling"),
    );
}

// ── #530 arbitration fee custody conservation ────────────────────────────────

/// Student wins: the contract holds the fee while open, then releases all of
/// it back to the student; the instructor gets nothing.
#[test]
fn rdj_530_custody_conserved_when_student_wins() {
    let (env, contract_id, token_id, admin, sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let fee = 7_000_000i128;
    let course = "C-530-A";
    let student = setup_arbitration(&env, &client, &token_id, &admin, &instructor, course, fee);
    let cid = String::from_str(&env, course);

    let contract_start = tok.balance(&contract_id);
    let student_start = tok.balance(&student);
    let instructor_start = tok.balance(&instructor);

    client.escalate_to_arbitration(&student, &cid);
    assert_eq!(tok.balance(&contract_id), contract_start + fee);
    assert_eq!(tok.balance(&student), student_start - fee);

    rdj_resolve(&env, &client, &admin, &sec, &student, course, true);
    assert_eq!(tok.balance(&contract_id), contract_start);
    assert_eq!(tok.balance(&student), student_start);
    assert_eq!(tok.balance(&instructor), instructor_start);
    let case = client.get_arbitration_case(&student, &cid).unwrap();
    assert_eq!(case.status, DisputeStatus::ResolvedForStudent);
}

/// Instructor wins: the fee leaves custody and goes entirely to the
/// instructor; the student is out exactly the fee.
#[test]
fn rdj_530_custody_conserved_when_instructor_wins() {
    let (env, contract_id, token_id, admin, sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let fee = 7_000_000i128;
    let course = "C-530-B";
    let student = setup_arbitration(&env, &client, &token_id, &admin, &instructor, course, fee);
    let cid = String::from_str(&env, course);

    let contract_start = tok.balance(&contract_id);
    let student_start = tok.balance(&student);
    let instructor_start = tok.balance(&instructor);

    client.escalate_to_arbitration(&student, &cid);
    assert_eq!(tok.balance(&contract_id), contract_start + fee);

    rdj_resolve(&env, &client, &admin, &sec, &student, course, false);
    assert_eq!(tok.balance(&contract_id), contract_start);
    assert_eq!(tok.balance(&student), student_start - fee);
    assert_eq!(tok.balance(&instructor), instructor_start + fee);
    let case = client.get_arbitration_case(&student, &cid).unwrap();
    assert_eq!(case.status, DisputeStatus::ResolvedForInstructor);
}

/// Two open cases hold two fees; resolving one releases only its own fee and
/// leaves the other case's fee in custody.
#[test]
fn rdj_530_resolving_one_case_leaves_other_fee_in_custody() {
    let (env, contract_id, token_id, admin, sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let fee = 3_000_000i128;
    let s1 = setup_arbitration(&env, &client, &token_id, &admin, &instructor, "C-530-C", fee);
    let s2 = setup_arbitration(&env, &client, &token_id, &admin, &instructor, "C-530-D", fee);
    let start = tok.balance(&contract_id);

    client.escalate_to_arbitration(&s1, &String::from_str(&env, "C-530-C"));
    client.escalate_to_arbitration(&s2, &String::from_str(&env, "C-530-D"));
    assert_eq!(tok.balance(&contract_id), start + 2 * fee);

    rdj_resolve(&env, &client, &admin, &sec, &s1, "C-530-C", false);
    assert_eq!(tok.balance(&contract_id), start + fee);
    let other = client
        .get_arbitration_case(&s2, &String::from_str(&env, "C-530-D"))
        .unwrap();
    assert_eq!(other.status, DisputeStatus::Open);
}

// ── #529 resolve_arbitration unauthorized callers ────────────────────────────

/// Callers that are not the admin/secondary-admin pair are rejected and no
/// funds move; the case stays Open.
#[test]
fn rdj_529_unauthorized_resolvers_rejected_without_moving_funds() {
    let (env, contract_id, token_id, admin, sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let course = "C-529-A";
    let student = setup_arbitration(&env, &client, &token_id, &admin, &instructor, course, 5_000_000);
    let cid = String::from_str(&env, course);
    client.escalate_to_arbitration(&student, &cid);

    let contract_before = tok.balance(&contract_id);
    let student_before = tok.balance(&student);
    let instructor_before = tok.balance(&instructor);
    let stranger = Address::generate(&env);
    let reason = String::from_str(&env, "ruling");

    for for_student in [true, false] {
        // Two strangers, one stranger with a real admin, same admin twice,
        // and the student/instructor posing as the admin pair.
        let pairs = [
            (&stranger, &student),
            (&admin, &stranger),
            (&stranger, &sec),
            (&admin, &admin),
            (&student, &instructor),
        ];
        for (a, b) in pairs {
            assert!(client
                .try_resolve_arbitration(a, b, &student, &cid, &for_student, &reason)
                .is_err());
        }
    }

    assert_eq!(tok.balance(&contract_id), contract_before);
    assert_eq!(tok.balance(&student), student_before);
    assert_eq!(tok.balance(&instructor), instructor_before);
    let case = client.get_arbitration_case(&student, &cid).unwrap();
    assert_eq!(case.status, DisputeStatus::Open);
    assert_eq!(case.resolved_by, None);
}

/// After the rejected attempts the genuine admin pair (in either order) can
/// still resolve the case, and the fee moves exactly once.
#[test]
fn rdj_529_valid_admin_pair_still_resolves_after_rejections() {
    let (env, contract_id, token_id, admin, sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let course = "C-529-B";
    let fee = 5_000_000i128;
    let student = setup_arbitration(&env, &client, &token_id, &admin, &instructor, course, fee);
    let cid = String::from_str(&env, course);
    client.escalate_to_arbitration(&student, &cid);

    let stranger = Address::generate(&env);
    let reason = String::from_str(&env, "ruling");
    assert!(client
        .try_resolve_arbitration(&stranger, &sec, &student, &cid, &false, &reason)
        .is_err());

    let instructor_before = tok.balance(&instructor);
    rdj_resolve(&env, &client, &sec, &admin, &student, course, false);
    assert_eq!(tok.balance(&instructor), instructor_before + fee);
    let case = client.get_arbitration_case(&student, &cid).unwrap();
    assert_eq!(case.status, DisputeStatus::ResolvedForInstructor);
}

/// An unknown case is rejected even for the real admin pair, and nothing moves.
#[test]
fn rdj_529_unknown_case_rejected_for_admin_pair() {
    let (env, contract_id, token_id, admin, sec, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let nobody = Address::generate(&env);
    let before = tok.balance(&contract_id);
    assert!(client
        .try_resolve_arbitration(
            &admin,
            &sec,
            &nobody,
            &String::from_str(&env, "C-529-NONE"),
            &true,
            &String::from_str(&env, "ruling"),
        )
        .is_err());
    assert_eq!(tok.balance(&contract_id), before);
}

// ── #528 claim_arbitration_timeout idempotency after settlement ──────────────

/// A second timeout claim after a successful one fails and refunds nothing
/// more; the case stays AutoRefunded.
#[test]
fn rdj_528_second_timeout_claim_is_rejected_and_pays_nothing() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let course = "C-528-A";
    let fee = 4_000_000i128;
    let student = setup_arbitration(&env, &client, &token_id, &admin, &instructor, course, fee);
    let cid = String::from_str(&env, course);
    let start = tok.balance(&student);
    client.escalate_to_arbitration(&student, &cid);
    let case = client.get_arbitration_case(&student, &cid).unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = case.opened_at_ledger + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS;
    });
    env.mock_all_auths_allowing_non_root_auth();

    client.claim_arbitration_timeout(&student, &cid);
    assert_eq!(tok.balance(&student), start);
    let contract_after = tok.balance(&contract_id);

    assert!(client
        .try_claim_arbitration_timeout(&student, &cid)
        .is_err());
    assert_eq!(tok.balance(&student), start);
    assert_eq!(tok.balance(&contract_id), contract_after);
    let case = client.get_arbitration_case(&student, &cid).unwrap();
    assert_eq!(case.status, DisputeStatus::AutoRefunded);
}

/// A case already resolved by the admins cannot be claimed as a timeout, even
/// after the window elapses, and the ruling's payout is not repeated.
#[test]
fn rdj_528_timeout_claim_rejected_after_admin_resolution() {
    let (env, contract_id, token_id, admin, sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let course = "C-528-B";
    let student = setup_arbitration(&env, &client, &token_id, &admin, &instructor, course, 4_000_000);
    let cid = String::from_str(&env, course);
    client.escalate_to_arbitration(&student, &cid);
    rdj_resolve(&env, &client, &admin, &sec, &student, course, false);

    let case = client.get_arbitration_case(&student, &cid).unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = case.opened_at_ledger + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS;
    });
    env.mock_all_auths_allowing_non_root_auth();
    let student_before = tok.balance(&student);
    let instructor_before = tok.balance(&instructor);
    let contract_before = tok.balance(&contract_id);

    assert!(client
        .try_claim_arbitration_timeout(&student, &cid)
        .is_err());
    assert_eq!(tok.balance(&student), student_before);
    assert_eq!(tok.balance(&instructor), instructor_before);
    assert_eq!(tok.balance(&contract_id), contract_before);
    let after = client.get_arbitration_case(&student, &cid).unwrap();
    assert_eq!(after.status, DisputeStatus::ResolvedForInstructor);
}

/// Settling one case by timeout does not affect another open case, and a
/// repeated claim on the settled one still leaves the other untouched.
#[test]
fn rdj_528_repeat_claim_leaves_other_case_untouched() {
    let (env, contract_id, token_id, admin, _sec, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let tok = token::Client::new(&env, &token_id);
    let fee = 2_000_000i128;
    let s1 = setup_arbitration(&env, &client, &token_id, &admin, &instructor, "C-528-C", fee);
    let s2 = setup_arbitration(&env, &client, &token_id, &admin, &instructor, "C-528-D", fee);
    let c1 = String::from_str(&env, "C-528-C");
    let c2 = String::from_str(&env, "C-528-D");
    client.escalate_to_arbitration(&s1, &c1);
    client.escalate_to_arbitration(&s2, &c2);
    let opened = client.get_arbitration_case(&s1, &c1).unwrap().opened_at_ledger;
    env.ledger().with_mut(|l| {
        l.sequence_number = opened + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS;
    });
    env.mock_all_auths_allowing_non_root_auth();

    client.claim_arbitration_timeout(&s1, &c1);
    let contract_after = tok.balance(&contract_id);
    assert!(client.try_claim_arbitration_timeout(&s1, &c1).is_err());
    assert_eq!(tok.balance(&contract_id), contract_after);
    let other = client.get_arbitration_case(&s2, &c2).unwrap();
    assert_eq!(other.status, DisputeStatus::Open);
}
