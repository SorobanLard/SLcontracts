// ============================================================
// ARCHIVAL REFUNDS, CERTIFICATE RECORDS AND ZERO FEES (#386, #404–#406)
// ============================================================
//
// #386 — `archive_course` refunds exactly the students it is given, or nobody.
// #404 — `revoke_certificate` flags a certificate without altering the rest.
// #405 — `issued_at_ledger` is the ledger the certificate was issued on.
// #406 — a zero `set_fee_config` sends the whole payment to the instructor.

use super::*;

const PRICE: i128 = 1_000_000_000;

/// Generates a student holding enough tokens to enroll several times.
fn funded_student(env: &Env, token_id: &Address) -> Address {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    student
}

// ── #386: `students_to_refund` as None and as Some([...]) ───────────────────

/// With `None` the course archives and no tokens move: not to the student, and
/// not out of the treasury or the instructor's earnings.
#[test]
fn test_386_none_archives_without_refunding_anyone() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    env.mock_all_auths_allowing_non_root_auth();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = funded_student(&env, &token_id);
    let course_id = String::from_str(&env, "COURSE-386-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-386-A",
        PRICE,
    );
    client.enroll(&student, &course_id);
    // Archival needs no active enrollments, so the student has to finish.
    client.mark_completed(&admin, &student, &course_id, &None);
    client.pause_course(&admin, &course_id);

    let student_before = token_client.balance(&student);
    let treasury_before = token_client.balance(&treasury);
    let contract_before = token_client.balance(&contract_id);
    let earnings_before = client.get_instructor_earnings(&instructor, &token_id);

    client.archive_course(&admin, &sec_admin, &course_id, &None);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Archived);

    assert_eq!(token_client.balance(&student), student_before);
    assert_eq!(token_client.balance(&treasury), treasury_before);
    assert_eq!(token_client.balance(&contract_id), contract_before);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        earnings_before
    );
}

/// With `Some([one])` only `one` is paid back. The other student keeps their
/// enrollment, which also keeps the course from archiving yet.
#[test]
fn test_386_some_refunds_only_the_listed_student() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    env.mock_all_auths_allowing_non_root_auth();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let one = funded_student(&env, &token_id);
    let two = funded_student(&env, &token_id);
    let course_id = String::from_str(&env, "COURSE-386-B");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-386-B",
        PRICE,
    );
    client.enroll(&one, &course_id);
    client.enroll(&two, &course_id);
    client.pause_course(&admin, &course_id);

    let one_before = token_client.balance(&one);
    let two_before = token_client.balance(&two);

    let students = soroban_sdk::Vec::from_array(&env, [one.clone()]);
    client.archive_course(&admin, &sec_admin, &course_id, &Some(students));

    assert_eq!(token_client.balance(&one) - one_before, PRICE);
    assert!(!client.is_enrolled(&one, &course_id));

    assert_eq!(
        token_client.balance(&two),
        two_before,
        "a student who was not listed must not be refunded"
    );
    assert!(client.is_enrolled(&two, &course_id));

    // Only one enrollment's worth of the split is left.
    let platform_share = PRICE * 20 / 100;
    assert_eq!(token_client.balance(&treasury), platform_share);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        PRICE - platform_share
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);
    assert_eq!(course.active_enrollments, 1);
}

/// An address that never enrolled cannot be refunded.
#[test]
#[should_panic(expected = "enrollment not found")]
fn test_386_non_enrolled_address_panics() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    env.mock_all_auths_allowing_non_root_auth();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = funded_student(&env, &token_id);
    let stranger = Address::generate(&env);
    let course_id = String::from_str(&env, "COURSE-386-C");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-386-C",
        PRICE,
    );
    client.enroll(&student, &course_id);
    client.pause_course(&admin, &course_id);

    let students = soroban_sdk::Vec::from_array(&env, [student, stranger]);
    client.archive_course(&admin, &sec_admin, &course_id, &Some(students));
}

/// The panic undoes refunds already made earlier in the same list.
#[test]
fn test_386_non_enrolled_address_rolls_back_the_whole_list() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    env.mock_all_auths_allowing_non_root_auth();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = funded_student(&env, &token_id);
    let stranger = Address::generate(&env);
    let course_id = String::from_str(&env, "COURSE-386-D");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-386-D",
        PRICE,
    );
    client.enroll(&student, &course_id);
    client.pause_course(&admin, &course_id);

    let before = token_client.balance(&student);
    let students = soroban_sdk::Vec::from_array(&env, [student.clone(), stranger]);
    let result = client.try_archive_course(&admin, &sec_admin, &course_id, &Some(students));

    assert!(result.is_err());
    assert_eq!(token_client.balance(&student), before);
    assert!(client.is_enrolled(&student, &course_id));
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);
    assert_eq!(course.active_enrollments, 1);
}

// ── #404 and #405: the certificate record ───────────────────────────────────

/// Enrolls a new student, completes the course and issues `certificate_id`
/// with every optional field set. Returns the student.
fn issue_full_certificate(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
    certificate_id: &str,
) -> Address {
    let student = funded_student(env, token_id);
    let id = String::from_str(env, course_id);
    register_and_approve_course(env, client, token_id, admin, instructor, course_id, PRICE);
    client.enroll(&student, &id);
    client.mark_completed(admin, &student, &id, &None);
    client.issue_certificate(
        admin,
        &student,
        &id,
        &String::from_str(env, certificate_id),
        &String::from_str(env, "Course Title"),
        &get_enrollment_ref(env, client, &student, course_id),
        &Some(1_000_000u32),
        &Some(BytesN::from_array(env, &[7u8; 64])),
    );
    student
}

/// Revocation sets `revoked` and leaves every field written at issuance as it
/// was, including the optional ones.
#[test]
fn test_404_revocation_preserves_every_original_field() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    issue_full_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-404-A",
        "CERT-404-A",
    );
    let certificate_id = String::from_str(&env, "CERT-404-A");
    let before = client.get_certificate(&admin, &certificate_id);
    assert!(!before.revoked);

    // Revoke on a later ledger, so a rewritten issuance ledger would show.
    env.ledger().with_mut(|l| l.sequence_number += 10);
    client.revoke_certificate(
        &admin,
        &certificate_id,
        &String::from_str(&env, "ISSUED_IN_ERROR"),
    );

    let after = client.get_certificate(&admin, &certificate_id);
    assert!(after.revoked);

    assert_eq!(after.id, before.id);
    assert_eq!(after.student, before.student);
    assert_eq!(after.course_id, before.course_id);
    assert_eq!(after.course_title, before.course_title);
    assert_eq!(after.enrollment_reference, before.enrollment_reference);
    assert_eq!(after.instructor, before.instructor);
    assert_eq!(after.issued_by, before.issued_by);
    assert_eq!(after.issued_at_ledger, before.issued_at_ledger);
    assert_eq!(after.expires_at_ledger, before.expires_at_ledger);
    assert_eq!(after.instructor_signature, before.instructor_signature);
}

/// The reason given to `revoke_certificate` is stored and read back verbatim.
#[test]
fn test_404_revocation_reason_is_stored_and_returned() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    issue_full_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-404-B",
        "CERT-404-B",
    );
    let certificate_id = String::from_str(&env, "CERT-404-B");
    assert_eq!(
        client
            .get_certificate(&admin, &certificate_id)
            .revocation_reason,
        None
    );

    let reason = String::from_str(&env, "ACADEMIC_DISHONESTY");
    client.revoke_certificate(&admin, &certificate_id, &reason);

    assert_eq!(
        client
            .get_certificate(&admin, &certificate_id)
            .revocation_reason,
        Some(reason)
    );
}

/// A revoked certificate still names the student and course it was issued for,
/// and that student can still read it.
#[test]
fn test_404_student_and_course_are_unchanged_by_revocation() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = issue_full_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-404-C",
        "CERT-404-C",
    );
    let certificate_id = String::from_str(&env, "CERT-404-C");
    client.revoke_certificate(
        &admin,
        &certificate_id,
        &String::from_str(&env, "ISSUED_IN_ERROR"),
    );

    let certificate = client.get_certificate(&student, &certificate_id);
    assert!(certificate.revoked);
    assert_eq!(certificate.student, student);
    assert_eq!(
        certificate.course_id,
        String::from_str(&env, "COURSE-404-C")
    );
}

/// The certificate carries the ledger it was issued on, not the one the
/// student enrolled or completed on.
#[test]
fn test_405_issued_at_ledger_is_the_ledger_of_issuance() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = funded_student(&env, &token_id);
    let course_id = String::from_str(&env, "COURSE-405-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-405-A",
        PRICE,
    );
    client.enroll(&student, &course_id);
    env.ledger().with_mut(|l| l.sequence_number += 10);
    client.mark_completed(&admin, &student, &course_id, &None);
    env.ledger().with_mut(|l| l.sequence_number += 25);

    let issued_on = env.ledger().sequence();
    let certificate_id = String::from_str(&env, "CERT-405-A");
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &certificate_id,
        &String::from_str(&env, "Course Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-405-A"),
        &None,
        &None,
    );

    assert_eq!(
        client
            .get_certificate(&student, &certificate_id)
            .issued_at_ledger,
        issued_on
    );
}

/// `get_certificate` returns the stored value, however much later it is read.
#[test]
fn test_405_get_certificate_returns_the_stored_issued_at_ledger() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = issue_full_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-405-B",
        "CERT-405-B",
    );
    let issued_on = env.ledger().sequence();
    let certificate_id = String::from_str(&env, "CERT-405-B");

    let stored: Certificate = env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .get(&DataKey::Certificate(certificate_id.clone()))
            .unwrap()
    });
    assert_eq!(stored.issued_at_ledger, issued_on);

    env.ledger().with_mut(|l| l.sequence_number += 50);
    let read = client.get_certificate(&student, &certificate_id);
    assert_eq!(read.issued_at_ledger, stored.issued_at_ledger);
}

// ── #406: a platform fee of zero ────────────────────────────────────────────

/// Zero is a fee in its own right, not "unset": it replaces the 20% default on
/// the next enrollment, and the whole price goes to the instructor.
#[test]
fn test_406_zero_fee_replaces_the_default_on_the_next_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let before_change = funded_student(&env, &token_id);
    let after_change = funded_student(&env, &token_id);
    let course_id = String::from_str(&env, "COURSE-406-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-406-A",
        PRICE,
    );

    // The default fee applies until the override is set.
    client.enroll(&before_change, &course_id);
    let treasury_before = token_client.balance(&treasury);
    let earnings_before = client.get_instructor_earnings(&instructor, &token_id);
    assert_eq!(treasury_before, PRICE * 20 / 100);

    client.set_fee_config(&admin, &token_id, &0u32);
    assert_eq!(client.get_fee_config(&token_id).fee_bps, 0);
    client.enroll(&after_change, &course_id);

    let enrollment = client
        .get_enrollment(&after_change, &after_change, &course_id)
        .unwrap();
    assert_eq!(enrollment.platform_amount, 0);
    assert_eq!(enrollment.instructor_amount, PRICE);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id) - earnings_before,
        PRICE,
        "the instructor is credited the full price"
    );
    assert_eq!(
        token_client.balance(&treasury),
        treasury_before,
        "the treasury receives nothing once the fee is zero"
    );
}

/// `batch_enroll` has its own payment path, which must honour a zero fee too.
#[test]
fn test_406_zero_fee_applies_to_batch_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    client.set_fee_config(&admin, &token_id, &0u32);

    let student = funded_student(&env, &token_id);
    let mut course_ids = soroban_sdk::Vec::new(&env);
    for course in ["COURSE-406-B", "COURSE-406-C"] {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            course,
            PRICE,
        );
        course_ids.push_back(String::from_str(&env, course));
    }
    client.batch_enroll(&student, &course_ids);

    for course_id in course_ids.iter() {
        let enrollment = client
            .get_enrollment(&student, &student, &course_id)
            .unwrap();
        assert_eq!(enrollment.platform_amount, 0);
        assert_eq!(enrollment.instructor_amount, PRICE);
    }
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        PRICE * 2
    );
    assert_eq!(token_client.balance(&treasury), 0);
}
