// ============================================================
// COST BENCHMARKS, INSTRUCTOR FREEZE AND REJECTION GUARDS
// (#393, #394, #397, #398)
// ============================================================
//
// #393 — the CPU and memory cost of one paid `enroll`.
// #394 — the CPU and memory cost of `archive_course` with 50 refunds.
// #397 — `freeze_instructor` pauses every Active course of that instructor.
// #398 — `reject_course` refuses a course that is not Pending.
//
// Run the benchmarks with:
//
//   cargo test benchmark_enroll_with_payment_split -- --nocapture
//   cargo test benchmark_archive_course_50_refunds -- --nocapture
//
// The host resets its budget at the start of every top-level contract call, so
// a cost is read straight after the call it belongs to, with no "before" value
// to subtract. The contract runs natively here, not as Wasm, so treat the
// figures as a lower bound on the on-chain cost.

use super::*;

/// The CPU instruction limit soroban-sdk 22 applies to a test `Env` by default.
/// The live network limit is set by validator vote and can differ.
const DEFAULT_CPU_LIMIT: u64 = 100_000_000;
/// The memory limit soroban-sdk 22 applies to a test `Env` by default (40 MiB).
const DEFAULT_MEMORY_LIMIT: u64 = 40 * 1024 * 1024;

// ── #393: the cost of a paid enrollment ─────────────────────────────────────

/// Measures one `enroll` that splits its payment between the treasury and the
/// instructor's earnings.
///
/// Baseline (soroban-sdk 22.0.11), to be copied from the printed line:
///   CPU instructions: _pending first run_
///   memory bytes:     _pending first run_
#[test]
fn benchmark_enroll_with_payment_split() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let price: i128 = 1_000_000_000;
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &price);

    let course_id = String::from_str(&env, "COURSE-393-BENCH");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-393-BENCH",
        price,
    );

    client.enroll(&student, &course_id);
    let cpu_cost = env.cost_estimate().budget().cpu_instruction_cost();
    let memory_cost = env.cost_estimate().budget().memory_bytes_cost();

    std::println!(
        "enroll with payment split benchmark: {cpu_cost} CPU instructions, {memory_cost} memory bytes"
    );

    // The measured call really did split the payment 20/80.
    let platform_share = price * 20 / 100;
    assert_eq!(token_client.balance(&treasury), platform_share);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        price - platform_share
    );

    assert!(cpu_cost > 0 && cpu_cost <= DEFAULT_CPU_LIMIT);
    assert!(memory_cost > 0 && memory_cost <= DEFAULT_MEMORY_LIMIT);
}

// ── #394: the cost of archiving with refunds ────────────────────────────────

struct ArchiveCost {
    cpu: u64,
    memory: u64,
    read_entries: u32,
    write_entries: u32,
}

/// Archives a course in a fresh `Env`, refunding `refund_count` paid students
/// in the same call, and returns what that call cost.
fn measure_archive_with_refunds(refund_count: u32) -> ArchiveCost {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let asset_client = token::StellarAssetClient::new(&env, &token_id);

    let price: i128 = 100_000_000;
    let course_id = String::from_str(&env, "COURSE-394-BENCH");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-394-BENCH",
        price,
    );

    let mut students = soroban_sdk::Vec::new(&env);
    for _ in 0..refund_count {
        let student = Address::generate(&env);
        asset_client.mint(&student, &price);
        client.enroll(&student, &course_id);
        students.push_back(student);
    }
    client.pause_course(&admin, &course_id);

    // The limits are left at their defaults, so this call aborts if it goes
    // over the CPU or memory limit.
    env.mock_all_auths_allowing_non_root_auth();
    client.archive_course(&admin, &sec_admin, &course_id, &Some(students.clone()));
    let resources = env.cost_estimate().resources();
    let cost = ArchiveCost {
        cpu: env.cost_estimate().budget().cpu_instruction_cost(),
        memory: env.cost_estimate().budget().memory_bytes_cost(),
        read_entries: resources.read_entries,
        write_entries: resources.write_entries,
    };

    // The measured call really did refund everyone and archive the course.
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Archived);
    assert_eq!(course.active_enrollments, 0);
    assert_eq!(token_client.balance(&treasury), 0);
    for student in students.iter() {
        assert_eq!(token_client.balance(&student), price);
    }

    cost
}

/// Measures `archive_course` with 50 refunds, and the marginal cost of one
/// refund: the difference from a single-refund archive, averaged over the 49
/// extra refunds.
///
/// Baseline (soroban-sdk 22.0.11), to be copied from the printed lines:
///   50 refunds: _pending first run_
///   per refund: _pending first run_
///
/// Only the CPU and memory limits are enforced by the test host. Each refund
/// also writes its own ledger entries (the student's enrollment, enrollment
/// history and token balance), so compare the printed entry counts with the
/// network's current per-transaction limits before sending a batch this large.
#[test]
fn benchmark_archive_course_50_refunds() {
    const REFUND_COUNT: u32 = 50;

    let single = measure_archive_with_refunds(1);
    let full = measure_archive_with_refunds(REFUND_COUNT);

    assert!(full.cpu > single.cpu);
    assert!(full.memory > single.memory);

    let extra_refunds = u64::from(REFUND_COUNT - 1);
    let cpu_per_refund = (full.cpu - single.cpu) / extra_refunds;
    let memory_per_refund = (full.memory - single.memory) / extra_refunds;

    std::println!(
        "archive_course benchmark ({REFUND_COUNT} refunds): {} CPU instructions, {} memory bytes, {} entries read, {} entries written",
        full.cpu,
        full.memory,
        full.read_entries,
        full.write_entries
    );
    std::println!(
        "archive_course marginal cost per refund: {cpu_per_refund} CPU instructions, {memory_per_refund} memory bytes"
    );

    assert!(full.cpu <= DEFAULT_CPU_LIMIT);
    assert!(full.memory <= DEFAULT_MEMORY_LIMIT);
}

// ── #397: freezing an instructor pauses their courses ───────────────────────

/// One freeze pauses every Active course the instructor has, not just the
/// first, and leaves a course that is still Pending alone.
#[test]
fn test_397_freeze_pauses_all_active_courses_of_the_instructor() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let active = ["COURSE-397-A", "COURSE-397-B", "COURSE-397-C"];
    for course in active {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            course,
            100_000_000,
        );
        assert_eq!(
            client.get_course(&String::from_str(&env, course)).unwrap().status,
            CourseStatus::Active
        );
    }

    let pending = String::from_str(&env, "COURSE-397-PENDING");
    client.register_course(
        &instructor,
        &pending,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    client.freeze_instructor(&admin, &instructor);

    assert!(client.is_instructor_frozen(&instructor));
    for course in active {
        assert_eq!(
            client.get_course(&String::from_str(&env, course)).unwrap().status,
            CourseStatus::Paused,
            "{course} must be paused by the freeze"
        );
    }
    assert_eq!(
        client.get_course(&pending).unwrap().status,
        CourseStatus::Pending,
        "only Active courses are moved to Paused"
    );
}

/// Freezing one instructor does not touch another instructor's courses.
#[test]
fn test_397_freeze_leaves_other_instructors_courses_active() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let other_instructor = Address::generate(&env);

    for (owner, course) in [
        (&instructor, "COURSE-397-FROZEN"),
        (&other_instructor, "COURSE-397-OTHER-A"),
        (&other_instructor, "COURSE-397-OTHER-B"),
    ] {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            owner,
            course,
            100_000_000,
        );
    }

    client.freeze_instructor(&admin, &instructor);

    assert_eq!(
        client
            .get_course(&String::from_str(&env, "COURSE-397-FROZEN"))
            .unwrap()
            .status,
        CourseStatus::Paused
    );
    assert!(!client.is_instructor_frozen(&other_instructor));
    for course in ["COURSE-397-OTHER-A", "COURSE-397-OTHER-B"] {
        assert_eq!(
            client.get_course(&String::from_str(&env, course)).unwrap().status,
            CourseStatus::Active,
            "{course} belongs to another instructor"
        );
    }
}

/// Once the instructor is unfrozen, the admin can put the paused courses back
/// to Active and students can enroll again.
#[test]
fn test_397_admin_can_unpause_courses_after_unfreeze() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let courses = ["COURSE-397-D", "COURSE-397-E"];
    for course in courses {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            course,
            100_000_000,
        );
    }

    client.freeze_instructor(&admin, &instructor);
    client.unfreeze_instructor(&admin, &instructor);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    for course in courses {
        let course_id = String::from_str(&env, course);
        assert_eq!(
            client.get_course(&course_id).unwrap().status,
            CourseStatus::Paused
        );

        client.unpause_course(&admin, &course_id);
        assert_eq!(
            client.get_course(&course_id).unwrap().status,
            CourseStatus::Active
        );

        client.enroll(&student, &course_id);
        assert!(client.is_enrolled(&student, &course_id));
    }
}

// ── #398: only a Pending course can be rejected ─────────────────────────────

#[test]
#[should_panic(expected = "course is not pending approval")]
fn test_398_reject_active_course_panics() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-398-ACTIVE");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-398-ACTIVE",
        100_000_000,
    );
    assert_eq!(
        client.get_course(&course_id).unwrap().status,
        CourseStatus::Active
    );

    client.reject_course(&admin, &course_id, &String::from_str(&env, "SPAM"));
}

#[test]
#[should_panic(expected = "course is not pending approval")]
fn test_398_reject_paused_course_panics() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-398-PAUSED");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-398-PAUSED",
        100_000_000,
    );
    client.pause_course(&admin, &course_id);
    assert_eq!(
        client.get_course(&course_id).unwrap().status,
        CourseStatus::Paused
    );

    client.reject_course(&admin, &course_id, &String::from_str(&env, "SPAM"));
}

#[test]
#[should_panic(expected = "course is not pending approval")]
fn test_398_reject_archived_course_panics() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-398-ARCHIVED");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-398-ARCHIVED",
        100_000_000,
    );
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    assert_eq!(
        client.get_course(&course_id).unwrap().status,
        CourseStatus::Archived
    );

    client.reject_course(&admin, &course_id, &String::from_str(&env, "SPAM"));
}
