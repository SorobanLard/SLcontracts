// ============================================================
// COURSE SETTERS AND OWNERSHIP TRANSFER (#440–#443)
// ============================================================
//
// #440 — `set_enrollment_start_ledger` gates enrollment from an exact ledger.
// #441 — `update_course` authorization and field updates.
// #442 — `transfer_course` refuses a frozen (blocked) instructor.
// #443 — `clear_course_max_capacity` restores the unlimited default.

use super::*;

/// Creates a student holding enough of the payment token to enroll.
fn funded_student(env: &Env, token_id: &Address) -> Address {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    student
}

/// Asserts that no field of a course record differs between two reads.
fn assert_course_unchanged(before: &Course, after: &Course) {
    assert_eq!(before.id, after.id);
    assert_eq!(before.instructor, after.instructor);
    assert_eq!(before.price, after.price);
    assert_eq!(before.platform_fee_percent, after.platform_fee_percent);
    assert_eq!(before.token, after.token);
    assert_eq!(before.total_enrollments, after.total_enrollments);
    assert_eq!(before.active_enrollments, after.active_enrollments);
    assert_eq!(before.total_earned, after.total_earned);
    assert_eq!(before.status, after.status);
    assert_eq!(before.created_at_ledger, after.created_at_ledger);
    assert_eq!(before.max_capacity, after.max_capacity);
    assert_eq!(
        before.enrollment_start_ledger,
        after.enrollment_start_ledger,
    );
    assert_eq!(
        before.enrollment_expiry_ledgers,
        after.enrollment_expiry_ledgers,
    );
    assert_eq!(before.min_completion_ledgers, after.min_completion_ledgers);
    assert_eq!(before.version, after.version);
    assert_eq!(before.last_updated_ledger, after.last_updated_ledger);
    assert_eq!(before.expires_at_ledger, after.expires_at_ledger);
    assert_eq!(before.content_hash, after.content_hash);
    assert_eq!(before.max_certificates, after.max_certificates);
    assert_eq!(before.certificates_issued, after.certificates_issued);
    assert_eq!(
        before.prerequisite_course_ids,
        after.prerequisite_course_ids,
    );
    assert_eq!(before.archived_at_ledger, after.archived_at_ledger);
    assert_eq!(before.categories, after.categories);
}

// ── #440: the enrollment start ledger ───────────────────────────────────────

/// The instructor and the admin may both set a future start. The call stores
/// it, stamps the update ledger and announces the new value.
#[test]
fn test_440_instructor_and_admin_can_set_a_future_start() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-440-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-440-A",
        1_000_000_000,
    );
    assert_eq!(
        client.get_course(&course_id).unwrap().enrollment_start_ledger,
        None,
    );

    for (caller, delay) in [(&instructor, 10u32), (&admin, 20u32)] {
        env.ledger().with_mut(|l| l.sequence_number += 1);
        let now = env.ledger().sequence();
        let start = now + delay;

        client.set_enrollment_start_ledger(caller, &course_id, &Some(start));

        let (event_course, event_start): (String, Option<u32>) =
            last_event_val(&env, &contract_id, "enrollment_start_set")
                .try_into_val(&env)
                .unwrap();
        assert_eq!(event_course, course_id);
        assert_eq!(event_start, Some(start));

        let course = client.get_course(&course_id).unwrap();
        assert_eq!(course.enrollment_start_ledger, Some(start));
        assert_eq!(course.last_updated_ledger, now);
    }
}

/// Enrollment is refused on the ledger before the start and accepted on the
/// start ledger itself. The refused attempt costs the student nothing.
#[test]
fn test_440_enrollment_opens_exactly_at_the_start_ledger() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let student = funded_student(&env, &token_id);

    let course_id = String::from_str(&env, "COURSE-440-B");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-440-B",
        1_000_000_000,
    );

    let start = env.ledger().sequence() + 10;
    client.set_enrollment_start_ledger(&instructor, &course_id, &Some(start));

    env.ledger().with_mut(|l| l.sequence_number = start - 1);
    let balance = token_client.balance(&student);
    assert!(client.try_enroll(&student, &course_id).is_err());
    assert_eq!(token_client.balance(&student), balance);
    assert_eq!(client.get_course(&course_id).unwrap().total_enrollments, 0);

    env.ledger().with_mut(|l| l.sequence_number = start);
    client.enroll(&student, &course_id);
    assert_eq!(client.get_course(&course_id).unwrap().total_enrollments, 1);
}

/// The setter does not compare the start with the current ledger: a start that
/// is already reached is stored as given and leaves enrollment open.
#[test]
fn test_440_a_start_already_reached_leaves_enrollment_open() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-440-C");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-440-C",
        1_000_000_000,
    );
    env.ledger().with_mut(|l| l.sequence_number += 100);

    let now = env.ledger().sequence();
    for start in [0, now - 1, now] {
        client.set_enrollment_start_ledger(&instructor, &course_id, &Some(start));
        assert_eq!(
            client.get_course(&course_id).unwrap().enrollment_start_ledger,
            Some(start)
        );
        client.enroll(&funded_student(&env, &token_id), &course_id);
    }
    assert_eq!(client.get_course(&course_id).unwrap().total_enrollments, 3);
}

/// The largest ledger keeps the course closed, and `None` opens it at once.
#[test]
fn test_440_none_removes_the_furthest_possible_start() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = funded_student(&env, &token_id);

    let course_id = String::from_str(&env, "COURSE-440-D");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-440-D",
        1_000_000_000,
    );

    client.set_enrollment_start_ledger(&instructor, &course_id, &Some(u32::MAX));
    assert_eq!(
        client.get_course(&course_id).unwrap().enrollment_start_ledger,
        Some(u32::MAX)
    );
    assert!(client.try_enroll(&student, &course_id).is_err());

    client.set_enrollment_start_ledger(&instructor, &course_id, &None);
    assert_eq!(
        client.get_course(&course_id).unwrap().enrollment_start_ledger,
        None,
    );
    client.enroll(&student, &course_id);
}

/// A stranger may not set the start.
#[test]
#[should_panic(expected = "unauthorized")]
fn test_440_a_stranger_cannot_set_the_start() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-440-E",
        1_000_000_000,
    );
    client.set_enrollment_start_ledger(
        &Address::generate(&env),
        &String::from_str(&env, "COURSE-440-E"),
        &Some(100u32),
    );
}

/// A course that was never registered has no start to set.
#[test]
#[should_panic(expected = "course not found")]
fn test_440_an_unknown_course_is_refused() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_enrollment_start_ledger(
        &admin,
        &String::from_str(&env, "NO-SUCH-COURSE"),
        &Some(100u32),
    );
}

/// While the instructor is frozen not even the admin may move the start.
#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_440_a_frozen_instructors_course_is_refused() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-440-F",
        1_000_000_000,
    );
    client.freeze_instructor(&admin, &instructor);
    client.set_enrollment_start_ledger(
        &admin,
        &String::from_str(&env, "COURSE-440-F"),
        &Some(100u32),
    );
}

/// Archived is terminal, so the start can no longer change.
#[test]
#[should_panic(expected = "cannot update archived course")]
fn test_440_an_archived_course_is_refused() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-440-G");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-440-G",
        1_000_000_000,
    );
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    client.set_enrollment_start_ledger(&instructor, &course_id, &Some(100u32));
}

/// Setting one course's start leaves the instructor's other course alone, and
/// refused calls (wrong caller, missing signature) leave the target alone.
#[test]
fn test_440_other_courses_and_refused_calls_change_nothing() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    for course in ["COURSE-440-H", "COURSE-440-I"] {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            course,
            1_000_000_000,
        );
    }
    let target_id = String::from_str(&env, "COURSE-440-H");
    let other_id = String::from_str(&env, "COURSE-440-I");
    let other = client.get_course(&other_id).unwrap();

    let start = env.ledger().sequence() + 50;
    client.set_enrollment_start_ledger(&instructor, &target_id, &Some(start));
    assert_course_unchanged(&other, &client.get_course(&other_id).unwrap());
    client.enroll(&funded_student(&env, &token_id), &other_id);

    let target = client.get_course(&target_id).unwrap();
    env.ledger().with_mut(|l| l.sequence_number += 1);
    let stranger = Address::generate(&env);
    assert!(client
        .try_set_enrollment_start_ledger(&stranger, &target_id, &None)
        .is_err());

    // Naming the instructor is not enough without their signature.
    env.set_auths(&[]);
    assert!(client
        .try_set_enrollment_start_ledger(&instructor, &target_id, &None)
        .is_err());
    assert_course_unchanged(&target, &client.get_course(&target_id).unwrap());
}

// ── #441: updating a course ─────────────────────────────────────────────────

/// The instructor and the admin may both update the price and the capacity.
/// Each call bumps the version by one, stamps the ledger and names the caller.
#[test]
fn test_441_instructor_and_admin_can_update_both_fields() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-441-A");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-441-A",
        1_000_000_000,
    );

    for (caller, price, capacity) in [
        (&instructor, 2_000_000_000i128, 10u32),
        (&admin, 3_000_000_000i128, 5u32),
    ] {
        env.ledger().with_mut(|l| l.sequence_number += 1);
        let now = env.ledger().sequence();
        let mut expected = client.get_course(&course_id).unwrap();

        let version =
            client.update_course(caller, &course_id, &Some(price), &Some(Some(capacity)));

        let (event_course, event_version, event_caller): (String, u32, Address) =
            last_event_val(&env, &contract_id, "course_updated")
                .try_into_val(&env)
                .unwrap();
        assert_eq!(event_course, course_id);
        assert_eq!(event_version, version);
        assert_eq!(event_caller, *caller);

        // Everything but the updated fields stays as it was.
        expected.price = price;
        expected.max_capacity = Some(capacity);
        expected.version += 1;
        expected.last_updated_ledger = now;
        assert_eq!(version, expected.version);
        assert_course_unchanged(&expected, &client.get_course(&course_id).unwrap());
    }
}

/// Each field can be updated without touching the other.
#[test]
fn test_441_each_field_updates_on_its_own() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-441-B");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-441-B",
        1_000_000_000,
    );

    client.update_course(&instructor, &course_id, &None, &Some(Some(1u32)));
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.price, 1_000_000_000);
    assert_eq!(course.max_capacity, Some(1));

    client.update_course(&instructor, &course_id, &Some(2_000_000_000i128), &None);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.price, 2_000_000_000);
    assert_eq!(course.max_capacity, Some(1));
}

/// A call with nothing to update returns the current version and writes
/// nothing. `Some(None)` encodes to the same value as `None`, so it is also a
/// no-op: lifting a cap is the job of `clear_course_max_capacity`.
#[test]
fn test_441_an_empty_update_is_a_no_op() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-441-C");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-441-C",
        1_000_000_000,
    );
    client.update_course(&instructor, &course_id, &None, &Some(Some(3u32)));
    let before = client.get_course(&course_id).unwrap();
    env.ledger().with_mut(|l| l.sequence_number += 1);

    for capacity in [None, Some(None)] {
        let version = client.update_course(&instructor, &course_id, &None, &capacity);
        assert_eq!(version, before.version);
        assert_course_unchanged(&before, &client.get_course(&course_id).unwrap());
    }
}

/// Free, the cheapest and the dearest price are accepted. One stroop outside
/// the range, or a negative price, is refused and keeps the stored price.
#[test]
fn test_441_price_boundaries() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-441-D");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-441-D",
        1_000_000_000,
    );

    let min = SorobanLardContract::MIN_COURSE_PRICE_STROOPS;
    let max = SorobanLardContract::MAX_COURSE_PRICE_STROOPS;
    for price in [0, min, max] {
        client.update_course(&instructor, &course_id, &Some(price), &None);
        assert_eq!(client.get_course(&course_id).unwrap().price, price);
    }

    let before = client.get_course(&course_id).unwrap();
    for price in [-1, 1, min - 1, max + 1] {
        assert!(
            client
                .try_update_course(&instructor, &course_id, &Some(price), &None)
                .is_err(),
            "price {} must be refused",
            price
        );
    }
    // A bad capacity also discards the valid price sent along with it.
    assert!(client
        .try_update_course(&instructor, &course_id, &Some(min), &Some(Some(0u32)))
        .is_err());
    assert_course_unchanged(&before, &client.get_course(&course_id).unwrap());
}

/// A stranger may not update a course.
#[test]
#[should_panic(expected = "unauthorized")]
fn test_441_a_stranger_cannot_update_a_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-441-E",
        1_000_000_000,
    );
    client.update_course(
        &Address::generate(&env),
        &String::from_str(&env, "COURSE-441-E"),
        &Some(2_000_000_000i128),
        &None,
    );
}

/// While the instructor is frozen not even the admin may update the course.
#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_441_a_frozen_instructors_course_is_refused() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-441-F",
        1_000_000_000,
    );
    client.freeze_instructor(&admin, &instructor);
    client.update_course(
        &admin,
        &String::from_str(&env, "COURSE-441-F"),
        &Some(2_000_000_000i128),
        &None,
    );
}

/// Archived is terminal, so its fields can no longer change.
#[test]
#[should_panic(expected = "cannot update archived course")]
fn test_441_an_archived_course_is_refused() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-441-G");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-441-G",
        1_000_000_000,
    );
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    client.update_course(&instructor, &course_id, &Some(2_000_000_000i128), &None);
}

/// An update reaches neither the instructor's other course, nor a past
/// enrollment, nor any balance. Only later enrollments pay the new price.
#[test]
fn test_441_other_courses_enrollments_and_balances_are_untouched() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    for course in ["COURSE-441-H", "COURSE-441-I"] {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            course,
            1_000_000_000,
        );
    }
    let target_id = String::from_str(&env, "COURSE-441-H");
    let other_id = String::from_str(&env, "COURSE-441-I");

    let early = funded_student(&env, &token_id);
    client.enroll(&early, &target_id);

    let other = client.get_course(&other_id).unwrap();
    let old_version = client.get_course(&target_id).unwrap().version;
    let early_balance = token_client.balance(&early);
    let treasury_balance = token_client.balance(&treasury);
    let earnings = client.get_instructor_earnings(&instructor, &token_id);

    client.update_course(&instructor, &target_id, &Some(2_000_000_000i128), &None);

    assert_course_unchanged(&other, &client.get_course(&other_id).unwrap());
    let enrollment = client.get_enrollment(&early, &early, &target_id).unwrap();
    assert_eq!(enrollment.amount_paid, 1_000_000_000);
    assert_eq!(enrollment.course_version, old_version);
    assert_eq!(token_client.balance(&early), early_balance);
    assert_eq!(token_client.balance(&treasury), treasury_balance);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        earnings,
    );

    let late = funded_student(&env, &token_id);
    client.enroll(&late, &target_id);
    let enrollment = client.get_enrollment(&late, &late, &target_id).unwrap();
    assert_eq!(enrollment.amount_paid, 2_000_000_000);
    assert_eq!(enrollment.course_version, old_version + 1);
}

/// Refused calls (the instructor of another course, a missing signature) leave
/// the course as it was.
#[test]
fn test_441_refused_callers_change_nothing() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let other_instructor = Address::generate(&env);

    for (owner, course) in [
        (&instructor, "COURSE-441-J"),
        (&other_instructor, "COURSE-441-K"),
    ] {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            owner,
            course,
            1_000_000_000,
        );
    }
    let course_id = String::from_str(&env, "COURSE-441-J");
    let before = client.get_course(&course_id).unwrap();

    assert!(client
        .try_update_course(&other_instructor, &course_id, &Some(0i128), &None)
        .is_err());

    // Naming the instructor is not enough without their signature.
    env.set_auths(&[]);
    assert!(client
        .try_update_course(&instructor, &course_id, &Some(0i128), &None)
        .is_err());
    assert_course_unchanged(&before, &client.get_course(&course_id).unwrap());
}

// ── #442: transferring to or from a frozen instructor ───────────────────────
//
// The contract keeps one flag per instructor, `InstructorBlocked`, which
// `freeze_instructor` sets: "blocked" and "frozen" are the same state.

/// With neither side frozen the course changes hands. Earnings already
/// credited and the instructor's other course stay where they are.
#[test]
fn test_442_transfer_succeeds_when_neither_side_is_frozen() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let recipient = Address::generate(&env);

    for course in ["COURSE-442-A", "COURSE-442-B"] {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            course,
            1_000_000_000,
        );
    }
    let course_id = String::from_str(&env, "COURSE-442-A");
    let other_id = String::from_str(&env, "COURSE-442-B");

    let student = funded_student(&env, &token_id);
    client.enroll(&student, &course_id);
    let earnings = client.get_instructor_earnings(&instructor, &token_id);
    assert!(earnings > 0);

    let other = client.get_course(&other_id).unwrap();
    let mut expected = client.get_course(&course_id).unwrap();
    env.ledger().with_mut(|l| l.sequence_number += 1);

    client.transfer_course(&instructor, &admin, &course_id, &recipient);
    assert!(has_event(&env, &contract_id, "course_transferred"));

    expected.instructor = recipient.clone();
    expected.last_updated_ledger = env.ledger().sequence();
    assert_course_unchanged(&expected, &client.get_course(&course_id).unwrap());
    assert_course_unchanged(&other, &client.get_course(&other_id).unwrap());

    assert_eq!(client.get_instructor_course_count(&instructor), 1);
    assert_eq!(client.get_instructor_course_count(&recipient), 1);
    assert!(client
        .get_courses_by_instructor(&recipient)
        .contains(&course_id));
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        earnings,
    );
    assert_eq!(client.get_instructor_earnings(&recipient, &token_id), 0);
    assert!(client
        .get_enrollment(&student, &student, &course_id)
        .is_some());

    // From here on the new owner earns.
    client.enroll(&funded_student(&env, &token_id), &course_id);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        earnings,
    );
    assert!(client.get_instructor_earnings(&recipient, &token_id) > 0);
}

/// A frozen instructor cannot receive a course.
#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_442_a_frozen_recipient_is_refused() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let recipient = Address::generate(&env);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-442-C",
        1_000_000_000,
    );
    client.freeze_instructor(&admin, &recipient);
    client.transfer_course(
        &instructor,
        &admin,
        &String::from_str(&env, "COURSE-442-C"),
        &recipient,
    );
}

/// Nor can a frozen instructor hand a course away to escape the freeze.
#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_442_a_frozen_current_instructor_is_refused() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-442-D",
        1_000_000_000,
    );
    client.freeze_instructor(&admin, &instructor);
    client.transfer_course(
        &instructor,
        &admin,
        &String::from_str(&env, "COURSE-442-D"),
        &Address::generate(&env),
    );
}

/// A refused transfer leaves the course, the counts, the lists and the
/// earnings alone. Lifting the freeze is all it takes to let it through.
#[test]
fn test_442_a_refused_transfer_changes_nothing_until_the_freeze_is_lifted() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let recipient = Address::generate(&env);

    let course_id = String::from_str(&env, "COURSE-442-E");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-442-E",
        1_000_000_000,
    );
    client.enroll(&funded_student(&env, &token_id), &course_id);
    let earnings = client.get_instructor_earnings(&instructor, &token_id);

    client.freeze_instructor(&admin, &recipient);
    assert!(client.is_instructor_frozen(&recipient));
    let before = client.get_course(&course_id).unwrap();
    env.ledger().with_mut(|l| l.sequence_number += 1);

    assert!(client
        .try_transfer_course(&instructor, &admin, &course_id, &recipient)
        .is_err());

    assert_course_unchanged(&before, &client.get_course(&course_id).unwrap());
    assert_eq!(client.get_instructor_course_count(&instructor), 1);
    assert_eq!(client.get_instructor_course_count(&recipient), 0);
    assert_eq!(client.get_courses_by_instructor(&recipient).len(), 0);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        earnings,
    );
    assert_eq!(client.get_instructor_earnings(&recipient, &token_id), 0);

    client.unfreeze_instructor(&admin, &recipient);
    client.transfer_course(&instructor, &admin, &course_id, &recipient);
    assert_eq!(client.get_course(&course_id).unwrap().instructor, recipient);
}

/// The freeze is per address: one frozen instructor does not stop a transfer
/// between two others.
#[test]
fn test_442_an_unrelated_freeze_does_not_block_the_transfer() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let recipient = Address::generate(&env);
    let bystander = Address::generate(&env);

    let course_id = String::from_str(&env, "COURSE-442-F");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-442-F",
        1_000_000_000,
    );
    client.freeze_instructor(&admin, &bystander);

    client.transfer_course(&instructor, &admin, &course_id, &recipient);
    assert_eq!(client.get_course(&course_id).unwrap().instructor, recipient);
    assert!(client.is_instructor_frozen(&bystander));
}

/// Only the current instructor may give the course away.
#[test]
#[should_panic(expected = "unauthorized")]
fn test_442_a_non_owner_cannot_transfer() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-442-G",
        1_000_000_000,
    );
    client.transfer_course(
        &Address::generate(&env),
        &admin,
        &String::from_str(&env, "COURSE-442-G"),
        &Address::generate(&env),
    );
}

/// The co-approver has to be the platform admin.
#[test]
#[should_panic(expected = "unauthorized: transfer_course - caller is not admin")]
fn test_442_a_non_admin_cannot_co_approve() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-442-H",
        1_000_000_000,
    );
    client.transfer_course(
        &instructor,
        &Address::generate(&env),
        &String::from_str(&env, "COURSE-442-H"),
        &Address::generate(&env),
    );
}

/// The instructor's signature alone does not move the course.
#[test]
fn test_442_transfer_needs_the_admins_signature_too() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let recipient = Address::generate(&env);

    let course_id = String::from_str(&env, "COURSE-442-I");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-442-I",
        1_000_000_000,
    );
    let before = client.get_course(&course_id).unwrap();

    env.mock_auths(&[MockAuth {
        address: &instructor,
        invoke: &MockAuthInvoke {
            contract: &contract_id,
            fn_name: "transfer_course",
            args: (
                instructor.clone(),
                admin.clone(),
                course_id.clone(),
                recipient.clone(),
            )
                .into_val(&env),
            sub_invokes: &[],
        },
    }]);
    assert!(client
        .try_transfer_course(&instructor, &admin, &course_id, &recipient)
        .is_err());
    assert_course_unchanged(&before, &client.get_course(&course_id).unwrap());
}

// ── #443: clearing the capacity cap ─────────────────────────────────────────

/// Registers and approves a course that starts out capped at `capacity`.
fn register_capped_course(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
    capacity: u32,
) -> String {
    let id = String::from_str(env, course_id);
    client.register_course(
        instructor,
        &id,
        &1_000_000_000,
        token_id,
        &0u32,
        &Some(capacity),
        &BytesN::from_array(env, &[1u8; 32]),
        &soroban_sdk::Vec::new(env),
    );
    env.ledger().with_mut(|l| l.sequence_number += 1);
    client.approve_course(admin, &id);
    id
}

/// The instructor and the admin may both lift a cap, whatever its size. Only
/// the capacity, the version and the update ledger change.
#[test]
fn test_443_instructor_and_admin_can_clear_the_cap() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    for (caller, course, capacity) in [
        (&instructor, "COURSE-443-A", 1u32),
        (&admin, "COURSE-443-B", u32::MAX),
    ] {
        let course_id = register_capped_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            course,
            capacity,
        );
        let mut expected = client.get_course(&course_id).unwrap();
        assert_eq!(expected.max_capacity, Some(capacity));
        env.ledger().with_mut(|l| l.sequence_number += 1);

        client.clear_course_max_capacity(caller, &course_id);

        let (event_course, event_version, event_caller): (String, u32, Address) =
            last_event_val(&env, &contract_id, "course_updated")
                .try_into_val(&env)
                .unwrap();
        assert_eq!(event_course, course_id);
        assert_eq!(event_version, expected.version + 1);
        assert_eq!(event_caller, *caller);

        expected.max_capacity = None;
        expected.version += 1;
        expected.last_updated_ledger = env.ledger().sequence();
        assert_course_unchanged(&expected, &client.get_course(&course_id).unwrap());
    }
}

/// A full course turns students away until the cap is cleared, and a new cap
/// can be set afterwards.
#[test]
fn test_443_a_full_course_reopens_and_can_be_capped_again() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = register_capped_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-443-C",
        1,
    );

    client.enroll(&funded_student(&env, &token_id), &course_id);
    let second = funded_student(&env, &token_id);
    assert!(client.try_enroll(&second, &course_id).is_err());

    client.clear_course_max_capacity(&instructor, &course_id);
    client.enroll(&second, &course_id);
    assert_eq!(client.get_course(&course_id).unwrap().total_enrollments, 2);

    client.update_course(&instructor, &course_id, &None, &Some(Some(2u32)));
    assert_eq!(client.get_course(&course_id).unwrap().max_capacity, Some(2));
    assert!(client
        .try_enroll(&funded_student(&env, &token_id), &course_id)
        .is_err());
}

/// Clearing a course that has no cap leaves it unlimited. It still counts as
/// an update, so the version moves.
#[test]
fn test_443_clearing_an_uncapped_course_keeps_it_unlimited() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-443-D");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-443-D",
        1_000_000_000,
    );
    let before = client.get_course(&course_id).unwrap();
    assert_eq!(before.max_capacity, None);

    client.clear_course_max_capacity(&instructor, &course_id);

    let after = client.get_course(&course_id).unwrap();
    assert_eq!(after.max_capacity, None);
    assert_eq!(after.version, before.version + 1);
}

/// A stranger may not lift the cap.
#[test]
#[should_panic(expected = "unauthorized")]
fn test_443_a_stranger_cannot_clear_the_cap() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = register_capped_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-443-E",
        5,
    );

    client.clear_course_max_capacity(&Address::generate(&env), &course_id);
}

/// A course that was never registered has no cap to clear.
#[test]
#[should_panic(expected = "course not found")]
fn test_443_an_unknown_course_is_refused() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.clear_course_max_capacity(&admin, &String::from_str(&env, "NO-SUCH-COURSE"));
}

/// While the instructor is frozen not even the admin may lift the cap.
#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_443_a_frozen_instructors_course_is_refused() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = register_capped_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-443-F",
        5,
    );

    client.freeze_instructor(&admin, &instructor);
    client.clear_course_max_capacity(&admin, &course_id);
}

/// Archived is terminal, so the cap stays on the record.
#[test]
#[should_panic(expected = "cannot update archived course")]
fn test_443_an_archived_course_is_refused() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = register_capped_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-443-G",
        5,
    );

    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    client.clear_course_max_capacity(&instructor, &course_id);
}

/// Clearing one cap leaves the other course's cap, existing enrollments and
/// every balance alone. Refused calls leave the cap in place.
#[test]
fn test_443_other_records_and_refused_calls_change_nothing() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let target_id = register_capped_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-443-H",
        5,
    );
    let other_id = register_capped_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-443-I",
        1,
    );
    let student = funded_student(&env, &token_id);
    client.enroll(&student, &target_id);
    client.enroll(&student, &other_id);

    let other = client.get_course(&other_id).unwrap();
    let enrollment = client
        .get_enrollment(&student, &student, &target_id)
        .unwrap();
    let student_balance = token_client.balance(&student);
    let treasury_balance = token_client.balance(&treasury);
    let earnings = client.get_instructor_earnings(&instructor, &token_id);

    client.clear_course_max_capacity(&instructor, &target_id);

    assert_course_unchanged(&other, &client.get_course(&other_id).unwrap());
    let after = client
        .get_enrollment(&student, &student, &target_id)
        .unwrap();
    assert_eq!(after.amount_paid, enrollment.amount_paid);
    assert_eq!(after.course_version, enrollment.course_version);
    assert_eq!(after.enrollment_ref, enrollment.enrollment_ref);
    assert_eq!(token_client.balance(&student), student_balance);
    assert_eq!(token_client.balance(&treasury), treasury_balance);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        earnings,
    );

    // The other course is still full.
    assert!(client
        .try_enroll(&funded_student(&env, &token_id), &other_id)
        .is_err());

    assert!(client
        .try_clear_course_max_capacity(&student, &other_id)
        .is_err());

    // Naming the instructor is not enough without their signature.
    env.set_auths(&[]);
    assert!(client
        .try_clear_course_max_capacity(&instructor, &other_id)
        .is_err());
    assert_course_unchanged(&other, &client.get_course(&other_id).unwrap());
}
