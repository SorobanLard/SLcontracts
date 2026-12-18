// ============================================================
// REFUND COUNTER, AUTH COVERAGE, SPLIT ROLLBACK AND REVOCATION (#389–#392)
// ============================================================
//
// #389 — a refund takes exactly one off `TotalActiveEnrollments`.
// #390 — every write function refuses a call nobody signed.
// #391 — a failed instructor credit undoes the whole enrollment.
// #392 — a revoked certificate stays on record and its ID stays taken.

use super::*;

/// A student funded with 10,000 USDC.
fn funded_student(env: &Env, token_id: &Address) -> Address {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    student
}

// ── #389: the platform counter and refunds ──────────────────────────────────

/// Only the approved refund moves the counter, not the request for it.
#[test]
fn test_389_refund_takes_one_off_the_active_counter() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let refunded = funded_student(&env, &token_id);
    let remaining = funded_student(&env, &token_id);

    let course_id = String::from_str(&env, "COURSE-389-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-389-A",
        1_000_000_000,
    );
    client.enroll(&refunded, &course_id);
    client.enroll(&remaining, &course_id);
    assert_eq!(client.get_total_active_enrollments(), 2);

    client.request_refund(&refunded, &course_id);
    assert_eq!(
        client.get_total_active_enrollments(),
        2,
        "a pending request leaves the enrollment active"
    );

    client.process_refund(&admin, &refunded, &course_id, &true);
    assert_eq!(client.get_total_active_enrollments(), 1);
}

/// Completion already took the enrollment off the counter. Certifying it, or
/// trying to refund it afterwards, must not take it off again.
#[test]
fn test_389_completed_and_certified_enrollments_do_not_move_the_counter_again() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let graduate = funded_student(&env, &token_id);
    // Stays active, so a stray decrement would show instead of stopping at zero.
    let active = funded_student(&env, &token_id);

    let course_id = String::from_str(&env, "COURSE-389-B");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-389-B",
        1_000_000_000,
    );
    client.enroll(&graduate, &course_id);
    client.enroll(&active, &course_id);

    client.mark_completed(&admin, &graduate, &course_id, &None);
    assert_eq!(client.get_total_active_enrollments(), 1);

    // Completed: no refund is possible.
    assert!(client.try_request_refund(&graduate, &course_id).is_err());
    assert!(client
        .try_process_refund(&admin, &graduate, &course_id, &true)
        .is_err());
    assert_eq!(client.get_total_active_enrollments(), 1);

    client.issue_certificate(
        &admin,
        &graduate,
        &course_id,
        &String::from_str(&env, "CERT-389-B"),
        &String::from_str(&env, "Course Title"),
        &get_enrollment_ref(&env, &client, &graduate, "COURSE-389-B"),
        &None,
        &None,
    );
    assert_eq!(client.get_total_active_enrollments(), 1);

    // Certified: still no refund.
    assert!(client.try_request_refund(&graduate, &course_id).is_err());
    assert!(client
        .try_process_refund(&admin, &graduate, &course_id, &true)
        .is_err());
    assert_eq!(client.get_total_active_enrollments(), 1);
}

// ── #390: authorization on write functions ──────────────────────────────────

/// Runs `call` and checks that it failed on a missing signature. A contract
/// `panic!` surfaces as a different host error, so a function that lost its
/// `require_auth` cannot pass by tripping over some later check.
fn assert_refused_without_signature(name: &str, call: impl FnOnce()) {
    let panic = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)) {
        Ok(()) => panic!("{} succeeded without a signature", name),
        Err(panic) => panic,
    };
    let message = panic
        .downcast_ref::<std::string::String>()
        .map(|message| message.as_str())
        .unwrap_or("");
    assert!(
        message.starts_with("HostError: Error(Auth, InvalidAction)"),
        "{} must fail on the missing signature, got: {}",
        name,
        message
    );
}

/// `client.function(args)`, expected to be refused for want of a signature.
macro_rules! refuses_unsigned {
    ($client:ident.$function:ident($($arg:expr),* $(,)?)) => {
        assert_refused_without_signature(stringify!($function), || {
            $client.$function($($arg),*);
        })
    };
}

/// Every state-changing entry point, called with nothing signed.
///
/// `claim_arbitration_timeout` is left out: it is permissionless by design and
/// can only pay the fee back to the caller recorded on the case. Add new write
/// functions here.
#[test]
fn test_390_every_write_function_refuses_an_unsigned_call() {
    let (env, contract_id, token, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let fresh_id = env.register(SorobanLardContract, ());
    let fresh_client = SorobanLardContractClient::new(&env, &fresh_id);

    let student = Address::generate(&env);
    let other = Address::generate(&env);
    let course = String::from_str(&env, "COURSE-390");
    let cert = String::from_str(&env, "CERT-390");
    let text = String::from_str(&env, "text");
    let hash = BytesN::from_array(&env, &[1u8; 32]);
    let no_ids = soroban_sdk::Vec::<String>::new(&env);

    // Turns the `mock_all_auths` from `setup` off: from here nobody signs.
    env.set_auths(&[]);

    // Initialization
    refuses_unsigned!(fresh_client.init(
        &admin, &sec_admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
    ));

    // Courses
    refuses_unsigned!(client.register_course(
        &instructor,
        &course,
        &1_000_000_000i128,
        &token,
        &0u32,
        &None,
        &hash,
        &no_ids,
    ));
    refuses_unsigned!(client.approve_course(&admin, &course));
    refuses_unsigned!(client.reject_course(&admin, &course, &text));
    refuses_unsigned!(client.pause_course(&admin, &course));
    refuses_unsigned!(client.unpause_course(&admin, &course));
    refuses_unsigned!(client.transfer_course(&instructor, &admin, &course, &other));
    refuses_unsigned!(client.archive_course(&admin, &sec_admin, &course, &None));
    refuses_unsigned!(client.update_course(&instructor, &course, &None, &None));
    refuses_unsigned!(client.clear_course_max_capacity(&instructor, &course));
    refuses_unsigned!(client.set_enrollment_start_ledger(&instructor, &course, &None));
    refuses_unsigned!(client.set_enrollment_expiry(&instructor, &course, &None));
    refuses_unsigned!(client.set_course_expiry(&instructor, &course, &None));
    refuses_unsigned!(client.set_prerequisite_courses(&instructor, &course, &no_ids));
    refuses_unsigned!(client.update_content_hash(&instructor, &course, &hash));
    refuses_unsigned!(client.set_max_certificates(&instructor, &course, &None));
    refuses_unsigned!(client.set_high_value_course_threshold(&admin, &1i128));

    // Enrollment, waitlist, refunds and earnings
    refuses_unsigned!(client.enroll(&student, &course));
    refuses_unsigned!(client.batch_enroll(&student, &no_ids));
    refuses_unsigned!(client.re_enroll(&student, &course));
    refuses_unsigned!(client.join_waitlist(&student, &course));
    refuses_unsigned!(client.leave_waitlist(&student, &course));
    refuses_unsigned!(client.request_refund(&student, &course));
    refuses_unsigned!(client.process_refund(&admin, &student, &course, &true));
    refuses_unsigned!(client.withdraw_earnings(&instructor, &token, &0i128));

    // Completion and certificates
    refuses_unsigned!(client.mark_completed(&admin, &student, &course, &Some(text.clone())));
    refuses_unsigned!(client.issue_certificate(
        &admin, &student, &course, &cert, &text, &text, &None, &None,
    ));
    refuses_unsigned!(client.revoke_certificate(&admin, &cert, &text));
    refuses_unsigned!(client.bulk_revoke_course_certificates(&admin, &course));
    refuses_unsigned!(client.challenge_revocation(&student, &cert));

    // Platform administration
    refuses_unsigned!(client.pause_platform(&admin));
    refuses_unsigned!(client.unpause_platform(&admin));
    refuses_unsigned!(client.withdraw_tokens(&admin, &sec_admin, &token, &1i128, &other));
    refuses_unsigned!(client.transfer_admin(&admin, &sec_admin, &other, &student));
    refuses_unsigned!(client.accept_admin(&other, &student));
    refuses_unsigned!(client.set_admin_expiry(&admin, &sec_admin, &None));
    refuses_unsigned!(client.update_treasury(&admin, &sec_admin, &other));
    refuses_unsigned!(client.add_approved_token(&admin, &token));
    refuses_unsigned!(client.remove_approved_token(&admin, &token));
    refuses_unsigned!(client.set_token_btc_eth(&admin, &token, &true));
    refuses_unsigned!(client.add_approver(&admin, &other));
    refuses_unsigned!(client.remove_approver(&admin, &other));
    refuses_unsigned!(client.freeze_instructor(&admin, &instructor));
    refuses_unsigned!(client.unfreeze_instructor(&admin, &instructor));
    refuses_unsigned!(client.block_student(&admin, &student));
    refuses_unsigned!(client.unblock_student(&admin, &student));
    refuses_unsigned!(client.update_max_courses_limit(&admin, &10u32));
    refuses_unsigned!(client.set_platform_enrollment_cap(&admin, &None));
    refuses_unsigned!(client.update_min_review_delay(&admin, &10u32));
    refuses_unsigned!(client.update_min_completion_ledgers(&admin, &10u32));
    refuses_unsigned!(client.update_refund_window(&admin, &10u32));
    refuses_unsigned!(client.set_revocation_challenge_period(&admin, &10u32));
    refuses_unsigned!(client.update_revocation_challenge_period(&admin, &10u32));

    // Fees and arbitration
    refuses_unsigned!(client.update_default_fee(&admin, &10u32));
    refuses_unsigned!(client.set_fee_config(&admin, &token, &100u32));
    refuses_unsigned!(client.set_arbitration_fee_config(&admin, &1i128));
    refuses_unsigned!(client.set_risk_config_enabled(&admin, &true));
    refuses_unsigned!(client.set_risk_fee_config(&admin, &0u32, &1i128, &0u32, &0u32));
    refuses_unsigned!(client.escalate_to_arbitration(&student, &course));
    refuses_unsigned!(client.resolve_arbitration(
        &admin, &sec_admin, &student, &course, &true, &text,
    ));

    // Upgrades
    refuses_unsigned!(client.propose_upgrade(&admin, &sec_admin, &hash));
    refuses_unsigned!(client.cancel_upgrade(&admin, &sec_admin));
    refuses_unsigned!(client.upgrade_contract(&admin, &sec_admin));
    refuses_unsigned!(client.set_upgrade_timelock(&admin, &sec_admin, &20_000u32));
    refuses_unsigned!(client.migrate(&admin, &sec_admin));
}

/// A certificate needs a completed enrollment, and the admin is refused one,
/// so there is nothing for the admin to certify themselves on.
#[test]
#[should_panic(expected = "enrollment not found")]
fn test_390_admin_cannot_issue_a_certificate_to_themselves() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    token::StellarAssetClient::new(&env, &token_id).mint(&admin, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-390-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-390-A",
        1_000_000_000,
    );
    assert!(client.try_enroll(&admin, &course_id).is_err());

    client.issue_certificate(
        &admin,
        &admin,
        &course_id,
        &String::from_str(&env, "CERT-390-A"),
        &String::from_str(&env, "Course Title"),
        &String::from_str(&env, "REF-390-A"),
        &None,
        &None,
    );
}

/// The treasury receives fees; signing as the treasury carries no say over
/// which courses go live.
#[test]
#[should_panic(expected = "unauthorized: approve_course - caller is not admin or approver")]
fn test_390_treasury_cannot_approve_a_course() {
    let (env, contract_id, token_id, _admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-390-B");
    client.register_course(
        &instructor,
        &course_id,
        &1_000_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    client.approve_course(&treasury, &course_id);
}

// ── #391: rollback when the instructor's half of the split fails ────────────
//
// The instructor is paid by a credit to `InstructorEarnings`, after both token
// transfers have gone through. A balance already at `i128::MAX` makes that
// credit overflow. (A failing treasury transfer is covered by
// `test_enroll_rolls_back_when_second_split_transfer_fails`.)

/// Enrolls `student` while the instructor's credit is bound to fail, and checks
/// that the call fails.
fn enroll_with_failing_instructor_credit(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    instructor: &Address,
    student: &Address,
    course_id: &String,
) {
    let earnings_key = DataKey::InstructorEarnings(instructor.clone(), token_id.clone());
    env.as_contract(&client.address, || {
        env.storage().persistent().set(&earnings_key, &i128::MAX);
    });
    assert!(
        client.try_enroll(student, course_id).is_err(),
        "enroll must fail when the instructor cannot be credited"
    );
}

/// No enrollment survives the failure, and the same call goes through once the
/// credit can, so the credit is what made it fail.
#[test]
fn test_391_failed_instructor_credit_creates_no_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = funded_student(&env, &token_id);

    let course_id = String::from_str(&env, "COURSE-391-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-391-A",
        1_000_000_000,
    );
    enroll_with_failing_instructor_credit(
        &env,
        &client,
        &token_id,
        &instructor,
        &student,
        &course_id,
    );

    assert!(!client.is_enrolled(&student, &course_id));
    assert!(client
        .get_enrollment(&student, &student, &course_id)
        .is_none());
    assert_eq!(client.get_student_enrollment_count(&student), 0);
    assert_eq!(client.get_total_active_enrollments(), 0);

    let earnings_key = DataKey::InstructorEarnings(instructor.clone(), token_id.clone());
    env.as_contract(&contract_id, || {
        env.storage().persistent().remove(&earnings_key);
    });
    client.enroll(&student, &course_id);
    assert!(client.is_enrolled(&student, &course_id));
}

/// The course keeps what earlier enrollments earned and gains nothing.
#[test]
fn test_391_failed_instructor_credit_leaves_total_earned_alone() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let earlier = funded_student(&env, &token_id);
    let student = funded_student(&env, &token_id);

    let price: i128 = 1_000_000_000;
    let course_id = String::from_str(&env, "COURSE-391-B");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-391-B",
        price,
    );
    client.enroll(&earlier, &course_id);
    assert_eq!(client.get_course(&course_id).unwrap().total_earned, price);

    enroll_with_failing_instructor_credit(
        &env,
        &client,
        &token_id,
        &instructor,
        &student,
        &course_id,
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_earned, price);
    assert_eq!(course.total_enrollments, 1);
    assert_eq!(course.active_enrollments, 1);
}

/// Both transfers made before the failure are undone: the student has their
/// money back, and neither the contract nor the treasury keeps any.
#[test]
fn test_391_failed_instructor_credit_does_not_charge_the_student() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let student = funded_student(&env, &token_id);
    let before = token_client.balance(&student);

    let course_id = String::from_str(&env, "COURSE-391-C");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-391-C",
        1_000_000_000,
    );
    enroll_with_failing_instructor_credit(
        &env,
        &client,
        &token_id,
        &instructor,
        &student,
        &course_id,
    );

    assert_eq!(token_client.balance(&student), before);
    assert_eq!(token_client.balance(&contract_id), 0);
    assert_eq!(token_client.balance(&treasury), 0);
}

// ── #392: the record a revoked certificate leaves behind ────────────────────

/// Certifies a fresh student on a fresh course and returns the student.
fn certified_student(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
    certificate_id: &str,
) -> Address {
    let student = Address::generate(env);
    register_and_approve_course(
        env,
        client,
        token_id,
        admin,
        instructor,
        course_id,
        1_000_000_000,
    );
    enroll_and_certify(
        env,
        client,
        token_id,
        admin,
        &student,
        course_id,
        certificate_id,
    );
    student
}

/// Revocation adds its own fields and changes none of the others, and the
/// record is still there once the revocation is final.
#[test]
fn test_392_revoked_certificate_keeps_its_full_record() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = certified_student(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-392-A",
        "CERT-392-A",
    );
    let cert_id = String::from_str(&env, "CERT-392-A");
    let reason = String::from_str(&env, "ACADEMIC_DISHONESTY");

    let issued = client.get_certificate(&student, &cert_id);
    assert!(!issued.revoked);

    env.ledger().with_mut(|l| l.sequence_number += 5);
    let revoked_at = env.ledger().sequence();
    client.revoke_certificate(&admin, &cert_id, &reason);
    env.ledger()
        .with_mut(|l| l.sequence_number = revoked_at + 17_280);

    let cert = client.get_certificate(&student, &cert_id);
    assert!(cert.revoked);
    assert_eq!(cert.revoked_by, Some(admin));
    assert_eq!(cert.revocation_ledger, Some(revoked_at));
    assert_eq!(cert.revocation_reason, Some(reason));
    assert_eq!(cert.revocation_deadline, Some(revoked_at + 17_280));

    assert_eq!(cert.id, cert_id);
    assert_eq!(cert.student, student);
    assert_eq!(cert.course_id, String::from_str(&env, "COURSE-392-A"));
    assert_eq!(cert.course_title, issued.course_title);
    assert_eq!(cert.enrollment_reference, issued.enrollment_reference);
    assert_eq!(cert.instructor, instructor);
    assert_eq!(cert.issued_by, contract_id);
    assert_eq!(cert.issued_at_ledger, issued.issued_at_ledger);
    assert_eq!(cert.expires_at_ledger, issued.expires_at_ledger);
    assert_eq!(cert.instructor_signature, issued.instructor_signature);
}

/// The enrollment a revoked certificate was issued for cannot be certified
/// again under the same ID.
#[test]
#[should_panic(expected = "certificate already issued for this enrollment")]
fn test_392_revoked_certificate_cannot_be_reissued_for_the_same_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = certified_student(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-392-B",
        "CERT-392-B",
    );
    let cert_id = String::from_str(&env, "CERT-392-B");
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "ISSUED_IN_ERROR"));

    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-392-B"),
        &cert_id,
        &String::from_str(&env, "Course Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-392-B"),
        &None,
        &None,
    );
}

/// A new enrollment may earn a new certificate, but not under the revoked ID.
#[test]
#[should_panic(expected = "certificate ID already exists")]
fn test_392_revoked_certificate_id_stays_taken_after_re_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = certified_student(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-392-C",
        "CERT-392-C",
    );
    let course_id = String::from_str(&env, "COURSE-392-C");
    let cert_id = String::from_str(&env, "CERT-392-C");
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "ISSUED_IN_ERROR"));

    env.ledger().with_mut(|l| l.sequence_number += 1);
    client.re_enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Course Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-392-C"),
        &None,
        &None,
    );
}

/// A revocation can be challenged until its deadline, and the certificate
/// still verifies until then. From the deadline on it does not.
#[test]
fn test_392_revoked_certificate_does_not_verify_once_final() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    certified_student(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-392-D",
        "CERT-392-D",
    );
    let cert_id = String::from_str(&env, "CERT-392-D");
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "ISSUED_IN_ERROR"));
    let deadline = client
        .get_certificate(&admin, &cert_id)
        .revocation_deadline
        .unwrap();

    env.ledger().with_mut(|l| l.sequence_number = deadline - 1);
    assert!(client.verify_certificate(&cert_id));

    env.ledger().with_mut(|l| l.sequence_number = deadline);
    assert!(!client.verify_certificate(&cert_id));
}
