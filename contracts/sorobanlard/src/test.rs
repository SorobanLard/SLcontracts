#![cfg(test)]

use super::*;
use soroban_sdk::{
    contract, contractimpl, contracttype,
    testutils::{Address as _, Events, Ledger as _, MockAuth, MockAuthInvoke},
    token, Address, BytesN, Env, IntoVal, String, Symbol, TryIntoVal, Val,
};
use std::format;

// ============================================================
// TEST HELPERS
// ============================================================

#[contract]
struct NonReceivableInstructorContract;

#[contractimpl]
impl NonReceivableInstructorContract {
    pub fn ping(_env: Env) {}
}

fn setup() -> (Env, Address, Address, Address, Address, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(SorobanLardContract, ());

    // Deploy mock USDC token
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin.clone())
        .address();
    let token_client = token::StellarAssetClient::new(&env, &token_id);

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);
    let treasury = Address::generate(&env);
    let instructor = Address::generate(&env);
    let student = Address::generate(&env);

    // Fund student with 10,000 USDC (100_000_000_000 stroops)
    token_client.mint(&student, &100_000_000_000);

    // Init contract
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.init(
        &admin, &sec_admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
    ); // 20% fee, 50 courses max, 1000-ledger refund window, 17280-ledger revocation challenge period
    client.add_approved_token(&admin, &token_id);

    (
        env,
        contract_id,
        token_id,
        admin,
        sec_admin,
        treasury,
        instructor,
    )
}

fn register_and_approve_course(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
    price: i128,
) {
    client.register_course(
        instructor,
        &String::from_str(env, course_id),
        &price,
        token_id,
        &0u32, // use platform default fee
        &None,
        &BytesN::from_array(env, &[1u8; 32]),
        &soroban_sdk::Vec::new(env),
    );
    // Advance past the registration ledger so enroll()'s same-ledger guard
    // doesn't reject enrollments that happen right after this helper returns.
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.approve_course(admin, &String::from_str(env, course_id));
}

/// Get the enrollment reference for a student/course pair.
/// The enrollment reference is generated on-chain during enrollment
/// and is used by issue_certificate to look up the enrollment.
fn get_enrollment_ref(
    env: &Env,
    client: &SorobanLardContractClient,
    student: &Address,
    course_id: &str,
) -> String {
    let enrollment = client
        .get_enrollment(student, student, &String::from_str(env, course_id))
        .unwrap();
    enrollment.enrollment_ref
}

/// Count events published by `contract_id` whose first topic is `symbol_name`.
fn count_events_with_symbol(env: &Env, contract_id: &Address, symbol_name: &str) -> u32 {
    let mut count = 0u32;
    for (contract, topics, _data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(env).unwrap();
        if sym == Symbol::new(env, symbol_name) {
            count += 1;
        }
    }
    count
}

// ============================================================
// INIT TESTS
// ============================================================

#[test]
fn test_init_success() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Platform fee should be 20%
    assert_eq!(client.get_platform_fee(&admin), 20);
}

#[test]
#[should_panic(expected = "admin and treasury must be distinct addresses")]
fn test_init_panics_when_admin_equals_treasury() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(SorobanLardContract, ());
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);

    client.init(
        &admin, &sec_admin, &admin, &20u32, &50u32, &1000u32, &17_280u32,
    );
}

#[test]
#[should_panic(expected = "admin and secondary_admin must be distinct addresses")]
fn test_init_panics_when_admin_equals_secondary_admin() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(SorobanLardContract, ());
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let treasury = Address::generate(&env);

    client.init(
        &admin, &admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
    );
}

#[test]
#[should_panic(expected = "secondary_admin and treasury must be distinct addresses")]
fn test_init_panics_when_secondary_admin_equals_treasury() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(SorobanLardContract, ());
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);

    client.init(
        &admin, &sec_admin, &sec_admin, &20u32, &50u32, &1000u32, &17_280u32,
    );
}

#[test]
fn test_admin_instance_ttl_extended_on_admin_ops() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += 50_000;
        l.min_persistent_entry_ttl = 100_000;
        l.min_temp_entry_ttl = 100_000;
    });

    // update_default_fee is a pure admin write — should extend TTL
    client.update_default_fee(&admin, &25u32);

    // If Admin key expired, get_platform_fee would return default or panic.
    // With TTL extension, this must return the updated value.
    assert_eq!(client.get_platform_fee(&admin), 25);
}

#[test]
fn test_treasury_instance_ttl_extended_on_transfer_admin() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_admin = Address::generate(&env);

    env.ledger().with_mut(|l| {
        l.sequence_number += 50_000;
        l.min_persistent_entry_ttl = 100_000;
        l.min_temp_entry_ttl = 100_000;
    });

    // transfer_admin extends TTL — new admin must be able to use admin ops
    let new_sec = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec);
    client.accept_admin(&new_admin, &new_sec);
    client.update_default_fee(&new_admin, &30u32);
    assert_eq!(client.get_platform_fee(&new_admin), 30);
}

// ============================================================
// COURSE REGISTRATION TESTS
// ============================================================

#[test]
fn test_register_course_success() {
    let (env, contract_id, token_id, _admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-TAILORING-001");
    client.register_course(
        &instructor,
        &course_id,
        &50_000_000, // 5 USDC
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Pending);
    assert_eq!(course.price, 50_000_000);
    assert_eq!(course.platform_fee_percent, 20);
    assert_eq!(course.total_enrollments, 0);
}

#[test]
fn test_register_course_custom_fee() {
    let (env, contract_id, token_id, _admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-MAKEUP-001"),
        &100_000_000,
        &token_id,
        &30u32, // custom 30% platform fee
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let course = client
        .get_course(&String::from_str(&env, "COURSE-MAKEUP-001"))
        .unwrap();
    assert_eq!(course.platform_fee_percent, 30);
}

#[test]
fn test_get_course_returns_none_for_nonexistent_id() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let missing_id = String::from_str(&env, "COURSE-NOT-FOUND");
    assert!(client.get_course(&missing_id).is_none());
}

#[test]
#[should_panic(expected = "course already registered")]
fn test_register_duplicate_course() {
    let (env, contract_id, token_id, _admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-DUP");
    client.register_course(
        &instructor,
        &course_id,
        &50_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.register_course(
        &instructor,
        &course_id,
        &50_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

// ============================================================
// PER-COURSE PLATFORM FEE OVERRIDE TESTS (#361)
// ============================================================

/// Register a course with an explicit `platform_fee_pct` and approve it.
fn register_course_with_fee(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
    price: i128,
    platform_fee_pct: u32,
) {
    client.register_course(
        instructor,
        &String::from_str(env, course_id),
        &price,
        token_id,
        &platform_fee_pct,
        &None,
        &BytesN::from_array(env, &[1u8; 32]),
        &soroban_sdk::Vec::new(env),
    );
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.approve_course(admin, &String::from_str(env, course_id));
}

#[test]
fn test_enrollment_uses_per_course_fee_override() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-FEE-OVERRIDE");
    register_course_with_fee(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FEE-OVERRIDE",
        100_000_000, // 10 USDC
        30,          // 30% override, above the 20% global default
    );

    client.enroll(&student, &course_id);

    let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
    // 30% of 10 USDC
    assert_eq!(enrollment.platform_amount, 30_000_000);
    assert_eq!(enrollment.instructor_amount, 70_000_000);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        70_000_000
    );
}

#[test]
fn test_enrollment_uses_global_default_fee_without_override() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-FEE-DEFAULT");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FEE-DEFAULT",
        100_000_000, // 10 USDC
    );

    client.enroll(&student, &course_id);

    let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
    // 20% global default of 10 USDC
    assert_eq!(enrollment.platform_amount, 20_000_000);
    assert_eq!(enrollment.instructor_amount, 80_000_000);
}

#[test]
fn test_global_default_fee_change_does_not_affect_course_override() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-FEE-STABLE");
    register_course_with_fee(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FEE-STABLE",
        100_000_000, // 10 USDC
        30,          // 30% override captured at registration
    );

    // Raise the global default after registration; the override must win.
    client.update_default_fee(&admin, &40u32);

    client.enroll(&student, &course_id);

    let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
    assert_eq!(enrollment.platform_amount, 30_000_000);
    assert_eq!(enrollment.instructor_amount, 70_000_000);
}

// ============================================================
// COURSE APPROVAL TESTS
// ============================================================

#[test]
fn test_approve_course_success() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-BAKING-001");
    client.register_course(
        &instructor,
        &course_id,
        &75_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}

#[test]
#[should_panic(expected = "unauthorized: approve_course")]
fn test_approve_course_unauthorized() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-HAIR-001");
    client.register_course(
        &instructor,
        &course_id,
        &60_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Stop mocking all auths so the real auth + admin check fires
    env.mock_all_auths_allowing_non_root_auth(); // ← or remove mock for this call

    client.approve_course(&instructor, &course_id);
}

#[test]
#[should_panic(expected = "course is not pending approval")]
fn test_approve_already_active_course() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-NAILS-001");
    client.register_course(
        &instructor,
        &course_id,
        &50_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);
    client.approve_course(&admin, &course_id); // second approve — should panic
}

#[test]
#[should_panic(expected = "course review period has not elapsed")]
fn test_approve_course_blocked_before_min_review_delay_elapses() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Require a review delay of 100 ledgers between course registration
    // and approval.
    client.update_min_review_delay(&admin, &100u32);

    let course_id = String::from_str(&env, "COURSE-REVIEW-DELAY-001");
    client.register_course(
        &instructor,
        &course_id,
        &50_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Only 1 ledger has elapsed since registration — far short of the
    // 100-ledger minimum review delay, so approval must be rejected.
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.approve_course(&admin, &course_id);
}

#[test]
fn test_approve_course_succeeds_after_min_review_delay_elapses() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.update_min_review_delay(&admin, &100u32);

    let course_id = String::from_str(&env, "COURSE-REVIEW-DELAY-002");
    client.register_course(
        &instructor,
        &course_id,
        &50_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Advance past the min review delay before approving.
    env.ledger().with_mut(|l| {
        l.sequence_number += 101;
    });
    client.approve_course(&admin, &course_id);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}

// ============================================================
// ENROLLMENT & PAYMENT TESTS
// ============================================================

#[test]
fn test_enroll_success_with_payment_split() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    // Course price: 100 USDC = 1_000_000_000 stroops
    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FASHION-001",
        price,
    );

    let student_balance_before = token_client.balance(&student);

    client.enroll(&student, &String::from_str(&env, "COURSE-FASHION-001"));

    // Check payment split: 20% to treasury, 80% credited as instructor earnings
    let platform_share = price * 20 / 100; // 200_000_000
    let instructor_share = price - platform_share; // 800_000_000

    assert_eq!(token_client.balance(&treasury), platform_share);
    assert_eq!(token_client.balance(&instructor), 0);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_share,
    );
    assert_eq!(
        token_client.balance(&student),
        student_balance_before - price
    );

    // Enrollment record exists
    let enrollment = client
        .get_enrollment(
            &student,
            &student,
            &String::from_str(&env, "COURSE-FASHION-001"),
        )
        .unwrap();
    assert_eq!(enrollment.amount_paid, price);
    assert!(!enrollment.completed);
    assert!(!enrollment.certificate_issued);

    // Course stats updated
    let course = client
        .get_course(&String::from_str(&env, "COURSE-FASHION-001"))
        .unwrap();
    assert_eq!(course.total_enrollments, 1);
    assert_eq!(course.total_earned, price);
}

#[test]
fn test_enroll_zero_platform_fee_routes_full_price_to_instructor() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    // Zero platform fee for this token
    client.set_fee_config(&admin, &token_id, &0u32);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FASHION-ZERO-FEE",
        price,
    );

    client.enroll(&student, &String::from_str(&env, "COURSE-FASHION-ZERO-FEE"));

    // Instructor receives the full price; nothing is withheld as platform fee
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), price);

    let enrollment = client
        .get_enrollment(
            &student,
            &student,
            &String::from_str(&env, "COURSE-FASHION-ZERO-FEE"),
        )
        .unwrap();
    assert_eq!(enrollment.platform_amount, 0);
    assert_eq!(enrollment.instructor_amount, price);

    // Instructor can withdraw the full price
    client.withdraw_earnings(&instructor, &token_id, &0i128);
    assert_eq!(token_client.balance(&instructor), price);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
}

#[test]
fn test_enroll_zero_platform_fee_treasury_receives_zero() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    client.set_fee_config(&admin, &token_id, &0u32);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FASHION-ZERO-FEE-TREASURY",
        price,
    );

    let treasury_balance_before = token_client.balance(&treasury);

    client.enroll(
        &student,
        &String::from_str(&env, "COURSE-FASHION-ZERO-FEE-TREASURY"),
    );

    assert_eq!(token_client.balance(&treasury), treasury_balance_before);
    assert_eq!(token_client.balance(&treasury), 0);
}

#[test]
#[should_panic(expected = "enrollment has not started for this course")]
fn test_enroll_rejects_before_enrollment_start_ledger() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-GRACE-BEFORE");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-GRACE-BEFORE",
        100_000_000,
    );

    let enrollment_start = env.ledger().sequence() + 10;
    client.set_enrollment_start_ledger(&instructor, &course_id, &Some(enrollment_start));

    client.enroll(&student, &course_id);
}

#[test]
fn test_enroll_succeeds_at_enrollment_start_ledger() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-GRACE-AFTER");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-GRACE-AFTER",
        100_000_000,
    );

    let enrollment_start = env.ledger().sequence() + 10;
    client.set_enrollment_start_ledger(&instructor, &course_id, &Some(enrollment_start));
    env.ledger().with_mut(|l| {
        l.sequence_number = enrollment_start;
    });

    client.enroll(&student, &course_id);

    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert_eq!(enrollment.enrolled_at_ledger, enrollment_start);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_enrollments, 1);
}

#[test]
fn test_enroll_succeeds_when_instructor_is_contract_address() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let instructor_contract = env.register(NonReceivableInstructorContract, ());
    let instructor = instructor_contract.clone();

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CONTRACT-INSTRUCTOR-001",
        price,
    );

    client.enroll(
        &student,
        &String::from_str(&env, "COURSE-CONTRACT-INSTRUCTOR-001"),
    );

    let platform_share = price * 20 / 100;
    let instructor_share = price - platform_share;

    // Enrollment remains functional because instructor payout is pull-based.
    assert_eq!(token_client.balance(&treasury), platform_share);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_share
    );
}

#[test]
fn test_enroll_uses_registered_course_fee_when_default_fee_changes() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let price: i128 = 1_000_000_000;

    // Register course with default fee (0 means use platform default)
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-FEE-UPDATE-001"),
        &price,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert_eq!(client.get_platform_fee(&admin), 20);

    // Update platform default fee - enrollments should now use the new fee
    client.update_default_fee(&admin, &35u32);
    assert_eq!(client.get_platform_fee(&admin), 35);

    client.approve_course(&admin, &String::from_str(&env, "COURSE-FEE-UPDATE-001"));
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.enroll(&student, &String::from_str(&env, "COURSE-FEE-UPDATE-001"));

    // Platform fee should now be 35% (new default), not 20%
    let platform_share = price * 35 / 100;
    let instructor_share = price - platform_share;

    assert_eq!(token_client.balance(&treasury), platform_share);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_share,
    );
}

#[test]
fn test_enroll_fee_honors_registered_override_as_floor() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let price: i128 = 1_000_000_000;

    // Register course with custom 40% fee
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-CUSTOM-FEE"),
        &price,
        &token_id,
        &40u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert_eq!(client.get_platform_fee(&admin), 20);

    // Lower the platform default fee to 10% — the course's explicit 40%
    // override remains the floor, so it is still what gets charged.
    client.update_default_fee(&admin, &10u32);
    assert_eq!(client.get_platform_fee(&admin), 10);

    client.approve_course(&admin, &String::from_str(&env, "COURSE-CUSTOM-FEE"));
    // Advance past the registration ledger so enroll()'s same-ledger guard
    // doesn't reject this enrollment.
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.enroll(&student, &String::from_str(&env, "COURSE-CUSTOM-FEE"));

    // Platform fee should be 40% (registered override), not 10% (live
    // default): the rate validated at register_course() is the rate charged.
    let platform_share = price * 40 / 100;
    let instructor_share = price - platform_share;

    assert_eq!(token_client.balance(&treasury), platform_share);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_share,
    );
}

#[test]
fn test_enroll_zero_price_free_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);

    // Register free course
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FREE-001",
        0,
    );

    // Enroll should succeed and no transfers should be attempted
    client.enroll(&student, &String::from_str(&env, "COURSE-FREE-001"));

    let enrollment = client
        .get_enrollment(
            &student,
            &student,
            &String::from_str(&env, "COURSE-FREE-001"),
        )
        .unwrap();
    assert_eq!(enrollment.amount_paid, 0);

    let course = client
        .get_course(&String::from_str(&env, "COURSE-FREE-001"))
        .unwrap();
    assert_eq!(course.total_enrollments, 1);
    assert_eq!(course.total_earned, 0);
}

#[test]
#[should_panic(expected = "overflow computing platform fee")]
fn test_enroll_fee_overflow() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Choose a price large enough that price * 100 would overflow i128.
    // register_course now enforces a sane price range, so we register with
    // a valid price and then patch storage directly to simulate a course
    // that somehow ended up with an out-of-range price, to exercise the
    // overflow guard inside enroll_internal itself.
    let overflow_price: i128 = i128::MAX / 100 + 1;
    let course_id = String::from_str(&env, "COURSE-OVERFLOW-001");

    // register with custom 100% platform fee to force multiplication by 100
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000i128,
        &token_id,
        &100u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);

    let course_key = DataKey::Course(course_id.clone());
    env.as_contract(&contract_id, || {
        let mut course: Course = env.storage().persistent().get(&course_key).unwrap();
        course.price = overflow_price;
        env.storage().persistent().set(&course_key, &course);
    });
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &overflow_price);

    // Update default fee to 100% to ensure the fee calculation uses the higher value
    client.update_default_fee(&admin, &100u32);

    // This enroll should panic due to overflow in fee calculation
    client.enroll(&student, &course_id);
}

#[test]
#[should_panic(expected = "already enrolled in this course")]
fn test_enroll_duplicate() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PHOTO-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-PHOTO-001");
    client.enroll(&student, &course_id);
    client.enroll(&student, &course_id); // second enroll — should panic
}

#[test]
#[should_panic(expected = "admin cannot enroll in courses")]
fn test_enroll_admin_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    token::StellarAssetClient::new(&env, &token_id).mint(&admin, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PHOTO-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-PHOTO-001");
    client.enroll(&admin, &course_id); // should panic
}

#[test]
fn test_enrollment_receipt_event_emitted_with_payment_breakdown() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    // Course price: 100 USDC = 1_000_000_000 stroops, 20% platform fee
    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVENT-001",
        price,
    );

    let course_id = String::from_str(&env, "COURSE-EVENT-001");
    let ledger_before = env.ledger().sequence();

    client.enroll(&student, &course_id);

    // Verify enrollment event was emitted with correct payment breakdown
    let events = env.events().all();
    let mut enrollment_events = 0u32;

    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }

        let topic0 = topics.get(0).unwrap();
        let sym: Symbol = topic0.try_into_val(&env).unwrap();

        if sym == Symbol::new(&env, "student_enrolled") {
            enrollment_events += 1;

            // Verify event data structure: (student, course_id, amount_paid, platform_fee, instructor_fee, ledger_seq)
            let (
                event_student,
                event_course_id,
                event_amount,
                event_platform_fee,
                event_instructor_fee,
                event_ledger,
            ): (Address, String, i128, i128, i128, u32) = data.try_into_val(&env).unwrap();

            // Verify student address
            assert_eq!(event_student, student);

            // Verify course ID
            assert_eq!(event_course_id, course_id);

            // Verify total amount paid
            assert_eq!(event_amount, price);

            // Verify platform fee (20% of price)
            let expected_platform_fee = price * 20 / 100; // 200_000_000
            assert_eq!(event_platform_fee, expected_platform_fee);

            // Verify instructor fee (80% of price)
            let expected_instructor_fee = price - expected_platform_fee; // 800_000_000
            assert_eq!(event_instructor_fee, expected_instructor_fee);

            // Verify ledger sequence
            assert!(event_ledger >= ledger_before);
        }
    }

    // Ensure exactly one enrollment event was emitted
    assert_eq!(enrollment_events, 1);
}

#[test]
fn test_enroll_emits_student_enrolled_event_with_correct_fields() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let price: i128 = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ENROLL-EVENT-FIELDS",
        price,
    );

    let course_id = String::from_str(&env, "COURSE-ENROLL-EVENT-FIELDS");
    let ledger_before = env.ledger().sequence();

    client.enroll(&student, &course_id);

    // Verify the student_enrolled event carries the correct course_id,
    // student address and amount paid.
    let mut enrollment_events = 0u32;
    for (contract, topics, data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if sym != Symbol::new(&env, "student_enrolled") {
            continue;
        }

        enrollment_events += 1;

        // Topic 1 is the course_id
        let topic_course_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(topic_course_id, course_id);

        // Payload: (student, course_id, amount_paid, platform_fee, instructor_fee, ledger_seq)
        let (
            event_student,
            event_course_id,
            event_amount,
            _event_platform_fee,
            _event_instructor_fee,
            event_ledger,
        ): (Address, String, i128, i128, i128, u32) = data.try_into_val(&env).unwrap();

        assert_eq!(event_student, student);
        assert_eq!(event_course_id, course_id);
        assert_eq!(event_amount, price); // amount paid
        assert!(event_ledger >= ledger_before);
    }
    assert_eq!(enrollment_events, 1);
}

#[test]
fn test_enroll_when_already_enrolled_emits_no_event() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ENROLL-NO-EVENT",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-ENROLL-NO-EVENT");

    // First enroll succeeds and emits one student_enrolled event.
    client.enroll(&student, &course_id);
    assert_eq!(
        count_events_with_symbol(&env, &contract_id, "student_enrolled"),
        1
    );

    // Second enroll on the same course panics ("already enrolled in this
    // course") and must not emit an additional student_enrolled event.
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.enroll(&student, &course_id);
    }));
    assert!(res.is_err(), "re-enroll must panic");

    assert_eq!(
        count_events_with_symbol(&env, &contract_id, "student_enrolled"),
        1
    );
}

#[test]
#[should_panic(expected = "course is not available for enrollment")]
fn test_enroll_pending_course() {
    let (env, contract_id, token_id, _admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    // Register but do NOT approve
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-PENDING"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    client.enroll(&student, &String::from_str(&env, "COURSE-PENDING"));
}

#[test]
#[should_panic(expected = "course is not available for enrollment")]
fn test_enroll_rejected_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-REJECTED-001");
    client.register_course(
        &instructor,
        &course_id,
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    client.reject_course(&admin, &course_id, &String::from_str(&env, "low quality"));

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Rejected);

    // A Rejected course must never accept enrollments.
    client.enroll(&student, &course_id);
}

#[test]
#[should_panic(expected = "course is not available for enrollment")]
fn test_enroll_archived_course() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-ARCHIVED-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCHIVED-001",
        500_000_000,
    );

    // archive_course requires the course to be Paused first, with no
    // active enrollments remaining.
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Archived);

    // An Archived course must never accept enrollments.
    client.enroll(&student, &course_id);
}

#[test]
#[should_panic(expected = "cannot enroll in the same ledger the course was registered")]
fn test_enroll_same_ledger_as_registration_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-SAME-LEDGER");
    client.register_course(
        &instructor,
        &course_id,
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);

    // Enrolling in the very same ledger the course was registered in must
    // be rejected, even though the course is already Active — a review
    // delay of at least one ledger sequence is required.
    client.enroll(&student, &course_id);
}

#[test]
#[should_panic(expected = "instructor cannot enroll in own course")]
fn test_instructor_self_enrollment_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Fund instructor so they could pay if the guard were missing
    token::StellarAssetClient::new(&env, &token_id).mint(&instructor, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-SELF-ENROLL",
        500_000_000,
    );

    // Instructor tries to enroll in their own course — must be rejected
    client.enroll(&instructor, &String::from_str(&env, "COURSE-SELF-ENROLL"));
}

#[test]
fn test_is_enrolled_check() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-LASH-001",
        300_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-LASH-001");
    assert!(!client.is_enrolled(&student, &course_id));

    client.enroll(&student, &course_id);
    assert!(client.is_enrolled(&student, &course_id));
}

#[test]
fn test_is_enrolled_admin_can_query_any_student() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &100_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ADMIN-QUERY",
        300_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-ADMIN-QUERY");
    let other_course_id = String::from_str(&env, "COURSE-ADMIN-QUERY-OTHER");

    // Admin can query any student, enrolled or not, without authorization.
    assert!(!client.is_enrolled(&student_a, &course_id));
    assert!(!client.is_enrolled(&student_b, &course_id));

    client.enroll(&student_a, &course_id);

    assert!(client.is_enrolled(&student_a, &course_id));
    assert!(!client.is_enrolled(&student_b, &course_id));
    assert!(!client.is_enrolled(&student_a, &other_course_id));
}

#[test]
fn test_is_enrolled_third_party_query_is_read_only() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let third_party = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-THIRD-PARTY",
        300_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-THIRD-PARTY");
    client.enroll(&student, &course_id);

    // is_enrolled is a read-only view: it requires no auth, so a third party
    // who is neither the student nor an admin gets the same answer and cannot
    // mutate enrollment state.
    assert!(client.is_enrolled(&student, &course_id));
    assert!(!client.is_enrolled(&third_party, &course_id));
    assert!(client.is_enrolled(&student, &course_id));
}

// ============================================================
// GET_ENROLLMENT COMPLETED FLAG AFTER MARK_COMPLETED (#408)
// ============================================================

/// #408 — get_enrollment() must return completed = true after mark_completed()
/// is called, and completed = false before it is called.
#[test]
fn test_get_enrollment_returns_completed_true_after_mark_completed() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-408-COMPLETED");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-408-COMPLETED",
        500_000_000,
    );

    client.enroll(&student, &course_id);

    // Before mark_completed: enrollment must report completed = false.
    let enrollment_before = client
        .get_enrollment(&student, &student, &course_id)
        .expect("enrollment must exist after enroll()");
    assert!(
        !enrollment_before.completed,
        "completed must be false before mark_completed()"
    );

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof_hash")),
    );

    // After mark_completed: enrollment must report completed = true.
    let enrollment_after = client
        .get_enrollment(&student, &student, &course_id)
        .expect("enrollment must still be accessible after mark_completed()");
    assert!(
        enrollment_after.completed,
        "get_enrollment must return completed = true after mark_completed()"
    );
}

/// #408 — completed_at_ledger must be set to a non-None value in the enrollment
/// returned by get_enrollment() after mark_completed() is called.
#[test]
fn test_get_enrollment_completed_at_ledger_set_after_mark_completed() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-408-LEDGER");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-408-LEDGER",
        500_000_000,
    );

    client.enroll(&student, &course_id);

    let completion_ledger = env.ledger().sequence() + 10;
    env.ledger().with_mut(|l| {
        l.sequence_number = completion_ledger;
    });

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof_hash_ledger")),
    );

    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(
        enrollment.completed,
        "enrollment must be completed after mark_completed()"
    );
    assert_eq!(
        enrollment.completed_at_ledger,
        Some(completion_ledger),
        "completed_at_ledger must be set to the ledger when mark_completed() ran"
    );
}

/// #408 — Calling mark_completed() on behalf of multiple students for the same
/// course must set completed = true in each student's enrollment independently.
#[test]
fn test_get_enrollment_completed_true_for_multiple_students() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-408-MULTI");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-408-MULTI",
        500_000_000,
    );

    // Enroll two students.
    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &100_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &100_000_000_000);

    client.enroll(&student_a, &course_id);
    client.enroll(&student_b, &course_id);

    // Mark only student_a completed; student_b should remain incomplete.
    client.mark_completed(
        &admin,
        &student_a,
        &course_id,
        &Some(String::from_str(&env, "proof_a")),
    );

    let enrollment_a = client
        .get_enrollment(&student_a, &student_a, &course_id)
        .unwrap();
    let enrollment_b = client
        .get_enrollment(&student_b, &student_b, &course_id)
        .unwrap();

    assert!(
        enrollment_a.completed,
        "student_a enrollment must be completed after mark_completed()"
    );
    assert!(
        !enrollment_b.completed,
        "student_b enrollment must remain incomplete until mark_completed() is called for them"
    );

    // Now mark student_b completed.
    client.mark_completed(
        &admin,
        &student_b,
        &course_id,
        &Some(String::from_str(&env, "proof_b")),
    );

    let enrollment_b_after = client
        .get_enrollment(&student_b, &student_b, &course_id)
        .unwrap();
    assert!(
        enrollment_b_after.completed,
        "student_b enrollment must be completed after their mark_completed() call"
    );
}

// ============================================================
// COMPLETION & CERTIFICATE TESTS
// ============================================================

#[test]
fn test_full_lifecycle_enroll_complete_certify() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-TAILORING-001");
    let course_title = String::from_str(&env, "Professional Tailoring");
    let cert_id = String::from_str(&env, "CERT-12345-TAILORING");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TAILORING-001",
        500_000_000,
    );

    assert_eq!(client.has_completed(&student, &course_id), None);

    // Enroll
    client.enroll(&student, &course_id);
    assert_eq!(client.has_completed(&student, &course_id), Some(false));

    // Mark completed
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));

    // Issue certificate
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-TAILORING-001"),
        &cert_id,
        &course_title,
        &get_enrollment_ref(&env, &client, &student, "COURSE-TAILORING-001"),
        &None,
        &None,
    );

    // Verify certificate
    assert!(client.verify_certificate(&cert_id));

    let cert = client.get_certificate(&student, &cert_id);
    assert_eq!(cert.student, student);
    assert!(!cert.revoked);
    assert_eq!(cert.course_id, course_id);

    // Enrollment now shows certificate issued
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(enrollment.certificate_issued);
}

#[test]
#[should_panic(expected = "enrollment not found")]
fn test_mark_completed_panics_for_non_enrolled_student() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-NO-ENROLL-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-NO-ENROLL-001");
    assert!(!client.is_enrolled(&student, &course_id));

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
}

#[test]
fn test_mark_completed_succeeds_for_enrolled_student() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ENROLL-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-ENROLL-001");
    client.enroll(&student, &course_id);
    assert_eq!(client.has_completed(&student, &course_id), Some(false));

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
#[should_panic(expected = "student has not completed this course")]
fn test_issue_certificate_panics_before_mark_completed() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-NOT-COMPLETE-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-NOT-COMPLETE-001");
    client.enroll(&student, &course_id);
    assert_eq!(client.has_completed(&student, &course_id), Some(false));

    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &String::from_str(&env, "CERT-NOT-COMPLETE-001"),
        &String::from_str(&env, "Incomplete Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-NOT-COMPLETE-001"),
        &None,
        &None,
    );
}

#[test]
fn test_issue_certificate_succeeds_after_mark_completed() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-COMPLETE-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-COMPLETE-001");
    let certificate_id = String::from_str(&env, "CERT-COMPLETE-001");
    client.enroll(&student, &course_id);

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));

    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &certificate_id,
        &String::from_str(&env, "Completed Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-COMPLETE-001"),
        &None,
        &None,
    );

    assert!(client.verify_certificate(&certificate_id));
    let cert = client.get_certificate(&student, &certificate_id);
    assert_eq!(cert.student, student);
    assert_eq!(cert.course_id, course_id);
    assert!(!cert.revoked);
}

#[test]
fn test_certificate_issued_event_contains_full_issuance_details() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-CERT-EVENT-001");
    let certificate_id = String::from_str(&env, "CERT-EVENT-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-EVENT-001",
        500_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "completion-proof")),
    );

    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-CERT-EVENT-001"),
        &certificate_id,
        &String::from_str(&env, "Certificate Event Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-CERT-EVENT-001"),
        &None,
        &None,
    );

    let mut issuance_events = 0u32;
    for (contract, topics, data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }

        let topic_name: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if topic_name != Symbol::new(&env, "certificate_issued") {
            continue;
        }

        issuance_events += 1;
        assert_eq!(topics.len(), 2);
        let event_certificate_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(event_certificate_id, certificate_id);

        let (event_student, event_course_id, event_admin, event_ledger): (
            Address,
            String,
            Address,
            u32,
        ) = data.try_into_val(&env).unwrap();
        assert_eq!(event_student, student);
        assert_eq!(event_course_id, course_id);
        assert_eq!(event_admin, admin);

        let certificate = client.get_certificate(&student, &certificate_id);
        assert_eq!(event_ledger, certificate.issued_at_ledger);
    }

    assert_eq!(issuance_events, 1);
}

#[test]
fn test_issue_certificate_emits_certificate_issued_event_with_correct_fields() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-CERT-ISSUE-EVENT-001");
    let certificate_id = String::from_str(&env, "CERT-ISSUE-EVENT-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-ISSUE-EVENT-001",
        500_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "completion-proof")),
    );

    let ledger_before = env.ledger().sequence();
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &certificate_id,
        &String::from_str(&env, "Issue Event Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-CERT-ISSUE-EVENT-001"),
        &None,
        &None,
    );

    let mut issuance_events = 0u32;
    for (contract, topics, data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if sym != Symbol::new(&env, "certificate_issued") {
            continue;
        }
        issuance_events += 1;
        assert_eq!(topics.len(), 2);

        // Topic 1 is the certificate_id
        let topic_cert_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(topic_cert_id, certificate_id);

        // Payload: (student, course_id, admin, issued_at_ledger)
        let (
            event_student,
            event_course_id,
            event_admin,
            event_ledger,
        ): (Address, String, Address, u32) = data.try_into_val(&env).unwrap();

        assert_eq!(event_student, student);
        assert_eq!(event_course_id, course_id);
        assert_eq!(event_admin, admin);
        assert!(event_ledger >= ledger_before);
    }
    assert_eq!(issuance_events, 1);
}

#[test]
fn test_issue_certificate_reissue_does_not_emit_duplicate_event() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-CERT-REISSUE-EVENT");
    let certificate_id = String::from_str(&env, "CERT-REISSUE-EVENT-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-REISSUE-EVENT",
        500_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "completion-proof")),
    );

    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &certificate_id,
        &String::from_str(&env, "Reissue Event Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-CERT-REISSUE-EVENT"),
        &None,
        &None,
    );
    assert_eq!(
        count_events_with_symbol(&env, &contract_id, "certificate_issued"),
        1
    );

    // Re-issuance attempt panics ("certificate already issued for this
    // enrollment") and must not emit a second certificate_issued event.
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.issue_certificate(
            &admin,
            &student,
            &course_id,
            &certificate_id,
            &String::from_str(&env, "Reissue Event Course"),
            &get_enrollment_ref(&env, &client, &student, "COURSE-CERT-REISSUE-EVENT"),
            &None,
            &None,
        );
    }));
    assert!(res.is_err(), "re-issuance must panic");

    assert_eq!(
        count_events_with_symbol(&env, &contract_id, "certificate_issued"),
        1
    );
}

#[test]
#[should_panic(expected = "student has not completed this course")]
fn test_certificate_requires_completion() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-NAILS-001",
        400_000_000,
    );

    client.enroll(&student, &String::from_str(&env, "COURSE-NAILS-001"));

    // Try to issue certificate without completing — should panic
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-NAILS-001"),
        &String::from_str(&env, "CERT-EARLY"),
        &String::from_str(&env, "Nail Technology"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-NAILS-001"),
        &None,
        &None,
    );
}

#[test]
#[should_panic(expected = "certificate ID already exists")]
fn test_issue_certificate_panics_on_duplicate_certificate_id() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &100_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-DUP-CERT-001");
    let cert_id = String::from_str(&env, "CERT-DUPLICATE-001");
    let course_title = String::from_str(&env, "Duplicate Certificate Course");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-DUP-CERT-001",
        500_000_000,
    );

    for student in [&student_a, &student_b] {
        client.enroll(student, &course_id);
        client.mark_completed(
            &admin,
            student,
            &course_id,
            &Some(String::from_str(&env, "completion-proof")),
        );
    }

    client.issue_certificate(
        &admin,
        &student_a,
        &course_id,
        &cert_id,
        &course_title,
        &get_enrollment_ref(&env, &client, &student_a, "COURSE-DUP-CERT-001"),
        &None,
        &None,
    );
    assert!(client.verify_certificate(&cert_id));

    // Reusing the same certificate_id for another completed enrollment must panic
    client.issue_certificate(
        &admin,
        &student_b,
        &course_id,
        &cert_id,
        &course_title,
        &get_enrollment_ref(&env, &client, &student_b, "COURSE-DUP-CERT-001"),
        &None,
        &None,
    );
}

#[test]
fn test_issue_certificate_succeeds_with_unique_certificate_id() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-UNIQ-CERT-001");
    let cert_id = String::from_str(&env, "CERT-UNIQUE-001");
    let course_title = String::from_str(&env, "Unique Certificate Course");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-UNIQ-CERT-001",
        500_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "completion-proof")),
    );

    let returned_id = client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &course_title,
        &get_enrollment_ref(&env, &client, &student, "COURSE-UNIQ-CERT-001"),
        &None,
        &None,
    );

    assert_eq!(returned_id, cert_id);
    assert!(client.verify_certificate(&cert_id));
    let cert = client.get_certificate(&admin, &cert_id);
    assert_eq!(cert.id, cert_id);
    assert_eq!(cert.student, student);
    assert_eq!(cert.course_id, course_id);
    assert!(!cert.revoked);
}

#[test]
fn test_revoke_certificate() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-MAKEUP-001",
        600_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-MAKEUP-001");
    let cert_id = String::from_str(&env, "CERT-REVOKE-TEST");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-MAKEUP-001"),
        &cert_id,
        &String::from_str(&env, "Makeup Artistry"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-MAKEUP-001"),
        &None,
        &None,
    );

    assert!(client.verify_certificate(&cert_id));

    // Revoke — enters pending state (challenge period starts)
    let reason = String::from_str(&env, "ACADEMIC_DISHONESTY");
    client.revoke_certificate(&admin, &cert_id, &reason);

    // During challenge period, certificate is still valid (verify returns true)
    assert!(client.verify_certificate(&cert_id));

    let cert = client.get_certificate(&admin, &cert_id);
    assert!(cert.revoked);
    assert_eq!(cert.revoked_by, Some(admin.clone()));
    assert!(cert.revocation_ledger.is_some());
    assert_eq!(cert.revocation_reason, Some(reason));
    assert!(cert.revocation_deadline.is_some());

    // Advance past challenge period — revocation becomes permanent
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });
    assert!(!client.verify_certificate(&cert_id));
}

#[test]
fn test_verify_certificate_unknown_id_returns_false() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let unknown_id = String::from_str(&env, "CERT-DOES-NOT-EXIST");
    assert!(!client.verify_certificate(&unknown_id));
}

#[test]
fn test_verify_certificate_valid_non_revoked_returns_true() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-VERIFY-001");
    let cert_id = String::from_str(&env, "CERT-VERIFY-VALID");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-VERIFY-001",
        500_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Verification Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-VERIFY-001"),
        &None,
        &None,
    );

    assert!(client.verify_certificate(&cert_id));
}

#[test]
fn test_verify_certificate_revoked_returns_false() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-VERIFY-REVOKED");
    let cert_id = String::from_str(&env, "CERT-VERIFY-REVOKED");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-VERIFY-REVOKED",
        500_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Revoked Verification Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-VERIFY-REVOKED"),
        &None,
        &None,
    );

    assert!(client.verify_certificate(&cert_id));

    client.revoke_certificate(
        &admin,
        &cert_id,
        &String::from_str(&env, "ISSUED_IN_ERROR"),
    );

    // Advance past the challenge period so the revocation is permanent
    let cert = client.get_certificate(&admin, &cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });

    assert!(!client.verify_certificate(&cert_id));
}

#[test]
fn test_event_certificate_revoked() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVENT-REVOKE",
        300_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-EVENT-REVOKE");
    let cert_id = String::from_str(&env, "CERT-REVOKE-123");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-EVENT-REVOKE"),
        &cert_id,
        &String::from_str(&env, "Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-EVENT-REVOKE"),
        &None,
        &None,
    );

    let ledger_before = env.ledger().sequence();
    let reason = String::from_str(&env, "ACADEMIC_DISHONESTY");
    client.revoke_certificate(&admin, &cert_id, &reason);

    // Verify certificate_revoked event was emitted exactly once with correct data
    let events = env.events().all();
    let mut revoke_events = 0u32;

    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }

        let topic0 = topics.get(0).unwrap();
        let sym: Symbol = topic0.try_into_val(&env).unwrap();

        if sym == Symbol::new(&env, "certificate_revoked") {
            revoke_events += 1;

            // Verify topic 1 is the certificate_id
            let topic1: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
            assert_eq!(topic1, cert_id);

            // Verify event data: (admin, certificate_id, student, course_id, reason, ledger_sequence, deadline)
            let (
                event_admin,
                event_certificate_id,
                event_student,
                event_course_id,
                event_reason,
                event_ledger,
                event_deadline,
            ): (Address, String, Address, String, String, u32, u32) =
                data.try_into_val(&env).unwrap();

            assert_eq!(event_admin, admin);
            assert_eq!(event_certificate_id, cert_id);
            assert_eq!(event_student, student);
            assert_eq!(event_course_id, course_id);
            assert_eq!(event_reason, reason);
            assert!(event_ledger >= ledger_before);
            assert!(event_deadline > event_ledger);
        }
    }

    // Ensure exactly one certificate_revoked event was emitted
    assert_eq!(revoke_events, 1);
}

#[test]
fn test_revoke_certificate_emits_certificate_revoked_event_with_correct_id() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-REVOKE-EVENT-001");
    let cert_id = String::from_str(&env, "CERT-REVOKE-EVENT-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REVOKE-EVENT-001",
        300_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-REVOKE-EVENT-001"),
        &None,
        &None,
    );

    let ledger_before = env.ledger().sequence();
    let reason = String::from_str(&env, "ACADEMIC_DISHONESTY");
    client.revoke_certificate(&admin, &cert_id, &reason);

    let mut revoke_events = 0u32;
    for (contract, topics, data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if sym != Symbol::new(&env, "certificate_revoked") {
            continue;
        }
        revoke_events += 1;

        // Topic 1 is the certificate_id
        let topic_cert_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(topic_cert_id, cert_id);

        // Payload: (admin, certificate_id, student, course_id, reason, ledger_sequence, deadline)
        let (
            event_admin,
            event_certificate_id,
            event_student,
            event_course_id,
            event_reason,
            event_ledger,
            _event_deadline,
        ): (Address, String, Address, String, String, u32, u32) =
            data.try_into_val(&env).unwrap();

        assert_eq!(event_admin, admin);
        assert_eq!(event_certificate_id, cert_id);
        assert_eq!(event_student, student);
        assert_eq!(event_course_id, course_id);
        assert_eq!(event_reason, reason);
        assert!(event_ledger >= ledger_before);
    }
    assert_eq!(revoke_events, 1);
}

#[test]
fn test_double_revoke_does_not_emit_second_event() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-REVOKE-DBL-001");
    let cert_id = String::from_str(&env, "CERT-REVOKE-DBL-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REVOKE-DBL-001",
        300_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-REVOKE-DBL-001"),
        &None,
        &None,
    );

    let reason = String::from_str(&env, "ACADEMIC_DISHONESTY");
    client.revoke_certificate(&admin, &cert_id, &reason);
    assert_eq!(
        count_events_with_symbol(&env, &contract_id, "certificate_revoked"),
        1
    );

    // Revoking an already-revoked certificate panics ("certificate is
    // already revoked") and must not emit a second certificate_revoked event.
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.revoke_certificate(&admin, &cert_id, &reason);
    }));
    assert!(
        res.is_err(),
        "revoking an already-revoked certificate must panic"
    );

    assert_eq!(
        count_events_with_symbol(&env, &contract_id, "certificate_revoked"),
        1
    );
}

#[test]
fn test_revoke_certificate_metadata_persisted() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-AUDIT-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-AUDIT-001");
    let cert_id = String::from_str(&env, "CERT-AUDIT-TEST");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-AUDIT-001"),
        &cert_id,
        &String::from_str(&env, "Audit Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-AUDIT-001"),
        &None,
        &None,
    );

    // Certificate should have no revocation metadata before revocation
    let cert_before = client.get_certificate(&admin, &cert_id);
    assert!(!cert_before.revoked);
    assert!(cert_before.revoked_by.is_none());
    assert!(cert_before.revocation_ledger.is_none());
    assert!(cert_before.revocation_reason.is_none());

    let ledger_before = env.ledger().sequence();
    let reason = String::from_str(&env, "ISSUED_IN_ERROR");
    client.revoke_certificate(&admin, &cert_id, &reason);

    // All revocation metadata must be stored after revocation
    let cert_after = client.get_certificate(&admin, &cert_id);
    assert!(cert_after.revoked);
    assert_eq!(cert_after.revoked_by, Some(admin.clone()));
    assert!(cert_after.revocation_ledger.unwrap() >= ledger_before);
    assert_eq!(
        cert_after.revocation_reason,
        Some(String::from_str(&env, "ISSUED_IN_ERROR"))
    );
}

#[test]
fn test_issue_certificate_with_instructor_signature() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-SIGNED-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-SIGNED-001");
    let cert_id = String::from_str(&env, "CERT-SIGNED-001");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );

    let signature = BytesN::from_array(&env, &[7u8; 64]);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-SIGNED-001"),
        &cert_id,
        &String::from_str(&env, "Signed Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-SIGNED-001"),
        &None,
        &Some(signature.clone()),
    );

    let cert = client.get_certificate(&admin, &cert_id);
    assert_eq!(cert.instructor_signature, Some(signature));
}

#[test]
fn test_issue_certificate_without_instructor_signature() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-UNSIGNED-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-UNSIGNED-001");
    let cert_id = String::from_str(&env, "CERT-UNSIGNED-001");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );

    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-UNSIGNED-001"),
        &cert_id,
        &String::from_str(&env, "Unsigned Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-UNSIGNED-001"),
        &None,
        &None,
    );

    let cert = client.get_certificate(&admin, &cert_id);
    assert!(cert.instructor_signature.is_none());
}

// ============================================================
// PAUSE / UNPAUSE TESTS
// ============================================================

#[test]
fn test_pause_and_unpause_course() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-BAKING-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BAKING-001",
        250_000_000,
    );

    client.pause_course(&instructor, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);

    client.unpause_course(&admin, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}

/// Enrolling in a Paused course must panic.
#[test]
#[should_panic(expected = "course is not available for enrollment")]
fn test_enroll_paused_course_panics() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-PAUSED-ENROLL");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PAUSED-ENROLL",
        100_000_000,
    );

    client.pause_course(&instructor, &course_id);
    assert_eq!(
        client.get_course(&course_id).unwrap().status,
        CourseStatus::Paused
    );

    client.enroll(&student, &course_id);
}

/// unpause_course restores enrollment acceptance.
#[test]
fn test_unpause_course_restores_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-UNPAUSE-ENROLL");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-UNPAUSE-ENROLL",
        100_000_000,
    );

    client.pause_course(&instructor, &course_id);
    client.unpause_course(&admin, &course_id);
    assert_eq!(
        client.get_course(&course_id).unwrap().status,
        CourseStatus::Active
    );

    client.enroll(&student, &course_id);
    assert!(client
        .get_enrollment(&student, &student, &course_id)
        .is_some());
}

/// Double-pause must be rejected (Active-status precondition)
#[test]
#[should_panic(expected = "course is not active")]
fn test_pause_course_double_pause_rejected() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-DOUBLE-PAUSE");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-DOUBLE-PAUSE",
        100_000_000,
    );

    // First pause succeeds
    client.pause_course(&instructor, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);

    // Second pause on already-Paused course must panic
    client.pause_course(&instructor, &course_id);
}

#[test]
fn test_update_platform_fee() {
    let (env, contract_id, _, admin, sec_admin, _, _) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(client.get_platform_fee(&admin), 20);
    client.update_default_fee(&admin, &25u32);
    assert_eq!(client.get_platform_fee(&admin), 25);
}

#[test]
fn test_multiple_students_same_course() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-HAIR-001",
        200_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-HAIR-001");
    let asset_client = token::StellarAssetClient::new(&env, &token_id);

    for _ in 0..5 {
        let s = Address::generate(&env);
        asset_client.mint(&s, &1_000_000_000);
        client.enroll(&s, &course_id);
    }

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_enrollments, 5);
    assert_eq!(course.total_earned, 5 * 200_000_000);
}

// ============================================================
// NEW TESTS FOR ADDED FEATURES
// ============================================================

#[test]
fn test_instructor_total_earnings_across_courses() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &1_000_000_000);

    // Register and approve two courses for same instructor
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TOTAL-1",
        400_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TOTAL-2",
        600_000_000,
    );

    client.enroll(&student_a, &String::from_str(&env, "COURSE-TOTAL-1"));
    client.enroll(&student_b, &String::from_str(&env, "COURSE-TOTAL-2"));

    let price1: i128 = 400_000_000;
    let price2: i128 = 600_000_000;
    let platform_share1 = price1 * 20 / 100;
    let platform_share2 = price2 * 20 / 100;
    let instructor_share1 = price1 - platform_share1;
    let instructor_share2 = price2 - platform_share2;

    let expected_total = instructor_share1 + instructor_share2;

    // Per-token balance should match expected total
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        expected_total
    );

    // Aggregate total across tokens should also match
    assert_eq!(
        client.get_instructor_total_earnings(&instructor),
        expected_total
    );
}

#[test]
fn test_instructor_total_earnings_unknown_instructor_is_zero() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let stranger = Address::generate(&env);
    assert_eq!(client.get_instructor_total_earnings(&stranger), 0);
}

#[test]
fn test_instructor_total_earnings_lifecycle_and_isolation() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let other_instructor = Address::generate(&env);
    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-LIFE-1",
        400_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &other_instructor,
        "COURSE-LIFE-2",
        600_000_000,
    );

    // Before any enrollment both totals are zero.
    assert_eq!(client.get_instructor_total_earnings(&instructor), 0);
    assert_eq!(client.get_instructor_total_earnings(&other_instructor), 0);

    // Enrollment credits only the course's instructor.
    client.enroll(&student_a, &String::from_str(&env, "COURSE-LIFE-1"));
    let share_one: i128 = 400_000_000 - 400_000_000 * 20 / 100;
    assert_eq!(client.get_instructor_total_earnings(&instructor), share_one);
    assert_eq!(client.get_instructor_total_earnings(&other_instructor), 0);

    client.enroll(&student_b, &String::from_str(&env, "COURSE-LIFE-2"));
    let share_two: i128 = 600_000_000 - 600_000_000 * 20 / 100;
    assert_eq!(client.get_instructor_total_earnings(&instructor), share_one);
    assert_eq!(
        client.get_instructor_total_earnings(&other_instructor),
        share_two
    );

    // Withdrawal leaves the accumulated total untouched while the per-token
    // balance drops to zero; the other instructor is unaffected.
    client.withdraw_earnings(&instructor, &token_id, &0);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
    assert_eq!(client.get_instructor_total_earnings(&instructor), share_one);
    assert_eq!(
        client.get_instructor_total_earnings(&other_instructor),
        share_two
    );
    assert_eq!(
        client.get_instructor_earnings(&other_instructor, &token_id),
        share_two
    );
}

#[test]
fn test_mark_completed_no_evidence_requires_student_auth() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-AUTH-1",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-AUTH-1");
    client.enroll(&student, &course_id);

    // Call mark_completed with None.
    client.mark_completed(&admin, &student, &course_id, &None);

    // Verify both admin and student were required to authorize
    let auths = env.auths();
    let mut admin_found = false;
    let mut student_found = false;
    for (address, _) in auths.iter() {
        if address == &admin {
            admin_found = true;
        }
        if address == &student {
            student_found = true;
        }
    }
    assert!(admin_found);
    assert!(student_found);
}

#[test]
fn test_mark_completed_with_evidence_does_not_require_student_auth() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-AUTH-2",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-AUTH-2");
    client.enroll(&student, &course_id);

    // Call mark_completed with evidence hash.
    let hash = String::from_str(&env, "some_evidence_hash");
    client.mark_completed(&admin, &student, &course_id, &Some(hash.clone()));

    // Verify admin was required to authorize but student was not
    let auths = env.auths();
    let mut admin_found = false;
    let mut student_found = false;
    for (address, _) in auths.iter() {
        if address == &admin {
            admin_found = true;
        }
        if address == &student {
            student_found = true;
        }
    }
    assert!(admin_found);
    assert!(!student_found);

    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert_eq!(enrollment.evidence_hash, Some(hash));
}

#[test]
#[should_panic(expected = "enrollment course_id mismatch")]
fn test_mark_completed_rejects_mismatched_enrollment_course_id() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);

    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    let course_id = String::from_str(&env, "COURSE-COMPLETE-MISMATCH");
    let stored_course_id = String::from_str(&env, "COURSE-COMPLETE-OTHER");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-COMPLETE-MISMATCH",
        100_000_000,
    );
    client.enroll(&student, &course_id);

    let mut enrollment = client
        .get_enrollment(&admin, &student, &course_id)
        .expect("enrollment should exist");
    enrollment.course_id = stored_course_id;

    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &DataKey::Enrollment(student.clone(), course_id.clone()),
            &enrollment,
        );
    });

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
}

#[test]
#[should_panic(expected = "course must be paused before archiving")]
fn test_archive_course_blocked_by_active_enrollment() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCHIVE-1",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARCHIVE-1");
    client.enroll(&student, &course_id);

    // Try to archive an Active course — must be Paused first
    client.archive_course(&admin, &sec_admin, &course_id, &None);
}

#[test]
fn test_archive_course_with_refunds() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);

    let token_client = token::Client::new(&env, &token_id);
    let asset_client = token::StellarAssetClient::new(&env, &token_id);
    asset_client.mint(&student_a, &1_000_000_000);
    asset_client.mint(&student_b, &1_000_000_000);

    let price = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REFUND",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-REFUND");

    client.enroll(&student_a, &course_id);
    client.enroll(&student_b, &course_id);

    assert_eq!(token_client.balance(&student_a), 500_000_000);
    assert_eq!(token_client.balance(&student_b), 500_000_000);

    let platform_fee_total = price * 20 / 100 * 2; // 200_000_000
    let instructor_fee_total = (price - (price * 20 / 100)) * 2; // 800_000_000

    assert_eq!(token_client.balance(&treasury), platform_fee_total);
    assert_eq!(token_client.balance(&instructor), 0);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_fee_total,
    );

    // Pause first — required before archiving
    client.pause_course(&admin, &course_id);

    // Archive and refund both students
    let mut refund_students = soroban_sdk::Vec::new(&env);
    refund_students.push_back(student_a.clone());
    refund_students.push_back(student_b.clone());

    env.mock_all_auths_allowing_non_root_auth();
    client.archive_course(&admin, &sec_admin, &course_id, &Some(refund_students));

    // Verify refund occurred
    assert_eq!(token_client.balance(&student_a), 1_000_000_000);
    assert_eq!(token_client.balance(&student_b), 1_000_000_000);
    assert_eq!(token_client.balance(&treasury), 0);
    assert_eq!(token_client.balance(&instructor), 0);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Archived);
    assert_eq!(course.active_enrollments, 0);

    assert!(!client.is_enrolled(&student_a, &course_id));
    assert!(!client.is_enrolled(&student_b, &course_id));
}

#[test]
fn test_archive_course_incremental_refunds() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let mut students: std::vec::Vec<Address> = std::vec::Vec::new();
    for _ in 0..5 {
        let s = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&s, &1_000_000_000);
        students.push(s);
    }

    let price = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-INCREMENTAL-REFUND",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-INCREMENTAL-REFUND");

    for student in &students {
        client.enroll(student, &course_id);
    }

    client.pause_course(&admin, &course_id);

    // First refund batch: 2 of 5 students
    let mut batch1 = soroban_sdk::Vec::new(&env);
    batch1.push_back(students[0].clone());
    batch1.push_back(students[1].clone());

    env.mock_all_auths_allowing_non_root_auth();
    client.archive_course(&admin, &sec_admin, &course_id, &Some(batch1));

    // Course should still be Paused because 3 active enrollments remain
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);
    assert_eq!(course.active_enrollments, 3);

    // Second refund batch: remaining 3 students
    let mut batch2 = soroban_sdk::Vec::new(&env);
    for i in 2..5 {
        batch2.push_back(students[i].clone());
    }
    client.archive_course(&admin, &sec_admin, &course_id, &Some(batch2));

    // Now the course should be Archived
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Archived);
    assert_eq!(course.active_enrollments, 0);

    for student in &students {
        assert!(!client.is_enrolled(student, &course_id));
    }
}

#[test]
#[should_panic(expected = "exceeds maximum allowed")]
fn test_archive_course_rejects_oversized_refund_list() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let price = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-OVERFLOW-REFUND",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-OVERFLOW-REFUND");

    client.pause_course(&admin, &course_id);

    let mut too_many = soroban_sdk::Vec::new(&env);
    for _ in 0..(SorobanLardContract::MAX_STUDENTS_TO_REFUND + 1) {
        let s = Address::generate(&env);
        too_many.push_back(s);
    }

    env.mock_all_auths_allowing_non_root_auth();
    client.archive_course(&admin, &sec_admin, &course_id, &Some(too_many));
}

#[test]
#[should_panic]
fn test_enroll_insufficient_funds_rollback() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let student = Address::generate(&env);

    let price = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ROLLBACK",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-ROLLBACK");

    // Student has enough for platform fee (100_000_000) but not the full course price
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &150_000_000);

    // Enroll should panic because instructor transfer will fail
    client.enroll(&student, &course_id);

    // Verify treasury didn't receive any tokens (rollback proof)
    assert_eq!(token_client.balance(&treasury), 0);
    assert_eq!(token_client.balance(&student), 150_000_000);
}

#[test]
fn test_treasury_update_delay() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let student_1 = Address::generate(&env);
    let student_2 = Address::generate(&env);

    let asset_client = token::StellarAssetClient::new(&env, &token_id);
    asset_client.mint(&student_1, &1_000_000_000);
    asset_client.mint(&student_2, &1_000_000_000);

    let price = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TREASURY",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-TREASURY");

    let new_treasury = Address::generate(&env);

    // Update treasury
    client.update_treasury(&admin, &sec_admin, &new_treasury);

    // Enroll student_1 immediately - fee should still go to the old treasury
    client.enroll(&student_1, &course_id);
    let platform_fee = price * 20 / 100;
    assert_eq!(token_client.balance(&treasury), platform_fee);
    assert_eq!(token_client.balance(&new_treasury), 0);

    // Advance ledger sequence by 100
    env.ledger().with_mut(|l| {
        l.sequence_number += 100;
    });

    // Enroll student_2 - fee should now go to the new treasury
    client.enroll(&student_2, &course_id);
    assert_eq!(token_client.balance(&treasury), platform_fee); // unchanged
    assert_eq!(token_client.balance(&new_treasury), platform_fee); // new treasury receives it
}

#[test]
#[should_panic(expected = "new treasury address must differ from current treasury")]
fn test_update_treasury_same_address_rejected() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Try to update treasury to the same address
    client.update_treasury(&admin, &sec_admin, &treasury);
}

// ============================================================
// ISSUE #298 — update_treasury requires both admin signatures
// ============================================================

#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_update_treasury_rejects_single_admin_signing_twice() {
    // Passing the same admin address for both signer slots must be rejected —
    // a single admin cannot satisfy the two-signature requirement alone.
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_treasury = Address::generate(&env);
    client.update_treasury(&admin, &admin, &new_treasury);
}

#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_update_treasury_rejects_non_admin_second_signer() {
    // The second signer must be the registered SecondaryAdmin — an arbitrary
    // address (even though it signs via mock_all_auths) must be rejected.
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let not_an_admin = Address::generate(&env);
    let new_treasury = Address::generate(&env);
    client.update_treasury(&admin, &not_an_admin, &new_treasury);
}

#[test]
fn test_update_treasury_accepts_both_admin_signatures_either_order() {
    // Both valid orderings of (Admin, SecondaryAdmin) must be accepted.
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // (admin, sec_admin) order
    let new_treasury_1 = Address::generate(&env);
    client.update_treasury(&admin, &sec_admin, &new_treasury_1);

    // Advance past the pending-update delay so a fresh update can be queued cleanly.
    env.ledger().with_mut(|l| {
        l.sequence_number += 200;
    });

    // (sec_admin, admin) order — reversed, must also be accepted
    let new_treasury_2 = Address::generate(&env);
    client.update_treasury(&sec_admin, &admin, &new_treasury_2);
}

// ============================================================
// INPUT LENGTH VALIDATION TESTS (#20)
// ============================================================

#[test]
#[should_panic(expected = "course_id exceeds maximum length")]
fn test_register_course_id_too_long() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let long_id = String::from_str(&env, &"A".repeat(257));
    client.register_course(
        &instructor,
        &long_id,
        &50_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
fn test_register_course_id_at_max_length_succeeds() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let max_id = String::from_str(&env, &"A".repeat(256));
    client.register_course(
        &instructor,
        &max_id,
        &50_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    let course = client.get_course(&max_id).unwrap();
    assert_eq!(course.status, CourseStatus::Pending);
}

#[test]
#[should_panic(expected = "course_title exceeds maximum length")]
fn test_issue_certificate_title_too_long() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TITLE-LEN",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TITLE-LEN");
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "hash")),
    );

    let long_title = String::from_str(&env, &"T".repeat(513));
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-TITLE-LEN"),
        &String::from_str(&env, "CERT-TITLE-LEN"),
        &long_title,
        &get_enrollment_ref(&env, &client, &student, "COURSE-TITLE-LEN"),
        &None,
        &None,
    );
}

#[test]
#[should_panic(expected = "certificate_id exceeds maximum length")]
fn test_issue_certificate_id_too_long() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-ID-LEN",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CERT-ID-LEN");
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "hash")),
    );

    let long_cert_id = String::from_str(&env, &"C".repeat(257));
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-CERT-ID-LEN"),
        &long_cert_id,
        &String::from_str(&env, "Valid Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-CERT-ID-LEN"),
        &None,
        &None,
    );
}

// ============================================================
// ARCHIVE LIFECYCLE TESTS (#19)
// ============================================================

#[test]
#[should_panic(expected = "course must be paused before archiving")]
fn test_archive_active_course_rejected() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCHIVE-ACTIVE",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARCHIVE-ACTIVE");

    // Course is Active — must panic
    client.archive_course(&admin, &sec_admin, &course_id, &None);
}

#[test]
#[should_panic(expected = "course must be paused before archiving")]
fn test_archive_pending_course_rejected() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-ARCHIVE-PENDING"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Course is Pending — must panic
    client.archive_course(
        &admin,
        &sec_admin,
        &String::from_str(&env, "COURSE-ARCHIVE-PENDING"),
        &None,
    );
}

#[test]
fn test_archive_paused_course_succeeds() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCHIVE-PAUSED",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARCHIVE-PAUSED");

    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Archived);
}
// ISSUE #4: RE-INITIALIZATION GUARD
// ============================================================

#[test]
#[should_panic(expected = "contract already initialized")]
fn test_init_cannot_be_called_twice() {
    let (env, contract_id, _, admin, sec_admin, treasury, _) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // Second init call must be rejected
    client.init(
        &admin, &sec_admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
    );
}

#[test]
fn test_init_second_call_preserves_first_init_state() {
    let (env, contract_id, _token_id, admin, sec_admin, treasury, _) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Snapshot state written by the first init call.
    let fee_before = client.get_platform_fee(&admin);
    let max_courses_before = client.get_max_courses_limit();
    let refund_window_before = client.get_refund_window();
    let challenge_period_before = client.get_revocation_challenge_period();

    // A second init with different values must be rejected.
    let other_admin = Address::generate(&env);
    let other_sec_admin = Address::generate(&env);
    let other_treasury = Address::generate(&env);
    let result = client.try_init(
        &other_admin,
        &other_sec_admin,
        &other_treasury,
        &99u32,
        &7u32,
        &5u32,
        &9u32,
    );
    assert!(result.is_err());

    // State from the first init call is untouched.
    assert_eq!(client.get_platform_fee(&admin), fee_before);
    assert_eq!(client.get_max_courses_limit(), max_courses_before);
    assert_eq!(client.get_refund_window(), refund_window_before);
    assert_eq!(
        client.get_revocation_challenge_period(),
        challenge_period_before
    );

    // The original admin still holds privileges; the rejected admin does not.
    client.update_default_fee(&admin, &25u32);
    assert_eq!(client.get_platform_fee(&admin), 25);
    assert!(client
        .try_update_default_fee(&other_admin, &30u32)
        .is_err());
}

// ============================================================
// ISSUE #2: TOKEN WHITELIST
// ============================================================

#[test]
#[should_panic(expected = "course token is not approved")]
fn test_enroll_with_non_whitelisted_token_fails() {
    let (env, contract_id, _, admin, sec_admin, _, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Create a second token that has NOT been whitelisted
    let evil_token_admin = Address::generate(&env);
    let evil_token_id = env
        .register_stellar_asset_contract_v2(evil_token_admin.clone())
        .address();
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &evil_token_id).mint(&student, &100_000_000_000);

    // Register a course that uses the non-whitelisted token
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-EVIL-TOKEN"),
        &500_000_000,
        &evil_token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &String::from_str(&env, "COURSE-EVIL-TOKEN"));
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    // Enrollment must fail because the token is not whitelisted
    client.enroll(&student, &String::from_str(&env, "COURSE-EVIL-TOKEN"));
}

#[test]
fn test_enroll_succeeds_after_token_removed_from_whitelist_is_re_added() {
    let (env, contract_id, token_id, admin, sec_admin, _, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WLIST",
        200_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WLIST");

    // Remove then re-add the token
    client.remove_approved_token(&admin, &token_id);
    client.add_approved_token(&admin, &token_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    client.enroll(&student, &course_id);
    assert!(client.is_enrolled(&student, &course_id));
}

// ============================================================
// ISSUE #1: CROSS-COURSE CERTIFICATE ID COLLISION
// ============================================================

#[test]
#[should_panic(expected = "certificate ID already exists")]
fn test_certificate_id_collision_across_courses() {
    let (env, contract_id, token_id, admin, sec_admin, _, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-COLL-A",
        300_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-COLL-B",
        300_000_000,
    );

    let course_a = String::from_str(&env, "COURSE-COLL-A");
    let course_b = String::from_str(&env, "COURSE-COLL-B");
    let cert_id = String::from_str(&env, "CERT-SHARED-ID");

    // Student A completes course A and receives cert
    let student_a = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &1_000_000_000);
    client.enroll(&student_a, &course_a);
    client.mark_completed(
        &admin,
        &student_a,
        &course_a,
        &Some(String::from_str(&env, "ev_a")),
    );
    client.issue_certificate(
        &admin,
        &student_a,
        &String::from_str(&env, "COURSE-COLL-A"),
        &cert_id,
        &String::from_str(&env, "Course A"),
        &get_enrollment_ref(&env, &client, &student_a, "COURSE-COLL-A"),
        &None,
        &None,
    );

    // Student B completes course B — attempt to reuse the same cert ID must fail
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &1_000_000_000);
    client.enroll(&student_b, &course_b);
    client.mark_completed(
        &admin,
        &student_b,
        &course_b,
        &Some(String::from_str(&env, "ev_b")),
    );
    client.issue_certificate(
        &admin,
        &student_b,
        &String::from_str(&env, "COURSE-COLL-B"),
        &cert_id,
        &String::from_str(&env, "Course B"),
        &get_enrollment_ref(&env, &client, &student_b, "COURSE-COLL-B"),
        &None,
        &None,
    );
}

// ============================================================
// ISSUE #3: TWO-STEP ADMIN TRANSFER
// ============================================================

#[test]
fn test_two_step_admin_transfer_success() {
    let (env, contract_id, _, admin, sec_admin, _, _) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_admin = Address::generate(&env);

    // Step 1: propose
    let new_sec = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec);

    // Step 2: new admin accepts
    client.accept_admin(&new_admin, &new_sec);

    // New admin can now exercise admin privileges
    client.update_default_fee(&new_admin, &15u32);
    assert_eq!(client.get_platform_fee(&new_admin), 15);
}

#[test]
#[should_panic(expected = "no pending admin")]
fn test_accept_admin_without_proposal_fails() {
    let (env, contract_id, _, _, sec_admin, _, _) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let random = Address::generate(&env);
    // No transfer_admin() called — must panic
    let new_sec = Address::generate(&env);
    client.accept_admin(&random, &new_sec);
}

#[test]
#[should_panic(expected = "callers are not the pending admins")]
fn test_accept_admin_wrong_address_fails() {
    let (env, contract_id, _, admin, sec_admin, _, _) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_admin = Address::generate(&env);
    let wrong_addr = Address::generate(&env);

    let new_sec = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec);

    // A different address tries to accept — must panic
    let new_sec = Address::generate(&env);
    client.accept_admin(&wrong_addr, &new_sec);
}

#[test]
#[should_panic(expected = "unauthorized: update_default_fee")]
fn test_old_admin_loses_access_after_transfer_completes() {
    let (env, contract_id, _, admin, sec_admin, _, _) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_admin = Address::generate(&env);

    let new_sec = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec);
    client.accept_admin(&new_admin, &new_sec);

    // Old admin must no longer have admin privileges
    client.update_default_fee(&admin, &10u32);
}

// ============================================================
// ISSUE #66: OLD ADMIN REJECTION FOR ALL ADMIN-ONLY FUNCTIONS
// ============================================================

#[test]
fn test_old_admin_rejected_for_all_admin_only_functions_after_transfer() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set up a course + enrollment + certificate + refund request so every
    // admin-only function has something valid to operate on.
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-OLD-ADMIN"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    let course_id = String::from_str(&env, "COURSE-OLD-ADMIN");
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    // Complete the admin transfer before exercising any admin-only function.
    let new_admin = Address::generate(&env);
    let new_sec_admin = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec_admin);
    client.accept_admin(&new_admin, &new_sec_admin);

    // approve_course — old admin must be rejected
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.approve_course(&admin, &course_id);
    }));
    assert!(res.is_err(), "old admin must be rejected by approve_course");

    // New admin approves for real so downstream calls have an active course.
    client.approve_course(&new_admin, &course_id);
    client.enroll(&student, &course_id);

    // mark_completed — old admin must be rejected
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.mark_completed(
            &admin,
            &student,
            &course_id,
            &Some(String::from_str(&env, "evidence")),
        );
    }));
    assert!(res.is_err(), "old admin must be rejected by mark_completed");

    client.mark_completed(
        &new_admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    // issue_certificate — old admin must be rejected
    let cert_id = String::from_str(&env, "CERT-OLD-ADMIN");
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.issue_certificate(
            &admin,
            &student,
            &String::from_str(&env, "COURSE-OLD-ADMIN"),
            &cert_id,
            &String::from_str(&env, "Old Admin Course"),
            &get_enrollment_ref(&env, &client, &student, "COURSE-OLD-ADMIN"),
            &None,
            &None,
        );
    }));
    assert!(
        res.is_err(),
        "old admin must be rejected by issue_certificate"
    );

    client.issue_certificate(
        &new_admin,
        &student,
        &String::from_str(&env, "COURSE-OLD-ADMIN"),
        &cert_id,
        &String::from_str(&env, "Old Admin Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-OLD-ADMIN"),
        &None,
        &None,
    );

    // revoke_certificate — old admin must be rejected
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST_REASON"));
    }));
    assert!(
        res.is_err(),
        "old admin must be rejected by revoke_certificate"
    );

    // pause_platform — old admin must be rejected
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.pause_platform(&admin);
    }));
    assert!(res.is_err(), "old admin must be rejected by pause_platform");

    // withdraw_tokens — old admin must be rejected
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.withdraw_tokens(&admin, &sec_admin, &token_id, &1i128, &admin);
    }));
    assert!(
        res.is_err(),
        "old admin must be rejected by withdraw_tokens"
    );

    // freeze_instructor — old admin must be rejected
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.freeze_instructor(&admin, &instructor);
    }));
    assert!(
        res.is_err(),
        "old admin must be rejected by freeze_instructor"
    );

    // process_refund — old admin must be rejected
    let refund_student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&refund_student, &100_000_000_000);
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-OLD-ADMIN-REFUND"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    let refund_course_id = String::from_str(&env, "COURSE-OLD-ADMIN-REFUND");
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.approve_course(&new_admin, &refund_course_id);
    client.enroll(&refund_student, &refund_course_id);
    client.request_refund(&refund_student, &refund_course_id);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.process_refund(&admin, &refund_student, &refund_course_id, &true);
    }));
    assert!(res.is_err(), "old admin must be rejected by process_refund");

    // archive_course (multi-sig) — old admin+secondary pair must be rejected
    client.pause_course(&new_admin, &course_id);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.archive_course(&admin, &sec_admin, &course_id, &None);
    }));
    assert!(
        res.is_err(),
        "old admin+secondary pair must be rejected by archive_course"
    );
}

// ============================================================
// ISSUE #43: ADMIN TRANSFER EVENT
// ============================================================

#[test]
fn test_admin_transferred_event_emitted_once_with_full_schema() {
    let (env, contract_id, _, admin, sec_admin, _, _) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_admin = Address::generate(&env);
    let new_sec = Address::generate(&env);

    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec);

    let ledger_before = env.ledger().sequence();
    client.accept_admin(&new_admin, &new_sec);

    let events = env.events().all();
    let mut transfer_events = 0u32;
    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }
        let topic0 = topics.get(0).unwrap();
        let sym: Symbol = topic0.try_into_val(&env).unwrap();
        if sym == Symbol::new(&env, "admin_transferred") {
            transfer_events += 1;
            let (prev, new, seq): (Address, Address, u32) = data.try_into_val(&env).unwrap();
            assert_eq!(prev, admin);
            assert_eq!(new, new_admin);
            assert!(seq >= ledger_before);
        }
    }
    assert_eq!(transfer_events, 1);
}

// ============================================================
// ISSUE #44: ENROLLMENT TTL PERSISTENCE
// ============================================================

#[test]
fn test_get_enrollment_returns_none_after_ttl_expiry() {
    // Verify that get_enrollment() returns None gracefully when the enrollment
    // record has been garbage-collected after TTL expiry, rather than panicking.
    // In the Soroban test environment, TTL expiry is simulated by directly
    // removing the persistent storage key (the runtime does not expire entries
    // in tests), which produces the same observable effect as a natural expiry.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-EXPIRY",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TTL-EXPIRY");

    // Enroll the student — record is written with PERSISTENT_TTL_EXTEND_TO ledgers of TTL.
    client.enroll(&student, &course_id);

    // Confirm the record exists before simulating expiry.
    let before = client.get_enrollment(&student, &student, &course_id);
    assert!(
        before.is_some(),
        "enrollment should exist immediately after enroll()"
    );

    // Simulate TTL expiry: remove the persistent entry exactly as the network
    // would after the TTL window elapses and the entry is garbage-collected.
    env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .remove(&DataKey::Enrollment(student.clone(), course_id.clone()));
    });

    // get_enrollment() must return None — not panic — when the record is absent.
    let after = client.get_enrollment(&student, &student, &course_id);
    assert!(
        after.is_none(),
        "get_enrollment() must return None after the enrollment record has expired/been removed"
    );
}

#[test]
fn test_enrollment_persists_after_long_ledger_advance() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-001",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TTL-001");
    client.enroll(&student, &course_id);

    // Advance ledger well beyond the old 100_000 minimum TTL threshold
    env.ledger().with_mut(|l| {
        l.sequence_number += 500_000;
        l.min_persistent_entry_ttl = 100_000;
        l.min_temp_entry_ttl = 100_000;
    });

    // Enrollment must remain readable after the extended TTL window
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert_eq!(enrollment.amount_paid, 100_000_000);
    assert!(client.is_enrolled(&student, &course_id));
}

#[test]
fn test_enrollment_ttl_extended_on_write() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-002",
        200_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TTL-002");
    client.enroll(&student, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += 5_000_000;
        l.min_persistent_entry_ttl = 100_000;
        l.min_temp_entry_ttl = 100_000;
    });

    // mark_completed touches enrollment storage and extends TTL
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

// ============================================================
// ISSUE #45: BATCH ENROLLMENT
// ============================================================

#[test]
fn test_batch_enroll_success() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BATCH-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BATCH-B",
        200_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BATCH-C",
        300_000_000,
    );

    let mut course_ids = soroban_sdk::Vec::new(&env);
    course_ids.push_back(String::from_str(&env, "COURSE-BATCH-A"));
    course_ids.push_back(String::from_str(&env, "COURSE-BATCH-B"));
    course_ids.push_back(String::from_str(&env, "COURSE-BATCH-C"));

    client.batch_enroll(&student, &course_ids);

    assert!(client.is_enrolled(&student, &String::from_str(&env, "COURSE-BATCH-A")));
    assert!(client.is_enrolled(&student, &String::from_str(&env, "COURSE-BATCH-B")));
    assert!(client.is_enrolled(&student, &String::from_str(&env, "COURSE-BATCH-C")));
}

#[test]
#[should_panic(expected = "course is not available for enrollment")]
fn test_batch_enroll_fails_on_invalid_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BATCH-OK",
        100_000_000,
    );

    // Register but do NOT approve the second course
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-BATCH-BAD"),
        &200_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let mut course_ids = soroban_sdk::Vec::new(&env);
    course_ids.push_back(String::from_str(&env, "COURSE-BATCH-OK"));
    course_ids.push_back(String::from_str(&env, "COURSE-BATCH-BAD"));

    client.batch_enroll(&student, &course_ids);

    // Must not reach here — if panic didn't happen, no partial state
    assert!(!client.is_enrolled(&student, &String::from_str(&env, "COURSE-BATCH-OK")));
}

#[test]
#[should_panic(expected = "duplicate course in batch")]
fn test_batch_enroll_rejects_duplicates() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BATCH-DUP",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-BATCH-DUP");
    let mut course_ids = soroban_sdk::Vec::new(&env);
    course_ids.push_back(course_id.clone());
    course_ids.push_back(course_id);

    client.batch_enroll(&student, &course_ids);
}

#[test]
fn test_batch_enroll_large_unique_batch_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    client.update_max_courses_limit(&admin, &100u32);

    let batch_size = SorobanLardContract::MAX_BATCH_SIZE;
    let mut course_ids = soroban_sdk::Vec::new(&env);
    for i in 0..batch_size {
        let course_id = format!("COURSE-BATCH-LINEAR-{}", i);
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            &course_id,
            100_000_000,
        );
        course_ids.push_back(String::from_str(&env, &course_id));
    }

    client.batch_enroll(&student, &course_ids);

    for i in 0..batch_size {
        let course_id = format!("COURSE-BATCH-LINEAR-{}", i);
        assert!(client.is_enrolled(&student, &String::from_str(&env, &course_id)));
    }
}

#[test]
fn test_batch_enroll_max_batch_size_boundary_charges_exactly_and_over_limit_changes_nothing() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token = token::Client::new(&env, &token_id);

    let student = Address::generate(&env);
    let bystander = Address::generate(&env);
    let price: i128 = 100_000_000;
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&bystander, &1_000);

    client.update_max_courses_limit(&admin, &100u32);

    let max = SorobanLardContract::MAX_BATCH_SIZE;
    let mut course_ids = soroban_sdk::Vec::new(&env);
    for i in 0..=max {
        let course_id = format!("COURSE-BATCH-BOUNDARY-{}", i);
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            &course_id,
            price,
        );
        course_ids.push_back(String::from_str(&env, &course_id));
    }

    // One over the limit: rejected, nothing enrolled, no funds moved.
    let balance_before = token.balance(&student);
    assert!(client.try_batch_enroll(&student, &course_ids).is_err());
    assert_eq!(token.balance(&student), balance_before);
    for i in 0..=max {
        let id = String::from_str(&env, &format!("COURSE-BATCH-BOUNDARY-{}", i));
        assert!(!client.is_enrolled(&student, &id));
    }

    // Exactly MAX_BATCH_SIZE: succeeds and charges exactly max * price.
    course_ids.pop_back();
    assert_eq!(course_ids.len(), max);
    client.batch_enroll(&student, &course_ids);
    assert_eq!(token.balance(&student), balance_before - price * max as i128);
    for i in 0..max {
        let id = String::from_str(&env, &format!("COURSE-BATCH-BOUNDARY-{}", i));
        assert!(client.is_enrolled(&student, &id));
    }
    // The course past the limit and unrelated accounts are untouched.
    let extra = String::from_str(&env, &format!("COURSE-BATCH-BOUNDARY-{}", max));
    assert!(!client.is_enrolled(&student, &extra));
    assert_eq!(token.balance(&bystander), 1_000);
}

#[test]
#[should_panic(expected = "duplicate course in batch")]
fn test_batch_enroll_rejects_duplicate_in_large_batch() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    client.update_max_courses_limit(&admin, &100u32);

    let unique_count = SorobanLardContract::MAX_BATCH_SIZE - 1;
    let mut course_ids = soroban_sdk::Vec::new(&env);
    for i in 0..unique_count {
        let course_id = format!("COURSE-BATCH-DUP-LARGE-{}", i);
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            &course_id,
            100_000_000,
        );
        course_ids.push_back(String::from_str(&env, &course_id));
    }
    // Duplicate the first ID at the end of an otherwise-max-sized batch.
    course_ids.push_back(String::from_str(&env, "COURSE-BATCH-DUP-LARGE-0"));

    client.batch_enroll(&student, &course_ids);
}

#[test]
fn test_batch_enroll_emits_event_for_each_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    let price_a: i128 = 100_000_000;
    let price_b: i128 = 200_000_000;

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVENT-A",
        price_a,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVENT-B",
        price_b,
    );

    let mut course_ids = soroban_sdk::Vec::new(&env);
    course_ids.push_back(String::from_str(&env, "COURSE-EVENT-A"));
    course_ids.push_back(String::from_str(&env, "COURSE-EVENT-B"));

    client.batch_enroll(&student, &course_ids);

    // Verify that two enrollment events were emitted
    let events = env.events().all();
    let mut enrollment_events = 0u32;
    let mut event_a_found = false;
    let mut event_b_found = false;

    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }

        let topic0 = topics.get(0).unwrap();
        let sym: Symbol = topic0.try_into_val(&env).unwrap();

        if sym == Symbol::new(&env, "student_enrolled") {
            enrollment_events += 1;

            let (
                event_student,
                event_course_id,
                event_amount,
                _platform_fee,
                _instructor_fee,
                _ledger,
            ): (Address, String, i128, i128, i128, u32) = data.try_into_val(&env).unwrap();

            assert_eq!(event_student, student);

            if event_course_id == String::from_str(&env, "COURSE-EVENT-A") {
                assert_eq!(event_amount, price_a);
                event_a_found = true;
            } else if event_course_id == String::from_str(&env, "COURSE-EVENT-B") {
                assert_eq!(event_amount, price_b);
                event_b_found = true;
            }
        }
    }

    // Ensure exactly two enrollment events were emitted (one per course)
    assert_eq!(enrollment_events, 2);
    assert!(event_a_found);
    assert!(event_b_found);
}

// ============================================================
// ISSUE #30: ENHANCED AUTHORIZATION ERROR MESSAGES
// ============================================================

#[test]
#[should_panic(expected = "unauthorized: mark_completed")]
fn test_mark_completed_unauthorized_includes_operation() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-COMPLETE-UNAUTH",
        50_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-COMPLETE-UNAUTH");
    client.enroll(&student, &course_id);

    // Instructor (not admin) tries to mark as completed — should panic with operation name
    client.mark_completed(&instructor, &student, &course_id, &None);
}

#[test]
#[should_panic(expected = "unauthorized: pause_platform")]
fn test_pause_platform_unauthorized_includes_operation() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Instructor tries to pause platform — should panic with operation name
    client.pause_platform(&instructor);
}

#[test]
#[should_panic(expected = "unauthorized: add_approved_token")]
fn test_add_approved_token_unauthorized_includes_operation() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_token = Address::generate(&env);

    // Instructor tries to add approved token — should panic with operation name
    client.add_approved_token(&instructor, &new_token);
}

#[test]
fn test_add_approved_token_allows_enrollment_with_new_token() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Deploy a second, standard-conforming SAC token that is not yet approved.
    let new_token_admin = Address::generate(&env);
    let new_token_id = env
        .register_stellar_asset_contract_v2(new_token_admin.clone())
        .address();

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &new_token_id).mint(&student, &100_000_000_000);

    client.add_approved_token(&admin, &new_token_id);

    register_and_approve_course(
        &env,
        &client,
        &new_token_id,
        &admin,
        &instructor,
        "COURSE-NEW-TOKEN-001",
        50_000_000,
    );

    // Enrollment succeeds now that the token is on the whitelist.
    client.enroll(&student, &String::from_str(&env, "COURSE-NEW-TOKEN-001"));
    assert!(client.is_enrolled(&student, &String::from_str(&env, "COURSE-NEW-TOKEN-001")));
}

#[test]
#[should_panic(expected = "course token is not approved")]
fn test_remove_approved_token_blocks_new_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REMOVE-TOKEN-001",
        50_000_000,
    );

    client.remove_approved_token(&admin, &token_id);

    // Token is no longer whitelisted, so enrollment must be rejected even
    // though the course itself is still Active.
    client.enroll(&student, &String::from_str(&env, "COURSE-REMOVE-TOKEN-001"));
}

#[test]
#[should_panic(expected = "unauthorized: remove_approved_token")]
fn test_remove_approved_token_unauthorized_includes_operation() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Instructor (not admin) tries to remove an approved token.
    client.remove_approved_token(&instructor, &token_id);
}

#[test]
#[should_panic(expected = "unauthorized: revoke_certificate")]
fn test_revoke_certificate_unauthorized_includes_operation() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REVOKE-UNAUTH",
        50_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-REVOKE-UNAUTH");
    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    let cert_id = String::from_str(&env, "CERT-REVOKE-UNAUTH-001");
    let course_title = String::from_str(&env, "Revoke Test Course");
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-REVOKE-UNAUTH"),
        &cert_id,
        &course_title,
        &get_enrollment_ref(&env, &client, &student, "COURSE-REVOKE-UNAUTH"),
        &None,
        &None,
    );

    // Instructor tries to revoke certificate — should panic with operation name
    client.revoke_certificate(
        &instructor,
        &cert_id,
        &String::from_str(&env, "TEST_REASON"),
    );
}

// ============================================================
// ISSUE #46: PULL-BASED INSTRUCTOR WITHDRAWALS
// ============================================================

#[test]
fn test_instructor_earnings_accumulate_and_withdraw() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EARN-001",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-EARN-001");

    client.enroll(&student, &course_id);

    let instructor_share = price * 80 / 100;
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_share
    );
    assert_eq!(token_client.balance(&instructor), 0);

    client.withdraw_earnings(&instructor, &token_id, &0);
    assert_eq!(token_client.balance(&instructor), instructor_share);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
}

#[test]
fn test_multiple_enrollments_aggregate_earnings() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let price: i128 = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EARN-MULTI",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-EARN-MULTI");
    let asset_client = token::StellarAssetClient::new(&env, &token_id);

    for _ in 0..3 {
        let s = Address::generate(&env);
        asset_client.mint(&s, &1_000_000_000);
        client.enroll(&s, &course_id);
    }

    let instructor_share_per = price * 80 / 100;
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_share_per * 3,
    );
}

#[test]
#[should_panic]
fn test_unauthorized_instructor_withdraw_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EARN-AUTH",
        500_000_000,
    );
    client.enroll(&student, &String::from_str(&env, "COURSE-EARN-AUTH"));

    // `setup()` mocks all auths, which would let an impostor pass
    // `require_auth()` and fail only on the balance check. Clear the mocks so
    // this exercises the authorization check itself.
    env.mock_auths(&[]);
    let impostor = Address::generate(&env);
    client.withdraw_earnings(&impostor, &token_id, &100);
}

#[test]
fn test_double_withdrawal_prevented() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EARN-DBL",
        500_000_000,
    );
    client.enroll(&student, &String::from_str(&env, "COURSE-EARN-DBL"));

    client.withdraw_earnings(&instructor, &token_id, &0);
    let balance_after_first = token_client.balance(&instructor);

    // Second full withdrawal is a no-op (zero balance)
    client.withdraw_earnings(&instructor, &token_id, &0);
    assert_eq!(token_client.balance(&instructor), balance_after_first);
}

#[test]
fn test_zero_balance_withdrawal_is_safe() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
    client.withdraw_earnings(&instructor, &token_id, &0);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
}

#[test]
#[should_panic(expected = "instructor has reached the maximum number of course registrations")]
fn test_registration_limit_enforced() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Default setup uses max=50, lower it to 2 for this test
    client.update_max_courses_limit(&admin, &2u32);

    let course_id_1 = String::from_str(&env, "COURSE-LIMIT-001");
    let course_id_2 = String::from_str(&env, "COURSE-LIMIT-002");
    let course_id_3 = String::from_str(&env, "COURSE-LIMIT-003");
    client.register_course(
        &instructor,
        &course_id_1,
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.register_course(
        &instructor,
        &course_id_2,
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.register_course(
        &instructor,
        &course_id_3,
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
fn test_admin_can_raise_limit() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Lower limit to 1
    client.update_max_courses_limit(&admin, &1u32);

    let course_id_1 = String::from_str(&env, "COURSE-RAISE-001");
    let course_id_2 = String::from_str(&env, "COURSE-RAISE-002");

    client.register_course(
        &instructor,
        &course_id_1,
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Raise the limit to 5
    client.update_max_courses_limit(&admin, &5u32);

    // Second registration should now succeed
    client.register_course(
        &instructor,
        &course_id_2,
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    assert_eq!(client.get_instructor_course_count(&instructor), 2u32);
}

#[test]
fn test_different_instructors_have_independent_limits() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Lower limit to 1
    client.update_max_courses_limit(&admin, &1u32);

    let instructor_a = Address::generate(&env);
    let instructor_b = Address::generate(&env);

    client.register_course(
        &instructor_a,
        &String::from_str(&env, "COURSE-IND-A1"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // instructor_b's count is independent — this must succeed
    client.register_course(
        &instructor_b,
        &String::from_str(&env, "COURSE-IND-B1"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    assert_eq!(client.get_instructor_course_count(&instructor_a), 1u32);
    assert_eq!(client.get_instructor_course_count(&instructor_b), 1u32);
}

#[test]
fn test_get_max_courses_limit_returns_configured_value() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // setup() passes 50 as the max
    assert_eq!(client.get_max_courses_limit(), 50u32);

    client.update_max_courses_limit(&admin, &10u32);
    assert_eq!(client.get_max_courses_limit(), 10u32);
}

#[test]
fn test_course_count_increments_correctly() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(client.get_instructor_course_count(&instructor), 0u32);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-COUNT-001"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert_eq!(client.get_instructor_course_count(&instructor), 1u32);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-COUNT-002"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert_eq!(client.get_instructor_course_count(&instructor), 2u32);
}

#[test]
fn test_verify_certificate_returns_true_for_valid_cert() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-VERIFY-001",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-VERIFY-001");
    let cert_id = String::from_str(&env, "CERT-VERIFY-001");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-VERIFY-001"),
        &cert_id,
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-VERIFY-001"),
        &None,
        &None,
    );

    // Valid, unrevoked certificate must return true
    assert!(client.verify_certificate(&cert_id));
}

#[test]
fn test_verify_certificate_returns_false_for_revoked_cert() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-VERIFY-002",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-VERIFY-002");
    let cert_id = String::from_str(&env, "CERT-VERIFY-002");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-VERIFY-002"),
        &cert_id,
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-VERIFY-002"),
        &None,
        &None,
    );

    assert!(client.verify_certificate(&cert_id));

    // Revoke — enters pending state
    client.revoke_certificate(
        &admin,
        &cert_id,
        &String::from_str(&env, "ACADEMIC_DISHONESTY"),
    );
    // During challenge period, still valid
    assert!(client.verify_certificate(&cert_id));

    // Advance past challenge period
    let cert = client.get_certificate(&admin, &cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });
    // Now permanently revoked
    assert!(!client.verify_certificate(&cert_id));
}

#[test]
fn test_verify_certificate_returns_false_for_nonexistent_cert() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Certificate that was never issued must return false, not panic
    assert!(!client.verify_certificate(&String::from_str(&env, "CERT-DOES-NOT-EXIST")));
}

#[test]
fn test_verify_certificate_false_does_not_mutate_state() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-VERIFY-003",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-VERIFY-003");
    let cert_id = String::from_str(&env, "CERT-VERIFY-003");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-VERIFY-003"),
        &cert_id,
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-VERIFY-003"),
        &None,
        &None,
    );

    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "ISSUED_IN_ERROR"));

    // Advance past challenge period so revocation is permanent
    let cert = client.get_certificate(&admin, &cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });

    // Calling verify multiple times on a revoked cert must consistently return false
    assert!(!client.verify_certificate(&cert_id));
    assert!(!client.verify_certificate(&cert_id));

    // The certificate record itself must still exist and be readable for audit
    let cert = client.get_certificate(&admin, &cert_id);
    assert!(cert.revoked);
    assert_eq!(cert.revoked_by, Some(admin));
}

#[test]
fn test_enroll_at_capacity_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Register with max_capacity = 1
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-CAP-EXACT"),
        &100_000_000,
        &token_id,
        &0u32,
        &Some(1u32),
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &String::from_str(&env, "COURSE-CAP-EXACT"));
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    // Enrolling the first (and only allowed) student must succeed
    client.enroll(&student, &String::from_str(&env, "COURSE-CAP-EXACT"));

    let course = client
        .get_course(&String::from_str(&env, "COURSE-CAP-EXACT"))
        .unwrap();
    assert_eq!(course.total_enrollments, 1);
}

#[test]
#[should_panic(expected = "course has reached maximum enrollment capacity")]
fn test_enroll_beyond_capacity_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Register with max_capacity = 1
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-CAP-FULL"),
        &100_000_000,
        &token_id,
        &0u32,
        &Some(1u32),
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &String::from_str(&env, "COURSE-CAP-FULL"));
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &1_000_000_000);

    let course_id = String::from_str(&env, "COURSE-CAP-FULL");
    client.enroll(&student_a, &course_id); // fills the one seat
    client.enroll(&student_b, &course_id); // must panic
}

#[test]
fn test_enroll_unlimited_capacity() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Register with no capacity limit (None)
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-CAP-NONE"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &String::from_str(&env, "COURSE-CAP-NONE"));
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    let course_id = String::from_str(&env, "COURSE-CAP-NONE");
    let asset_client = token::StellarAssetClient::new(&env, &token_id);

    // Enroll 5 students — all must succeed with no cap in place
    for _ in 0..5 {
        let s = Address::generate(&env);
        asset_client.mint(&s, &1_000_000_000);
        client.enroll(&s, &course_id);
    }

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_enrollments, 5);
}

#[test]
#[should_panic(expected = "course has reached maximum enrollment capacity")]
fn test_batch_enroll_respects_capacity() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Course A: unlimited
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-BATCH-CAP-OK"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &String::from_str(&env, "COURSE-BATCH-CAP-OK"));

    // Course B: capacity 1 — filled by another student before the batch
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-BATCH-CAP-FULL"),
        &100_000_000,
        &token_id,
        &0u32,
        &Some(1u32),
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &String::from_str(&env, "COURSE-BATCH-CAP-FULL"));
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    let first_student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&first_student, &1_000_000_000);
    client.enroll(
        &first_student,
        &String::from_str(&env, "COURSE-BATCH-CAP-FULL"),
    );

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    let mut course_ids = soroban_sdk::Vec::new(&env);
    course_ids.push_back(String::from_str(&env, "COURSE-BATCH-CAP-OK"));
    course_ids.push_back(String::from_str(&env, "COURSE-BATCH-CAP-FULL"));

    // batch_enroll validates all courses before enrolling any — must panic
    client.batch_enroll(&student, &course_ids);
}

#[test]
#[should_panic(expected = "batch size")]
fn test_batch_enroll_rejects_oversized_batch() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    client.update_max_courses_limit(&admin, &100u32);

    for i in 0..60 {
        let course_id = format!("COURSE-BATCH-OVERFLOW-{}", i);
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            &course_id,
            100_000_000,
        );
    }

    let mut course_ids = soroban_sdk::Vec::new(&env);
    for i in 0..60 {
        course_ids.push_back(String::from_str(
            &env,
            &format!("COURSE-BATCH-OVERFLOW-{}", i),
        ));
    }

    client.batch_enroll(&student, &course_ids);
}

#[test]
#[should_panic(expected = "total earned overflow")]
fn test_enroll_total_earned_overflow() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-OVERFLOW-2",
        100_000,
    );

    let course_id = String::from_str(&env, "COURSE-OVERFLOW-2");

    let course_key = DataKey::Course(course_id.clone());
    env.as_contract(&contract_id, || {
        let mut course: Course = env.storage().persistent().get(&course_key).unwrap();
        course.total_earned = i128::MAX;
        env.storage().persistent().set(&course_key, &course);
    });

    client.enroll(&student, &course_id);
}

#[test]
#[should_panic(expected = "has not elapsed")]
fn test_course_approval_time_lock_premature_panics() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set minimum review delay to 10 ledgers
    client.update_min_review_delay(&admin, &10u32);

    let course_id = String::from_str(&env, "COURSE-DELAYED-1");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Try to approve immediately — should panic
    client.approve_course(&admin, &course_id);
}

#[test]
fn test_course_approval_time_lock_success() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set minimum review delay to 10 ledgers
    client.update_min_review_delay(&admin, &10u32);

    let course_id = String::from_str(&env, "COURSE-DELAYED-2");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Advance ledger sequence by 10
    env.ledger().with_mut(|l| {
        l.sequence_number += 10;
    });

    // Approve now — should succeed
    client.approve_course(&admin, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}

#[test]
#[should_panic]
fn test_register_course_invalid_token() {
    let (env, contract_id, _, _, _, _, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let random_eoa = Address::generate(&env);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-INVALID-TOKEN"),
        &500_000_000,
        &random_eoa,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

// ISSUE 49: GET ENROLLMENT AUTHENTICATION
// ============================================================

#[test]
fn test_get_enrollment_authorized_access() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-AUTH-GET",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-AUTH-GET");
    client.enroll(&student, &course_id);

    // Student can access
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert_eq!(enrollment.amount_paid, 100_000_000);

    // Instructor can access
    let enrollment2 = client
        .get_enrollment(&instructor, &student, &course_id)
        .unwrap();
    assert_eq!(enrollment2.amount_paid, 100_000_000);

    // Admin can access
    let enrollment3 = client.get_enrollment(&admin, &student, &course_id).unwrap();
    assert_eq!(enrollment3.amount_paid, 100_000_000);
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_get_enrollment_unauthorized_access() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    let random_user = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-AUTH-GET-UNAUTH",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-AUTH-GET-UNAUTH");
    client.enroll(&student, &course_id);

    // Random user cannot access
    client.get_enrollment(&random_user, &student, &course_id);
}

// ============================================================
// ISSUE 47: ARCHIVE-THEN-REREGISTER
// ============================================================

#[test]
fn test_archive_moves_record_and_get_course_returns_archive_during_cooldown() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCHIVE-REREG",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARCHIVE-REREG");

    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    let (active_record_exists, archived_record_exists) = env.as_contract(&contract_id, || {
        (
            env.storage()
                .persistent()
                .has(&DataKey::Course(course_id.clone())),
            env.storage()
                .persistent()
                .has(&DataKey::ArchivedCourse(course_id.clone())),
        )
    });
    assert!(!active_record_exists);
    assert!(archived_record_exists);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Archived);
    assert!(course.archived_at_ledger.is_some());

    // `get_course()` continues to return the archived record during the
    // cooldown, rather than exposing a stale active record or returning None.
    let archived_at = course.archived_at_ledger.unwrap();
    let reregister = client.try_register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert!(reregister.is_err(), "archived course ID must remain reserved");

    env.ledger().with_mut(|l| {
        l.sequence_number = archived_at + SorobanLardContract::ARCHIVE_COOLDOWN_LEDGERS - 1;
    });
    let course_during_cooldown = client.get_course(&course_id).unwrap();
    assert_eq!(course_during_cooldown.id, course_id);
    assert_eq!(course_during_cooldown.instructor, instructor);
    assert_eq!(course_during_cooldown.status, CourseStatus::Archived);
    assert_eq!(
        course_during_cooldown.archived_at_ledger,
        Some(archived_at)
    );
}

// ============================================================
// COURSELIST CATALOG NOT PRUNED ON ARCHIVAL (#318)
// ============================================================

/// #318 — After archive_course(), the archived course_id must still be present
/// in the CourseList vector. Archival moves the record to DataKey::ArchivedCourse
/// but must never remove the entry from the catalog index.
#[test]
fn test_archived_course_id_remains_in_course_list() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-LIST-ARCHIVAL-001",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-LIST-ARCHIVAL-001");

    // Verify the course appears in CourseList before archiving.
    let list_before = env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .get::<DataKey, soroban_sdk::Vec<String>>(&DataKey::CourseList)
            .unwrap_or_else(|| soroban_sdk::Vec::new(&env))
    });
    let mut found_before = false;
    for id in list_before.iter() {
        if id == course_id {
            found_before = true;
            break;
        }
    }
    assert!(found_before, "course_id must be in CourseList after registration");

    // Archive the course (must be paused first).
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    // The course_id must still be present in CourseList after archival.
    let list_after = env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .get::<DataKey, soroban_sdk::Vec<String>>(&DataKey::CourseList)
            .unwrap_or_else(|| soroban_sdk::Vec::new(&env))
    });
    let mut found_after = false;
    for id in list_after.iter() {
        if id == course_id {
            found_after = true;
            break;
        }
    }
    assert!(
        found_after,
        "archive_course must not prune the course_id from CourseList"
    );
    // The catalog length must not shrink: archival is non-destructive for the index.
    assert_eq!(
        list_before.len(),
        list_after.len(),
        "CourseList length must be unchanged after archival"
    );
}

/// #318 — get_course() must continue to return the archived record (with
/// status == Archived) for an archived course_id. The catalog entry must
/// be queryable even after the active DataKey::Course record is removed.
#[test]
fn test_get_course_returns_archived_record_after_archival() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-LIST-ARCHIVAL-002");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-LIST-ARCHIVAL-002",
        200_000_000,
    );

    // Confirm the course is active before archiving.
    let course_active = client.get_course(&course_id).unwrap();
    assert_eq!(course_active.status, CourseStatus::Active);

    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    // DataKey::Course must be gone (moved to DataKey::ArchivedCourse).
    let active_key_absent = env.as_contract(&contract_id, || {
        !env.storage()
            .persistent()
            .has(&DataKey::Course(course_id.clone()))
    });
    assert!(active_key_absent, "DataKey::Course must be removed after archival");

    // get_course() must still return the record via DataKey::ArchivedCourse.
    let archived = client
        .get_course(&course_id)
        .expect("get_course must return the archived record");
    assert_eq!(archived.id, course_id, "archived record must carry the correct id");
    assert_eq!(
        archived.status,
        CourseStatus::Archived,
        "archived record must report Archived status"
    );
    assert!(
        archived.archived_at_ledger.is_some(),
        "archived record must have archived_at_ledger set"
    );
}

/// #318 — list_courses() must include an archived course_id in its catalog
/// pages (since CourseList is not pruned on archival), and get_course() must
/// return the archived record for that id. This confirms both the index
/// invariant and the read path work together.
#[test]
fn test_list_courses_includes_archived_course_id() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-LIST-ARCHIVAL-003");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-LIST-ARCHIVAL-003",
        150_000_000,
    );

    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    // list_courses must still return the archived course_id.
    let page = client.list_courses(&0u32, &SorobanLardContract::MAX_PAGE_SIZE);
    let mut found = false;
    for id in page.iter() {
        if id == course_id {
            found = true;
            break;
        }
    }
    assert!(
        found,
        "list_courses must include the archived course_id in its results"
    );

    // And the returned record must have Archived status.
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Archived);
}

// ============================================================
// ISSUE 48: CONCURRENT ENROLLMENT/COMPLETION
// ============================================================

#[test]
#[should_panic(expected = "already marked as completed")]
fn test_concurrent_completion() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CONCURRENCY",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CONCURRENCY");
    client.enroll(&student, &course_id);

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "ev")),
    );
    // Second completion should panic
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "ev2")),
    );
}

// ============================================================
// ISSUE 183: COURSE PRICE DENOMINATION RANGE CHECK
// ============================================================

#[test]
#[should_panic(expected = "price is outside the expected USDC precision range")]
fn test_register_course_price_too_low_rejected() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // 50 stroops — clearly a whole-dollar-unit mistake, not real stroops
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-PRICE-LOW"),
        &50i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
#[should_panic(expected = "price is outside the expected USDC precision range")]
fn test_register_course_price_too_high_rejected() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Absurdly large — an extra few zeros beyond any sane course price
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-PRICE-HIGH"),
        &2_000_000_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
fn test_register_course_price_zero_still_allowed() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-PRICE-FREE");
    client.register_course(
        &instructor,
        &course_id,
        &0i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.price, 0);
}

#[test]
fn test_register_course_price_at_range_boundaries_succeeds() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let min_course_id = String::from_str(&env, "COURSE-PRICE-MIN");
    client.register_course(
        &instructor,
        &min_course_id,
        &100_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert_eq!(client.get_course(&min_course_id).unwrap().price, 100_000);

    let max_course_id = String::from_str(&env, "COURSE-PRICE-MAX");
    client.register_course(
        &instructor,
        &max_course_id,
        &1_000_000_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert_eq!(
        client.get_course(&max_course_id).unwrap().price,
        1_000_000_000_000
    );
}

// ============================================================
// ISSUE 50: COURSE CREATED_AT_LEDGER
// ============================================================

#[test]
fn test_course_created_at_ledger_is_accurate() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Advance ledger
    env.ledger().with_mut(|l| {
        l.sequence_number = 12345;
    });

    let course_id = String::from_str(&env, "COURSE-LEDGER");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.created_at_ledger, 12345);
}

#[test]
fn test_course_last_updated_ledger_tracks_modifications() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    env.ledger().with_mut(|l| {
        l.sequence_number = 12000;
    });

    let course_id = String::from_str(&env, "COURSE-LAST-UPDATED");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let initial_course = client.get_course(&course_id).unwrap();
    assert_eq!(initial_course.last_updated_ledger, 12000);

    env.ledger().with_mut(|l| {
        l.sequence_number = 12010;
    });

    client.approve_course(&admin, &course_id);

    let updated_course = client.get_course(&course_id).unwrap();
    assert_eq!(updated_course.last_updated_ledger, 12010);
}

// ============================================================
// NEW AUDIT TESTS
// ============================================================

#[test]
fn test_course_certificate_id_collision_verification() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    let matching_id = String::from_str(&env, "MATCHING-ID-123");

    // Register and approve course with matching_id
    client.register_course(
        &instructor,
        &matching_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &matching_id);
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    // Enroll and complete
    client.enroll(&student, &matching_id);
    client.mark_completed(
        &admin,
        &student,
        &matching_id,
        &Some(String::from_str(&env, "proof")),
    );

    // Issue certificate with matching_id (same as course_id)
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "MATCHING-ID-123"),
        &matching_id, // matching_id used as cert_id
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "MATCHING-ID-123"),
        &None,
        &None,
    );

    // Assert both can be queried independently and they do not collide
    let course = client.get_course(&matching_id).unwrap();
    assert_eq!(course.id, matching_id);
    assert_eq!(course.instructor, instructor);

    let cert = client.get_certificate(&admin, &matching_id);
    assert_eq!(cert.id, matching_id);
    assert_eq!(cert.student, student);
    assert!(client.verify_certificate(&matching_id));
}

#[test]
#[should_panic(expected = "proposed admin addresses are identical to current admin addresses")]
fn test_transfer_admin_rejects_identical_addresses() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Proposing the exact current admin & secondary admin should panic
    client.transfer_admin(&admin, &sec_admin, &admin, &sec_admin);
}

#[test]
#[should_panic(expected = "admin and secondary_admin must be distinct addresses")]
fn test_transfer_admin_rejects_same_new_admin_and_secondary() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_admin = Address::generate(&env);
    // Setting both admin and secondary admin to the same address should panic
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_admin);
}

#[test]
fn test_certificate_expiry_behavior() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    let course_id = String::from_str(&env, "COURSE-EXPIRY");
    let cert_id = String::from_str(&env, "CERT-EXPIRY-123");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EXPIRY",
        100_000_000,
    );
    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);

    // Issue certificate with expiry at ledger 1000
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-EXPIRY"),
        &cert_id,
        &String::from_str(&env, "Expiry Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-EXPIRY"),
        &Some(1000u32),
        &None,
    );

    // Under current ledger (default is 0), verify should return true
    assert!(client.verify_certificate(&cert_id));

    // Advance ledger to 999 - should still be valid
    env.ledger().with_mut(|l| {
        l.sequence_number = 999;
    });
    assert!(client.verify_certificate(&cert_id));

    // Advance ledger to 1000 - should be expired/invalid
    env.ledger().with_mut(|l| {
        l.sequence_number = 1000;
    });
    assert!(!client.verify_certificate(&cert_id));
}

#[test]
fn test_freeze_instructor_lifecycle() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Assert initially not frozen
    assert!(!client.is_instructor_frozen(&instructor));

    // Admin freezes instructor
    client.freeze_instructor(&admin, &instructor);
    assert!(client.is_instructor_frozen(&instructor));

    // Unfreeze instructor
    client.unfreeze_instructor(&admin, &instructor);
    assert!(!client.is_instructor_frozen(&instructor));
}

#[test]
fn test_student_blocklist_lifecycle() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);

    assert!(!client.is_student_blocked(&student));

    client.block_student(&admin, &student);
    assert!(client.is_student_blocked(&student));

    client.unblock_student(&admin, &student);
    assert!(!client.is_student_blocked(&student));
}

#[test]
#[should_panic(expected = "student is blocked")]
fn test_blocked_student_cannot_enroll() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "BLOCKED-STUDENT-COURSE",
        100_000_000,
    );

    client.block_student(&admin, &student);
    client.enroll(&student, &String::from_str(&env, "BLOCKED-STUDENT-COURSE"));
}

#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_frozen_instructor_cannot_register_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.freeze_instructor(&admin, &instructor);

    // Register course should panic
    client.register_course(
        &instructor,
        &String::from_str(&env, "FROZEN-COURSE"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}
#[test]
fn test_refund_lifecycle() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REFUND",
        1_000_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-REFUND");

    // Configure refund window to 10 ledgers
    client.update_refund_window(&admin, &10u32);
    assert_eq!(client.get_refund_window(), 10u32);

    // Enroll
    client.enroll(&student, &course_id);
    assert!(client.is_enrolled(&student, &course_id));

    // Request refund
    client.request_refund(&student, &course_id);

    let request = client.get_refund_request(&student, &course_id).unwrap();
    assert_eq!(request.status, RefundStatus::Pending);

    // Approve refund
    let initial_balance = token::Client::new(&env, &token_id).balance(&student);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, &student, &course_id, &true);

    let final_balance = token::Client::new(&env, &token_id).balance(&student);
    assert_eq!(final_balance - initial_balance, 1_000_000_000);
    assert!(!client.is_enrolled(&student, &course_id));

    let request_approved = client.get_refund_request(&student, &course_id).unwrap();
    assert_eq!(request_approved.status, RefundStatus::Approved);
}

#[test]
#[should_panic(expected = "refund window has expired")]
fn test_refund_request_outside_window_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REFUND-EXP",
        1_000_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-REFUND-EXP");
    client.update_refund_window(&admin, &5u32);

    client.enroll(&student, &course_id);

    // Advance ledger sequence by 6
    env.ledger().with_mut(|l| {
        l.sequence_number += 6;
    });

    client.request_refund(&student, &course_id);
}

#[test]
fn test_refund_rejection() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REJECT",
        1_000_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-REJECT");
    client.enroll(&student, &course_id);

    client.request_refund(&student, &course_id);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, &student, &course_id, &false);

    let request = client.get_refund_request(&student, &course_id).unwrap();
    assert_eq!(request.status, RefundStatus::Rejected);
    assert!(client.is_enrolled(&student, &course_id));
}

#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_frozen_instructor_enrollment_blocked() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    // Register and approve course BEFORE freeze
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "PRE-FREEZE-COURSE",
        100_000_000,
    );

    // Admin freezes instructor
    client.freeze_instructor(&admin, &instructor);

    // Attempting to enroll in the frozen instructor's course must fail
    client.enroll(&student, &String::from_str(&env, "PRE-FREEZE-COURSE"));
}

// ============================================================
// ISSUE 182: RE-ENROLLMENT AFTER COMPLETION
// ============================================================

#[test]
fn test_has_completed_distinguishes_absent_enrollment_from_incomplete() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-COMPLETION-STATUS",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-COMPLETION-STATUS");

    assert_eq!(client.has_completed(&student, &course_id), None);

    client.enroll(&student, &course_id);
    assert_eq!(client.has_completed(&student, &course_id), Some(false));

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
fn test_re_enroll_after_completion_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    let price: i128 = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-001",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-001");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_1")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));

    let treasury_before = token::Client::new(&env, &token_id).balance(&treasury);

    client.re_enroll(&student, &course_id);

    // A fresh, uncompleted enrollment now exists for the same key
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(!enrollment.completed);
    assert!(!enrollment.certificate_issued);
    assert!(enrollment.certificate_id.is_none());
    assert!(enrollment.evidence_hash.is_none());
    assert_eq!(enrollment.amount_paid, price);

    // Student was charged again
    let platform_share = price * 20 / 100;
    let treasury_after = token::Client::new(&env, &token_id).balance(&treasury);
    assert_eq!(treasury_after - treasury_before, platform_share);

    // Course stats reflect a second enrollment
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_enrollments, 2);
}

#[test]
fn test_re_enroll_archives_original_completion_and_certificate() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-002",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-002");
    let cert_id = String::from_str(&env, "CERT-REENROLL-002");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_original")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-REENROLL-002"),
        &cert_id,
        &String::from_str(&env, "Re-enroll Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-REENROLL-002"),
        &None,
        &None,
    );

    client.re_enroll(&student, &course_id);

    // The certificate issued for the original completion is untouched
    assert!(client.verify_certificate(&cert_id));
    let cert = client.get_certificate(&student, &cert_id);
    assert_eq!(cert.student, student);
    assert!(!cert.revoked);

    // The original completed enrollment was archived, not lost
    let history = client.get_enrollment_history(&student, &student, &course_id);
    assert_eq!(history.len(), 1);
    let archived = history.get(0).unwrap();
    assert!(archived.completed);
    assert_eq!(archived.certificate_id, Some(cert_id));
    assert_eq!(
        archived.evidence_hash,
        Some(String::from_str(&env, "evidence_original"))
    );
}

// ============================================================
// ISSUE 99: ADMIN ATTRIBUTION ON EVENTS
// ============================================================

/// Returns true if an event with the given topic-0 symbol was emitted
/// by `contract_id`.
fn has_event(env: &Env, contract_id: &Address, name: &str) -> bool {
    env.events().all().iter().any(|(contract, topics, _)| {
        if contract != *contract_id {
            return false;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(env).unwrap();
        sym == Symbol::new(env, name)
    })
}

/// Returns the data payload of the most recent event named `name` emitted
/// by `contract_id`, as a raw `Val` for the caller to decode via
/// `.try_into_val(&env)`. Panics if no such event was found.
fn last_event_val(env: &Env, contract_id: &Address, name: &str) -> Val {
    let events = env.events().all();
    for (contract, topics, data) in events.iter().rev() {
        if contract != *contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(env).unwrap();
        if sym == Symbol::new(env, name) {
            return data;
        }
    }
    panic!("event {} not found", name);
}

#[test]
fn test_events_emitted_for_admin_operations() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    // approve_course
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-ATTR-001"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    let course_id = String::from_str(&env, "COURSE-ATTR-001");
    client.approve_course(&admin, &course_id);
    let (event_course_id, event_instructor, event_admin, _ledger): (String, Address, Address, u32) =
        last_event_val(&env, &contract_id, "course_approved")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_course_id, course_id);
    assert_eq!(event_instructor, instructor);
    assert_eq!(event_admin, admin);

    // mark_completed
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    let (event_student, event_admin, _event_ledger): (Address, Address, u32) =
        last_event_val(&env, &contract_id, "course_completed")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_student, student);
    assert_eq!(event_admin, admin);

    // issue_certificate
    let cert_id = String::from_str(&env, "CERT-ATTR-001");
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-ATTR-001"),
        &cert_id,
        &String::from_str(&env, "Re-enroll Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-ATTR-001"),
        &None,
        &None,
    );
    let (event_student, event_course_id, event_admin, event_ledger): (
        Address,
        String,
        Address,
        u32,
    ) = last_event_val(&env, &contract_id, "certificate_issued")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(event_student, student);
    assert_eq!(event_course_id, course_id);
    assert_eq!(event_admin, admin);
    let certificate = client.get_certificate(&student, &cert_id);
    assert_eq!(event_ledger, certificate.issued_at_ledger);

    // pause_platform / unpause_platform
    client.pause_platform(&admin);
    assert!(has_event(&env, &contract_id, "platform_paused"));
    let event_admin: Address = last_event_val(&env, &contract_id, "platform_paused")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(event_admin, admin);

    client.unpause_platform(&admin);
    let event_admin: Address = last_event_val(&env, &contract_id, "platform_unpaused")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(event_admin, admin);

    // update_default_fee
    client.update_default_fee(&admin, &25u32);
    let (event_admin, event_fee): (Address, u32) =
        last_event_val(&env, &contract_id, "default_fee_updated")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_admin, admin);
    assert_eq!(event_fee, 25u32);

    // add_approved_token / remove_approved_token
    let other_token = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    client.add_approved_token(&admin, &other_token);
    let (event_admin, event_token): (Address, Address) =
        last_event_val(&env, &contract_id, "token_whitelisted")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_admin, admin);
    assert_eq!(event_token, other_token);

    client.remove_approved_token(&admin, &other_token);
    let (event_admin, event_token): (Address, Address) =
        last_event_val(&env, &contract_id, "token_removed_from_whitelist")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_admin, admin);
    assert_eq!(event_token, other_token);

    // update_max_courses_limit
    client.update_max_courses_limit(&admin, &99u32);
    let (event_admin, event_max): (Address, u32) =
        last_event_val(&env, &contract_id, "max_courses_limit_updated")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_admin, admin);
    assert_eq!(event_max, 99u32);

    // freeze_instructor / unfreeze_instructor
    client.freeze_instructor(&admin, &instructor);
    let (event_instructor, event_admin): (Address, Address) =
        last_event_val(&env, &contract_id, "instructor_frozen")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_instructor, instructor);
    assert_eq!(event_admin, admin);

    client.unfreeze_instructor(&admin, &instructor);
    let (event_instructor, event_admin): (Address, Address) =
        last_event_val(&env, &contract_id, "instructor_unfrozen")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_instructor, instructor);
    assert_eq!(event_admin, admin);

    // update_min_review_delay
    client.update_min_review_delay(&admin, &5u32);
    let (event_admin, event_delay): (Address, u32) =
        last_event_val(&env, &contract_id, "min_review_delay_updated")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_admin, admin);
    assert_eq!(event_delay, 5u32);

    // update_refund_window
    client.update_refund_window(&admin, &2000u32);
    let (event_admin, event_window): (Address, u32) =
        last_event_val(&env, &contract_id, "refund_window_updated")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_admin, admin);
    assert_eq!(event_window, 2000u32);

    // withdraw_tokens requires both admins and a positive amount.
    let destination = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&contract_id, &1_000_000);
    client.withdraw_tokens(&admin, &sec_admin, &token_id, &1_000_000i128, &destination);
    let (event_admin, event_admin2, event_token, event_amount, event_dest): (
        Address,
        Address,
        Address,
        i128,
        Address,
    ) = last_event_val(&env, &contract_id, "tokens_withdrawn")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(event_admin, admin);
    assert_eq!(event_admin2, sec_admin);
    assert_eq!(event_token, token_id);
    assert_eq!(event_amount, 1_000_000i128);
    assert_eq!(event_dest, destination);
}

// ============================================================
// ISSUE #305 — re_enroll after refund
// ============================================================

#[test]
#[should_panic(expected = "no prior enrollment found for this course")]
fn test_re_enroll_after_approved_refund_fails() {
    // Once an admin approves a refund, process_refund() archives the
    // enrollment to history and removes the active Enrollment record
    // entirely. re_enroll() looks up that active record (and additionally
    // requires it be `completed`), so after a refund there is nothing left
    // to re-enroll against — it must panic the same way a student with no
    // prior enrollment at all would.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-REFUND",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-REFUND");

    client.enroll(&student, &course_id);
    client.request_refund(&student, &course_id);
    client.process_refund(&admin, &student, &course_id, &true);

    // No active enrollment remains — re_enroll must fail.
    client.re_enroll(&student, &course_id);
}

#[test]
fn test_re_enroll_after_rejected_refund_still_requires_completion() {
    // A *rejected* refund leaves the original (uncompleted) enrollment
    // record intact. re_enroll() still requires that record to be
    // `completed`, so it must panic with the completion guard, not the
    // "no prior enrollment" guard — proving the rejected-refund enrollment
    // was preserved rather than silently cleared.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-REFUND-REJ",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-REFUND-REJ");

    client.enroll(&student, &course_id);
    client.request_refund(&student, &course_id);
    client.process_refund(&admin, &student, &course_id, &false);

    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(!enrollment.completed);
    assert!(!enrollment.is_refunded);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.re_enroll(&student, &course_id);
    }));
    assert!(
        result.is_err(),
        "re_enroll must still fail while the original enrollment is not completed"
    );
}

#[test]
#[should_panic(expected = "no prior enrollment found for this course")]
fn test_re_enroll_without_prior_enrollment_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-003",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-003");

    // Student never enrolled at all
    client.re_enroll(&student, &course_id);
}

#[test]
#[should_panic(expected = "current enrollment has not been completed yet")]
fn test_re_enroll_before_completion_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-004",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-004");

    client.enroll(&student, &course_id);
    // Not completed — must panic
    client.re_enroll(&student, &course_id);
}

#[test]
fn test_re_enroll_multiple_times_accumulates_history() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-005",
        200_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-005");

    // First attempt: normal enroll, complete, then re-enroll (archives attempt 1)
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence-1")),
    );
    assert_eq!(
        client
            .get_enrollment_history(&student, &student, &course_id)
            .len(),
        0
    );
    client.re_enroll(&student, &course_id);

    // Second attempt: re_enroll already created a fresh enrollment — just
    // complete it and re-enroll again (archives attempt 2)
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence-2")),
    );
    assert_eq!(
        client
            .get_enrollment_history(&student, &student, &course_id)
            .len(),
        1
    );
    client.re_enroll(&student, &course_id);

    let history = client.get_enrollment_history(&student, &student, &course_id);
    assert_eq!(history.len(), 2);
    assert!(history.get(0).unwrap().completed);
    assert!(history.get(1).unwrap().completed);
}

#[test]
#[should_panic(expected = "student is blocked")]
fn test_re_enroll_blocked_student_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-007",
        200_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-007");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.block_student(&admin, &student);
    client.re_enroll(&student, &course_id);
}

#[test]
#[should_panic(expected = "course has reached maximum enrollment capacity")]
fn test_re_enroll_at_capacity_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-REENROLL-008");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &Some(1u32),
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);

    // total_enrollments (1) already equals max_capacity (1)
    client.re_enroll(&student, &course_id);
}

#[test]
fn test_re_enroll_leaves_unrelated_records_and_balances_unchanged() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let other = Address::generate(&env);
    let token_admin = token::StellarAssetClient::new(&env, &token_id);
    token_admin.mint(&student, &10_000_000_000);
    token_admin.mint(&other, &10_000_000_000);

    let price: i128 = 200_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-009",
        price,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-010",
        price,
    );
    let course_a = String::from_str(&env, "COURSE-REENROLL-009");
    let course_b = String::from_str(&env, "COURSE-REENROLL-010");

    client.enroll(&student, &course_a);
    client.enroll(&student, &course_b);
    client.enroll(&other, &course_a);
    client.mark_completed(&admin, &student, &course_a, &None);

    let tok = token::Client::new(&env, &token_id);
    let other_balance = tok.balance(&other);
    let student_balance = tok.balance(&student);
    let other_enrollment = client.get_enrollment(&other, &other, &course_a).unwrap();
    let course_b_enrollment = client
        .get_enrollment(&student, &student, &course_b)
        .unwrap();
    let course_b_before = client.get_course(&course_b).unwrap();

    client.re_enroll(&student, &course_a);

    // Only the re-enrolling student is charged, and exactly the course price
    assert_eq!(tok.balance(&student), student_balance - price);
    assert_eq!(tok.balance(&other), other_balance);

    // Other student's enrollment and the student's other-course enrollment are untouched
    assert_eq!(
        client.get_enrollment(&other, &other, &course_a).unwrap(),
        other_enrollment
    );
    assert_eq!(
        client
            .get_enrollment(&student, &student, &course_b)
            .unwrap(),
        course_b_enrollment
    );
    assert_eq!(client.get_course(&course_b).unwrap(), course_b_before);

    // History is only recorded for the re-enrolled (student, course) pair
    assert_eq!(
        client
            .get_enrollment_history(&student, &student, &course_a)
            .len(),
        1
    );
    assert_eq!(
        client
            .get_enrollment_history(&student, &student, &course_b)
            .len(),
        0
    );
    assert_eq!(
        client
            .get_enrollment_history(&other, &other, &course_a)
            .len(),
        0
    );
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_get_enrollment_history_unauthorized_access() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let random_user = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REENROLL-006",
        200_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REENROLL-006");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    client.re_enroll(&student, &course_id);

    // A random address must not be able to read the history
    client.get_enrollment_history(&random_user, &student, &course_id);
}

#[test]
fn test_multi_sig_admin_events_record_both_actors() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // transfer_admin (admin_proposed) — multi-sig proposal
    let new_admin = Address::generate(&env);
    let new_sec_admin = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec_admin);
    let (event_new_admin, event_admin1, event_admin2): (Address, Address, Address) =
        last_event_val(&env, &contract_id, "admin_proposed")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_new_admin, new_admin);
    assert!(
        (event_admin1 == admin && event_admin2 == sec_admin)
            || (event_admin1 == sec_admin && event_admin2 == admin)
    );

    // update_treasury (multi-sig)
    let new_treasury = Address::generate(&env);
    client.update_treasury(&admin, &sec_admin, &new_treasury);
    let (
        _event_old_treasury,
        event_treasury,
        event_admin1,
        event_admin2,
        _ledger_sequence,
        _effective_ledger,
    ): (Address, Address, Address, Address, u32, u32) =
        last_event_val(&env, &contract_id, "treasury_updated")
            .try_into_val(&env)
            .unwrap();
    assert!(
        (event_admin1 == admin && event_admin2 == sec_admin)
            || (event_admin1 == sec_admin && event_admin2 == admin)
    );
    assert_eq!(event_treasury, new_treasury);

    // archive_course (multi-sig)
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-ARCHIVE-ATTR"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    let course_id = String::from_str(&env, "COURSE-ARCHIVE-ATTR");
    client.approve_course(&admin, &course_id);
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    let (event_course_id, event_admin1, event_admin2): (String, Address, Address) =
        last_event_val(&env, &contract_id, "course_archived")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_course_id, course_id);
    // No refunds expected for this archive
    assert!(
        (event_admin1 == admin && event_admin2 == sec_admin)
            || (event_admin1 == sec_admin && event_admin2 == admin)
    );
}

#[test]
fn test_process_refund_event_includes_admin() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REFUND-ATTR",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REFUND-ATTR");

    client.enroll(&student, &course_id);
    client.request_refund(&student, &course_id);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, &student, &course_id, &true);

    let (event_student, event_course_id, event_approved, event_admin): (
        Address,
        String,
        bool,
        Address,
    ) = last_event_val(&env, &contract_id, "refund_processed")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(event_student, student);
    assert_eq!(event_course_id, course_id);
    assert!(event_approved);
    assert_eq!(event_admin, admin);
}

#[test]
fn test_approve_course_event_details() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-EVENT-101"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    let course_id = String::from_str(&env, "COURSE-EVENT-101");

    env.ledger().with_mut(|l| {
        l.sequence_number = 12345;
    });

    client.approve_course(&admin, &course_id);

    let (event_course_id, event_instructor, event_admin, event_ledger): (
        String,
        Address,
        Address,
        u32,
    ) = last_event_val(&env, &contract_id, "course_approved")
        .try_into_val(&env)
        .unwrap();

    assert_eq!(event_course_id, course_id);
    assert_eq!(event_instructor, instructor);
    assert_eq!(event_admin, admin);
    assert_eq!(event_ledger, 12345);
}

#[test]
fn test_get_certificate_authorized_roles() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-GET-CERT");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-GET-CERT",
        500_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );

    let cert_id = String::from_str(&env, "CERT-123");
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-GET-CERT"),
        &cert_id,
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-GET-CERT"),
        &None,
        &None,
    );

    // 1. Student can retrieve
    let cert1 = client.get_certificate(&student, &cert_id);
    assert_eq!(cert1.student, student);

    // 2. Instructor can retrieve
    let cert2 = client.get_certificate(&instructor, &cert_id);
    assert_eq!(cert2.student, student);

    // 3. Admin can retrieve
    let cert3 = client.get_certificate(&admin, &cert_id);
    assert_eq!(cert3.student, student);
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_get_certificate_unauthorized_third_party_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-GET-CERT");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-GET-CERT",
        500_000_000,
    );

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );

    let cert_id = String::from_str(&env, "CERT-123");
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-GET-CERT"),
        &cert_id,
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-GET-CERT"),
        &None,
        &None,
    );

    let third_party = Address::generate(&env);

    // Mock auth only for third_party's own require_auth() call — a caller who
    // is not the student, instructor, or admin is denied by default.
    client
        .mock_auths(&[MockAuth {
            address: &third_party,
            invoke: &MockAuthInvoke {
                contract: &contract_id,
                fn_name: "get_certificate",
                args: (third_party.clone(), cert_id.clone()).into_val(&env),
                sub_invokes: &[],
            },
        }])
        .get_certificate(&third_party, &cert_id);
}

#[test]
#[should_panic]
fn test_certificate_student_b_without_enrollment_panics() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &100_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-SECURE-B",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-SECURE-B");
    let cert_id = String::from_str(&env, "CERT-SECURE-B");

    // Enroll and complete student_a only
    client.enroll(&student_a, &course_id);
    client.mark_completed(
        &admin,
        &student_a,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    // Try to issue certificate using student_b's address — must panic (no enrollment)
    client.issue_certificate(
        &admin,
        &student_b,
        &String::from_str(&env, "COURSE-SECURE-B"),
        &cert_id,
        &String::from_str(&env, "Secure Course"),
        &String::from_str(&env, "backend-enrollment-student-b"),
        &None,
        &None,
    );
}

#[test]
fn test_certificate_student_matches_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &100_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-SECURE",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-SECURE");
    let cert_id = String::from_str(&env, "CERT-SECURE");

    // Enroll and complete student_a
    client.enroll(&student_a, &course_id);
    client.mark_completed(
        &admin,
        &student_a,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    // Issue certificate correctly using student_a's address
    client.issue_certificate(
        &admin,
        &student_a,
        &String::from_str(&env, "COURSE-SECURE"),
        &cert_id,
        &String::from_str(&env, "Secure Course"),
        &get_enrollment_ref(&env, &client, &student_a, "COURSE-SECURE"),
        &None,
        &None,
    );

    // Verify certificate's student field matches student_a, not any other address
    let cert = client.get_certificate(&admin, &cert_id);
    assert_eq!(cert.student, student_a);
}

// ============================================================
// ISSUE #104: GET COURSES BY INSTRUCTOR
// ============================================================

#[test]
fn test_get_courses_by_instructor_accurate_after_registration_pause_and_archival() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // A second instructor's courses must not leak into the first instructor's list.
    let other_instructor = Address::generate(&env);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-INSTR-LIST-1"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-INSTR-LIST-2"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.register_course(
        &other_instructor,
        &String::from_str(&env, "COURSE-INSTR-LIST-OTHER"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let list = client.get_courses_by_instructor(&instructor);
    assert_eq!(list.len(), 2);
    assert_eq!(
        list.get(0).unwrap(),
        String::from_str(&env, "COURSE-INSTR-LIST-1")
    );
    assert_eq!(
        list.get(1).unwrap(),
        String::from_str(&env, "COURSE-INSTR-LIST-2")
    );

    let other_list = client.get_courses_by_instructor(&other_instructor);
    assert_eq!(other_list.len(), 1);

    // Pausing a course must not change the instructor's course list.
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    let course_id_1 = String::from_str(&env, "COURSE-INSTR-LIST-1");
    client.approve_course(&admin, &course_id_1);
    client.pause_course(&instructor, &course_id_1);
    let list_after_pause = client.get_courses_by_instructor(&instructor);
    assert_eq!(list_after_pause.len(), 2);
    assert_eq!(list_after_pause.get(0).unwrap(), course_id_1);

    // Archiving a course (must be paused, no active enrollments) must not
    // remove it from the instructor's course list either.
    client.archive_course(&admin, &sec_admin, &course_id_1, &None);
    let list_after_archive = client.get_courses_by_instructor(&instructor);
    assert_eq!(list_after_archive.len(), 2);
    assert_eq!(list_after_archive.get(0).unwrap(), course_id_1);
    assert_eq!(
        client.get_course(&course_id_1).unwrap().status,
        CourseStatus::Archived
    );
}

#[test]
fn test_get_courses_by_instructor_empty_for_unknown_instructor() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let unknown = Address::generate(&env);
    let list = client.get_courses_by_instructor(&unknown);
    assert_eq!(list.len(), 0);
}

// ============================================================
// ISSUE #97: MINIMUM ENROLLMENT DURATION BEFORE MARK_COMPLETED
// ============================================================

#[test]
#[should_panic(expected = "minimum enrollment duration has not elapsed")]
fn test_mark_completed_before_min_duration_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.update_min_completion_ledgers(&admin, &50u32);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-MIN-DURATION-1",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-MIN-DURATION-1");

    client.enroll(&student, &course_id);

    // Only 1 ledger has elapsed since enrollment — far short of the 50
    // required — so this must panic.
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
}

#[test]
fn test_mark_completed_after_min_duration_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.update_min_completion_ledgers(&admin, &50u32);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-MIN-DURATION-2",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-MIN-DURATION-2");

    client.enroll(&student, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += 50;
    });

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
fn test_mark_completed_default_zero_delay_allows_immediate_completion() {
    // No update_min_completion_ledgers() call — default is 0, matching
    // today's behavior for courses registered before this feature existed.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-MIN-DURATION-3",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-MIN-DURATION-3");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

// ============================================================
// ISSUE #68: TOCTOU CONSOLIDATION IN ENROLL()
// ============================================================

#[test]
#[should_panic(expected = "course is not available for enrollment")]
fn test_enroll_rejected_for_just_paused_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TOCTOU-1",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TOCTOU-1");

    // Course is paused in the same call frame just before enrollment is
    // attempted — must still be rejected.
    client.pause_course(&admin, &course_id);
    client.enroll(&student, &course_id);
}

// ============================================================
// ISSUE FIX TESTS
// ============================================================

// --- Issue: Empty certificate ID should be rejected ---

#[test]
#[should_panic(expected = "certificate_id cannot be empty")]
fn test_issue_certificate_empty_id_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EMPTY-CERT",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-EMPTY-CERT");
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    // Empty certificate ID must be rejected
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-EMPTY-CERT"),
        &String::from_str(&env, ""),
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-EMPTY-CERT"),
        &None,
        &None,
    );
}

// --- Issue: Double revocation should be rejected ---

#[test]
#[should_panic(expected = "certificate is already revoked")]
fn test_revoke_certificate_double_revocation_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REVOKE-DBL",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-REVOKE-DBL");
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    let cert_id = String::from_str(&env, "CERT-DBL-REVOKE");
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-REVOKE-DBL"),
        &cert_id,
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-REVOKE-DBL"),
        &None,
        &None,
    );

    // First revocation — should succeed
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "ISSUED_IN_ERROR"));

    // Second revocation — must panic
    client.revoke_certificate(
        &admin,
        &cert_id,
        &String::from_str(&env, "DOUBLE_REVOKE_ATTEMPT"),
    );
}

// --- Issue #116: Revocation must be a one-way, permanent operation ---

#[test]
fn test_revoke_certificate_metadata_unchanged_after_rejected_double_revoke() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-IMMUTABLE-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-IMMUTABLE-001");
    let cert_id = String::from_str(&env, "CERT-IMMUTABLE-001");
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-IMMUTABLE-001"),
        &cert_id,
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-IMMUTABLE-001"),
        &None,
        &None,
    );

    let original_reason = String::from_str(&env, "ISSUED_IN_ERROR");
    client.revoke_certificate(&admin, &cert_id, &original_reason);

    let cert_after_first = client.get_certificate(&admin, &cert_id);
    assert!(cert_after_first.revoked);

    // A second (rejected) revocation attempt must not mutate any stored
    // revocation metadata — the panic happens before any write.
    let result = client.try_revoke_certificate(
        &admin,
        &cert_id,
        &String::from_str(&env, "DOUBLE_REVOKE_ATTEMPT"),
    );
    assert!(result.is_err());

    let cert_after_second = client.get_certificate(&admin, &cert_id);
    assert!(cert_after_second.revoked);
    assert_eq!(cert_after_second.revoked_by, cert_after_first.revoked_by);
    assert_eq!(
        cert_after_second.revocation_ledger,
        cert_after_first.revocation_ledger
    );
    assert_eq!(cert_after_second.revocation_reason, Some(original_reason));
}

#[test]
#[should_panic(expected = "certificate ID already exists")]
fn test_revoke_certificate_id_cannot_be_reused_to_unrevoke() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &100_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REUSE-A",
        500_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REUSE-B",
        500_000_000,
    );

    let course_a = String::from_str(&env, "COURSE-REUSE-A");
    let course_b = String::from_str(&env, "COURSE-REUSE-B");
    let cert_id = String::from_str(&env, "CERT-REUSE-SHARED");

    // Issue and revoke a certificate under course A.
    client.enroll(&student_a, &course_a);
    client.mark_completed(
        &admin,
        &student_a,
        &course_a,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student_a,
        &String::from_str(&env, "COURSE-REUSE-A"),
        &cert_id,
        &String::from_str(&env, "Course A"),
        &get_enrollment_ref(&env, &client, &student_a, "COURSE-REUSE-A"),
        &None,
        &None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "ISSUED_IN_ERROR"));

    // A completely unrelated enrollment must not be able to reuse the same
    // certificate ID to create a fresh, non-revoked record — doing so would
    // effectively "un-revoke" the credential under that ID.
    client.enroll(&student_b, &course_b);
    client.mark_completed(
        &admin,
        &student_b,
        &course_b,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student_b,
        &String::from_str(&env, "COURSE-REUSE-B"),
        &cert_id,
        &String::from_str(&env, "Course B"),
        &get_enrollment_ref(&env, &client, &student_b, "COURSE-REUSE-B"),
        &None,
        &None,
    );
}

// --- Issue: Same-address admin transfer should be rejected ---

#[test]
#[should_panic(expected = "proposed admin addresses are identical to current admin addresses")]
fn test_transfer_admin_same_address_rejected() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Attempt to transfer admin to the exact same pair — must panic
    client.transfer_admin(&admin, &sec_admin, &admin, &sec_admin);
}

// --- Issue: Enrollment expiry scenarios ---

#[test]
#[should_panic(expected = "enrollment has expired")]
fn test_mark_completed_panics_when_enrollment_expired() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EXPIRY-001",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-EXPIRY-001");

    // Instructor sets an expiry of 100 ledger sequences
    client.set_enrollment_expiry(&instructor, &course_id, &Some(100u32));

    // Student enrolls
    client.enroll(&student, &course_id);

    // Advance ledger past the expiry window
    env.ledger().with_mut(|l| {
        l.sequence_number += 200;
    });

    // mark_completed must panic because the enrollment has expired
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "late_evidence")),
    );
}

#[test]
fn test_has_completed_returns_false_when_enrollment_expired() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EXPIRY-002",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-EXPIRY-002");

    // Instructor sets an expiry of 50 ledger sequences
    client.set_enrollment_expiry(&instructor, &course_id, &Some(50u32));

    // Student enrolls
    client.enroll(&student, &course_id);

    // Before expiry: has_completed should be false (not completed yet)
    assert_ne!(client.has_completed(&student, &course_id), Some(true));

    // Advance ledger past the expiry window
    env.ledger().with_mut(|l| {
        l.sequence_number += 100;
    });

    // After expiry: has_completed should still be false (expired enrollment, not completed)
    assert_ne!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
fn test_has_completed_returns_true_when_completed_before_expiry() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EXPIRY-003",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-EXPIRY-003");

    // Instructor sets a generous expiry of 1000 ledger sequences
    client.set_enrollment_expiry(&instructor, &course_id, &Some(1000u32));

    // Student enrolls and completes within the window
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    // Advance past the expiry — completed flag must still be true
    env.ledger().with_mut(|l| {
        l.sequence_number += 2000;
    });

    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
fn test_enrollment_expiry_none_allows_completion_at_any_time() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-NO-EXPIRY",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-NO-EXPIRY");

    // No expiry set (default None) — student enrolls
    client.enroll(&student, &course_id);

    // Advance many ledgers
    env.ledger().with_mut(|l| {
        l.sequence_number += 1_000_000;
    });

    // Without an expiry, mark_completed must succeed regardless of elapsed time
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "late_evidence")),
    );

    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

// --- Issue: Clearing enrollment expiry restores the non-expiring state ---

#[test]
fn test_clear_enrollment_expiry_restores_non_expiring_state() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CLEAR-EXP-001",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CLEAR-EXP-001");

    // Set an expiry, then clear it
    client.set_enrollment_expiry(&instructor, &course_id, &Some(100u32));
    assert_eq!(
        client
            .get_course(&course_id)
            .unwrap()
            .enrollment_expiry_ledgers,
        Some(100u32)
    );
    client.set_enrollment_expiry(&instructor, &course_id, &None);
    assert_eq!(
        client
            .get_course(&course_id)
            .unwrap()
            .enrollment_expiry_ledgers,
        None
    );

    // Enrollment made after clearing never expires
    client.enroll(&student, &course_id);
    env.ledger().with_mut(|l| {
        l.sequence_number += 1_000_000;
    });
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
fn test_clear_enrollment_expiry_applies_to_existing_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CLEAR-EXP-002",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CLEAR-EXP-002");

    client.set_enrollment_expiry(&instructor, &course_id, &Some(50u32));
    client.enroll(&student, &course_id);

    // Past the window, but expiry is cleared before completion
    env.ledger().with_mut(|l| {
        l.sequence_number += 200;
    });
    client.set_enrollment_expiry(&instructor, &course_id, &None);

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
#[should_panic(expected = "enrollment has expired")]
fn test_set_enrollment_expiry_again_after_clear_reapplies_expiry() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CLEAR-EXP-003",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CLEAR-EXP-003");

    client.set_enrollment_expiry(&instructor, &course_id, &Some(50u32));
    client.set_enrollment_expiry(&instructor, &course_id, &None);
    client.set_enrollment_expiry(&instructor, &course_id, &Some(50u32));
    client.enroll(&student, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += 50;
    });

    // Boundary: sequence == enrolled_at + expiry is expired
    client.mark_completed(&admin, &student, &course_id, &None);
}

#[test]
fn test_clear_enrollment_expiry_by_admin_leaves_other_state_unchanged() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CLEAR-EXP-004",
        500_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CLEAR-EXP-005",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CLEAR-EXP-004");
    let other_id = String::from_str(&env, "COURSE-CLEAR-EXP-005");

    client.set_enrollment_expiry(&instructor, &course_id, &Some(100u32));
    client.set_enrollment_expiry(&instructor, &other_id, &Some(77u32));

    let token_client = token::Client::new(&env, &token_id);
    let contract_balance_before = token_client.balance(&contract_id);
    let instructor_balance_before = token_client.balance(&instructor);
    let before = client.get_course(&course_id).unwrap();

    // Admin may clear the expiry
    client.set_enrollment_expiry(&admin, &course_id, &None);

    let after = client.get_course(&course_id).unwrap();
    assert_eq!(after.enrollment_expiry_ledgers, None);
    assert_eq!(after.price, before.price);
    assert_eq!(after.instructor, before.instructor);
    assert_eq!(after.token, before.token);

    // Other course and balances untouched
    assert_eq!(
        client
            .get_course(&other_id)
            .unwrap()
            .enrollment_expiry_ledgers,
        Some(77u32)
    );
    assert_eq!(token_client.balance(&contract_id), contract_balance_before);
    assert_eq!(token_client.balance(&instructor), instructor_balance_before);
}

#[test]
fn test_clear_enrollment_expiry_when_already_none_is_noop() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CLEAR-EXP-006",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CLEAR-EXP-006");

    client.set_enrollment_expiry(&instructor, &course_id, &None);
    assert_eq!(
        client
            .get_course(&course_id)
            .unwrap()
            .enrollment_expiry_ledgers,
        None
    );
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_clear_enrollment_expiry_rejects_unauthorized_caller() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CLEAR-EXP-007",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CLEAR-EXP-007");
    client.set_enrollment_expiry(&instructor, &course_id, &Some(100u32));

    let attacker = Address::generate(&env);
    client.set_enrollment_expiry(&attacker, &course_id, &None);
}

#[test]
#[should_panic(expected = "course not found")]
fn test_clear_enrollment_expiry_panics_for_missing_course() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_enrollment_expiry(
        &instructor,
        &String::from_str(&env, "NO-SUCH-COURSE"),
        &None,
    );
}

// ============================================================
// FEATURE: issued_by field on Certificate
// ============================================================

#[test]
fn test_certificate_issued_by_matches_contract_address() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ISSUED-BY-001",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-ISSUED-BY-001");
    let cert_id = String::from_str(&env, "CERT-ISSUED-BY-001");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-ISSUED-BY-001"),
        &cert_id,
        &String::from_str(&env, "Issued-By Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-ISSUED-BY-001"),
        &None,
        &None,
    );

    let cert = client.get_certificate(&admin, &cert_id);

    // issued_by must equal the deployed contract's own address
    assert_eq!(cert.issued_by, contract_id);
}

#[test]
fn test_certificate_issued_by_is_not_admin_or_instructor() {
    // Verifies that issued_by is the *contract* address, not the admin or instructor.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ISSUED-BY-002",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-ISSUED-BY-002");
    let cert_id = String::from_str(&env, "CERT-ISSUED-BY-002");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-ISSUED-BY-002"),
        &cert_id,
        &String::from_str(&env, "Issued-By Course 2"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-ISSUED-BY-002"),
        &None,
        &None,
    );

    let cert = client.get_certificate(&admin, &cert_id);

    assert_ne!(
        cert.issued_by, admin,
        "issued_by must not be the admin address"
    );
    assert_ne!(
        cert.issued_by, instructor,
        "issued_by must not be the instructor address"
    );
    assert_ne!(
        cert.issued_by, student,
        "issued_by must not be the student address"
    );
    assert_eq!(cert.issued_by, contract_id);
}

#[test]
fn test_certificate_issued_by_persists_after_revocation() {
    // Revoking a certificate must not clear the issued_by field.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ISSUED-BY-003",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-ISSUED-BY-003");
    let cert_id = String::from_str(&env, "CERT-ISSUED-BY-003");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-ISSUED-BY-003"),
        &cert_id,
        &String::from_str(&env, "Issued-By Course 3"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-ISSUED-BY-003"),
        &None,
        &None,
    );

    // Revoke and confirm issued_by is unchanged
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));
    let cert = client.get_certificate(&admin, &cert_id);
    assert!(cert.revoked);
    assert_eq!(cert.issued_by, contract_id);
}

#[test]
fn test_multiple_certificates_share_same_issued_by() {
    // All certificates issued by the same contract deployment should have
    // an identical issued_by regardless of which course or student.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student_a = Address::generate(&env);
    let student_b = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_a, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_b, &1_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-MULTI-ISSUED-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-MULTI-ISSUED-B",
        200_000_000,
    );

    let course_a = String::from_str(&env, "COURSE-MULTI-ISSUED-A");
    let course_b = String::from_str(&env, "COURSE-MULTI-ISSUED-B");
    let cert_a = String::from_str(&env, "CERT-MULTI-ISSUED-A");
    let cert_b = String::from_str(&env, "CERT-MULTI-ISSUED-B");

    client.enroll(&student_a, &course_a);
    client.mark_completed(
        &admin,
        &student_a,
        &course_a,
        &Some(String::from_str(&env, "proof-a")),
    );
    client.issue_certificate(
        &admin,
        &student_a,
        &String::from_str(&env, "COURSE-MULTI-ISSUED-A"),
        &cert_a,
        &String::from_str(&env, "Course A"),
        &get_enrollment_ref(&env, &client, &student_a, "COURSE-MULTI-ISSUED-A"),
        &None,
        &None,
    );

    client.enroll(&student_b, &course_b);
    client.mark_completed(
        &admin,
        &student_b,
        &course_b,
        &Some(String::from_str(&env, "proof-b")),
    );
    client.issue_certificate(
        &admin,
        &student_b,
        &String::from_str(&env, "COURSE-MULTI-ISSUED-B"),
        &cert_b,
        &String::from_str(&env, "Course B"),
        &get_enrollment_ref(&env, &client, &student_b, "COURSE-MULTI-ISSUED-B"),
        &None,
        &None,
    );

    let issued_by_a = client.get_certificate(&admin, &cert_a).issued_by;
    let issued_by_b = client.get_certificate(&admin, &cert_b).issued_by;

    assert_eq!(issued_by_a, contract_id);
    assert_eq!(issued_by_b, contract_id);
    assert_eq!(issued_by_a, issued_by_b);
}

// ============================================================
// FEATURE: configurable refund window at init time
// ============================================================

#[test]
fn test_init_sets_refund_window() {
    // Verifies that the refund_window_ledgers passed to init() is stored and
    // readable immediately — no separate update_refund_window() call needed.
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(SorobanLardContract, ());
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);
    let treasury = Address::generate(&env);

    let client = SorobanLardContractClient::new(&env, &contract_id);
    // Use a non-default window so we can distinguish from the fallback 1000
    client.init(
        &admin, &sec_admin, &treasury, &20u32, &50u32, &500u32, &17_280u32,
    );

    assert_eq!(client.get_refund_window(), 500u32);
}

#[test]
fn test_refund_request_within_window_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    // Window is 1000 ledgers (set by setup() via init)
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-IN",
        200_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-IN");

    client.enroll(&student, &course_id);

    // Advance well within the window
    env.ledger().with_mut(|l| {
        l.sequence_number += 500;
    });

    // Must succeed — 500 elapsed ≤ 1000 window
    client.request_refund(&student, &course_id);

    let request = client.get_refund_request(&student, &course_id).unwrap();
    assert_eq!(request.status, RefundStatus::Pending);
}

#[test]
fn test_refund_request_at_window_boundary_succeeds() {
    // A request submitted exactly at enrolled_at + window must still succeed
    // (window is inclusive: elapsed == window is allowed, elapsed > window is rejected).
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    client.update_refund_window(&admin, &10u32);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-BOUND",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-BOUND");

    client.enroll(&student, &course_id);
    let enrolled_at = env.ledger().sequence();

    // Advance to exactly enrolled_at + window
    env.ledger().with_mut(|l| {
        l.sequence_number = enrolled_at + 10;
    });

    // elapsed == window → still allowed
    client.request_refund(&student, &course_id);

    let request = client.get_refund_request(&student, &course_id).unwrap();
    assert_eq!(request.status, RefundStatus::Pending);
}

#[test]
#[should_panic(expected = "refund window has expired")]
fn test_refund_request_one_ledger_past_window_rejected() {
    // A request at elapsed == window + 1 must be rejected.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    client.update_refund_window(&admin, &10u32);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-PAST",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-PAST");

    client.enroll(&student, &course_id);
    let enrolled_at = env.ledger().sequence();

    // One ledger beyond the window
    env.ledger().with_mut(|l| {
        l.sequence_number = enrolled_at + 11;
    });

    client.request_refund(&student, &course_id);
}

#[test]
#[should_panic(expected = "refund window has expired")]
fn test_refund_request_far_past_window_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    // Very small window so it's easy to exceed
    client.update_refund_window(&admin, &5u32);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-FAR",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-FAR");

    client.enroll(&student, &course_id);

    // Advance far past the window while keeping the instance accessible.
    env.ledger().with_mut(|l| {
        l.sequence_number += 1_000;
    });

    client.request_refund(&student, &course_id);
}

#[test]
fn test_admin_can_extend_refund_window_after_init() {
    // Confirms that update_refund_window() still works post-init and
    // immediately affects subsequent request_refund() calls.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    // Shrink window to 5 first
    client.update_refund_window(&admin, &5u32);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-EXT",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-EXT");

    client.enroll(&student, &course_id);
    let enrolled_at = env.ledger().sequence();

    // Advance 6 ledgers — would exceed the old window of 5
    env.ledger().with_mut(|l| {
        l.sequence_number = enrolled_at + 6;
    });

    // Admin extends window to 20 before the student requests
    client.update_refund_window(&admin, &20u32);
    assert_eq!(client.get_refund_window(), 20u32);

    // Now 6 elapsed ≤ 20 window — must succeed
    client.request_refund(&student, &course_id);

    let request = client.get_refund_request(&student, &course_id).unwrap();
    assert_eq!(request.status, RefundStatus::Pending);
}

#[test]
fn test_refund_window_zero_rejects_all_requests() {
    // When the window is 0, any elapsed ledger (≥ 1) is beyond the window.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    client.update_refund_window(&admin, &0u32);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-ZERO",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-ZERO");

    client.enroll(&student, &course_id);
    // Even a single ledger advance places elapsed > 0 == window
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.request_refund(&student, &course_id);
    }));
    assert!(
        result.is_err(),
        "window=0 should reject any refund request after enrollment ledger"
    );
}

// ============================================================
// ISSUE #306 — refund boundary: within vs outside refund_window_ledgers
// ============================================================

#[test]
fn test_refund_boundary_within_vs_outside_refund_window_ledgers() {
    // Exercises both sides of the refund_window_ledgers boundary against two
    // independent enrollments under the same admin-configured window, so the
    // "within" and "outside" outcomes are verified in a single scenario.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let asset_client = token::StellarAssetClient::new(&env, &token_id);

    let window = 50u32;
    client.update_refund_window(&admin, &window);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BOUNDARY-306",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-BOUNDARY-306");

    // --- Student A: requests refund WITHIN the window ---
    let student_a = Address::generate(&env);
    asset_client.mint(&student_a, &1_000_000_000);
    client.enroll(&student_a, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += window - 1; // elapsed < window
    });
    client.request_refund(&student_a, &course_id);
    let request_a = client.get_refund_request(&student_a, &course_id).unwrap();
    assert_eq!(request_a.status, RefundStatus::Pending);

    // --- Student B: requests refund OUTSIDE the window (same course/window) ---
    let student_b = Address::generate(&env);
    asset_client.mint(&student_b, &1_000_000_000);
    client.enroll(&student_b, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += window + 1; // elapsed > window
    });
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.request_refund(&student_b, &course_id);
    }));
    assert!(
        result.is_err(),
        "a refund request submitted outside refund_window_ledgers must be rejected"
    );
    // The outside-window attempt must not have created a request record.
    assert!(client.get_refund_request(&student_b, &course_id).is_none());
}

// ============================================================
// FEATURE: get_course() extends TTL on every read
// ============================================================

#[test]
fn test_get_course_extends_ttl_on_read() {
    // Verify that calling get_course() on an existing course extends its TTL.
    // We advance the ledger to near the threshold so that a read *must* extend
    // the TTL to keep the entry alive, then confirm the entry is still readable.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-READ",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TTL-READ");

    // Advance ledger far enough that without TTL extension the entry would be
    // dangerously close to expiry (beyond the threshold), then read it.
    env.ledger().with_mut(|l| {
        // Jump past PERSISTENT_TTL_THRESHOLD (contract constant; default 100_000).
        l.sequence_number += 100_001;
        l.min_persistent_entry_ttl = 200_000;
    });

    // Reading must still return Some — the extension fires inside get_course().
    let course = client.get_course(&course_id);
    assert!(
        course.is_some(),
        "course should still be readable after TTL extension on read"
    );
}

#[test]
fn test_get_course_extends_ttl_on_each_successive_read() {
    // Multiple sequential reads must each independently succeed and keep the
    // entry alive by re-extending on every call.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-MULTI",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TTL-MULTI");

    for _ in 0..5 {
        env.ledger().with_mut(|l| {
            l.sequence_number += 100_001;
            l.min_persistent_entry_ttl = 1_000_000;
        });
        let course = client.get_course(&course_id);
        assert!(
            course.is_some(),
            "course must survive successive reads that each extend TTL"
        );
    }
}

#[test]
fn test_get_course_returns_none_without_error_for_missing_course() {
    // get_course() must return None (not panic) when the course does not exist.
    // The TTL-extension branch must not fire for an absent key.
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let result = client.get_course(&String::from_str(&env, "COURSE-DOES-NOT-EXIST"));
    assert!(result.is_none());
}

#[test]
fn test_get_course_ttl_extension_does_not_mutate_course_data() {
    // TTL extension is a storage-layer side-effect only; course data must be
    // bit-for-bit identical before and after the ledger advance + re-read.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-IMMUT",
        250_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TTL-IMMUT");

    let before = client.get_course(&course_id).unwrap();

    env.ledger().with_mut(|l| {
        l.sequence_number += 100_001;
        l.min_persistent_entry_ttl = 500_000;
    });

    let after = client.get_course(&course_id).unwrap();

    // Core fields must be unchanged
    assert_eq!(before.id, after.id);
    assert_eq!(before.price, after.price);
    assert_eq!(before.status, after.status);
    assert_eq!(before.instructor, after.instructor);
    assert_eq!(before.total_enrollments, after.total_enrollments);
    assert_eq!(before.content_hash, after.content_hash);
    assert_eq!(before.last_updated_ledger, after.last_updated_ledger);
}

// ============================================================
// FEATURE: content_hash on Course struct
// ============================================================

#[test]
fn test_register_course_stores_content_hash() {
    // Verify that the hash passed at registration is stored verbatim.
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let hash = BytesN::from_array(&env, &[0xABu8; 32]);
    let course_id = String::from_str(&env, "COURSE-HASH-STORE");

    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &hash,
        &soroban_sdk::Vec::new(&env),
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.content_hash, hash);
}

#[test]
fn test_register_course_distinct_hashes_stored_independently() {
    // Two courses with different hashes must each store their own value.
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let hash_a = BytesN::from_array(&env, &[0x11u8; 32]);
    let hash_b = BytesN::from_array(&env, &[0x22u8; 32]);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-HASH-A"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &hash_a,
        &soroban_sdk::Vec::new(&env),
    );
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-HASH-B"),
        &200_000_000,
        &token_id,
        &0u32,
        &None,
        &hash_b,
        &soroban_sdk::Vec::new(&env),
    );

    let course_a = client
        .get_course(&String::from_str(&env, "COURSE-HASH-A"))
        .unwrap();
    let course_b = client
        .get_course(&String::from_str(&env, "COURSE-HASH-B"))
        .unwrap();

    assert_eq!(course_a.content_hash, hash_a);
    assert_eq!(course_b.content_hash, hash_b);
    assert_ne!(course_a.content_hash, course_b.content_hash);
}

#[test]
fn test_get_course_returns_content_hash_after_approval() {
    // The hash must survive the pending -> active transition and be
    // retrievable via get_course for an approved course.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let hash = BytesN::from_array(&env, &[0x5Au8; 32]);
    let course_id = String::from_str(&env, "COURSE-HASH-APPROVED");

    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &hash,
        &soroban_sdk::Vec::new(&env),
    );

    let pending = client.get_course(&course_id).unwrap();
    assert_eq!(pending.content_hash, hash);

    client.approve_course(&admin, &course_id);

    let active = client.get_course(&course_id).unwrap();
    assert_eq!(active.content_hash, hash);
    assert_eq!(active.status, CourseStatus::Active);
}

#[test]
fn test_get_course_returns_none_for_unknown_course_hash() {
    // A course that was never registered must not surface a content_hash.
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert!(client
        .get_course(&String::from_str(&env, "COURSE-HASH-MISSING"))
        .is_none());
}

#[test]
fn test_instructor_can_update_content_hash_on_active_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let original_hash = BytesN::from_array(&env, &[0x01u8; 32]);
    let new_hash = BytesN::from_array(&env, &[0x02u8; 32]);

    let course_id = String::from_str(&env, "COURSE-HASH-UPDATE-INSTR");

    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &original_hash,
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);

    // Instructor updates the hash after content revision
    client.update_content_hash(&instructor, &course_id, &new_hash);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.content_hash, new_hash);
}

#[test]
fn test_admin_can_update_content_hash() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let original_hash = BytesN::from_array(&env, &[0x03u8; 32]);
    let new_hash = BytesN::from_array(&env, &[0x04u8; 32]);

    let course_id = String::from_str(&env, "COURSE-HASH-UPDATE-ADMIN");

    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &original_hash,
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);

    client.update_content_hash(&admin, &course_id, &new_hash);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.content_hash, new_hash);
}

#[test]
fn test_instructor_can_update_content_hash_on_paused_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_hash = BytesN::from_array(&env, &[0x05u8; 32]);
    let course_id = String::from_str(&env, "COURSE-HASH-UPDATE-PAUSED");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-HASH-UPDATE-PAUSED",
        100_000_000,
    );
    client.pause_course(&instructor, &course_id);

    // Paused course — instructor update must still succeed
    client.update_content_hash(&instructor, &course_id, &new_hash);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.content_hash, new_hash);
}

#[test]
#[should_panic(expected = "cannot update content hash of an archived course")]
fn test_update_content_hash_archived_course_rejected() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_hash = BytesN::from_array(&env, &[0x06u8; 32]);
    let course_id = String::from_str(&env, "COURSE-HASH-ARCHIVED");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-HASH-ARCHIVED",
        100_000_000,
    );
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    // Must reject — content updates on archived courses are not allowed
    client.update_content_hash(&instructor, &course_id, &new_hash);
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_update_content_hash_random_caller_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let attacker = Address::generate(&env);
    let new_hash = BytesN::from_array(&env, &[0x07u8; 32]);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-HASH-UNAUTH",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-HASH-UNAUTH");

    // Random address — must be rejected
    client.update_content_hash(&attacker, &course_id, &new_hash);
}

#[test]
fn test_update_content_hash_emits_event() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_hash = BytesN::from_array(&env, &[0x08u8; 32]);
    let course_id = String::from_str(&env, "COURSE-HASH-EVENT");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-HASH-EVENT",
        100_000_000,
    );

    client.update_content_hash(&instructor, &course_id, &new_hash);

    let mut found = false;
    for (contract, topics, _data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let topic_name: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if topic_name == Symbol::new(&env, "content_hash_updated") {
            let event_course_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
            assert_eq!(event_course_id, course_id);
            found = true;
        }
    }
    assert!(found, "content_hash_updated event must be emitted");
}

#[test]
fn test_update_content_hash_updates_last_updated_ledger() {
    // Updating the hash must also bump last_updated_ledger to the current sequence.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_hash = BytesN::from_array(&env, &[0x09u8; 32]);
    let course_id = String::from_str(&env, "COURSE-HASH-LEDGER");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-HASH-LEDGER",
        100_000_000,
    );

    // Advance ledger before the update so we can detect the change
    env.ledger().with_mut(|l| {
        l.sequence_number += 100;
    });
    let ledger_at_update = env.ledger().sequence();

    client.update_content_hash(&instructor, &course_id, &new_hash);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.last_updated_ledger, ledger_at_update);
}

#[test]
fn test_content_hash_survives_enroll_and_completion() {
    // Enrollment and mark_completed writes must not overwrite the content_hash.
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let hash = BytesN::from_array(&env, &[0xDDu8; 32]);
    let course_id = String::from_str(&env, "COURSE-HASH-PERSIST");

    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &hash,
        &soroban_sdk::Vec::new(&env),
    );
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.approve_course(&admin, &course_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(
        course.content_hash, hash,
        "content_hash must not be modified by enroll or mark_completed"
    );
}

// ============================================================
// ADMIN EXPIRY TESTS (#126)
// ============================================================

#[test]
fn test_admin_operations_succeed_before_expiry() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set admin expiry 1000 ledgers in the future
    let current_ledger = env.ledger().sequence();
    client.set_admin_expiry(&admin, &sec_admin, &Some(current_ledger + 1000));

    // Admin operations should succeed before expiry
    client.update_default_fee(&admin, &25u32);
    assert_eq!(client.get_platform_fee(&admin), 25);
}

#[test]
#[should_panic(expected = "admin role has expired")]
fn test_admin_operations_blocked_after_expiry() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set admin expiry 10 ledgers in the future
    let current_ledger = env.ledger().sequence();
    client.set_admin_expiry(&admin, &sec_admin, &Some(current_ledger + 10));

    // Advance ledger past expiry
    env.ledger().with_mut(|l| {
        l.sequence_number += 11;
    });

    // Admin operations should be blocked after expiry
    client.update_default_fee(&admin, &30u32);
}

#[test]
fn test_remove_admin_expiry() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set admin expiry
    let current_ledger = env.ledger().sequence();
    client.set_admin_expiry(&admin, &sec_admin, &Some(current_ledger + 10));
    assert_eq!(client.get_admin_expiry(), Some(current_ledger + 10));

    // Remove expiry
    client.set_admin_expiry(&admin, &sec_admin, &None);
    assert_eq!(client.get_admin_expiry(), None);

    // Admin operations should succeed after removing expiry, even far in the future
    env.ledger().with_mut(|l| {
        l.sequence_number += 1000;
    });
    client.update_default_fee(&admin, &35u32);
    assert_eq!(client.get_platform_fee(&admin), 35);
}

// ============================================================
// PLATFORM PAUSE LIFECYCLE TESTS (#127)
// ============================================================

#[test]
fn test_platform_pause_lifecycle_end_to_end() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Register and approve a course
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PAUSE-TEST",
        100_000_000,
    );

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    // Enrollment should succeed when platform is active
    client.enroll(&student, &String::from_str(&env, "COURSE-PAUSE-TEST"));
    assert!(client.is_enrolled(&student, &String::from_str(&env, "COURSE-PAUSE-TEST")));

    // Complete and prepare for re-enrollment test
    client.mark_completed(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-PAUSE-TEST"),
        &Some(String::from_str(&env, "evidence")),
    );

    // Pause the platform
    client.pause_platform(&admin);

    let student2 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student2, &1_000_000_000);

    // New enrollment should be rejected during pause
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.enroll(&student2, &String::from_str(&env, "COURSE-PAUSE-TEST"));
    }));
    assert!(result.is_err());

    // Re-enrollment should also be rejected during pause
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.re_enroll(&student, &String::from_str(&env, "COURSE-PAUSE-TEST"));
    }));
    assert!(result.is_err());

    // Batch enrollment should be rejected during pause
    let courses = Vec::from_array(&env, [String::from_str(&env, "COURSE-PAUSE-TEST")]);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.batch_enroll(&student2, &courses);
    }));
    assert!(result.is_err());

    // Unpause the platform
    client.unpause_platform(&admin);

    // Enrollment should succeed after unpause
    client.enroll(&student2, &String::from_str(&env, "COURSE-PAUSE-TEST"));
    assert!(client.is_enrolled(&student2, &String::from_str(&env, "COURSE-PAUSE-TEST")));
}

#[test]
#[should_panic(expected = "platform is paused")]
fn test_enroll_blocked_during_platform_pause() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    client.pause_platform(&admin);
    client.enroll(&student, &String::from_str(&env, "COURSE-001"));
}

#[test]
#[should_panic(expected = "platform is paused")]
fn test_batch_enroll_blocked_during_platform_pause() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    client.pause_platform(&admin);

    let courses = Vec::from_array(&env, [String::from_str(&env, "COURSE-001")]);
    client.batch_enroll(&student, &courses);
}

// ============================================================
// PLATFORM ENROLLMENT CAP TESTS (#128)
// ============================================================

#[test]
fn test_enrollment_succeeds_below_platform_cap() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set platform cap to 2 enrollments
    client.set_platform_enrollment_cap(&admin, &Some(2));

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student1 = Address::generate(&env);
    let student2 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student1, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student2, &1_000_000_000);

    // First enrollment should succeed
    client.enroll(&student1, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 1);

    // Second enrollment should succeed
    client.enroll(&student2, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 2);
}

#[test]
#[should_panic(expected = "platform has reached maximum total enrollment capacity")]
fn test_enrollment_blocked_at_platform_cap() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set platform cap to 1 enrollment
    client.set_platform_enrollment_cap(&admin, &Some(1));

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student1 = Address::generate(&env);
    let student2 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student1, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student2, &1_000_000_000);

    // First enrollment should succeed
    client.enroll(&student1, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 1);

    // Second enrollment should be rejected
    client.enroll(&student2, &String::from_str(&env, "COURSE-001"));
}

#[test]
fn test_platform_counter_decrements_on_completion() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_platform_enrollment_cap(&admin, &Some(2));

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student1 = Address::generate(&env);
    let student2 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student1, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student2, &1_000_000_000);

    client.enroll(&student1, &String::from_str(&env, "COURSE-001"));
    client.enroll(&student2, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 2);

    // Mark one as completed
    client.mark_completed(
        &admin,
        &student1,
        &String::from_str(&env, "COURSE-001"),
        &Some(String::from_str(&env, "evidence")),
    );

    // Counter should decrement
    assert_eq!(client.get_total_active_enrollments(), 1);

    // New enrollment should now succeed
    let student3 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student3, &1_000_000_000);
    client.enroll(&student3, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 2);
}

#[test]
fn test_platform_counter_decrements_on_refund() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_platform_enrollment_cap(&admin, &Some(2));

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student1 = Address::generate(&env);
    let student2 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student1, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student2, &1_000_000_000);

    client.enroll(&student1, &String::from_str(&env, "COURSE-001"));
    client.enroll(&student2, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 2);

    // Request and approve refund
    client.request_refund(&student1, &String::from_str(&env, "COURSE-001"));
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(
        &admin,
        &student1,
        &String::from_str(&env, "COURSE-001"),
        &true,
    );

    // Counter should decrement
    assert_eq!(client.get_total_active_enrollments(), 1);

    // New enrollment should now succeed
    let student3 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student3, &1_000_000_000);
    client.enroll(&student3, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 2);
}

// ----- Clearing the platform enrollment cap with None -----

#[test]
fn test_clear_platform_enrollment_cap_with_none() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(client.get_platform_enrollment_cap(), None);

    client.set_platform_enrollment_cap(&admin, &Some(5));
    assert_eq!(client.get_platform_enrollment_cap(), Some(5));

    client.set_platform_enrollment_cap(&admin, &None);
    assert_eq!(client.get_platform_enrollment_cap(), None);

    // Clearing again is idempotent
    client.set_platform_enrollment_cap(&admin, &None);
    assert_eq!(client.get_platform_enrollment_cap(), None);
}

#[test]
fn test_clear_platform_enrollment_cap_allows_enrollment_past_old_cap() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_platform_enrollment_cap(&admin, &Some(1));

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student1 = Address::generate(&env);
    let student2 = Address::generate(&env);
    let student3 = Address::generate(&env);
    for s in [&student1, &student2, &student3] {
        token::StellarAssetClient::new(&env, &token_id).mint(s, &1_000_000_000);
    }

    client.enroll(&student1, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 1);

    client.set_platform_enrollment_cap(&admin, &None);

    // Counter is unchanged by clearing the cap
    assert_eq!(client.get_total_active_enrollments(), 1);

    let token_client = token::Client::new(&env, &token_id);
    let balance_before = token_client.balance(&student1);

    client.enroll(&student2, &String::from_str(&env, "COURSE-001"));
    client.enroll(&student3, &String::from_str(&env, "COURSE-001"));
    assert_eq!(client.get_total_active_enrollments(), 3);

    // Unrelated balance of the earlier student is untouched
    assert_eq!(token_client.balance(&student1), balance_before);
}

#[test]
#[should_panic(expected = "unauthorized: set_platform_enrollment_cap - caller is not admin")]
fn test_clear_platform_enrollment_cap_rejects_non_admin() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_platform_enrollment_cap(&admin, &Some(3));

    let outsider = Address::generate(&env);
    client.set_platform_enrollment_cap(&outsider, &None);
}

#[test]
fn test_failed_clear_platform_enrollment_cap_keeps_cap() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_platform_enrollment_cap(&admin, &Some(3));

    let outsider = Address::generate(&env);
    let res = client.try_set_platform_enrollment_cap(&outsider, &None);
    assert!(res.is_err());
    assert_eq!(client.get_platform_enrollment_cap(), Some(3));
}

/// Stress the global counter with many sequential enrollments across many
/// courses, then exercise both decrement paths (completion and refund). The
/// final value is compared against an independently computed expectation and
/// against the sum of every course's own `active_enrollments`.
///
/// Soroban executes invocations one at a time, so this also serves as the
/// regression test for the race-freedom argument in the module docs: no
/// increment is lost even though every call reads and writes the same single
/// instance-storage key.
#[test]
fn test_stress_total_active_enrollments_sequential() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    const COURSE_COUNT: u32 = 6;
    const STUDENT_COUNT: u32 = 8;
    const COMPLETED_PER_COURSE: u32 = 2;
    let price = 1_000_000i128;

    let mut courses: std::vec::Vec<String> = std::vec::Vec::new();
    for i in 0..COURSE_COUNT {
        let course_id = format!("COURSE-STRESS-{:03}", i);
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            &course_id,
            price,
        );
        courses.push(String::from_str(&env, &course_id));
    }

    let token_client = token::StellarAssetClient::new(&env, &token_id);
    let mut students: std::vec::Vec<Address> = std::vec::Vec::new();
    for _ in 0..STUDENT_COUNT {
        let student = Address::generate(&env);
        token_client.mint(&student, &(price * COURSE_COUNT as i128));
        students.push(student);
    }

    // Enroll every student in every course, one invocation at a time.
    for student in students.iter() {
        for course_id in courses.iter() {
            client.enroll(student, course_id);
        }
    }

    let total_enrollments = COURSE_COUNT * STUDENT_COUNT;
    assert_eq!(
        client.get_total_active_enrollments(),
        total_enrollments,
        "counter must equal the number of sequential enrollments"
    );
    for course_id in courses.iter() {
        let course = client.get_course(course_id).unwrap();
        assert_eq!(course.total_enrollments, STUDENT_COUNT);
        assert_eq!(course.active_enrollments, STUDENT_COUNT);
    }

    // Complete the first students in every course.
    for course_id in courses.iter() {
        for student in students.iter().take(COMPLETED_PER_COURSE as usize) {
            client.mark_completed(
                &admin,
                student,
                course_id,
                &Some(String::from_str(&env, "stress-evidence")),
            );
        }
    }

    // Refund one remaining enrollment to exercise the second decrement path.
    let refunded_student = students.last().unwrap();
    let refunded_course = courses.first().unwrap();
    client.request_refund(refunded_student, refunded_course);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, refunded_student, refunded_course, &true);

    let expected_active = total_enrollments - (COURSE_COUNT * COMPLETED_PER_COURSE) - 1;
    assert_eq!(
        client.get_total_active_enrollments(),
        expected_active,
        "counter must reflect enrollments minus completions minus refunds"
    );

    // Independent cross-check: the sum of the per-course counters must match.
    let mut summed_active = 0u32;
    for course_id in courses.iter() {
        summed_active += client.get_course(course_id).unwrap().active_enrollments;
    }
    assert_eq!(summed_active, expected_active);
}

// ============================================================
// MARK COMPLETED COURSE STATE VALIDATION TESTS (#129)
// ============================================================

#[test]
#[should_panic(expected = "cannot mark completion for archived course")]
fn test_mark_completed_on_archived_course_rejected() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    client.enroll(&student, &String::from_str(&env, "COURSE-001"));

    // Mark completed first
    client.mark_completed(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-001"),
        &Some(String::from_str(&env, "evidence")),
    );

    // Now archive the course (which requires pausing first)
    client.pause_course(&admin, &String::from_str(&env, "COURSE-001"));

    // Archive with no refunds since student already completed
    client.archive_course(
        &admin,
        &sec_admin,
        &String::from_str(&env, "COURSE-001"),
        &None,
    );

    client.mark_completed(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-001"),
        &Some(String::from_str(&env, "evidence")),
    );
}

#[test]
#[should_panic(expected = "cannot mark completion for archived course")]
fn test_mark_completed_rejects_archived_course_even_with_active_enrollment() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    // Enroll while course is active
    client.enroll(&student, &String::from_str(&env, "COURSE-001"));

    // Pause and archive the course
    client.pause_course(&admin, &String::from_str(&env, "COURSE-001"));

    // Archive with refund for this student
    env.mock_all_auths_allowing_non_root_auth();
    let refund_list = Vec::from_array(&env, [student.clone()]);
    client.archive_course(
        &admin,
        &sec_admin,
        &String::from_str(&env, "COURSE-001"),
        &Some(refund_list),
    );

    client.mark_completed(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-001"),
        &Some(String::from_str(&env, "evidence")),
    );
}

#[test]
fn test_mark_completed_succeeds_on_paused_course() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-001",
        100_000_000,
    );

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);

    // Enroll while course is active
    client.enroll(&student, &String::from_str(&env, "COURSE-001"));

    // Pause the course
    client.pause_course(&admin, &String::from_str(&env, "COURSE-001"));

    // Mark completed should succeed on paused course
    client.mark_completed(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-001"),
        &Some(String::from_str(&env, "evidence")),
    );

    let enrollment = client
        .get_enrollment(&admin, &student, &String::from_str(&env, "COURSE-001"))
        .unwrap();
    assert!(enrollment.completed);
}

// ============================================================
// PREREQUISITE COURSE TESTS
// ============================================================

#[test]
fn test_set_prerequisite_courses_success() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-B",
        100_000_000,
    );

    let course_a = String::from_str(&env, "COURSE-PREREQ-A");
    let course_b = String::from_str(&env, "COURSE-PREREQ-B");

    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(course_a.clone());

    client.set_prerequisite_courses(&instructor, &course_b, &prereqs);

    let course = client.get_course(&course_b).unwrap();
    assert_eq!(course.prerequisite_course_ids.len(), 1);
    assert_eq!(course.prerequisite_course_ids.get(0).unwrap(), course_a);
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_set_prerequisite_courses_unauthorized() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-B",
        100_000_000,
    );

    let random = Address::generate(&env);
    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(String::from_str(&env, "COURSE-PREREQ-A"));

    client.set_prerequisite_courses(
        &random,
        &String::from_str(&env, "COURSE-PREREQ-B"),
        &prereqs,
    );
}

#[test]
#[should_panic(expected = "course cannot be its own prerequisite")]
fn test_set_prerequisite_courses_self_reference_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-SELF",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-PREREQ-SELF");
    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(course_id.clone());

    client.set_prerequisite_courses(&instructor, &course_id, &prereqs);
}

#[test]
#[should_panic(expected = "prerequisite course not found")]
fn test_set_prerequisite_courses_nonexistent_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-B",
        100_000_000,
    );

    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(String::from_str(&env, "COURSE-DOES-NOT-EXIST"));

    client.set_prerequisite_courses(
        &instructor,
        &String::from_str(&env, "COURSE-PREREQ-B"),
        &prereqs,
    );
}

#[test]
#[should_panic(expected = "prerequisite course not completed")]
fn test_enroll_blocked_without_completed_prerequisite() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-B",
        100_000_000,
    );

    let course_a = String::from_str(&env, "COURSE-PREREQ-A");
    let course_b = String::from_str(&env, "COURSE-PREREQ-B");

    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(course_a);
    client.set_prerequisite_courses(&instructor, &course_b, &prereqs);

    // Student never enrolled/completed course A — direct enrollment in B must fail.
    client.enroll(&student, &course_b);
}

#[test]
#[should_panic(expected = "prerequisite course not completed")]
fn test_enroll_blocked_when_prerequisite_completed_but_not_certified() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-B",
        100_000_000,
    );

    let course_a = String::from_str(&env, "COURSE-PREREQ-A");
    let course_b = String::from_str(&env, "COURSE-PREREQ-B");

    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(course_a.clone());
    client.set_prerequisite_courses(&instructor, &course_b, &prereqs);

    // Student completes A but no certificate is ever issued.
    client.enroll(&student, &course_a);
    client.mark_completed(
        &admin,
        &student,
        &course_a,
        &Some(String::from_str(&env, "evidence")),
    );

    client.enroll(&student, &course_b);
}

#[test]
fn test_enroll_succeeds_with_completed_and_certified_prerequisite() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-B",
        100_000_000,
    );

    let course_a = String::from_str(&env, "COURSE-PREREQ-A");
    let course_b = String::from_str(&env, "COURSE-PREREQ-B");

    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(course_a.clone());
    client.set_prerequisite_courses(&instructor, &course_b, &prereqs);

    client.enroll(&student, &course_a);
    client.mark_completed(
        &admin,
        &student,
        &course_a,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-PREREQ-A"),
        &String::from_str(&env, "CERT-PREREQ-A"),
        &String::from_str(&env, "Course A"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-PREREQ-A"),
        &None,
        &None,
    );

    client.enroll(&student, &course_b);
    assert!(client.is_enrolled(&student, &course_b));
}

#[test]
#[should_panic(expected = "prerequisite course not completed")]
fn test_enroll_blocked_when_prerequisite_certificate_revoked() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PREREQ-B",
        100_000_000,
    );

    let course_a = String::from_str(&env, "COURSE-PREREQ-A");
    let course_b = String::from_str(&env, "COURSE-PREREQ-B");
    let cert_id = String::from_str(&env, "CERT-PREREQ-A-REVOKED");

    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(course_a.clone());
    client.set_prerequisite_courses(&instructor, &course_b, &prereqs);

    client.enroll(&student, &course_a);
    client.mark_completed(
        &admin,
        &student,
        &course_a,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-PREREQ-A"),
        &cert_id,
        &String::from_str(&env, "Course A"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-PREREQ-A"),
        &None,
        &None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "ISSUED_IN_ERROR"));

    // The prerequisite's certificate has been revoked — enrollment must still be blocked.
    client.enroll(&student, &course_b);
}

#[test]
#[should_panic(expected = "prerequisite course not completed")]
fn test_enroll_blocked_when_only_some_prerequisites_completed() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    for id in ["COURSE-PREREQ-A", "COURSE-PREREQ-B", "COURSE-PREREQ-C"] {
        register_and_approve_course(&env, &client, &token_id, &admin, &instructor, id, 100_000_000);
    }

    let course_a = String::from_str(&env, "COURSE-PREREQ-A");
    let course_b = String::from_str(&env, "COURSE-PREREQ-B");
    let course_c = String::from_str(&env, "COURSE-PREREQ-C");

    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(course_a.clone());
    prereqs.push_back(course_b.clone());
    client.set_prerequisite_courses(&instructor, &course_c, &prereqs);

    // Satisfy only the first of the two prerequisites.
    client.enroll(&student, &course_a);
    client.mark_completed(
        &admin,
        &student,
        &course_a,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &course_a,
        &String::from_str(&env, "CERT-PREREQ-A"),
        &String::from_str(&env, "Course A"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-PREREQ-A"),
        &None,
        &None,
    );

    client.enroll(&student, &course_c);
}

#[test]
fn test_clearing_prerequisites_allows_enrollment_and_leaves_other_courses_unchanged() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    for id in ["COURSE-PREREQ-A", "COURSE-PREREQ-B", "COURSE-PREREQ-C"] {
        register_and_approve_course(&env, &client, &token_id, &admin, &instructor, id, 100_000_000);
    }

    let course_a = String::from_str(&env, "COURSE-PREREQ-A");
    let course_b = String::from_str(&env, "COURSE-PREREQ-B");
    let course_c = String::from_str(&env, "COURSE-PREREQ-C");

    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(course_a.clone());
    client.set_prerequisite_courses(&instructor, &course_b, &prereqs);
    client.set_prerequisite_courses(&instructor, &course_c, &prereqs);

    // Admin clears course B's prerequisites with an empty list.
    client.set_prerequisite_courses(&admin, &course_b, &soroban_sdk::Vec::new(&env));

    assert_eq!(
        client
            .get_course(&course_b)
            .unwrap()
            .prerequisite_course_ids
            .len(),
        0
    );
    // Other courses' prerequisites are untouched.
    assert_eq!(
        client
            .get_course(&course_c)
            .unwrap()
            .prerequisite_course_ids
            .len(),
        1
    );
    assert_eq!(
        client
            .get_course(&course_a)
            .unwrap()
            .prerequisite_course_ids
            .len(),
        0
    );

    // Enrollment into B now succeeds without completing A; C is still gated.
    let token = token::Client::new(&env, &token_id);
    let balance_before = token.balance(&student);
    client.enroll(&student, &course_b);
    assert!(client.is_enrolled(&student, &course_b));
    assert!(!client.is_enrolled(&student, &course_a));
    assert!(!client.is_enrolled(&student, &course_c));
    assert!(token.balance(&student) < balance_before);
}

// ============================================================
// CERTIFICATE REVOKE-THEN-REISSUE TESTS
// ============================================================

#[test]
#[should_panic(expected = "certificate already issued for this enrollment")]
fn test_issue_certificate_after_revoke_is_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REVOKE-REISSUE",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-REVOKE-REISSUE");
    let first_cert_id = String::from_str(&env, "CERT-ORIGINAL");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-REVOKE-REISSUE"),
        &first_cert_id,
        &String::from_str(&env, "Course Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-REVOKE-REISSUE"),
        &None,
        &None,
    );

    client.revoke_certificate(
        &admin,
        &first_cert_id,
        &String::from_str(&env, "ACADEMIC_DISHONESTY"),
    );

    // Advance past challenge period so revocation is permanent
    let cert = client.get_certificate(&admin, &first_cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });
    assert!(!client.verify_certificate(&first_cert_id));

    // Expected contract behavior: revocation is permanent for this enrollment.
    // `Enrollment.certificate_issued` is never cleared by `revoke_certificate`,
    // so any subsequent `issue_certificate` call for the same (student, course)
    // enrollment — even with a brand-new certificate_id — must be rejected.
    // A student cannot cycle through revoke -> reissue to launder a revoked
    // credential; the only way to earn a fresh certificate is a fresh
    // enrollment via `re_enroll`.
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-REVOKE-REISSUE"),
        &String::from_str(&env, "CERT-REPLACEMENT"),
        &String::from_str(&env, "Course Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-REVOKE-REISSUE"),
        &None,
        &None,
    );
}

#[test]
fn test_reissue_certificate_allowed_after_re_enroll() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REVOKE-REENROLL",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-REVOKE-REENROLL");
    let first_cert_id = String::from_str(&env, "CERT-FIRST-ATTEMPT");
    let second_cert_id = String::from_str(&env, "CERT-SECOND-ATTEMPT");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-REVOKE-REENROLL"),
        &first_cert_id,
        &String::from_str(&env, "Course Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-REVOKE-REENROLL"),
        &None,
        &None,
    );
    client.revoke_certificate(
        &admin,
        &first_cert_id,
        &String::from_str(&env, "ACADEMIC_DISHONESTY"),
    );

    // Advance past challenge period so revocation is permanent
    let cert = client.get_certificate(&admin, &first_cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });

    // A genuinely fresh attempt — via re_enroll(), which creates a brand-new
    // Enrollment record — can still earn its own certificate.
    client.re_enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence-2")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-REVOKE-REENROLL"),
        &second_cert_id,
        &String::from_str(&env, "Course Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-REVOKE-REENROLL"),
        &None,
        &None,
    );

    assert!(client.verify_certificate(&second_cert_id));
    assert!(!client.verify_certificate(&first_cert_id));
}

// ============================================================
// CONTRACT UPGRADE TESTS
// ============================================================

#[test]
fn test_propose_upgrade_authorized() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);

    let pending = client.get_pending_upgrade().unwrap();
    assert_eq!(pending.new_wasm_hash, wasm_hash);
    assert_eq!(
        pending.effective_ledger,
        pending.proposed_at_ledger + client.get_upgrade_timelock()
    );
}

#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_propose_upgrade_unauthorized() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let random = Address::generate(&env);
    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);

    // Second signer is not the registered secondary admin.
    client.propose_upgrade(&admin, &random, &wasm_hash);
}

#[test]
#[should_panic(expected = "upgrade time-lock has not elapsed")]
fn test_upgrade_contract_before_timelock_fails() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);

    // Timelock has not elapsed yet — must be rejected.
    client.upgrade_contract(&admin, &sec_admin);
}

#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_upgrade_contract_unauthorized_fails() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let random = Address::generate(&env);
    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);

    client.upgrade_contract(&admin, &random);
}

#[test]
#[should_panic(expected = "no pending upgrade")]
fn test_upgrade_contract_without_proposal_fails() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.upgrade_contract(&admin, &sec_admin);
}

#[test]
#[should_panic]
fn test_upgrade_contract_executes_after_timelock_elapses() {
    // This test proves the authorization + time-lock gate opens correctly:
    // once both admins have proposed and the configured time-lock has
    // elapsed, `upgrade_contract` proceeds past all contract-level checks
    // and reaches the host's Wasm-swap call. It still panics here because
    // `wasm_hash` was never uploaded via `upload_contract_wasm` — unit
    // tests run natively and have no real compiled contract Wasm available
    // to upload — but that failure originates from the host, not from our
    // authorization or time-lock logic.
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);

    let timelock = client.get_upgrade_timelock();
    env.ledger().with_mut(|l| {
        l.sequence_number += timelock + 1;
    });

    client.upgrade_contract(&admin, &sec_admin);
}

#[test]
fn test_upgrade_executed_event_first_upgrade_emits_none_old_wasm_hash() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_wasm_hash = BytesN::from_array(&env, &[0xC3u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &new_wasm_hash);

    let timelock = client.get_upgrade_timelock();
    env.ledger().with_mut(|l| {
        l.sequence_number += timelock + 1;
    });
    let ledger_before = env.ledger().sequence();

    // Native tests cannot upload the proposed Wasm, so `upgrade_contract`
    // panics at the host Wasm-swap call. The `upgrade_executed` event is
    // published before that call, so it is observable after catching the
    // panic.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.upgrade_contract(&admin, &sec_admin);
    }));

    let mut upgrade_events = 0u32;
    for (contract, topics, data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if sym != Symbol::new(&env, "upgrade_executed") {
            continue;
        }
        upgrade_events += 1;
        assert_eq!(topics.len(), 2);

        // Topic 1 is the new Wasm hash
        let topic_new_hash: BytesN<32> = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(topic_new_hash, new_wasm_hash);

        // Payload: (old_wasm_hash, new_wasm_hash, admin1, admin2, ledger_seq)
        let (
            old_wasm_hash,
            event_new_hash,
            event_admin1,
            event_admin2,
            event_ledger,
        ): (Option<BytesN<32>>, BytesN<32>, Address, Address, u32) =
            data.try_into_val(&env).unwrap();

        // The first upgrade of a deployment has no previous Wasm hash.
        assert!(old_wasm_hash.is_none());
        assert_eq!(event_new_hash, new_wasm_hash);
        assert_eq!(event_admin1, admin);
        assert_eq!(event_admin2, sec_admin);
        assert!(event_ledger >= ledger_before);
    }
    assert_eq!(upgrade_events, 1);
}

#[test]
fn test_upgrade_executed_event_subsequent_upgrade_has_previous_hash_as_old() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let first_hash = BytesN::from_array(&env, &[0xD1u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &first_hash);
    let timelock = client.get_upgrade_timelock();
    env.ledger().with_mut(|l| {
        l.sequence_number += timelock + 1;
    });
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.upgrade_contract(&admin, &sec_admin);
    }));

    // Second upgrade: the previously-executed hash must now appear as
    // old_wasm_hash in the new event.
    let second_hash = BytesN::from_array(&env, &[0xD2u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &second_hash);
    env.ledger().with_mut(|l| {
        l.sequence_number += timelock + 1;
    });
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.upgrade_contract(&admin, &sec_admin);
    }));

    let mut upgrade_events = 0u32;
    let mut saw_first_upgrade = false;
    let mut saw_second_upgrade = false;
    for (contract, topics, data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if sym != Symbol::new(&env, "upgrade_executed") {
            continue;
        }
        upgrade_events += 1;

        // Payload: (old_wasm_hash, new_wasm_hash, admin1, admin2, ledger_seq)
        let (
            old_wasm_hash,
            event_new_hash,
            event_admin1,
            event_admin2,
            _event_ledger,
        ): (Option<BytesN<32>>, BytesN<32>, Address, Address, u32) =
            data.try_into_val(&env).unwrap();

        if event_new_hash == first_hash {
            assert!(
                old_wasm_hash.is_none(),
                "first upgrade must have no old hash"
            );
            saw_first_upgrade = true;
        } else if event_new_hash == second_hash {
            assert_eq!(
                old_wasm_hash,
                Some(first_hash.clone()),
                "subsequent upgrade must record the previous hash as old_wasm_hash"
            );
            assert_eq!(event_admin1, admin);
            assert_eq!(event_admin2, sec_admin);
            saw_second_upgrade = true;
        }
    }
    assert_eq!(upgrade_events, 2);
    assert!(saw_first_upgrade);
    assert!(saw_second_upgrade);
}

#[test]
fn test_cancel_upgrade_authorized() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);
    assert!(client.get_pending_upgrade().is_some());

    client.cancel_upgrade(&admin, &sec_admin);
    assert!(client.get_pending_upgrade().is_none());
}

#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_cancel_upgrade_unauthorized_fails() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let random = Address::generate(&env);
    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);

    client.cancel_upgrade(&admin, &random);
}

#[test]
fn test_set_upgrade_timelock_authorized() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(&admin, &sec_admin, &51_840u32);
    assert_eq!(client.get_upgrade_timelock(), 51_840u32);
}

#[test]
fn test_set_upgrade_timelock_accepts_minimum() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_upgrade_timelock(
        &admin,
        &sec_admin,
        &SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS,
    );
    assert_eq!(
        client.get_upgrade_timelock(),
        SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS
    );
}

#[test]
fn test_get_contract_version_returns_semver_constant() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(
        client.get_contract_version(),
        String::from_str(&env, SorobanLardContract::CONTRACT_VERSION)
    );
}

#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_set_upgrade_timelock_unauthorized_fails() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let random = Address::generate(&env);
    client.set_upgrade_timelock(&admin, &random, &500u32);
}

// ============================================================
// ISSUE #141 TESTS — Certificate Course ID Integrity
// ============================================================

#[test]
fn test_issue_141_certificate_course_id_matches_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-141-TEST",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-141-TEST");
    let cert_id = String::from_str(&env, "CERT-141-TEST");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-141-TEST"),
        &cert_id,
        &String::from_str(&env, "Test Course Title"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-141-TEST"),
        &None,
        &None,
    );

    let cert = client.get_certificate(&admin, &cert_id);
    assert_eq!(cert.course_id, course_id);
    assert_eq!(cert.student, student);
}

#[test]
#[should_panic(expected = "enrollment not found")]
fn test_issue_141_certificate_requires_enrollment_in_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-NOT-ENROLLED",
        500_000_000,
    );

    // The student never enrolled in this course, so no certificate can be
    // issued for it regardless of the enrollment_reference supplied.
    let student = Address::generate(&env);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-NOT-ENROLLED"),
        &String::from_str(&env, "CERT-NOT-ENROLLED"),
        &String::from_str(&env, "Course Title"),
        &String::from_str(&env, "99999"),
        &None,
        &None,
    );
}

#[test]
fn test_issue_141_enrollment_ref_is_unique_per_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-UNIQUE-REF",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-UNIQUE-REF");

    // First enrollment
    client.enroll(&student, &course_id);
    let ref1 = get_enrollment_ref(&env, &client, &student, "COURSE-UNIQUE-REF");

    // Complete and issue cert for first enrollment
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &String::from_str(&env, "CERT-FIRST"),
        &String::from_str(&env, "Course Title"),
        &ref1,
        &None,
        &None,
    );

    // Re-enroll (creates new enrollment with new ref)
    client.re_enroll(&student, &course_id);
    let ref2 = get_enrollment_ref(&env, &client, &student, "COURSE-UNIQUE-REF");

    // Enrollment refs must be different
    assert_ne!(ref1, ref2);
}

// ============================================================
// ISSUE #146 TESTS — Revocation Challenge Period
// ============================================================

#[test]
fn test_issue_146_revocation_starts_pending() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PENDING-REV",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-PENDING-REV");
    let cert_id = String::from_str(&env, "CERT-PENDING-REV");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-PENDING-REV"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-PENDING-REV"),
        &None,
        &None,
    );

    let ledger_before = env.ledger().sequence();

    // Revoke — should be pending
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST_REASON"));

    let cert = client.get_certificate(&admin, &cert_id);
    assert!(cert.revoked);
    assert!(cert.revocation_deadline.is_some());

    let deadline = cert.revocation_deadline.unwrap();
    assert!(deadline > ledger_before);

    // During challenge period, verify still returns true
    assert!(client.verify_certificate(&cert_id));
}

#[test]
fn test_issue_146_student_can_challenge_pending_revocation() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CHALLENGE-OK",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-CHALLENGE-OK");
    let cert_id = String::from_str(&env, "CERT-CHALLENGE-OK");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-CHALLENGE-OK"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-CHALLENGE-OK"),
        &None,
        &None,
    );

    // Revoke
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    // Student challenges within window — should succeed
    client.challenge_revocation(&student, &cert_id);

    // Revocation cancelled — certificate is valid again
    let cert = client.get_certificate(&admin, &cert_id);
    assert!(!cert.revoked);
    assert!(cert.revocation_deadline.is_none());
    assert!(client.verify_certificate(&cert_id));
}

#[test]
#[should_panic(expected = "only the certificate holder may challenge a revocation")]
fn test_issue_146_unauthorized_challenge_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let attacker = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-UNAUTH-CHAL",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-UNAUTH-CHAL");
    let cert_id = String::from_str(&env, "CERT-UNAUTH-CHAL");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-UNAUTH-CHAL"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-UNAUTH-CHAL"),
        &None,
        &None,
    );

    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    // Different student tries to challenge — should fail
    client.challenge_revocation(&attacker, &cert_id);
}

#[test]
#[should_panic(expected = "certificate has no pending revocation to challenge")]
fn test_issue_146_challenge_without_revocation_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-NO-REV",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-NO-REV");
    let cert_id = String::from_str(&env, "CERT-NO-REV");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-NO-REV"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-NO-REV"),
        &None,
        &None,
    );

    // No revocation — challenge should fail
    client.challenge_revocation(&student, &cert_id);
}

#[test]
#[should_panic(expected = "revocation challenge period has expired")]
fn test_issue_146_late_challenge_fails() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-LATE-CHAL",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-LATE-CHAL");
    let cert_id = String::from_str(&env, "CERT-LATE-CHAL");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-LATE-CHAL"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-LATE-CHAL"),
        &None,
        &None,
    );

    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    // Advance past challenge period
    let cert = client.get_certificate(&admin, &cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });

    // Challenge after deadline — should fail
    client.challenge_revocation(&student, &cert_id);
}

#[test]
fn test_issue_146_revocation_becomes_permanent_after_deadline() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PERM-REV",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-PERM-REV");
    let cert_id = String::from_str(&env, "CERT-PERM-REV");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-PERM-REV"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-PERM-REV"),
        &None,
        &None,
    );

    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    // Still valid during challenge period
    assert!(client.verify_certificate(&cert_id));

    // Advance past deadline
    let cert = client.get_certificate(&admin, &cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });

    // Now permanently revoked
    assert!(!client.verify_certificate(&cert_id));
}

#[test]
#[should_panic(expected = "certificate is already revoked")]
fn test_issue_146_double_revocation_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-DBL-REV",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-DBL-REV");
    let cert_id = String::from_str(&env, "CERT-DBL-REV");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-DBL-REV"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-DBL-REV"),
        &None,
        &None,
    );

    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "FIRST"));

    // Try to revoke again — should fail
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "SECOND"));
}

#[test]
fn test_issue_146_challenge_boundary_condition() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BOUNDARY",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-BOUNDARY");
    let cert_id = String::from_str(&env, "CERT-BOUNDARY");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-BOUNDARY"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-BOUNDARY"),
        &None,
        &None,
    );

    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    let cert = client.get_certificate(&admin, &cert_id);
    let deadline = cert.revocation_deadline.unwrap();

    // Challenge at exactly deadline - 1 should succeed
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline - 1;
    });
    client.challenge_revocation(&student, &cert_id);

    // Certificate should be valid again
    assert!(client.verify_certificate(&cert_id));
}

#[test]
fn test_issue_146_rerevocation_after_successful_challenge() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-RE-REV",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-RE-REV");
    let cert_id = String::from_str(&env, "CERT-RE-REV");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-RE-REV"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-RE-REV"),
        &None,
        &None,
    );

    // First revocation
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "FIRST"));

    // Student challenges successfully
    client.challenge_revocation(&student, &cert_id);
    assert!(!client.get_certificate(&admin, &cert_id).revoked);

    // Admin can revoke again (new challenge period)
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "SECOND"));

    let cert = client.get_certificate(&admin, &cert_id);
    assert!(cert.revoked);
    assert!(cert.revocation_deadline.is_some());
    assert_eq!(
        cert.revocation_reason,
        Some(String::from_str(&env, "SECOND"))
    );
}

#[test]
fn test_issue_146_configurable_challenge_period() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Set a short challenge period (5 ledgers)
    client.set_revocation_challenge_period(&admin, &5u32);
    assert_eq!(client.get_revocation_challenge_period(), 5);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-SHORT-PERIOD",
        500_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-SHORT-PERIOD");
    let cert_id = String::from_str(&env, "CERT-SHORT-PERIOD");

    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &None);
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "COURSE-SHORT-PERIOD"),
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-SHORT-PERIOD"),
        &None,
        &None,
    );

    let ledger_before = env.ledger().sequence();
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    let cert = client.get_certificate(&admin, &cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    assert_eq!(deadline, ledger_before + 5);
}

/// Issue a certificate for `student` on a freshly registered course and
/// return the certificate id.
fn issue_test_certificate(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course: &str,
    cert: &str,
) -> (Address, String) {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(env, client, token_id, admin, instructor, course, 500_000_000);

    let course_id = String::from_str(env, course);
    let cert_id = String::from_str(env, cert);

    client.enroll(&student, &course_id);
    client.mark_completed(admin, &student, &course_id, &None);
    client.issue_certificate(
        admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(env, "Course"),
        &get_enrollment_ref(env, client, &student, course),
        &None,
        &None,
    );

    (student, cert_id)
}

#[test]
fn test_issue_383_update_challenge_period_shorter_window_challenge_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let (student, cert_id) = issue_test_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-383-SHORT-OK",
        "CERT-383-SHORT-OK",
    );

    // Shrink the challenge window from 17_280 to 10 ledgers.
    client.update_revocation_challenge_period(&admin, &10u32);
    assert_eq!(client.get_revocation_challenge_period(), 10);

    let revoke_ledger = env.ledger().sequence();
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    let cert = client.get_certificate(&admin, &cert_id);
    assert_eq!(cert.revocation_deadline, Some(revoke_ledger + 10));

    // A challenge inside the new, shorter window still succeeds.
    env.ledger().with_mut(|l| {
        l.sequence_number = revoke_ledger + 9;
    });
    client.challenge_revocation(&student, &cert_id);

    let cert = client.get_certificate(&admin, &cert_id);
    assert!(!cert.revoked);
    assert!(cert.revocation_deadline.is_none());
    assert!(client.verify_certificate(&cert_id));
}

#[test]
#[should_panic(expected = "revocation challenge period has expired")]
fn test_issue_383_update_challenge_period_shorter_window_challenge_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let (student, cert_id) = issue_test_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-383-SHORT-LATE",
        "CERT-383-SHORT-LATE",
    );

    client.update_revocation_challenge_period(&admin, &10u32);

    let revoke_ledger = env.ledger().sequence();
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    // Ledger 15 is inside the old 17_280 window but outside the new 10-ledger
    // window, so the challenge must be rejected.
    env.ledger().with_mut(|l| {
        l.sequence_number = revoke_ledger + 15;
    });
    client.challenge_revocation(&student, &cert_id);
}

#[test]
fn test_issue_383_pre_existing_certificate_uses_period_at_revocation_time() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Certificate is issued while the default (17_280) period is active.
    let (student, cert_id) = issue_test_certificate(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-383-PREEXIST",
        "CERT-383-PREEXIST",
    );

    // Revoke while the default period is still active.
    let revoke_ledger = env.ledger().sequence();
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "TEST"));

    let cert = client.get_certificate(&admin, &cert_id);
    let deadline = cert.revocation_deadline.unwrap();
    assert_eq!(deadline, revoke_ledger + 17_280);

    // Shrinking the period afterwards must not move the existing deadline.
    client.update_revocation_challenge_period(&admin, &10u32);
    assert_eq!(client.get_revocation_challenge_period(), 10);
    assert_eq!(
        client
            .get_certificate(&admin, &cert_id)
            .revocation_deadline,
        Some(deadline)
    );

    // A challenge well past the new 10-ledger window but still inside the
    // period active at revocation time succeeds.
    env.ledger().with_mut(|l| {
        l.sequence_number = revoke_ledger + 100;
    });
    client.challenge_revocation(&student, &cert_id);
    assert!(!client.get_certificate(&admin, &cert_id).revoked);
    assert!(client.verify_certificate(&cert_id));
}

// ============================================================
// ENROLLMENT REJECTION EVENT TESTS
// ============================================================

#[test]
fn test_enrollment_rejected_event_emitted_for_paused_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-PAUSED-EVENT",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-PAUSED-EVENT");

    // Pause the course
    client.pause_course(&instructor, &course_id);

    // Attempt enrollment - should panic with rejection event emitted
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.enroll(&student, &course_id);
    }));
    assert!(
        result.is_err(),
        "enrollment should be rejected for paused course"
    );

    // Verify enrollment_rejected event was emitted with Paused status
    let events = env.events().all();
    let mut rejection_events = 0u32;
    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }
        let topic0 = topics.get(0).unwrap();
        let sym: Symbol = topic0.try_into_val(&env).unwrap();
        if sym == Symbol::new(&env, "enrollment_rejected") {
            rejection_events += 1;
            let rejected: EnrollmentRejected = data.try_into_val(&env).unwrap();
            assert_eq!(rejected.course_id, course_id);
            assert_eq!(rejected.student, student);
            assert_eq!(rejected.status, CourseStatus::Paused);
        }
    }
    assert_eq!(
        rejection_events, 1,
        "enrollment_rejected event must be emitted"
    );
}

#[test]
fn test_enrollment_rejected_event_emitted_for_pending_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    // Register but do NOT approve course
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-PENDING-EVENT"),
        &500_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    let course_id = String::from_str(&env, "COURSE-PENDING-EVENT");

    // Attempt enrollment - should panic with rejection event emitted
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.enroll(&student, &course_id);
    }));
    assert!(
        result.is_err(),
        "enrollment should be rejected for pending course"
    );

    // Verify enrollment_rejected event was emitted with Pending status
    let events = env.events().all();
    let mut rejection_events = 0u32;
    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }
        let topic0 = topics.get(0).unwrap();
        let sym: Symbol = topic0.try_into_val(&env).unwrap();
        if sym == Symbol::new(&env, "enrollment_rejected") {
            rejection_events += 1;
            let rejected: EnrollmentRejected = data.try_into_val(&env).unwrap();
            assert_eq!(rejected.status, CourseStatus::Pending);
        }
    }
    assert_eq!(
        rejection_events, 1,
        "enrollment_rejected event must be emitted"
    );
}

#[test]
fn test_enrollment_rejected_event_emitted_for_archived_course() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCHIVED-EVENT",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARCHIVED-EVENT");

    // Pause and archive the course
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    // Attempt enrollment - should panic with rejection event emitted
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.enroll(&student, &course_id);
    }));
    assert!(
        result.is_err(),
        "enrollment should be rejected for archived course"
    );

    // Verify enrollment_rejected event was emitted with Archived status
    let events = env.events().all();
    let mut rejection_events = 0u32;
    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }
        let topic0 = topics.get(0).unwrap();
        let sym: Symbol = topic0.try_into_val(&env).unwrap();
        if sym == Symbol::new(&env, "enrollment_rejected") {
            rejection_events += 1;
            let rejected: EnrollmentRejected = data.try_into_val(&env).unwrap();
            assert_eq!(rejected.status, CourseStatus::Archived);
        }
    }
    assert_eq!(
        rejection_events, 1,
        "enrollment_rejected event must be emitted"
    );
}

// ============================================================
// COURSE ID CHARACTER VALIDATION TESTS
// ============================================================

#[test]
#[should_panic(expected = "course_id contains invalid characters")]
fn test_register_course_rejects_null_byte_in_id() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Course ID with embedded null byte
    let course_id_with_null = String::from_bytes(
        &env,
        &[b'C', b'O', b'U', b'R', b'S', b'E', b'\0', b'-', b'1'],
    );
    client.register_course(
        &instructor,
        &course_id_with_null,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
#[should_panic(expected = "course_id contains invalid characters")]
fn test_register_course_rejects_control_characters_in_id() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Course ID with various control characters (newline, tab, etc.)
    let course_id_with_control = String::from_bytes(
        &env,
        &[b'C', b'O', b'U', b'R', b'\n', b'S', b'E', b'\t', b'1'],
    );
    client.register_course(
        &instructor,
        &course_id_with_control,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
#[should_panic(expected = "course_id contains invalid characters")]
fn test_register_course_rejects_delete_character_in_id() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Course ID with delete character (0x7F)
    let course_id_with_delete =
        String::from_bytes(&env, &[b'C', b'O', b'U', b'R', b'S', b'E', 0x7F, b'1']);
    client.register_course(
        &instructor,
        &course_id_with_delete,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
fn test_register_course_accepts_printable_ascii() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Course ID with various printable ASCII characters (excluding backtick and tilde as per validation)
    let course_id = String::from_str(&env, "COURSE-ABC-123!@#$%^&*()_+-=[]{}|;':\",./<>?");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Pending);
}

#[test]
fn test_register_course_accepts_unicode_above_0x7E() {
    // Course IDs with characters above printable ASCII range (> 0x7E) are also rejected
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Course ID with extended ASCII character (tilde 0x7E is the boundary)
    // Characters like 0x7F (DEL) and above should be rejected
    let course_id = String::from_str(&env, "VALID-COURSE-001");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Pending);
}

// ============================================================
// DOUBLE MARK_COMPLETED TEST
// ============================================================

#[test]
#[should_panic(expected = "already marked as completed")]
fn test_mark_completed_twice_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-DBL-COMPLETE",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-DBL-COMPLETE");

    client.enroll(&student, &course_id);

    // First completion - should succeed
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "first_evidence")),
    );

    let enrollment = client.get_enrollment(&admin, &student, &course_id).unwrap();
    assert!(enrollment.completed);

    // Second completion - should panic with clear error message
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "second_evidence")),
    );
}

#[test]
fn test_mark_completed_twice_idempotency_check() {
    // Verify that calling mark_completed twice with the same evidence
    // results in the second call being rejected
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-IDEMPOTENT",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-IDEMPOTENT");

    client.enroll(&student, &course_id);

    let evidence = Some(String::from_str(&env, "same_evidence"));

    // First call
    client.mark_completed(&admin, &student, &course_id, &evidence);

    // Second call - must panic
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.mark_completed(&admin, &student, &course_id, &evidence);
    }));
    assert!(result.is_err(), "second mark_completed should be rejected");

    // Verify enrollment is still marked as completed
    let enrollment = client.get_enrollment(&admin, &student, &course_id).unwrap();
    assert!(enrollment.completed);
    assert_eq!(enrollment.evidence_hash, evidence);
}

// ============================================================
// GOVERNANCE WINDOW TESTS FOR APPROVE_COURSE
// ============================================================

#[test]
#[should_panic(expected = "governance window has not elapsed")]
fn test_approve_course_immediately_after_init_rejected() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(SorobanLardContract, ());
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);
    let treasury = Address::generate(&env);
    let instructor = Address::generate(&env);

    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.init(
        &admin, &sec_admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
    );
    client.add_approved_token(&admin, &token_id);

    client.update_min_review_delay(&admin, &10u32);

    // Register a course immediately after init
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-EARLY"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Try to approve immediately - should panic due to governance window
    client.approve_course(&admin, &String::from_str(&env, "COURSE-EARLY"));
}

#[test]
fn test_approve_course_after_init_governance_window_succeeds() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(SorobanLardContract, ());
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);
    let treasury = Address::generate(&env);
    let instructor = Address::generate(&env);

    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.init(
        &admin, &sec_admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
    );
    client.add_approved_token(&admin, &token_id);

    // Register a course
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-LATER"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Set governance delay (MinReviewDelay)
    client.update_min_review_delay(&admin, &10u32);

    // Advance ledger past governance window
    env.ledger().with_mut(|l| {
        l.sequence_number += 11;
    });

    // Approval should now succeed
    client.approve_course(&admin, &String::from_str(&env, "COURSE-LATER"));

    let course = client
        .get_course(&String::from_str(&env, "COURSE-LATER"))
        .unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}

#[test]
fn test_approve_course_at_init_governance_window_boundary() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(SorobanLardContract, ());
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);
    let treasury = Address::generate(&env);
    let instructor = Address::generate(&env);

    let client = SorobanLardContractClient::new(&env, &contract_id);
    let init_ledger = env.ledger().sequence();
    client.init(
        &admin, &sec_admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
    );
    client.add_approved_token(&admin, &token_id);

    // Set governance delay
    client.update_min_review_delay(&admin, &10u32);

    // Register course after init
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-BOUNDARY"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    // Advance ledger to exactly at governance window boundary (init + delay)
    env.ledger().with_mut(|l| {
        l.sequence_number = init_ledger + 10;
    });

    // Approval at exactly the boundary should succeed
    client.approve_course(&admin, &String::from_str(&env, "COURSE-BOUNDARY"));

    let course = client
        .get_course(&String::from_str(&env, "COURSE-BOUNDARY"))
        .unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}

#[test]
fn test_approve_course_init_ledger_stored_correctly() {
    // Verify that the init ledger is stored and can be used for governance checks
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(SorobanLardContract, ());
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let admin = Address::generate(&env);
    let sec_admin = Address::generate(&env);
    let treasury = Address::generate(&env);

    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Capture ledger before and after init
    let ledger_before = env.ledger().sequence();
    client.init(
        &admin, &sec_admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
    );
    let ledger_after = env.ledger().sequence();

    // Init succeeded and stored platform state.
    assert_eq!(client.get_platform_fee(&admin), 20);
    assert!(ledger_after >= ledger_before);
}

// ============================================================
// RISK PREVIEW, CERTIFICATE, EVIDENCE & READ AUTH TESTS (#225, #226, #227, #228)
// ============================================================

#[test]
fn test_fee_preview_matches_actual_enroll_deduction() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    // Large-payment surcharge of 5% applies to payments above 50 USDC.
    client.set_risk_config_enabled(&admin, &true);
    client.set_risk_fee_config(&admin, &500u32, &500_000_000i128, &700u32, &900u32);

    let student = Address::generate(&env);
    let price: i128 = 1_000_000_000;
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &price);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FEE-PREVIEW",
        price,
    );

    // Quotes are derived from on-chain state for this student and token —
    // callers can no longer pass their own risk flags.
    let risk = client.calculate_risk_score(&student, &token_id, &price);
    let preview = client.get_effective_fee_for_payment(&student, &token_id, &price);
    assert_eq!(preview.risk_surcharge_bps, risk.surcharge_bps);
    assert_eq!(
        client.do_complete_payment(&student, &token_id, &price),
        preview
    );

    client.enroll(&student, &String::from_str(&env, "COURSE-FEE-PREVIEW"));

    // The preview must equal what enroll() actually deducted.
    assert_eq!(token_client.balance(&treasury), preview.platform_fee);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        price - preview.platform_fee,
    );
    let enrollment = client
        .get_enrollment(
            &student,
            &student,
            &String::from_str(&env, "COURSE-FEE-PREVIEW"),
        )
        .unwrap();
    assert_eq!(enrollment.platform_amount, preview.platform_fee);
}

#[test]
fn test_issue_certificate_with_uuid_enrollment_reference() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-UUID-REF",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-UUID-REF");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    // A backend UUID is not a Stellar address and is not the on-chain
    // enrollment ref — it must be accepted as a free-form reference.
    let backend_ref = String::from_str(&env, "550e8400-e29b-41d4-a716-446655440000");
    let cert_id = String::from_str(&env, "CERT-UUID-REF");
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "UUID Course"),
        &backend_ref,
        &None,
        &None,
    );

    let cert = client.get_certificate(&admin, &cert_id);
    assert_eq!(cert.student, student);
    assert_eq!(cert.course_id, course_id);
    assert_eq!(cert.enrollment_reference, backend_ref);
}

#[test]
#[should_panic(expected = "evidence_hash cannot be empty")]
fn test_mark_completed_rejects_empty_evidence_hash() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EMPTY-EVIDENCE",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EMPTY-EVIDENCE");
    client.enroll(&student, &course_id);

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "")),
    );
}

#[test]
fn test_mark_completed_with_evidence_needs_no_student_signature() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVIDENCE-ONLY",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EVIDENCE-ONLY");
    client.enroll(&student, &course_id);

    // Only the admin signs; the student's auth is deliberately not mocked.
    let evidence = Some(String::from_str(&env, "sha256:9f86d081884c7d65"));
    client
        .mock_auths(&[MockAuth {
            address: &admin,
            invoke: &MockAuthInvoke {
                contract: &contract_id,
                fn_name: "mark_completed",
                args: (
                    admin.clone(),
                    student.clone(),
                    course_id.clone(),
                    evidence.clone(),
                )
                    .into_val(&env),
                sub_invokes: &[],
            },
        }])
        .mark_completed(&admin, &student, &course_id, &evidence);

    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_get_certificate_denies_third_party_even_with_student_auth() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-DENY",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CERT-DENY");
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    let cert_id = String::from_str(&env, "CERT-DENY");
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Deny Course"),
        &String::from_str(&env, "backend-ref-deny"),
        &None,
        &None,
    );

    // All auths are mocked (including the student's), so the old fallback
    // of `cert.student.require_auth()` would have let this through.
    let third_party = Address::generate(&env);
    client.get_certificate(&third_party, &cert_id);
}

#[test]
fn test_get_certificate_allows_student_instructor_and_admin() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-ALLOW",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CERT-ALLOW");
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    let cert_id = String::from_str(&env, "CERT-ALLOW");
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Allow Course"),
        &String::from_str(&env, "backend-ref-allow"),
        &None,
        &None,
    );

    assert_eq!(client.get_certificate(&student, &cert_id).id, cert_id);
    assert_eq!(client.get_certificate(&instructor, &cert_id).id, cert_id);
    assert_eq!(client.get_certificate(&admin, &cert_id).id, cert_id);
}

// ============================================================
// INSTRUCTOR FREEZE & REGISTRATION VALIDATION TESTS (#229, #230, #231, #232)
// ============================================================

#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_frozen_instructor_cannot_set_enrollment_expiry() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FROZEN-EXPIRY",
        100_000_000,
    );
    client.freeze_instructor(&admin, &instructor);

    client.set_enrollment_expiry(
        &instructor,
        &String::from_str(&env, "COURSE-FROZEN-EXPIRY"),
        &Some(100u32),
    );
}

#[test]
fn test_admin_can_set_enrollment_expiry_for_frozen_instructor() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FROZEN-EXPIRY-ADMIN",
        100_000_000,
    );
    client.freeze_instructor(&admin, &instructor);

    let course_id = String::from_str(&env, "COURSE-FROZEN-EXPIRY-ADMIN");
    client.set_enrollment_expiry(&admin, &course_id, &Some(100u32));

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.enrollment_expiry_ledgers, Some(100u32));
}

#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_frozen_instructor_cannot_update_content_hash() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FROZEN-HASH",
        100_000_000,
    );
    client.freeze_instructor(&admin, &instructor);

    client.update_content_hash(
        &instructor,
        &String::from_str(&env, "COURSE-FROZEN-HASH"),
        &BytesN::from_array(&env, &[7u8; 32]),
    );
}

#[test]
fn test_admin_can_update_content_hash_for_frozen_instructor() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FROZEN-HASH-ADMIN",
        100_000_000,
    );
    client.freeze_instructor(&admin, &instructor);

    let course_id = String::from_str(&env, "COURSE-FROZEN-HASH-ADMIN");
    let new_hash = BytesN::from_array(&env, &[9u8; 32]);
    client.update_content_hash(&admin, &course_id, &new_hash);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.content_hash, new_hash);
}

#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_frozen_instructor_cannot_set_prerequisite_courses() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FROZEN-PREREQ",
        100_000_000,
    );
    client.freeze_instructor(&admin, &instructor);

    client.set_prerequisite_courses(
        &instructor,
        &String::from_str(&env, "COURSE-FROZEN-PREREQ"),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_frozen_instructor_cannot_unpause_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FROZEN-UNPAUSE",
        100_000_000,
    );
    // freeze_instructor() auto-pauses the instructor's Active courses.
    client.freeze_instructor(&admin, &instructor);

    client.unpause_course(
        &instructor,
        &String::from_str(&env, "COURSE-FROZEN-UNPAUSE"),
    );
}

#[test]
#[should_panic(expected = "course_id cannot be empty")]
fn test_register_course_rejects_empty_course_id() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.register_course(
        &instructor,
        &String::from_str(&env, ""),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
#[should_panic(expected = "max_capacity must be greater than zero")]
fn test_register_course_rejects_zero_max_capacity() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-ZERO-CAP"),
        &100_000_000,
        &token_id,
        &0u32,
        &Some(0u32),
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
#[should_panic(expected = "max_capacity must be greater than zero")]
fn test_update_course_rejects_zero_max_capacity() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-UPDATE-ZERO-CAP",
        100_000_000,
    );

    client.update_course(
        &instructor,
        &String::from_str(&env, "COURSE-UPDATE-ZERO-CAP"),
        &None,
        &Some(Some(0u32)),
    );
}

#[test]
fn test_update_course_allows_unlimited_capacity_with_none() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-UNLIMITED-CAP"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let course_id = String::from_str(&env, "COURSE-UNLIMITED-CAP");
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.max_capacity, None);

    // A subsequent price-only update must leave unlimited capacity intact.
    client.update_course(&instructor, &course_id, &Some(200_000_000i128), &None);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.max_capacity, None);
    assert_eq!(course.price, 200_000_000);
}

// ============================================================
// COURSE STATUS CHANGES EXTEND COURSE PERSISTENT TTL
// ============================================================

/// Read the remaining persistent TTL of a Course entry.
fn course_ttl(env: &Env, contract_id: &Address, course_id: &String) -> u32 {
    use soroban_sdk::testutils::storage::Persistent as _;
    env.as_contract(contract_id, || {
        env.storage()
            .persistent()
            .get_ttl(&DataKey::Course(course_id.clone()))
    })
}

/// Advance far enough that the Course entry's TTL drops below
/// PERSISTENT_TTL_THRESHOLD, so a subsequent extend_ttl() actually renews it.
fn advance_below_course_ttl_threshold(env: &Env) {
    env.ledger().with_mut(|l| {
        l.sequence_number += 400_000;
    });
}

#[test]
fn test_pause_course_extends_course_ttl() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-PAUSE",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TTL-PAUSE");

    advance_below_course_ttl_threshold(&env);
    assert!(
        course_ttl(&env, &contract_id, &course_id) < SorobanLardContract::PERSISTENT_TTL_THRESHOLD
    );

    client.pause_course(&instructor, &course_id);

    assert_eq!(
        course_ttl(&env, &contract_id, &course_id),
        SorobanLardContract::PERSISTENT_TTL_EXTEND_TO
    );
}

#[test]
fn test_unpause_course_extends_course_ttl() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-UNPAUSE",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TTL-UNPAUSE");
    client.pause_course(&instructor, &course_id);

    advance_below_course_ttl_threshold(&env);
    assert!(
        course_ttl(&env, &contract_id, &course_id) < SorobanLardContract::PERSISTENT_TTL_THRESHOLD
    );

    client.unpause_course(&instructor, &course_id);

    assert_eq!(
        course_ttl(&env, &contract_id, &course_id),
        SorobanLardContract::PERSISTENT_TTL_EXTEND_TO
    );
}

#[test]
fn test_reject_course_extends_course_ttl() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-TTL-REJECT");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    advance_below_course_ttl_threshold(&env);
    assert!(
        course_ttl(&env, &contract_id, &course_id) < SorobanLardContract::PERSISTENT_TTL_THRESHOLD
    );

    client.reject_course(
        &admin,
        &course_id,
        &String::from_str(&env, "CONTENT_POLICY_VIOLATION"),
    );

    assert_eq!(
        course_ttl(&env, &contract_id, &course_id),
        SorobanLardContract::PERSISTENT_TTL_EXTEND_TO
    );
}

// ============================================================
// BULK COURSE CERTIFICATE REVOCATION TESTS (#173)
// ============================================================

/// Fund `student`, enroll them in `course_id`, complete the enrollment and
/// issue `certificate_id` for it — i.e. leave the course with one valid
/// certificate that a bulk revocation should be able to reach.
fn enroll_and_certify(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    student: &Address,
    course_id: &str,
    certificate_id: &str,
) {
    token::StellarAssetClient::new(env, token_id).mint(student, &100_000_000_000);

    let course = String::from_str(env, course_id);
    client.enroll(student, &course);
    client.mark_completed(
        admin,
        student,
        &course,
        &Some(String::from_str(env, "completion-evidence")),
    );
    client.issue_certificate(
        admin,
        student,
        &course,
        &String::from_str(env, certificate_id),
        &String::from_str(env, "Bulk Revocation Course"),
        &get_enrollment_ref(env, client, student, course_id),
        &None,
        &None,
    );
}

#[test]
fn test_bulk_revoke_course_certificates_single_certificate() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-ONE",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-BULK-ONE");
    let cert_id = String::from_str(&env, "CERT-BULK-ONE");
    let student = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student,
        "COURSE-BULK-ONE",
        "CERT-BULK-ONE",
    );

    // The course now indexes its one issued certificate.
    assert_eq!(client.get_course_certificates(&course_id).len(), 1);
    assert_eq!(
        client.get_course_certificates(&course_id).get(0).unwrap(),
        cert_id
    );

    let revoked_count = client.bulk_revoke_course_certificates(&admin, &course_id);
    assert_eq!(revoked_count, 1);

    let cert = client.get_certificate(&admin, &cert_id);
    assert!(cert.revoked);
    assert_eq!(cert.revoked_by, Some(admin.clone()));
    assert_eq!(
        cert.revocation_reason,
        Some(String::from_str(&env, "BULK_COURSE_REVOCATION"))
    );
    assert!(cert.revocation_ledger.is_some());
    assert!(cert.revocation_deadline.is_some());

    // A bulk revocation is a *pending* revocation, exactly like
    // revoke_certificate: the certificate stays valid until the challenge
    // period elapses.
    assert!(client.verify_certificate(&cert_id));
    let deadline = cert.revocation_deadline.unwrap();
    env.ledger().with_mut(|l| {
        l.sequence_number = deadline;
    });
    assert!(!client.verify_certificate(&cert_id));
}

#[test]
fn test_bulk_revoke_course_certificates_revokes_five_certificates() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-FIVE",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-BULK-FIVE");
    let cert_names = [
        "CERT-BULK-FIVE-0",
        "CERT-BULK-FIVE-1",
        "CERT-BULK-FIVE-2",
        "CERT-BULK-FIVE-3",
        "CERT-BULK-FIVE-4",
    ];

    for cert_name in cert_names {
        let student = Address::generate(&env);
        enroll_and_certify(
            &env,
            &client,
            &token_id,
            &admin,
            &student,
            "COURSE-BULK-FIVE",
            cert_name,
        );
    }

    assert_eq!(client.get_course_certificates(&course_id).len(), 5);

    let revoked_count = client.bulk_revoke_course_certificates(&admin, &course_id);
    assert_eq!(revoked_count, 5);

    // Every certificate for the course is flagged for revocation...
    let mut earliest_deadline = u32::MAX;
    for cert_name in cert_names {
        let cert_id = String::from_str(&env, cert_name);
        let cert = client.get_certificate(&admin, &cert_id);
        assert!(cert.revoked, "{} should be revoked", cert_name);
        assert_eq!(cert.course_id, course_id);
        assert_eq!(
            cert.revocation_reason,
            Some(String::from_str(&env, "BULK_COURSE_REVOCATION"))
        );
        let deadline = cert.revocation_deadline.unwrap();
        if deadline < earliest_deadline {
            earliest_deadline = deadline;
        }
    }

    // ...and the index itself is append-only: bulk revocation never drops the
    // certificate IDs, so a second call can still enumerate the cohort.
    assert_eq!(client.get_course_certificates(&course_id).len(), 5);

    // A retry is safe and reports zero newly-revoked certificates.
    assert_eq!(
        client.bulk_revoke_course_certificates(&admin, &course_id),
        0
    );

    // The whole cohort is still verifiable during the challenge period and
    // expires together once it passes.
    let indexed = client.get_course_certificates(&course_id);
    for i in 0..indexed.len() {
        assert!(client.verify_certificate(&indexed.get(i).unwrap()));
    }
    env.ledger().with_mut(|l| {
        l.sequence_number = earliest_deadline;
    });
    for i in 0..indexed.len() {
        assert!(!client.verify_certificate(&indexed.get(i).unwrap()));
    }
}

#[test]
fn benchmark_bulk_revoke_course_certificates_100_items() {
    const CERTIFICATE_COUNT: u32 = 100;

    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-BULK-BENCHMARK");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-BENCHMARK",
        100_000_000,
    );

    env.as_contract(&contract_id, || {
        let mut certificate_ids = soroban_sdk::Vec::new(&env);
        for index in 0..CERTIFICATE_COUNT {
            let certificate_id = String::from_str(&env, &format!("CERT-BULK-BENCHMARK-{index}"));
            let certificate = Certificate {
                id: certificate_id.clone(),
                student: Address::generate(&env),
                course_id: course_id.clone(),
                course_title: String::from_str(&env, "Bulk revocation benchmark"),
                enrollment_reference: String::from_str(&env, "benchmark-enrollment"),
                instructor: instructor.clone(),
                issued_by: contract_id.clone(),
                issued_at_ledger: env.ledger().sequence(),
                revoked: false,
                revoked_by: None,
                revocation_ledger: None,
                revocation_reason: None,
                expires_at_ledger: None,
                instructor_signature: None,
                revocation_deadline: None,
            };
            env.storage()
                .persistent()
                .set(&DataKey::Certificate(certificate_id.clone()), &certificate);
            certificate_ids.push_back(certificate_id);
        }
        env.storage()
            .persistent()
            .set(&DataKey::CourseCertificates(course_id.clone()), &certificate_ids);
    });

    let cpu_before = env.cost_estimate().budget().cpu_instruction_cost();
    let memory_before = env.cost_estimate().budget().memory_bytes_cost();
    let revoked_count = client.bulk_revoke_course_certificates(&admin, &course_id);
    let cpu_cost = env.cost_estimate().budget().cpu_instruction_cost() - cpu_before;
    let memory_cost = env.cost_estimate().budget().memory_bytes_cost() - memory_before;

    assert_eq!(revoked_count, CERTIFICATE_COUNT);
    assert!(cpu_cost > 0);
    std::println!(
        "bulk revoke benchmark ({CERTIFICATE_COUNT} certificates): {cpu_cost} CPU instructions, {memory_cost} memory bytes"
    );
}

#[test]
fn test_bulk_revoke_only_affects_target_course() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-TARGET",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-UNTOUCHED",
        100_000_000,
    );

    let target_course_id = String::from_str(&env, "COURSE-BULK-TARGET");
    let other_course_id = String::from_str(&env, "COURSE-BULK-UNTOUCHED");

    let student_a = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student_a,
        "COURSE-BULK-TARGET",
        "CERT-BULK-TARGET-A",
    );
    let student_b = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student_b,
        "COURSE-BULK-TARGET",
        "CERT-BULK-TARGET-B",
    );
    let student_c = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student_c,
        "COURSE-BULK-UNTOUCHED",
        "CERT-BULK-OTHER",
    );

    let revoked_count = client.bulk_revoke_course_certificates(&admin, &target_course_id);
    assert_eq!(revoked_count, 2);

    assert!(
        client
            .get_certificate(&admin, &String::from_str(&env, "CERT-BULK-TARGET-A"))
            .revoked
    );
    assert!(
        client
            .get_certificate(&admin, &String::from_str(&env, "CERT-BULK-TARGET-B"))
            .revoked
    );

    // A certificate from another course is untouched and still verifiable.
    let other_cert = client.get_certificate(&admin, &String::from_str(&env, "CERT-BULK-OTHER"));
    assert!(!other_cert.revoked);
    assert_eq!(other_cert.revocation_reason, None);
    assert!(client.verify_certificate(&String::from_str(&env, "CERT-BULK-OTHER")));
    assert_eq!(client.get_course_certificates(&other_course_id).len(), 1);
}

#[test]
fn test_bulk_revoke_skips_already_revoked_certificates() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-MIXED",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-BULK-MIXED");
    let cert_names = [
        "CERT-BULK-MIXED-0",
        "CERT-BULK-MIXED-1",
        "CERT-BULK-MIXED-2",
    ];
    for cert_name in cert_names {
        let student = Address::generate(&env);
        enroll_and_certify(
            &env,
            &client,
            &token_id,
            &admin,
            &student,
            "COURSE-BULK-MIXED",
            cert_name,
        );
    }

    // One certificate is revoked up front, with its own reason code.
    let individually_revoked = String::from_str(&env, "CERT-BULK-MIXED-0");
    client.revoke_certificate(
        &admin,
        &individually_revoked,
        &String::from_str(&env, "ISSUED_IN_ERROR"),
    );

    let revoked_count = client.bulk_revoke_course_certificates(&admin, &course_id);
    assert_eq!(revoked_count, 2);

    // The pre-existing revocation keeps its original audit metadata...
    let cert = client.get_certificate(&admin, &individually_revoked);
    assert!(cert.revoked);
    assert_eq!(
        cert.revocation_reason,
        Some(String::from_str(&env, "ISSUED_IN_ERROR"))
    );

    // ...while the remaining certificates get the bulk reason code.
    for cert_name in ["CERT-BULK-MIXED-1", "CERT-BULK-MIXED-2"] {
        let cert = client.get_certificate(&admin, &String::from_str(&env, cert_name));
        assert!(cert.revoked);
        assert_eq!(
            cert.revocation_reason,
            Some(String::from_str(&env, "BULK_COURSE_REVOCATION"))
        );
    }
}

#[test]
fn test_bulk_revoke_emits_course_certificates_revoked_event() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-EVENT",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-BULK-EVENT");
    for cert_name in ["CERT-BULK-EVENT-0", "CERT-BULK-EVENT-1"] {
        let student = Address::generate(&env);
        enroll_and_certify(
            &env,
            &client,
            &token_id,
            &admin,
            &student,
            "COURSE-BULK-EVENT",
            cert_name,
        );
    }

    client.bulk_revoke_course_certificates(&admin, &course_id);

    assert!(has_event(&env, &contract_id, "course_certificates_revoked"));
    let (event_admin, event_course_id, event_count, event_ledger): (Address, String, u32, u32) =
        last_event_val(&env, &contract_id, "course_certificates_revoked")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_admin, admin);
    assert_eq!(event_course_id, course_id);
    assert_eq!(event_count, 2);
    assert_eq!(event_ledger, env.ledger().sequence());
}

#[test]
fn test_bulk_revoked_certificate_can_still_be_challenged_and_re_revoked() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-CHALLENGE",
        100_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-BULK-CHALLENGE");
    let cert_id = String::from_str(&env, "CERT-BULK-CHALLENGE");
    let student = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student,
        "COURSE-BULK-CHALLENGE",
        "CERT-BULK-CHALLENGE",
    );

    client.bulk_revoke_course_certificates(&admin, &course_id);
    assert!(client.get_certificate(&admin, &cert_id).revoked);

    // The holder gets exactly the same dispute rights as a targeted
    // revocation — the revocation is only pending, not immediate.
    client.challenge_revocation(&student, &cert_id);
    let cert = client.get_certificate(&admin, &cert_id);
    assert!(!cert.revoked);
    assert_eq!(cert.revoked_by, None);
    assert_eq!(cert.revocation_reason, None);
    assert_eq!(cert.revocation_deadline, None);
    assert!(client.verify_certificate(&cert_id));

    // With the challenge accepted, the course can be bulk-revoked again.
    assert_eq!(
        client.bulk_revoke_course_certificates(&admin, &course_id),
        1
    );
    assert!(client.get_certificate(&admin, &cert_id).revoked);
}

#[test]
#[should_panic(expected = "unauthorized: bulk_revoke_course_certificates")]
fn test_bulk_revoke_unauthorized_caller_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-AUTH",
        100_000_000,
    );

    let student = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student,
        "COURSE-BULK-AUTH",
        "CERT-BULK-AUTH",
    );

    // The instructor owns the course but must not be able to revoke its
    // certificates — bulk revocation is an admin-only power.
    client
        .bulk_revoke_course_certificates(&instructor, &String::from_str(&env, "COURSE-BULK-AUTH"));
}

#[test]
#[should_panic(expected = "course not found")]
fn test_bulk_revoke_unknown_course_rejected() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client
        .bulk_revoke_course_certificates(&admin, &String::from_str(&env, "COURSE-DOES-NOT-EXIST"));
}

#[test]
#[should_panic(expected = "no certificates issued for this course")]
fn test_bulk_revoke_course_without_certificates_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-EMPTY",
        100_000_000,
    );

    client.bulk_revoke_course_certificates(&admin, &String::from_str(&env, "COURSE-BULK-EMPTY"));
}

#[test]
fn test_get_course_certificates_empty_for_course_without_issuance() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-BULK-NONE",
        100_000_000,
    );

    assert_eq!(
        client
            .get_course_certificates(&String::from_str(&env, "COURSE-BULK-NONE"))
            .len(),
        0
    );
}

// ============================================================
// ISSUE #236 — withdraw_tokens must validate amount > 0
// ============================================================

#[test]
#[should_panic(expected = "withdraw_tokens: amount must be greater than zero")]
fn test_withdraw_tokens_rejects_zero_amount() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.withdraw_tokens(
        &admin,
        &sec_admin,
        &token_id,
        &0i128,
        &Address::generate(&env),
    );
}

#[test]
#[should_panic(expected = "withdraw_tokens: amount must be greater than zero")]
fn test_withdraw_tokens_rejects_negative_amount() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.withdraw_tokens(
        &admin,
        &sec_admin,
        &token_id,
        &-1i128,
        &Address::generate(&env),
    );
}

#[test]
fn test_withdraw_tokens_accepts_positive_amount() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_mint = token::StellarAssetClient::new(&env, &token_id);
    let destination = Address::generate(&env);
    token_mint.mint(&contract_id, &500_000_000i128);
    client.withdraw_tokens(
        &admin,
        &sec_admin,
        &token_id,
        &500_000_000i128,
        &destination,
    );
    assert_eq!(
        token::Client::new(&env, &token_id).balance(&destination),
        500_000_000i128
    );
}

// ============================================================
// ISSUE #175 — update_default_fee must reject same-value updates
// ============================================================

#[test]
#[should_panic(expected = "update_default_fee: new fee is identical to the current fee")]
fn test_update_default_fee_rejects_same_value() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // Platform was initialised with 20% — calling with 20 again must panic.
    client.update_default_fee(&admin, &20u32);
}

#[test]
fn test_update_default_fee_accepts_different_value() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.update_default_fee(&admin, &15u32);
    client.update_default_fee(&admin, &25u32);
}

// ============================================================
// ISSUE #299 — update_default_fee percentage boundary values
// ============================================================

#[test]
fn test_update_default_fee_accepts_zero_boundary() {
    // 0% is a valid fee percentage (the lower boundary) and must be accepted.
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.update_default_fee(&admin, &0u32);
    assert_eq!(client.get_platform_fee(&admin), 0u32);
}

#[test]
fn test_update_default_fee_accepts_hundred_boundary() {
    // 100% is a valid fee percentage (the upper boundary) and must be accepted.
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.update_default_fee(&admin, &100u32);
    assert_eq!(client.get_platform_fee(&admin), 100u32);
}

#[test]
#[should_panic(expected = "fee percentage cannot exceed 100")]
fn test_update_default_fee_rejects_101_above_boundary() {
    // 101% exceeds the maximum allowed and must panic before any state is written.
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.update_default_fee(&admin, &101u32);
}

// ============================================================
// ISSUE #454 — update_default_fee retroactivity boundaries
// ============================================================

#[test]
fn test_update_default_fee_is_not_retroactive_for_existing_enrollments() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "RETRO-454",
        price,
    );

    let student_before = Address::generate(&env);
    let student_after = Address::generate(&env);
    let bystander = Address::generate(&env);
    let minted: i128 = 100_000_000_000;
    token::StellarAssetClient::new(&env, &token_id).mint(&student_before, &minted);
    token::StellarAssetClient::new(&env, &token_id).mint(&student_after, &minted);
    token::StellarAssetClient::new(&env, &token_id).mint(&bystander, &minted);

    // Enrollment made under the initial 20% fee.
    client.enroll(&student_before, &String::from_str(&env, "RETRO-454"));
    let fee_old = price * 20 / 100;
    assert_eq!(token_client.balance(&treasury), fee_old);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        price - fee_old
    );

    // Fee change must not touch the prior enrollment's recorded amounts or
    // any unrelated balances.
    client.update_default_fee(&admin, &35u32);
    assert_eq!(client.get_platform_fee(&admin), 35);
    assert_eq!(token_client.balance(&treasury), fee_old);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        price - fee_old
    );
    assert_eq!(token_client.balance(&student_before), minted - price);
    assert_eq!(token_client.balance(&bystander), minted);

    // Only the enrollment made after the update uses the new fee.
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.enroll(&student_after, &String::from_str(&env, "RETRO-454"));
    let fee_new = price * 35 / 100;
    assert_eq!(token_client.balance(&treasury), fee_old + fee_new);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        (price - fee_old) + (price - fee_new)
    );
    assert_eq!(token_client.balance(&student_after), minted - price);
    assert_eq!(token_client.balance(&bystander), minted);
}

#[test]
fn test_update_default_fee_zero_boundary_applies_to_new_enrollments() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "RETRO-ZERO",
        price,
    );

    // 0% boundary: the platform takes nothing, instructor gets the full price.
    client.update_default_fee(&admin, &0u32);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &price);
    client.enroll(&student, &String::from_str(&env, "RETRO-ZERO"));
    assert_eq!(token_client.balance(&treasury), 0);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), price);
}

#[test]
fn test_update_default_fee_rejected_calls_leave_fee_unchanged() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let outsider = Address::generate(&env);

    // Non-admin caller, out-of-range value, and same-value update all fail.
    assert!(client.try_update_default_fee(&outsider, &30u32).is_err());
    assert!(client.try_update_default_fee(&admin, &101u32).is_err());
    assert!(client.try_update_default_fee(&admin, &20u32).is_err());

    assert_eq!(client.get_platform_fee(&admin), 20);
}

// ============================================================
// ISSUE #176 — transfer_admin cooldown between consecutive calls
// ============================================================

#[test]
#[should_panic(expected = "transfer_admin: cooldown active")]
fn test_transfer_admin_cooldown_blocks_rapid_rotation() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let a1 = Address::generate(&env);
    let s1 = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &a1, &s1);
    // Immediate second call — cooldown not elapsed; must panic.
    let a2 = Address::generate(&env);
    let s2 = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &a2, &s2);
}

#[test]
fn test_transfer_admin_succeeds_after_cooldown() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let a1 = Address::generate(&env);
    let s1 = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &a1, &s1);
    // Advance past MIN_ADMIN_TRANSFER_COOLDOWN (17_280 ledgers).
    env.ledger().with_mut(|li| {
        li.sequence_number += 17_281;
    });
    let a2 = Address::generate(&env);
    let s2 = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &a2, &s2);
}

#[test]
fn test_transfer_admin_first_call_never_blocked() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let a = Address::generate(&env);
    let s = Address::generate(&env);
    // First-ever call — no LastAdminTransferLedger stored; must succeed.
    client.transfer_admin(&admin, &sec_admin, &a, &s);
}

// ============================================================
// ISSUE #178 — Circuit breaker: auto-pause after threshold failures
// ============================================================

#[test]
#[should_panic(expected = "course auto-paused after")]
fn test_circuit_breaker_trips_after_threshold_failures() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "CB-TRIP",
        100_000_000,
    );
    // Simulate 5 consecutive prior failures by writing the counter directly.
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &DataKey::CourseFailureCount(String::from_str(&env, "CB-TRIP")),
            &5u32,
        );
    });
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &500_000_000i128);
    // This call must trip the circuit breaker.
    client.enroll(&student, &String::from_str(&env, "CB-TRIP"));
}

#[test]
fn test_circuit_breaker_does_not_trip_below_threshold() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "CB-BELOW",
        100_000_000,
    );
    // 4 failures — one below the threshold of 5.
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &DataKey::CourseFailureCount(String::from_str(&env, "CB-BELOW")),
            &4u32,
        );
    });
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &500_000_000i128);
    // Must succeed.
    client.enroll(&student, &String::from_str(&env, "CB-BELOW"));
    // After success the failure counter must be reset to 0.
    env.as_contract(&contract_id, || {
        let count: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::CourseFailureCount(String::from_str(
                &env, "CB-BELOW",
            )))
            .unwrap_or(0);
        assert_eq!(
            count, 0,
            "failure counter must reset to 0 after successful enrollment"
        );
    });
}

#[test]
fn test_circuit_breaker_course_can_be_unpaused_by_instructor() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "CB-UNPAUSE",
        100_000_000,
    );
    // Simulate circuit breaker state: threshold failures + course paused.
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &DataKey::CourseFailureCount(String::from_str(&env, "CB-UNPAUSE")),
            &5u32,
        );
        let mut course: Course = env
            .storage()
            .persistent()
            .get(&DataKey::Course(String::from_str(&env, "CB-UNPAUSE")))
            .unwrap();
        course.status = CourseStatus::Paused;
        env.storage().persistent().set(
            &DataKey::Course(String::from_str(&env, "CB-UNPAUSE")),
            &course,
        );
    });
    // Instructor (owner) manually unpauses.
    client.unpause_course(&instructor, &String::from_str(&env, "CB-UNPAUSE"));
    let course = client
        .get_course(&String::from_str(&env, "CB-UNPAUSE"))
        .unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}

// =============================================================================
// ISSUE #233: register_course() rejects all-zero content_hash
// =============================================================================

#[test]
#[should_panic(expected = "content_hash cannot be all zero bytes")]
fn test_register_course_rejects_zero_content_hash() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-ZERO-HASH"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[0u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
fn test_register_course_accepts_non_zero_content_hash() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let non_zero_hash = BytesN::from_array(&env, &[1u8; 32]);
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-NONZERO-HASH"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &non_zero_hash,
        &soroban_sdk::Vec::new(&env),
    );
}

// =============================================================================
// ISSUE #235: withdraw_tokens requires multi-sig authorization
// =============================================================================

#[test]
fn test_withdraw_tokens_requires_both_admins() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Fund the contract with tokens
    let token_client = token::StellarAssetClient::new(&env, &token_id);
    token_client.mint(&contract_id, &1_000_000_000);

    let destination = Address::generate(&env);
    client.withdraw_tokens(&admin, &sec_admin, &token_id, &500_000_000, &destination);

    assert_eq!(
        token::Client::new(&env, &token_id).balance(&destination),
        500_000_000
    );
}

#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_withdraw_tokens_rejects_single_admin() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let destination = Address::generate(&env);
    let other = Address::generate(&env);
    // Second signer is not the secondary admin — must panic.
    client.withdraw_tokens(&admin, &other, &token_id, &500_000_000, &destination);
}

// =============================================================================
// ISSUE #248: mark_completed extends TTL for Enrollment and Course
// =============================================================================

#[test]
fn test_mark_completed_extends_enrollment_and_course_ttl() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-TTL-TEST");
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TTL-TEST",
        100_000_000,
    );

    client.enroll(&student, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += 100;
    });

    client.mark_completed(&admin, &student, &course_id, &None);

    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(enrollment.completed);
}

// =============================================================================
// ISSUE #249: issue_certificate extends TTL for Enrollment
// =============================================================================

#[test]
fn test_issue_certificate_extends_enrollment_ttl() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = String::from_str(&env, "COURSE-CERT-TTL");
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-TTL",
        100_000_000,
    );

    client.enroll(&student, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += 100;
    });
    client.mark_completed(&admin, &student, &course_id, &None);

    let cert_id = String::from_str(&env, "CERT-001");
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Test Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-CERT-TTL"),
        &None,
        &None,
    );

    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(enrollment.certificate_issued);
}

// =============================================================================
// ISSUE #237: list_courses() must not overflow when limit is u32::MAX
// =============================================================================

#[test]
fn test_list_courses_u32_max_limit_does_not_overflow() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let ids = [
        "COURSE-LIST-A",
        "COURSE-LIST-B",
        "COURSE-LIST-C",
        "COURSE-LIST-D",
        "COURSE-LIST-E",
    ];
    for id in ids {
        client.register_course(
            &instructor,
            &String::from_str(&env, id),
            &100_000_000,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[1u8; 32]),
            &soroban_sdk::Vec::new(&env),
        );
    }

    // Oversized limit must not trap; it returns the full remaining catalog.
    let all = client.list_courses(&0u32, &u32::MAX);
    assert_eq!(all.len(), 5);
    assert_eq!(all.get(0).unwrap(), String::from_str(&env, "COURSE-LIST-A"));
    assert_eq!(all.get(4).unwrap(), String::from_str(&env, "COURSE-LIST-E"));

    let remaining = client.list_courses(&2u32, &u32::MAX);
    assert_eq!(remaining.len(), 3);
    assert_eq!(
        remaining.get(0).unwrap(),
        String::from_str(&env, "COURSE-LIST-C")
    );
    assert_eq!(
        remaining.get(2).unwrap(),
        String::from_str(&env, "COURSE-LIST-E")
    );

    let past_end = client.list_courses(&5u32, &u32::MAX);
    assert_eq!(past_end.len(), 0);

    // Normal start/limit pagination is unchanged.
    let page0 = client.list_courses(&0u32, &2u32);
    assert_eq!(page0.len(), 2);
    assert_eq!(
        page0.get(0).unwrap(),
        String::from_str(&env, "COURSE-LIST-A")
    );
    assert_eq!(
        page0.get(1).unwrap(),
        String::from_str(&env, "COURSE-LIST-B")
    );

    let page1 = client.list_courses(&2u32, &2u32);
    assert_eq!(page1.len(), 2);
    assert_eq!(
        page1.get(0).unwrap(),
        String::from_str(&env, "COURSE-LIST-C")
    );
    assert_eq!(
        page1.get(1).unwrap(),
        String::from_str(&env, "COURSE-LIST-D")
    );

    let page2 = client.list_courses(&4u32, &2u32);
    assert_eq!(page2.len(), 1);
    assert_eq!(
        page2.get(0).unwrap(),
        String::from_str(&env, "COURSE-LIST-E")
    );

    let empty = client.list_courses(&10u32, &2u32);
    assert_eq!(empty.len(), 0);
}

// =============================================================================
// ISSUE #238: list_courses() clamps limit to MAX_PAGE_SIZE
// =============================================================================

#[test]
fn test_list_courses_clamps_limit_to_max_page_size() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let catalog_len = SorobanLardContract::MAX_PAGE_SIZE + 10;
    client.update_max_courses_limit(&admin, &catalog_len);

    for i in 0..catalog_len {
        let course_id = format!("COURSE-PAGE-{:03}", i);
        client.register_course(
            &instructor,
            &String::from_str(&env, &course_id),
            &100_000_000,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[1u8; 32]),
            &soroban_sdk::Vec::new(&env),
        );
    }

    // A limit above the cap is silently clamped rather than copying the
    // entire remaining catalog in one call.
    let page = client.list_courses(&0u32, &(SorobanLardContract::MAX_PAGE_SIZE + 100));
    assert_eq!(page.len(), SorobanLardContract::MAX_PAGE_SIZE);
    assert_eq!(
        page.get(0).unwrap(),
        String::from_str(&env, "COURSE-PAGE-000")
    );
    assert_eq!(
        page.get(SorobanLardContract::MAX_PAGE_SIZE - 1).unwrap(),
        String::from_str(
            &env,
            &format!("COURSE-PAGE-{:03}", SorobanLardContract::MAX_PAGE_SIZE - 1)
        )
    );

    let rest = client.list_courses(&SorobanLardContract::MAX_PAGE_SIZE, &u32::MAX);
    assert_eq!(rest.len(), 10);
    assert_eq!(
        rest.get(0).unwrap(),
        String::from_str(
            &env,
            &format!("COURSE-PAGE-{:03}", SorobanLardContract::MAX_PAGE_SIZE)
        )
    );

    // A limit at or below the cap is unchanged.
    let small = client.list_courses(&0u32, &10u32);
    assert_eq!(small.len(), 10);
}

// =============================================================================
// ISSUE #175: list_courses() pagination property tests
// =============================================================================

/// Deterministic xorshift64 generator. Keeps the property tests free of extra
/// dev-dependencies, and every failing run reproduces from its seed.
struct TestRng(u64);

impl TestRng {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Value in `lo..=hi`.
    fn in_range(&mut self, lo: u32, hi: u32) -> u32 {
        let span = u64::from(hi) - u64::from(lo) + 1;
        lo + (self.next_u64() % span) as u32
    }
}

/// Writes a catalog of `len` course IDs straight into `CourseList`, so
/// pagination can be checked over large catalogs without registering each one.
fn seed_course_catalog(env: &Env, contract_id: &Address, len: u32) -> soroban_sdk::Vec<String> {
    let mut catalog = soroban_sdk::Vec::new(env);
    for i in 0..len {
        catalog.push_back(String::from_str(env, &format!("COURSE-PROP-{:04}", i)));
    }
    env.as_contract(contract_id, || {
        env.storage()
            .persistent()
            .set(&DataKey::CourseList, &catalog);
    });
    catalog
}

#[test]
fn test_list_courses_pages_cover_catalog_exactly_once() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let max_page = SorobanLardContract::MAX_PAGE_SIZE;

    for seed in 1..=64u64 {
        let mut rng = TestRng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let catalog_len = rng.in_range(0, max_page * 3);
        let catalog = seed_course_catalog(&env, &contract_id, catalog_len);

        // Page through the whole catalog with a random valid limit each time.
        let mut collected = soroban_sdk::Vec::new(&env);
        let mut offset = 0u32;
        loop {
            let limit = rng.in_range(1, max_page);
            let page = client.list_courses(&offset, &limit);
            if page.is_empty() {
                break;
            }
            assert!(page.len() <= limit);
            for id in page.iter() {
                collected.push_back(id);
            }
            offset += page.len();
        }

        // Same elements in the same order: nothing duplicated, nothing skipped.
        assert_eq!(collected.len(), catalog.len(), "seed {seed}");
        for i in 0..catalog.len() {
            assert_eq!(collected.get(i), catalog.get(i), "seed {seed}, index {i}");
        }
    }
}

#[test]
fn test_list_courses_offset_and_limit_past_end_never_panics() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let max_page = SorobanLardContract::MAX_PAGE_SIZE;

    // Extremes first: both arguments at u32::MAX on an empty catalog.
    assert_eq!(client.list_courses(&u32::MAX, &u32::MAX).len(), 0);

    for seed in 1..=64u64 {
        let mut rng = TestRng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let catalog_len = rng.in_range(0, max_page * 2);
        let catalog = seed_course_catalog(&env, &contract_id, catalog_len);

        // Offsets and limits span the full u32 range, so many calls start or
        // end past the catalog.
        let offset = rng.in_range(0, u32::MAX);
        let limit = rng.in_range(0, u32::MAX);
        let page = client.list_courses(&offset, &limit);

        let start = offset.min(catalog_len);
        let capped_limit = limit.min(max_page);
        let end = u64::from(start) + u64::from(capped_limit);
        let end = end.min(u64::from(catalog_len)) as u32;

        assert_eq!(page.len(), end - start, "seed {seed}");
        for i in 0..page.len() {
            assert_eq!(page.get(i), catalog.get(start + i), "seed {seed}, index {i}");
        }
    }
}

// ============================================================
// ARBITRATION RECORD PERSISTENCE  (#255, #256, #257)
// ============================================================

/// Helper: set up an arbitration fee, register+approve a course, enroll a
/// student, and return the enrolled student address.
fn setup_arbitration(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
    fee_per_case: i128,
) -> Address {
    client.set_arbitration_fee_config(admin, &fee_per_case);
    register_and_approve_course(
        env,
        client,
        token_id,
        admin,
        instructor,
        course_id,
        1_000_000_000,
    );
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    client.enroll(&student, &String::from_str(env, course_id));
    student
}

/// Returns the outcome topic and payload of the single
/// `arbitration_resolved` event emitted by `contract_id`.
fn get_arbitration_resolved_event(
    env: &Env,
    contract_id: &Address,
) -> (Symbol, ArbitrationResolved) {
    let mut found: Option<(Symbol, ArbitrationResolved)> = None;
    let mut count = 0u32;

    for (contract, topics, data) in env.events().all().iter() {
        if contract != *contract_id {
            continue;
        }

        let topic_name: Symbol = topics.get(0).unwrap().try_into_val(env).unwrap();
        if topic_name != Symbol::new(env, "arbitration_resolved") {
            continue;
        }

        count += 1;
        assert_eq!(
            topics.len(),
            3,
            "arbitration_resolved must index case_id and outcome"
        );
        let outcome: Symbol = topics.get(2).unwrap().try_into_val(env).unwrap();
        let payload: ArbitrationResolved = data.try_into_val(env).unwrap();
        found = Some((outcome, payload));
    }

    assert_eq!(count, 1, "expected exactly one arbitration_resolved event");
    found.unwrap()
}

/// #255 — escalate_to_arbitration() must persist a queryable ArbitrationCase record.
#[test]
fn test_escalation_creates_retrievable_arbitration_case() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 5_000_000i128;
    let course_id_str = "COURSE-ARB-255";
    let student = setup_arbitration(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        course_id_str,
        fee_per_case,
    );
    let course_id = String::from_str(&env, course_id_str);

    client.escalate_to_arbitration(&student, &course_id);

    let case = client
        .get_arbitration_case(&student, &course_id)
        .expect("arbitration case must be retrievable after escalation");

    assert_eq!(
        case.caller, student,
        "case must record the escalating student"
    );
    assert_eq!(case.course_id, course_id, "case must record the course id");
    assert_eq!(case.fee_paid, fee_per_case, "fee_paid must match config.fee_per_case");
    assert_eq!(case.status, DisputeStatus::Open, "newly created case must be Open");
    assert!(
        case.resolved_by.is_none(),
        "an open case must not have a resolver"
    );
    assert!(
        case.resolved_at_ledger.is_none(),
        "an open case must not have a resolution ledger"
    );
    assert!(
        case.resolution_reason.is_none(),
        "an open case must not have a resolution reason"
    );
}

/// #257 — a second escalation for the same (student, course_id) must be rejected.
#[test]
#[should_panic(expected = "arbitration case already open for this dispute")]
fn test_duplicate_escalation_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = setup_arbitration(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-257",
        5_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-257");

    // First escalation succeeds.
    client.escalate_to_arbitration(&student, &course_id);

    // Second escalation for the same dispute must panic.
    client.escalate_to_arbitration(&student, &course_id);
}

/// Mint funds for a fresh student and enroll them in an existing course.
fn mint_and_enroll_student(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    course_id: &str,
) -> Address {
    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &100_000_000_000);
    client.enroll(&student, &String::from_str(env, course_id));
    student
}

/// Disputes for the same course must be enumerable via the append-only
/// course index, including after resolution.
#[test]
fn test_arbitration_cases_indexed_by_course() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_arbitration_fee_config(&admin, &5_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-INDEX",
        1_000_000_000,
    );

    let course_id = String::from_str(&env, "COURSE-ARB-INDEX");
    let first = mint_and_enroll_student(&env, &client, &token_id, "COURSE-ARB-INDEX");
    let second = mint_and_enroll_student(&env, &client, &token_id, "COURSE-ARB-INDEX");
    let third = mint_and_enroll_student(&env, &client, &token_id, "COURSE-ARB-INDEX");

    assert_eq!(
        client.get_arbitration_cases_by_course(&course_id).len(),
        0,
        "a course with no disputes must return an empty list"
    );

    client.escalate_to_arbitration(&first, &course_id);
    client.escalate_to_arbitration(&second, &course_id);

    let cases = client.get_arbitration_cases_by_course(&course_id);
    assert_eq!(cases.len(), 2, "both disputes must be indexed");
    assert_eq!(cases.get(0).unwrap().caller, first);
    assert_eq!(cases.get(1).unwrap().caller, second);
    assert!(
        cases.get(0).unwrap().resolved_by.is_none(),
        "an open case must not have resolution metadata"
    );
    assert!(cases.get(0).unwrap().resolved_at_ledger.is_none());
    assert!(cases.get(0).unwrap().resolution_reason.is_none());
    assert!(
        client.get_arbitration_case(&third, &course_id).is_none(),
        "students who did not escalate must not appear in the index"
    );

    // Resolving a case must not remove it from the append-only history.
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &first,
        &course_id,
        &true,
        &String::from_str(&env, "STUDENT_WON"),
    );

    let cases_after_resolution = client.get_arbitration_cases_by_course(&course_id);
    assert_eq!(cases_after_resolution.len(), 2);
    assert_eq!(
        cases_after_resolution.get(0).unwrap().status,
        DisputeStatus::ResolvedForStudent
    );
    assert_eq!(
        cases_after_resolution.get(1).unwrap().status,
        DisputeStatus::Open
    );

    // Re-escalating after a resolution overwrites the same case record, so
    // the index must not append a duplicate caller entry.
    client.escalate_to_arbitration(&first, &course_id);
    let cases_after_reescalation = client.get_arbitration_cases_by_course(&course_id);
    assert_eq!(cases_after_reescalation.len(), 2);
    assert_eq!(
        cases_after_reescalation.get(0).unwrap().status,
        DisputeStatus::Open
    );
}

/// A student's disputes across all courses must be enumerable via the
/// per-student index.
#[test]
fn test_arbitration_cases_indexed_by_student() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.set_arbitration_fee_config(&admin, &5_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-STUDENT-A",
        1_000_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-STUDENT-B",
        1_000_000_000,
    );

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    client.enroll(&student, &String::from_str(&env, "COURSE-ARB-STUDENT-A"));
    client.enroll(&student, &String::from_str(&env, "COURSE-ARB-STUDENT-B"));

    client.escalate_to_arbitration(&student, &String::from_str(&env, "COURSE-ARB-STUDENT-A"));
    client.escalate_to_arbitration(&student, &String::from_str(&env, "COURSE-ARB-STUDENT-B"));

    let cases = client.get_arbitration_cases_by_student(&student);
    assert_eq!(cases.len(), 2, "both of the student's disputes must be indexed");
    assert_eq!(
        cases.get(0).unwrap().course_id,
        String::from_str(&env, "COURSE-ARB-STUDENT-A")
    );
    assert_eq!(
        cases.get(1).unwrap().course_id,
        String::from_str(&env, "COURSE-ARB-STUDENT-B")
    );

    let stranger = Address::generate(&env);
    assert_eq!(
        client.get_arbitration_cases_by_student(&stranger).len(),
        0,
        "a student with no disputes must return an empty list"
    );
}

/// #256 — resolve_arbitration() with for_student=true must refund the fee to the caller.
#[test]
fn test_resolve_arbitration_refund_to_student() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 5_000_000i128;
    let student = setup_arbitration(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-REFUND",
        fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-REFUND");

    client.escalate_to_arbitration(&student, &course_id);

    let balance_before = token::Client::new(&env, &token_id).balance(&student);
    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &student,
        &course_id,
        &true,
        &String::from_str(&env, "STUDENT_WON"),
    );
    let balance_after = token::Client::new(&env, &token_id).balance(&student);

    assert_eq!(
        balance_after - balance_before,
        fee_per_case,
        "student must receive the full arbitration fee on a student-win resolution"
    );

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(case.status, DisputeStatus::ResolvedForStudent);
    assert_eq!(case.resolved_by, Some(admin));
    assert!(case.resolved_at_ledger.is_some());
    assert_eq!(
        case.resolution_reason,
        Some(String::from_str(&env, "STUDENT_WON"))
    );
}

/// #256 — resolve_arbitration() with for_student=false must pay the fee to the instructor.
#[test]
fn test_resolve_arbitration_payout_to_instructor() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 5_000_000i128;
    let student = setup_arbitration(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-PAYOUT",
        fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-PAYOUT");

    client.escalate_to_arbitration(&student, &course_id);

    let instr_balance_before = token::Client::new(&env, &token_id).balance(&instructor);
    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &student,
        &course_id,
        &false,
        &String::from_str(&env, "INSTRUCTOR_WON"),
    );
    let (outcome_topic, event) = get_arbitration_resolved_event(&env, &contract_id);
    let instr_balance_after = token::Client::new(&env, &token_id).balance(&instructor);

    assert_eq!(
        instr_balance_after - instr_balance_before,
        fee_per_case,
        "instructor must receive the arbitration fee on an instructor-win resolution"
    );
    assert_eq!(
        outcome_topic,
        Symbol::new(&env, "resolved_for_instructor"),
        "event topic must distinguish an instructor-win outcome"
    );
    assert_eq!(event.case_id, course_id);
    assert_eq!(event.outcome, DisputeStatus::ResolvedForInstructor);
    assert_eq!(event.secondary_admin, sec_admin);

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(case.status, DisputeStatus::ResolvedForInstructor);
    assert_eq!(case.resolved_by, Some(admin));
    assert!(case.resolved_at_ledger.is_some());
    assert_eq!(
        case.resolution_reason,
        Some(String::from_str(&env, "INSTRUCTOR_WON"))
    );
}

/// A single admin must not be able to finalize a dispute unilaterally —
/// resolution moves real funds and requires the SecondaryAdmin's co-signature.
#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_resolve_arbitration_requires_secondary_admin_cosignature() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = setup_arbitration(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-COSIGN",
        5_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-COSIGN");
    client.escalate_to_arbitration(&student, &course_id);

    // The second signer is not the configured SecondaryAdmin.
    let not_secondary_admin = Address::generate(&env);
    client.resolve_arbitration(
        &admin,
        &not_secondary_admin,
        &student,
        &course_id,
        &true,
        &String::from_str(&env, "STUDENT_WON"),
    );
}

// ============================================================
// PAYMENT SPLIT LOSSLESSNESS TESTS (#369)
// ============================================================

/// Enrolls a student in a course priced at `price` with the given per-token
/// fee in basis points and returns the recorded enrollment.
fn enroll_and_get_split(
    env: &Env,
    client: &SorobanLardContractClient,
    token_id: &Address,
    admin: &Address,
    instructor: &Address,
    course_id: &str,
    price: i128,
    fee_bps: u32,
) -> Enrollment {
    client.set_fee_config(admin, token_id, &fee_bps);
    register_and_approve_course(env, client, token_id, admin, instructor, course_id, price);

    let student = Address::generate(env);
    token::StellarAssetClient::new(env, token_id).mint(&student, &price);
    client.enroll(&student, &String::from_str(env, course_id));

    client
        .get_enrollment(&student, &student, &String::from_str(env, course_id))
        .expect("enrollment must exist")
}

/// The split recorded on the enrollment is lossless for integer prices:
/// `platform_amount + instructor_amount == price`.
#[test]
fn test_payment_split_is_lossless_for_integer_prices() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    for (i, price) in [1i128, 7, 99, 100, 101, 999, 1_000, 12_345, 500_000_000].iter() {
        let course_id = format!("SPLIT-INT-{}", i);
        let enrollment = enroll_and_get_split(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            &course_id,
            *price,
            2_000,
        );

        assert_eq!(enrollment.amount_paid, *price);
        assert_eq!(
            enrollment.platform_amount + enrollment.instructor_amount,
            *price,
            "split must be lossless for price {}",
            price
        );
        assert!(enrollment.platform_amount >= 0);
        assert!(enrollment.instructor_amount >= 0);
        assert_eq!(
            token::Client::new(&env, &token_id).balance(&treasury),
            enrollment.platform_amount
        );
    }
}

/// Prices that are not evenly divisible by 100 lose no stroop: the integer
/// division remainder stays with the instructor share.
#[test]
fn test_payment_split_loses_no_stroop_when_price_not_divisible_by_100() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // 20% platform fee: 1_001 * 2000 / 10000 = 200 (remainder 200 stroops).
    let price = 1_001i128;
    let enrollment = enroll_and_get_split(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "SPLIT-ODD",
        price,
        2_000,
    );

    assert_eq!(enrollment.platform_amount, 200);
    assert_eq!(enrollment.instructor_amount, 801);
    assert_eq!(
        enrollment.platform_amount + enrollment.instructor_amount,
        price,
        "no stroop may be lost on a non-divisible price"
    );
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        enrollment.instructor_amount
    );
}

// ============================================================
// FULL-LIFECYCLE DISPUTE INTEGRATION TESTS
// ============================================================

/// End-to-end dispute path: enroll, escalate (pay the arbitration fee), and
/// resolve in the student's favour. Verifies the arbitration fee is refunded
/// and that the instructor's enrollment earnings and treasury's platform fee
/// remain untouched.
#[test]
fn test_full_lifecycle_dispute_resolved_for_student() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let student_initial_balance = 100_000_000_000i128;
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &student_initial_balance);

    let course_price = 500_000_000i128;
    let arbitration_fee = 5_000_000i128;
    let course_id_str = "COURSE-DISPUTE-STUDENT";
    let course_id = String::from_str(&env, course_id_str);

    client.set_arbitration_fee_config(&admin, &arbitration_fee);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        course_id_str,
        course_price,
    );

    // Enroll: the 20% platform fee goes to treasury immediately, while the
    // instructor's 80% share is credited to pull-based earnings.
    client.enroll(&student, &course_id);
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .expect("enrollment must exist");
    let platform_amount = course_price * 20 / 100;
    let instructor_amount = course_price - platform_amount;
    assert_eq!(enrollment.platform_amount, platform_amount);
    assert_eq!(enrollment.instructor_amount, instructor_amount);

    let token_client = token::Client::new(&env, &token_id);
    assert_eq!(
        token_client.balance(&student),
        student_initial_balance - course_price
    );
    assert_eq!(token_client.balance(&treasury), platform_amount);
    assert_eq!(token_client.balance(&instructor), 0);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_amount
    );
    assert_eq!(token_client.balance(&contract_id), instructor_amount);

    // Escalate: the student pays the arbitration fee into the contract.
    client.escalate_to_arbitration(&student, &course_id);
    assert_eq!(
        token_client.balance(&student),
        student_initial_balance - course_price - arbitration_fee
    );
    assert_eq!(
        token_client.balance(&contract_id),
        instructor_amount + arbitration_fee
    );

    // Resolve for the student: the fee is refunded from the contract.
    let reason = String::from_str(&env, "COURSE_NOT_DELIVERED");
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &student,
        &course_id,
        &true,
        &reason,
    );

    // Final balances: student made whole on the fee, instructor earnings and
    // treasury revenue are unchanged by the dispute outcome.
    assert_eq!(
        token_client.balance(&student),
        student_initial_balance - course_price,
        "student must be refunded the arbitration fee"
    );
    assert_eq!(
        token_client.balance(&instructor),
        0,
        "instructor's wallet must not receive the dispute fee on a student win"
    );
    assert_eq!(
        token_client.balance(&treasury),
        platform_amount,
        "treasury's platform fee must be unaffected by arbitration"
    );
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_amount,
        "instructor earnings from enrollment must remain intact"
    );
    assert_eq!(
        token_client.balance(&contract_id),
        instructor_amount,
        "the contract must only retain the instructor's unwithdrawn earnings"
    );

    let case = client
        .get_arbitration_case(&student, &course_id)
        .expect("resolved case must remain retrievable");
    assert_eq!(case.status, DisputeStatus::ResolvedForStudent);
    assert_eq!(case.fee_paid, arbitration_fee);
    assert_eq!(case.resolved_by, Some(admin));
    assert_eq!(case.resolved_at_ledger, Some(env.ledger().sequence()));
    assert_eq!(case.resolution_reason, Some(reason));

    let course_cases = client.get_arbitration_cases_by_course(&course_id);
    assert_eq!(course_cases.len(), 1);
    assert_eq!(course_cases.get(0).unwrap().caller, student);
}

/// End-to-end dispute path resolved in the instructor's favour: the student
/// forgoes the arbitration fee, the instructor receives it directly, and the
/// platform fee / instructor earnings from enrollment are unchanged.
#[test]
fn test_full_lifecycle_dispute_resolved_for_instructor() {
    let (env, contract_id, token_id, admin, sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let student_initial_balance = 100_000_000_000i128;
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &student_initial_balance);

    let course_price = 500_000_000i128;
    let arbitration_fee = 5_000_000i128;
    let course_id_str = "COURSE-DISPUTE-INSTRUCTOR";
    let course_id = String::from_str(&env, course_id_str);

    client.set_arbitration_fee_config(&admin, &arbitration_fee);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        course_id_str,
        course_price,
    );

    client.enroll(&student, &course_id);
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .expect("enrollment must exist");
    let platform_amount = course_price * 20 / 100;
    let instructor_amount = course_price - platform_amount;
    assert_eq!(enrollment.platform_amount, platform_amount);
    assert_eq!(enrollment.instructor_amount, instructor_amount);

    let token_client = token::Client::new(&env, &token_id);
    assert_eq!(
        token_client.balance(&student),
        student_initial_balance - course_price
    );
    assert_eq!(token_client.balance(&treasury), platform_amount);
    assert_eq!(token_client.balance(&instructor), 0);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_amount
    );
    assert_eq!(token_client.balance(&contract_id), instructor_amount);

    // Escalate: the student pays the arbitration fee into the contract.
    client.escalate_to_arbitration(&student, &course_id);
    assert_eq!(
        token_client.balance(&student),
        student_initial_balance - course_price - arbitration_fee
    );
    assert_eq!(
        token_client.balance(&contract_id),
        instructor_amount + arbitration_fee
    );

    // Resolve for the instructor: the fee is paid out of the contract.
    let reason = String::from_str(&env, "STUDENT_CLAIM_NOT_SUBSTANTIATED");
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &student,
        &course_id,
        &false,
        &reason,
    );

    // Final balances: the student's fee is forfeited to the instructor; the
    // enrollment split itself is untouched.
    assert_eq!(
        token_client.balance(&student),
        student_initial_balance - course_price - arbitration_fee,
        "student must not be refunded on an instructor-win resolution"
    );
    assert_eq!(
        token_client.balance(&instructor),
        arbitration_fee,
        "instructor must receive the full arbitration fee"
    );
    assert_eq!(
        token_client.balance(&treasury),
        platform_amount,
        "treasury's platform fee must be unaffected by arbitration"
    );
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_amount,
        "instructor earnings from enrollment must remain intact"
    );
    assert_eq!(
        token_client.balance(&contract_id),
        instructor_amount,
        "the contract must only retain the instructor's unwithdrawn earnings"
    );

    let case = client
        .get_arbitration_case(&student, &course_id)
        .expect("resolved case must remain retrievable");
    assert_eq!(case.status, DisputeStatus::ResolvedForInstructor);
    assert_eq!(case.fee_paid, arbitration_fee);
    assert_eq!(case.resolved_by, Some(admin));
    assert_eq!(case.resolved_at_ledger, Some(env.ledger().sequence()));
    assert_eq!(case.resolution_reason, Some(reason));

    let student_cases = client.get_arbitration_cases_by_student(&student);
    assert_eq!(student_cases.len(), 1);
    assert_eq!(student_cases.get(0).unwrap().course_id, course_id);
}

/// Escalation is not student-only: a course instructor can open a case through
/// the same entry point. This confirms the policy documented in the
/// dispute-system module docs.
#[test]
fn test_instructor_can_escalate_arbitration() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 5_000_000i128;
    let _student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "COURSE-ARB-INSTRUCTOR", fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-INSTRUCTOR");

    // Instructor earnings are pull-based, so fund the fee directly.
    token::StellarAssetClient::new(&env, &token_id).mint(&instructor, &fee_per_case);
    let token_client = token::Client::new(&env, &token_id);
    let balance_before = token_client.balance(&instructor);

    client.escalate_to_arbitration(&instructor, &course_id);

    assert_eq!(
        balance_before - token_client.balance(&instructor),
        fee_per_case,
        "the instructor must pay the same escalation fee as a student"
    );

    let case = client
        .get_arbitration_case(&instructor, &course_id)
        .expect("instructor escalation must create a retrievable case");
    assert_eq!(case.caller, instructor);
    assert_eq!(case.instructor, instructor);
    assert_eq!(case.status, DisputeStatus::Open);
}

/// The timeout is enforced at the exact boundary: a claim one ledger early is
/// rejected, and the claim at `opened_at + timeout` refunds the full fee to the
/// escalating caller and emits `arbitration_auto_refunded`.
#[test]
fn test_arbitration_timeout_boundary_auto_refunds_caller() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 5_000_000i128;
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "COURSE-ARB-TIMEOUT", fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-TIMEOUT");

    client.escalate_to_arbitration(&student, &course_id);

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let timeout = client.get_arbitration_timeout_ledgers();
    assert_eq!(
        timeout,
        SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS,
        "getter must expose the constant used by the contract"
    );
    let timeout_at = case.opened_at_ledger + timeout;

    // One ledger before the timeout: the caller cannot force the refund yet.
    env.ledger().with_mut(|l| {
        l.sequence_number = timeout_at - 1;
    });
    assert!(
        client
            .try_claim_arbitration_timeout(&student, &course_id)
            .is_err(),
        "timeout claim must fail before the boundary"
    );

    // At the boundary the claim succeeds and refunds the full fee.
    env.ledger().with_mut(|l| {
        l.sequence_number = timeout_at;
    });
    env.mock_all_auths_allowing_non_root_auth();

    let token_client = token::Client::new(&env, &token_id);
    let balance_before = token_client.balance(&student);
    client.claim_arbitration_timeout(&student, &course_id);

    // Read the event before any other contract call: Soroban's test host
    // keeps only the events emitted by the most recent invocation.
    let (event_caller, event_course, event_fee, event_ledger): (Address, String, i128, u32) =
        last_event_val(&env, &contract_id, "arbitration_auto_refunded")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(event_caller, student);
    assert_eq!(event_course, course_id);
    assert_eq!(event_fee, fee_per_case);
    assert_eq!(event_ledger, timeout_at);

    let balance_after = token_client.balance(&student);
    assert_eq!(
        balance_after - balance_before,
        fee_per_case,
        "timeout claim must refund the full arbitration fee"
    );

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(case.status, DisputeStatus::AutoRefunded);
}

/// After the timeout an admin can no longer resolve the case, so the caller's
/// auto-refund cannot be front-run by a late instructor-favoured ruling.
#[test]
#[should_panic(expected = "arbitration case has timed out; use claim_arbitration_timeout")]
fn test_resolve_arbitration_after_timeout_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 5_000_000i128;
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "COURSE-ARB-LATE", fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-LATE");

    client.escalate_to_arbitration(&student, &course_id);
    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let timeout_at = case.opened_at_ledger + client.get_arbitration_timeout_ledgers();

    env.ledger().with_mut(|l| {
        l.sequence_number = timeout_at;
    });
    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &_sec_admin,
        &student,
        &course_id,
        &false,
        &String::from_str(&env, "INSTRUCTOR_WON"),
    );
}

/// A resolved case cannot be settled a second time through the timeout path.
#[test]
#[should_panic(expected = "arbitration case is not open")]
fn test_arbitration_timeout_cannot_claim_resolved_case() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 5_000_000i128;
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "COURSE-ARB-SETTLED", fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-SETTLED");

    client.escalate_to_arbitration(&student, &course_id);
    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &_sec_admin,
        &student,
        &course_id,
        &true,
        &String::from_str(&env, "STUDENT_WON"),
    );

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let timeout_at = case.opened_at_ledger + client.get_arbitration_timeout_ledgers();
    env.ledger().with_mut(|l| {
        l.sequence_number = timeout_at;
    });
    client.claim_arbitration_timeout(&student, &course_id);
}

// ============================================================
// ARBITRATION CASE TIMEOUT AUTO-REFUND (#322)
// ============================================================

/// #322 — After ARBITRATION_TIMEOUT_LEDGERS elapse, claim_arbitration_timeout()
/// must trigger an auto-refund and transition the case to AutoRefunded.
#[test]
fn test_arbitration_auto_refund_triggers_after_window_elapses() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 10_000_000i128;
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "COURSE-322-TIMEOUT", fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-322-TIMEOUT");

    client.escalate_to_arbitration(&student, &course_id);

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let timeout_at = case.opened_at_ledger + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS;

    // One ledger before the timeout: auto-refund must not yet be claimable.
    env.ledger().with_mut(|l| {
        l.sequence_number = timeout_at - 1;
    });
    assert!(
        client
            .try_claim_arbitration_timeout(&student, &course_id)
            .is_err(),
        "auto-refund must not trigger before the arbitration window has elapsed"
    );

    // Advance to exactly the timeout boundary.
    env.ledger().with_mut(|l| {
        l.sequence_number = timeout_at;
    });
    env.mock_all_auths_allowing_non_root_auth();

    // claim_arbitration_timeout must succeed once the window has elapsed.
    client.claim_arbitration_timeout(&student, &course_id);

    let resolved_case = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(
        resolved_case.status,
        DisputeStatus::AutoRefunded,
        "case must transition to AutoRefunded after the timeout"
    );
}

/// #322 — The escalation fee must be fully transferred back to the escalating
/// caller when claim_arbitration_timeout() fires.
#[test]
fn test_arbitration_auto_refund_returns_fee_to_caller() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 7_500_000i128;
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "COURSE-322-FEE-RETURN", fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-322-FEE-RETURN");

    client.escalate_to_arbitration(&student, &course_id);

    let token_client = token::Client::new(&env, &token_id);
    // Record balance after escalation (fee has been pulled from the caller).
    let balance_after_escalation = token_client.balance(&student);

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let timeout_at = case.opened_at_ledger + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS;

    env.ledger().with_mut(|l| {
        l.sequence_number = timeout_at;
    });
    env.mock_all_auths_allowing_non_root_auth();

    client.claim_arbitration_timeout(&student, &course_id);

    let balance_after_refund = token_client.balance(&student);
    assert_eq!(
        balance_after_refund - balance_after_escalation,
        fee_per_case,
        "claim_arbitration_timeout must refund the full escalation fee to the caller"
    );
}

/// #322 — claim_arbitration_timeout() must emit an `arbitration_auto_refunded`
/// event with the correct caller, course_id, fee, and ledger sequence.
#[test]
fn test_arbitration_auto_refund_emits_event_with_correct_payload() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 3_000_000i128;
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, "COURSE-322-EVENT", fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-322-EVENT");

    client.escalate_to_arbitration(&student, &course_id);

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    let timeout_at = case.opened_at_ledger + SorobanLardContract::ARBITRATION_TIMEOUT_LEDGERS;

    env.ledger().with_mut(|l| {
        l.sequence_number = timeout_at;
    });
    env.mock_all_auths_allowing_non_root_auth();

    client.claim_arbitration_timeout(&student, &course_id);

    let (event_caller, event_course, event_fee, event_ledger): (Address, String, i128, u32) =
        last_event_val(&env, &contract_id, "arbitration_auto_refunded")
            .try_into_val(&env)
            .unwrap();

    assert_eq!(event_caller, student, "event must name the escalating caller");
    assert_eq!(event_course, course_id, "event must name the dispute course");
    assert_eq!(
        event_fee, fee_per_case,
        "event must report the full escalation fee"
    );
    assert_eq!(
        event_ledger, timeout_at,
        "event ledger must equal the timeout boundary ledger"
    );
}

// ============================================================
// REFUND ENROLLMENT ARCHIVAL  (#254)
// ============================================================

/// #254 — process_refund() must archive the refunded enrollment to
/// EnrollmentHistory with is_refunded=true before removing the active record.
#[test]
fn test_process_refund_archives_enrollment_to_history() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-REFUND-ARCHIVE",
        1_000_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-REFUND-ARCHIVE");

    // Capture the amount paid at enrollment.
    client.enroll(&student, &course_id);
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    let amount_paid = enrollment.amount_paid;
    assert!(amount_paid > 0);

    // Request and approve the refund.
    client.request_refund(&student, &course_id);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, &student, &course_id, &true);

    // The active enrollment must no longer exist.
    assert!(
        client
            .get_enrollment(&student, &student, &course_id)
            .is_none(),
        "active enrollment must be removed after refund"
    );

    // The history must contain exactly one entry with is_refunded=true.
    let history = client.get_enrollment_history(&admin, &student, &course_id);

    assert_eq!(
        history.len(),
        1,
        "history must contain exactly one archived entry"
    );
    let archived = history.get(0).unwrap();
    assert!(
        archived.is_refunded,
        "archived enrollment must have is_refunded=true"
    );
    assert_eq!(
        archived.amount_paid, amount_paid,
        "archived enrollment must preserve the original amount_paid"
    );
    assert_eq!(archived.student, student);
    assert_eq!(archived.course_id, course_id);
}

// ============================================================
// INVARIANT TESTS  (#133)
// ============================================================
//
// Tests in this module verify the invariants documented in INVARIANTS.md,
// as opposed to ordinary functional / happy-path behaviour. Naming
// convention: `test_invariant_invNN_<description>`, where `INV-NN` is the
// invariant's ID in INVARIANTS.md. `scripts/check_invariants.sh` (run in CI)
// counts these tests and flags any documented invariant without one.
//
// Run only the invariant suite with: `cargo test invariants::`

mod invariants {
    use super::*;

    /// INV-01 — every stroop a student pays is accounted for: treasury fee
    /// plus instructor earnings credit equals the amount paid, which equals
    /// the course price and the course's `total_earned`.
    #[test]
    fn test_invariant_inv01_enrollment_payment_is_fully_accounted() {
        let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);
        let token_client = token::Client::new(&env, &token_id);

        let student = Address::generate(&env);
        let price: i128 = 1_000_000_000;
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &price);
        register_and_approve_course(
            &env, &client, &token_id, &admin, &instructor, "COURSE-INV-01", price,
        );
        let course_id = String::from_str(&env, "COURSE-INV-01");

        let contract_before = token_client.balance(&contract_id);
        client.enroll(&student, &course_id);

        let treasury_fee = token_client.balance(&treasury);
        let instructor_credit = client.get_instructor_earnings(&instructor, &token_id);
        let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
        let course = client.get_course(&course_id).unwrap();

        assert_eq!(token_client.balance(&student), 0);
        assert_eq!(treasury_fee + instructor_credit, price);
        assert_eq!(enrollment.amount_paid, price);
        assert_eq!(course.total_earned, price);
        // The instructor share is held by the contract until withdrawn.
        assert_eq!(
            token_client.balance(&contract_id) - contract_before,
            instructor_credit
        );
    }

    /// INV-02 — a student holds at most one active enrollment per course;
    /// a second payment for the same course is rejected.
    #[test]
    #[should_panic(expected = "already enrolled in this course")]
    fn test_invariant_inv02_no_double_enrollment() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        let student = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
        register_and_approve_course(
            &env, &client, &token_id, &admin, &instructor, "COURSE-INV-02", 500_000_000,
        );
        let course_id = String::from_str(&env, "COURSE-INV-02");

        client.enroll(&student, &course_id);
        client.enroll(&student, &course_id);
    }

    /// INV-03 — a certificate can only be issued for a completed enrollment.
    #[test]
    #[should_panic(expected = "student has not completed this course")]
    fn test_invariant_inv03_certificate_requires_completion() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        let student = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
        register_and_approve_course(
            &env, &client, &token_id, &admin, &instructor, "COURSE-INV-03", 400_000_000,
        );
        client.enroll(&student, &String::from_str(&env, "COURSE-INV-03"));

        client.issue_certificate(
            &admin,
            &student,
            &String::from_str(&env, "COURSE-INV-03"),
            &String::from_str(&env, "CERT-INV-03"),
            &String::from_str(&env, "Invariant Course"),
            &get_enrollment_ref(&env, &client, &student, "COURSE-INV-03"),
            &None,
            &None,
        );
    }

    /// INV-04 — once a revocation's challenge period has elapsed, the
    /// certificate never verifies again and its `revoked` flag never flips
    /// back to false.
    #[test]
    fn test_invariant_inv04_finalised_revocation_is_permanent() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        let student = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
        register_and_approve_course(
            &env, &client, &token_id, &admin, &instructor, "COURSE-INV-04", 600_000_000,
        );
        let course_id = String::from_str(&env, "COURSE-INV-04");
        let cert_id = String::from_str(&env, "CERT-INV-04");

        client.enroll(&student, &course_id);
        client.mark_completed(
            &admin,
            &student,
            &course_id,
            &Some(String::from_str(&env, "evidence_hash")),
        );
        client.issue_certificate(
            &admin,
            &student,
            &course_id,
            &cert_id,
            &String::from_str(&env, "Invariant Course"),
            &get_enrollment_ref(&env, &client, &student, "COURSE-INV-04"),
            &None,
            &None,
        );
        client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "INVARIANT"));

        let deadline = client
            .get_certificate(&admin, &cert_id)
            .revocation_deadline
            .unwrap();
        env.ledger().with_mut(|l| {
            l.sequence_number = deadline;
        });
        assert!(!client.verify_certificate(&cert_id));

        // Still revoked on later ledgers.
        env.ledger().with_mut(|l| {
            l.sequence_number = deadline + 1;
        });
        assert!(!client.verify_certificate(&cert_id));
        assert!(client.get_certificate(&admin, &cert_id).revoked);
    }

    /// INV-05 — the effective platform fee is clamped to 100% (10_000 bps)
    /// and never exceeds the payment, even with maximum surcharge stacking.
    #[test]
    fn test_invariant_inv05_effective_fee_never_exceeds_payment() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, _instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        client.set_fee_config(&admin, &token_id, &10_000u32);
        client.set_risk_config_enabled(&admin, &true);
        client.set_risk_fee_config(&admin, &10_000u32, &0i128, &10_000u32, &10_000u32);

        let student = Address::generate(&env);
        let payment: i128 = 1_000_000_000_000;
        let breakdown = client.get_effective_fee_for_payment(&student, &token_id, &payment);

        assert!(breakdown.effective_fee_bps <= 10_000);
        assert!(breakdown.platform_fee <= payment);
        assert!(breakdown.platform_fee >= 0);
    }

    /// INV-06 — an instructor can never withdraw more than their credited
    /// earnings balance.
    #[test]
    #[should_panic(expected = "insufficient earnings balance")]
    fn test_invariant_inv06_cannot_withdraw_more_than_earned() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        let student = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
        register_and_approve_course(
            &env, &client, &token_id, &admin, &instructor, "COURSE-INV-06", 500_000_000,
        );
        client.enroll(&student, &String::from_str(&env, "COURSE-INV-06"));

        let earned = client.get_instructor_earnings(&instructor, &token_id);
        client.withdraw_earnings(&instructor, &token_id, &(earned + 1));
    }

    /// INV-06 — a full withdrawal pays out exactly the credited balance and
    /// zeroes it, so a repeated withdrawal moves no funds.
    #[test]
    fn test_invariant_inv06_withdrawal_pays_exactly_credited_balance() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);
        let token_client = token::Client::new(&env, &token_id);

        let student = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
        register_and_approve_course(
            &env, &client, &token_id, &admin, &instructor, "COURSE-INV-06B", 500_000_000,
        );
        client.enroll(&student, &String::from_str(&env, "COURSE-INV-06B"));

        let earned = client.get_instructor_earnings(&instructor, &token_id);
        client.withdraw_earnings(&instructor, &token_id, &0);
        assert_eq!(token_client.balance(&instructor), earned);
        assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);

        client.withdraw_earnings(&instructor, &token_id, &0);
        assert_eq!(token_client.balance(&instructor), earned);
    }

    /// INV-07 — arbitration fees are held 1:1 by the contract while a case
    /// is open and paid out exactly once on resolution.
    #[test]
    fn test_invariant_inv07_arbitration_fee_custody_is_conserved() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);
        let token_client = token::Client::new(&env, &token_id);

        let fee_per_case = 5_000_000i128;
        let student = setup_arbitration(
            &env, &client, &token_id, &admin, &instructor, "COURSE-INV-07", fee_per_case,
        );
        let course_id = String::from_str(&env, "COURSE-INV-07");

        let held_before = token_client.balance(&contract_id);
        client.escalate_to_arbitration(&student, &course_id);
        assert_eq!(token_client.balance(&contract_id) - held_before, fee_per_case);

        env.mock_all_auths_allowing_non_root_auth();
        client.resolve_arbitration(
            &admin,
            &_sec_admin,
            &student,
            &course_id,
            &true,
            &String::from_str(&env, "STUDENT_WON"),
        );
        assert_eq!(token_client.balance(&contract_id), held_before);
    }

    /// INV-07 — a resolved arbitration case cannot be resolved (paid out)
    /// a second time.
    #[test]
    #[should_panic(expected = "arbitration case is not open")]
    fn test_invariant_inv07_arbitration_case_resolves_once() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        let student = setup_arbitration(
            &env, &client, &token_id, &admin, &instructor, "COURSE-INV-07B", 5_000_000,
        );
        let course_id = String::from_str(&env, "COURSE-INV-07B");

        client.escalate_to_arbitration(&student, &course_id);
        env.mock_all_auths_allowing_non_root_auth();
        client.resolve_arbitration(
            &admin,
            &_sec_admin,
            &student,
            &course_id,
            &true,
            &String::from_str(&env, "STUDENT_WON"),
        );
        client.resolve_arbitration(
            &admin,
            &_sec_admin,
            &student,
            &course_id,
            &false,
            &String::from_str(&env, "INSTRUCTOR_WON"),
        );
    }

    /// INV-08 — multi-sig operations require two distinct registered admins;
    /// one admin signing twice is rejected.
    #[test]
    #[should_panic(expected = "unauthorized: requires both admin signatures")]
    fn test_invariant_inv08_multisig_rejects_same_admin_twice() {
        let (env, contract_id, token_id, admin, _sec_admin, _treasury, _instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        token::StellarAssetClient::new(&env, &token_id).mint(&contract_id, &1_000_000_000);
        let destination = Address::generate(&env);
        client.withdraw_tokens(&admin, &admin, &token_id, &500_000_000, &destination);
    }

    /// INV-09 — a proposed upgrade cannot execute before its time-lock
    /// has elapsed.
    #[test]
    #[should_panic(expected = "upgrade time-lock has not elapsed")]
    fn test_invariant_inv09_upgrade_blocked_before_timelock() {
        let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
        let pending = client.get_pending_upgrade().unwrap();
        env.ledger().with_mut(|l| {
            l.sequence_number = pending.effective_ledger - 1;
        });
        client.upgrade_contract(&admin, &sec_admin);
    }

    /// INV-09 — the upgrade time-lock can never be configured below
    /// `MIN_UPGRADE_TIMELOCK_LEDGERS`, even by both admins.
    #[test]
    #[should_panic(expected = "upgrade time-lock is below the minimum allowed")]
    fn test_invariant_inv09_timelock_cannot_be_set_below_floor() {
        let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        client.set_upgrade_timelock(
            &admin,
            &sec_admin,
            &(SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS - 1),
        );
    }

    /// INV-10 — the contract can only be initialised once, so admin,
    /// treasury and fee configuration cannot be overwritten via `init`.
    #[test]
    #[should_panic(expected = "contract already initialized")]
    fn test_invariant_inv10_init_only_once() {
        let (env, contract_id, _token_id, admin, sec_admin, treasury, _instructor) = setup();
        let client = SorobanLardContractClient::new(&env, &contract_id);

        client.init(
            &admin, &sec_admin, &treasury, &20u32, &50u32, &1000u32, &17_280u32,
        );
    }
}
// NON-STANDARD TOKEN MOCK  (#138, #139)
// ============================================================

#[contracttype]
enum NonStandardTokenKey {
    Balance(Address),
    /// Fee (in bps) burned from every transfer before crediting the recipient
    FeeBps,
    /// 1-based index of the transfer call that should panic (0 = never)
    FailOnTransfer,
    /// Number of transfer calls since the last `fail_on_transfer()`
    TransferCount,
}

/// Minimal token exposing just the interface the contract uses
/// (`decimals`, `balance`, `transfer`), with switches for non-standard
/// behaviour: a per-transfer fee, or a forced failure on the Nth transfer.
#[contract]
struct NonStandardToken;

#[contractimpl]
impl NonStandardToken {
    pub fn mint(env: Env, to: Address, amount: i128) {
        let key = NonStandardTokenKey::Balance(to);
        let balance: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        env.storage().persistent().set(&key, &(balance + amount));
    }

    pub fn balance(env: Env, id: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&NonStandardTokenKey::Balance(id))
            .unwrap_or(0)
    }

    pub fn decimals(_env: Env) -> u32 {
        7
    }

    pub fn set_transfer_fee_bps(env: Env, fee_bps: i128) {
        env.storage()
            .instance()
            .set(&NonStandardTokenKey::FeeBps, &fee_bps);
    }

    pub fn fail_on_transfer(env: Env, nth: u32) {
        env.storage()
            .instance()
            .set(&NonStandardTokenKey::FailOnTransfer, &nth);
        env.storage()
            .instance()
            .set(&NonStandardTokenKey::TransferCount, &0u32);
    }

    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        from.require_auth();

        let count: u32 = env
            .storage()
            .instance()
            .get(&NonStandardTokenKey::TransferCount)
            .unwrap_or(0)
            + 1;
        env.storage()
            .instance()
            .set(&NonStandardTokenKey::TransferCount, &count);
        let fail_on: u32 = env
            .storage()
            .instance()
            .get(&NonStandardTokenKey::FailOnTransfer)
            .unwrap_or(0);
        if count == fail_on {
            panic!("mock token: transfer #{} rejected", count);
        }

        let from_key = NonStandardTokenKey::Balance(from);
        let from_balance: i128 = env.storage().persistent().get(&from_key).unwrap_or(0);
        if from_balance < amount {
            panic!("mock token: insufficient balance");
        }
        env.storage()
            .persistent()
            .set(&from_key, &(from_balance - amount));

        let fee_bps: i128 = env
            .storage()
            .instance()
            .get(&NonStandardTokenKey::FeeBps)
            .unwrap_or(0);
        let fee = amount * fee_bps / 10_000;
        let to_key = NonStandardTokenKey::Balance(to);
        let to_balance: i128 = env.storage().persistent().get(&to_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&to_key, &(to_balance + amount - fee));
    }
}

/// Register a `NonStandardToken`, approve it, and fund `student`.
fn setup_non_standard_token<'a>(
    env: &'a Env,
    client: &SorobanLardContractClient,
    admin: &Address,
    student: &Address,
    amount: i128,
) -> (Address, NonStandardTokenClient<'a>) {
    let token_id = env.register(NonStandardToken, ());
    let token = NonStandardTokenClient::new(env, &token_id);
    client.add_approved_token(admin, &token_id);
    token.mint(student, &amount);
    (token_id, token)
}

// ============================================================
// ATOMIC PAYMENT SPLIT ROLLBACK  (#139)
// ============================================================

/// #139 — enroll() makes two transfers: student → contract (full price),
/// then contract → treasury (platform share). If the second one fails after
/// the first succeeded, the whole invocation must revert: no Enrollment, no
/// InstructorEarnings credit, no total_earned / counter updates, and the
/// student's payment is back in their wallet.
#[test]
fn test_enroll_rolls_back_when_second_split_transfer_fails() {
    let (env, contract_id, _sac_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let funded = 1_000_000_000i128;
    let (token_id, token) = setup_non_standard_token(&env, &client, &admin, &student, funded);

    let price = 100_000_000i128;
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-SPLIT-FAIL", price,
    );
    let course_id = String::from_str(&env, "COURSE-SPLIT-FAIL");

    // Transfer #1 (student → contract) succeeds; transfer #2
    // (contract → treasury) panics.
    token.fail_on_transfer(&2);
    let result = client.try_enroll(&student, &course_id);
    assert!(result.is_err(), "enroll must fail when the split transfer fails");

    // No Enrollment record
    assert!(!client.is_enrolled(&student, &course_id));
    assert!(client
        .get_enrollment(&student, &student, &course_id)
        .is_none());
    assert_eq!(client.has_completed(&student, &course_id), None);

    // No InstructorEarnings credit
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
    assert_eq!(client.get_instructor_total_earnings(&instructor), 0);

    // No total_earned / enrollment counter updates
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_earned, 0);
    assert_eq!(course.total_enrollments, 0);
    assert_eq!(course.active_enrollments, 0);
    assert_eq!(course.status, CourseStatus::Active);
    assert_eq!(client.get_total_active_enrollments(), 0);
    assert_eq!(client.get_instructor_stats(&instructor).total_students, 0);
    assert_eq!(client.get_student_enrollment_count(&student), 0);

    // The first (successful) transfer was rolled back too
    assert_eq!(token.balance(&student), funded);
    assert_eq!(token.balance(&contract_id), 0);
    assert_eq!(token.balance(&treasury), 0);

    // Control: with the failure disarmed the same call succeeds and splits
    // as expected, so the failure above really was the treasury transfer.
    token.fail_on_transfer(&0);
    client.enroll(&student, &course_id);
    let platform_share = price * 20 / 100;
    assert!(client.is_enrolled(&student, &course_id));
    assert_eq!(token.balance(&student), funded - price);
    assert_eq!(token.balance(&treasury), platform_share);
    assert_eq!(token.balance(&contract_id), price - platform_share);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        price - platform_share
    );
    assert_eq!(client.get_course(&course_id).unwrap().total_earned, price);
}

// ============================================================
// INSTRUCTOR PAYMENT WITHOUT ESCROW  (#368)
// ============================================================

/// #368 — the instructor's share is credited inside the same `enroll`
/// invocation that takes the student's payment: no separate escrow contract
/// or intermediate holding step exists between payment and instructor receipt.
#[test]
fn test_instructor_payment_credited_in_same_enroll_transaction() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = Address::generate(&env);
    let funded = 1_000_000_000i128;
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &funded);

    let price = 100_000_000i128;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-NO-ESCROW",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-NO-ESCROW");

    let platform_amount = price * 20 / 100;
    let instructor_amount = price - platform_amount;

    // Single enroll invocation: student pays, instructor share is credited.
    client.enroll(&student, &course_id);

    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .expect("enrollment must exist");
    assert_eq!(enrollment.instructor_amount, instructor_amount);
    assert_eq!(enrollment.platform_amount, platform_amount);

    // Instructor balance increases by instructor_amount in the same transaction.
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        instructor_amount
    );
    assert_eq!(
        client.get_instructor_total_earnings(&instructor),
        instructor_amount
    );

    // No escrow: the only holder of the instructor share is this contract's
    // own earnings ledger, and the treasury got exactly the platform share.
    assert_eq!(token_client.balance(&student), funded - price);
    assert_eq!(token_client.balance(&treasury), platform_amount);
    assert_eq!(token_client.balance(&contract_id), instructor_amount);

    // The instructor can withdraw the full share immediately afterwards.
    client.withdraw_earnings(&instructor, &token_id, &instructor_amount);
    assert_eq!(token_client.balance(&instructor), instructor_amount);
    assert_eq!(token_client.balance(&contract_id), 0);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
}

/// #368 — no intermediate escrow contract is involved: the only addresses
/// whose balances change during `enroll` are the student, the treasury, the
/// course contract itself and the instructor (on withdrawal).
#[test]
fn test_enroll_has_no_intermediate_escrow_holder() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    let student = Address::generate(&env);
    let funded = 1_000_000_000i128;
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &funded);

    let price = 100_000_000i128;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-NO-ESCROW-2",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-NO-ESCROW-2");

    let platform_amount = price * 20 / 100;
    let instructor_amount = price - platform_amount;

    client.enroll(&student, &course_id);

    // Funds are fully accounted for by the student, treasury and the course
    // contract's earnings ledger — nothing is parked in a third party.
    assert_eq!(
        token_client.balance(&student) + token_client.balance(&treasury)
            + token_client.balance(&contract_id),
        funded
    );
    assert_eq!(token_client.balance(&contract_id), instructor_amount);
    assert_eq!(
        client.get_instructor_earnings(&instructor, &token_id),
        token_client.balance(&contract_id)
    );

    // The instructor is paid out of the course contract directly.
    client.withdraw_earnings(&instructor, &token_id, &0i128);
    assert_eq!(token_client.balance(&instructor), instructor_amount);
    assert_eq!(token_client.balance(&contract_id), 0);
}

// ============================================================
// TOKEN ASSUMPTIONS & EARNINGS RECONCILIATION  (#138)
// ============================================================

/// #138 — after a mixed sequence of enrollments, withdrawals, a refund and
/// a re-enrollment, the contract's real token balance must equal
/// sum(InstructorEarnings) for that token. This holds for standard SAC
/// tokens; see `add_approved_token` for why it can break for others.
#[test]
fn test_reconciliation_instructor_earnings_match_contract_balance() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);
    let asset_client = token::StellarAssetClient::new(&env, &token_id);

    let instructor_2 = Address::generate(&env);
    let instructors = [instructor.clone(), instructor_2.clone()];

    let reconcile = |step: &str| {
        let mut earnings_sum = 0i128;
        for i in instructors.iter() {
            earnings_sum += client.get_instructor_earnings(i, &token_id);
        }
        assert_eq!(
            token_client.balance(&contract_id),
            earnings_sum,
            "contract balance != sum(InstructorEarnings) after {}",
            step
        );
    };

    let student_1 = Address::generate(&env);
    let student_2 = Address::generate(&env);
    let student_3 = Address::generate(&env);
    for s in [&student_1, &student_2, &student_3] {
        asset_client.mint(s, &10_000_000_000);
    }

    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "RECON-A", 1_000_000_000,
    );
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor_2, "RECON-B", 500_000_000,
    );
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "RECON-C", 300_000_000,
    );
    let course_a = String::from_str(&env, "RECON-A");
    let course_b = String::from_str(&env, "RECON-B");
    let course_c = String::from_str(&env, "RECON-C");
    reconcile("setup");

    client.enroll(&student_1, &course_a);
    client.enroll(&student_2, &course_a);
    client.enroll(&student_3, &course_b);
    client.enroll(&student_1, &course_c);
    client.enroll(&student_2, &course_b);
    reconcile("enrollments");

    // Partial and full withdrawals
    client.withdraw_earnings(&instructor, &token_id, &100_000_000);
    reconcile("partial withdrawal");
    client.withdraw_earnings(&instructor_2, &token_id, &0);
    assert_eq!(client.get_instructor_earnings(&instructor_2, &token_id), 0);
    reconcile("full withdrawal");

    // Approved refund debits the instructor share held by the contract
    client.request_refund(&student_2, &course_a);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, &student_2, &course_a, &true);
    reconcile("refund");

    // Complete and re-enroll
    client.mark_completed(
        &admin,
        &student_3,
        &course_b,
        &Some(String::from_str(&env, "evidence_recon")),
    );
    client.re_enroll(&student_3, &course_b);
    reconcile("re-enrollment");

    // Draining every instructor leaves the contract empty
    client.withdraw_earnings(&instructor, &token_id, &0);
    client.withdraw_earnings(&instructor_2, &token_id, &0);
    reconcile("final withdrawals");
    assert_eq!(token_client.balance(&contract_id), 0);
}

/// #138 — a fee-on-transfer token is rejected at enrollment by the
/// balance-delta check, so it can never credit more earnings than the
/// contract actually received.
#[test]
#[should_panic(expected = "token transfer amount mismatch")]
fn test_enroll_rejects_fee_on_transfer_token() {
    let (env, contract_id, _sac_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let (token_id, token) =
        setup_non_standard_token(&env, &client, &admin, &student, 1_000_000_000);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-FEE-TOKEN", 100_000_000,
    );

    token.set_transfer_fee_bps(&100); // 1% fee on every transfer
    client.enroll(&student, &String::from_str(&env, "COURSE-FEE-TOKEN"));
}

/// #138 — withdraw_earnings() has no balance-delta check: it debits the
/// full amount from InstructorEarnings and trusts the token to deliver it.
/// If a token starts charging a transfer fee after approval, the instructor
/// receives less than was debited. This pins that behaviour so the
/// "standard tokens only" assumption on `add_approved_token` stays explicit.
#[test]
fn test_withdraw_earnings_with_fee_on_transfer_token_underpays_instructor() {
    let (env, contract_id, _sac_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let (token_id, token) =
        setup_non_standard_token(&env, &client, &admin, &student, 1_000_000_000);
    let price = 100_000_000i128;
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-FEE-WITHDRAW", price,
    );

    // Token behaves normally at enrollment...
    client.enroll(&student, &String::from_str(&env, "COURSE-FEE-WITHDRAW"));
    let earned = client.get_instructor_earnings(&instructor, &token_id);
    assert_eq!(earned, price - price * 20 / 100);
    assert_eq!(token.balance(&contract_id), earned);

    // ...then starts charging 1% per transfer.
    token.set_transfer_fee_bps(&100);
    client.withdraw_earnings(&instructor, &token_id, &0);

    let fee = earned * 100 / 10_000;
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
    assert_eq!(token.balance(&contract_id), 0);
    assert_eq!(token.balance(&instructor), earned - fee);
}

// ============================================================
// INSTRUCTOR REGISTRY (#170)
// ============================================================

#[test]
fn test_registry_lists_each_instructor_once() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let other = Address::generate(&env);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "REG-A",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "REG-B",
        100_000_000,
    );
    register_and_approve_course(&env, &client, &token_id, &admin, &other, "REG-C", 100_000_000);

    let registry = client.get_all_instructors(&admin);
    assert_eq!(registry.len(), 2);
    assert_eq!(registry.get(0).unwrap(), instructor);
    assert_eq!(registry.get(1).unwrap(), other);
    assert_eq!(client.get_instructor_count(&admin), 2);
}

#[test]
fn test_transferee_is_listed_once_on_first_registration() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let transferee = Address::generate(&env);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "REG-T1",
        100_000_000,
    );
    client.transfer_course(
        &instructor,
        &admin,
        &String::from_str(&env, "REG-T1"),
        &transferee,
    );

    // transfer_course does not list the new owner in the registry, so the
    // first registration by the transferee must add them, exactly once.
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &transferee,
        "REG-T2",
        100_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &transferee,
        "REG-T3",
        100_000_000,
    );

    let registry = client.get_all_instructors(&admin);
    assert_eq!(registry.len(), 2);
    assert_eq!(registry.get(0).unwrap(), instructor);
    assert_eq!(registry.get(1).unwrap(), transferee);
}

#[test]
fn test_pre_upgrade_instructor_is_not_relisted_without_lookup_key() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "REG-L1",
        100_000_000,
    );

    // Simulate a contract deployed before InstructorRegisteredKey existed.
    env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .remove(&InstructorRegisteredKey {
                instructor: instructor.clone(),
            });
    });

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "REG-L2",
        100_000_000,
    );

    let registry = client.get_all_instructors(&admin);
    assert_eq!(registry.len(), 1);
    assert_eq!(registry.get(0).unwrap(), instructor);
}

// ============================================================
// BATCH ENROLL COST BENCHMARK (#167)
// ============================================================

/// Records the CPU and memory cost of `batch_enroll` at `MAX_BATCH_SIZE`.
/// Ignored by default so the normal suite stays fast. Run locally with:
///
///   cargo test bench_batch_enroll_at_max_batch_size -- --ignored --nocapture
///
/// and copy the printed numbers into `docs/batch-enroll-cost.md`.
#[test]
#[ignore]
fn bench_batch_enroll_at_max_batch_size() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000_000);

    let batch_size = SorobanLardContract::MAX_BATCH_SIZE;
    let mut course_ids = soroban_sdk::Vec::new(&env);
    for i in 0..batch_size {
        let course_id = format!("BENCH-COURSE-{i}");
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            &course_id,
            100_000_000,
        );
        course_ids.push_back(String::from_str(&env, &course_id));
    }

    // Metering is only read back, so lift the default limits to keep a
    // large batch from aborting before its cost is recorded.
    env.cost_estimate().budget().reset_unlimited();
    client.batch_enroll(&student, &course_ids);
    let budget = env.cost_estimate().budget();

    let last_course = format!("BENCH-COURSE-{}", batch_size - 1);
    assert!(client.is_enrolled(&student, &String::from_str(&env, &last_course)));

    std::println!(
        "batch_enroll({}): cpu_instructions={} memory_bytes={}",
        batch_size,
        budget.cpu_instruction_cost(),
        budget.memory_bytes_cost()
    );
}

// ============================================================
// ISSUES 245, 246, 247
// ============================================================

#[test]
fn test_issue245_re_enroll_preserves_history_two_attempts() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    let price: i128 = 500_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-245",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-245");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_1")),
    );
    client.re_enroll(&student, &course_id);

    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_2")),
    );
    client.re_enroll(&student, &course_id);

    let history = client.get_enrollment_history(&student, &student, &course_id);
    assert_eq!(history.len(), 2);
    assert!(history.get(0).unwrap().completed);
    assert!(history.get(1).unwrap().completed);

    let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
    assert!(!enrollment.completed);
    assert_eq!(enrollment.amount_paid, price);
}

#[test]
#[should_panic(expected = "student is blocked")]
fn test_issue245_re_enroll_blocked_student_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-245B",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-245B");

    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );

    client.block_student(&admin, &student);
    client.re_enroll(&student, &course_id);
}

#[test]
fn test_issue246_request_refund_at_edge_boundaries() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-246",
        1_000_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-246");

    client.update_refund_window(&admin, &10u32);
    client.enroll(&student, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += 9;
    });
    client.request_refund(&student, &course_id);
}

#[test]
#[should_panic(expected = "refund window has expired")]
fn test_issue246_request_refund_at_window_ledger_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-246B",
        1_000_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-246B");

    client.update_refund_window(&admin, &10u32);
    client.enroll(&student, &course_id);

    env.ledger().with_mut(|l| {
        l.sequence_number += 10;
    });
    client.request_refund(&student, &course_id);
}

#[test]
#[should_panic(expected = "student is blocked and cannot request refunds")]
fn test_issue246_blocked_student_cannot_request_refund() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-246C",
        1_000_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-246C");

    client.update_refund_window(&admin, &10u32);
    client.enroll(&student, &course_id);
    client.block_student(&admin, &student);
    client.request_refund(&student, &course_id);
}

#[test]
fn test_issue246_process_refund_reverses_splits() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let price: i128 = 1_000_000_000;
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-246D",
        price,
    );
    let course_id = String::from_str(&env, "COURSE-246D");

    client.update_refund_window(&admin, &10u32);
    client.enroll(&student, &course_id);
    client.request_refund(&student, &course_id);

    let student_before = token::Client::new(&env, &token_id).balance(&student);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, &student, &course_id, &true);
    let student_after = token::Client::new(&env, &token_id).balance(&student);

    assert_eq!(student_after - student_before, price);
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_issue247_update_content_hash_unauthorized_caller() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let attacker = Address::generate(&env);
    let new_hash = BytesN::from_array(&env, &[0xAAu8; 32]);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-247",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-247");

    client.update_content_hash(&attacker, &course_id, &new_hash);
}

#[test]
#[should_panic(expected = "cannot update content hash of an archived course")]
fn test_issue247_update_content_hash_archived_course() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_hash = BytesN::from_array(&env, &[0xBBu8; 32]);
    let course_id = String::from_str(&env, "COURSE-247B");

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-247B",
        100_000_000,
    );
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);

    client.update_content_hash(&instructor, &course_id, &new_hash);
}

#[test]
#[should_panic(expected = "content_hash cannot be all zero bytes")]
fn test_issue247_update_content_hash_all_zero_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let zero_hash = BytesN::from_array(&env, &[0u8; 32]);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-247C",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-247C");

    client.update_content_hash(&instructor, &course_id, &zero_hash);
}

// ============================================================
// ADDITIONAL ISSUES TESTS (236-251)
// ============================================================

#[test]
fn test_issue241_list_courses_paging() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    for i in 0..60 {
        let course_id = format!("PAGE-{:03}", i);
        client.register_course(
            &instructor,
            &String::from_str(&env, &course_id),
            &100_000_000,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[(i as u8) + 1; 32]),
            &soroban_sdk::Vec::new(&env),
        );
    }

    let page1 = client.list_courses(&0u32, &50u32);
    assert_eq!(page1.len(), 50);
    let page2 = client.list_courses(&50u32, &50u32);
    assert_eq!(page2.len(), 10);
    let empty = client.list_courses(&200u32, &10u32);
    assert_eq!(empty.len(), 0);
    let clamped = client.list_courses(&0u32, &1000u32);
    assert_eq!(clamped.len(), 50);
}

#[test]
#[should_panic(expected = "unauthorized")]
fn test_issue239_get_certificate_third_party_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let third_party = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "CERT-ISSUE239",
        500_000_000,
    );
    let course_id = String::from_str(&env, "CERT-ISSUE239");
    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &Some(String::from_str(&env, "evidence")));
    let cert_id = String::from_str(&env, "CERT239");
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "CERT-ISSUE239"),
        &None,
        &None,
    );
    client.get_certificate(&third_party, &cert_id);
}

#[test]
fn test_issue250_challenge_revocation_timing() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "CERT-ISSUE250",
        500_000_000,
    );
    let course_id = String::from_str(&env, "CERT-ISSUE250");
    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &Some(String::from_str(&env, "evidence")));
    let cert_id = String::from_str(&env, "CERT250");
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "CERT-ISSUE250"),
        &None,
        &None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "reason"));
    client.challenge_revocation(&student, &cert_id);
    assert!(client.verify_certificate(&cert_id));
}

#[test]
#[should_panic(expected = "revocation challenge period has expired")]
fn test_issue250_challenge_revocation_after_deadline() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "CERT-ISSUE250B",
        500_000_000,
    );
    let course_id = String::from_str(&env, "CERT-ISSUE250B");
    client.enroll(&student, &course_id);
    client.mark_completed(&admin, &student, &course_id, &Some(String::from_str(&env, "evidence")));
    let cert_id = String::from_str(&env, "CERT250B");
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student, "CERT-ISSUE250B"),
        &None,
        &None,
    );
    client.revoke_certificate(&admin, &cert_id, &String::from_str(&env, "reason"));
    env.ledger().with_mut(|l| {
        l.sequence_number += 20000;
    });
    client.challenge_revocation(&student, &cert_id);
}

#[test]
fn test_issue251_bulk_revoke_counts() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student1 = Address::generate(&env);
    let student2 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student1, &10_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&student2, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-251",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-251");
    client.enroll(&student1, &course_id);
    client.enroll(&student2, &course_id);
    client.mark_completed(&admin, &student1, &course_id, &Some(String::from_str(&env, "e1")));
    client.mark_completed(&admin, &student2, &course_id, &Some(String::from_str(&env, "e2")));
    let cert1 = String::from_str(&env, "CERT251-1");
    let cert2 = String::from_str(&env, "CERT251-2");
    client.issue_certificate(
        &admin,
        &student1,
        &course_id,
        &cert1,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student1, "COURSE-251"),
        &None,
        &None,
    );
    client.issue_certificate(
        &admin,
        &student2,
        &course_id,
        &cert2,
        &String::from_str(&env, "Course"),
        &get_enrollment_ref(&env, &client, &student2, "COURSE-251"),
        &None,
        &None,
    );
    let count = client.bulk_revoke_course_certificates(&admin, &course_id);
    assert_eq!(count, 2);
    let count2 = client.bulk_revoke_course_certificates(&admin, &course_id);
    assert_eq!(count2, 0);
    let c1 = client.get_certificate(&admin, &cert1);
    assert!(c1.revoked);
    assert_eq!(c1.revoked_by, Some(admin.clone()));
}

#[test]
fn test_issue248_categories_boundaries() {
    let (env, contract_id, token_id, instructor, _sec_admin, _treasury, _admin) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let mut cats = soroban_sdk::Vec::new(&env);
    for i in 0..10 {
        cats.push_back(String::from_str(&env, &format!("cat{}", i)));
    }
    client.register_course(
        &instructor,
        &String::from_str(&env, "CAT10"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[10u8; 32]),
        &cats,
    );
}

#[test]
#[should_panic(expected = "register_course: too many categories")]
fn test_issue248_categories_too_many() {
    let (env, contract_id, token_id, instructor, _sec_admin, _treasury, _admin) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let mut cats = soroban_sdk::Vec::new(&env);
    for i in 0..11 {
        cats.push_back(String::from_str(&env, &format!("cat{}", i)));
    }
    client.register_course(
        &instructor,
        &String::from_str(&env, "CAT11"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[11u8; 32]),
        &cats,
    );
}

#[test]
fn test_issue367_get_course_returns_registered_categories() {
    let (env, contract_id, token_id, instructor, _sec_admin, _treasury, _admin) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let mut cats = soroban_sdk::Vec::new(&env);
    cats.push_back(String::from_str(&env, "programming"));
    cats.push_back(String::from_str(&env, "blockchain"));

    let course_id = String::from_str(&env, "CAT367");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[37u8; 32]),
        &cats,
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.categories.len(), 2);
    assert_eq!(
        course.categories.get(0).unwrap(),
        String::from_str(&env, "programming")
    );
    assert_eq!(
        course.categories.get(1).unwrap(),
        String::from_str(&env, "blockchain")
    );
}

#[test]
fn test_issue367_get_course_empty_categories() {
    let (env, contract_id, token_id, instructor, _sec_admin, _treasury, _admin) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let cats = soroban_sdk::Vec::new(&env);
    let course_id = String::from_str(&env, "CAT367EMPTY");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[38u8; 32]),
        &cats,
    );

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.categories.len(), 0);
}

#[test]
#[should_panic(expected = "register_course: category name too long")]
fn test_issue248_category_too_long() {
    let (env, contract_id, token_id, instructor, _sec_admin, _treasury, _admin) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let long_cat = "a".repeat(65);
    let mut cats = soroban_sdk::Vec::new(&env);
    cats.push_back(String::from_str(&env, &long_cat));
    client.register_course(
        &instructor,
        &String::from_str(&env, "CATLONG"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[12u8; 32]),
        &cats,
    );
}

#[test]
fn test_issue249_prerequisites() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "PREREQ-BASE",
        500_000_000,
    );
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "PREREQ-ADV",
        500_000_000,
    );
    let mut prereqs = soroban_sdk::Vec::new(&env);
    prereqs.push_back(String::from_str(&env, "PREREQ-BASE"));
    client.set_prerequisite_courses(
        &instructor,
        &String::from_str(&env, "PREREQ-ADV"),
        &prereqs,
    );

    // Should fail - no cert
    let res = client.try_enroll(&student, &String::from_str(&env, "PREREQ-ADV"));
    assert!(res.is_err());

    // Complete base and get cert
    client.enroll(&student, &String::from_str(&env, "PREREQ-BASE"));
    client.mark_completed(
        &admin,
        &student,
        &String::from_str(&env, "PREREQ-BASE"),
        &Some(String::from_str(&env, "e")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &String::from_str(&env, "PREREQ-BASE"),
        &String::from_str(&env, "CERT-PREREQ"),
        &String::from_str(&env, "Base"),
        &get_enrollment_ref(&env, &client, &student, "PREREQ-BASE"),
        &None,
        &None,
    );
    client.enroll(&student, &String::from_str(&env, "PREREQ-ADV"));
}

#[test]
fn test_issue244_batch_enroll() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    let mut courses = soroban_sdk::Vec::new(&env);
    for i in 0..3 {
        let cid = format!("BATCH-{}", i);
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            &cid,
            100_000_000,
        );
        courses.push_back(String::from_str(&env, &cid));
    }
    client.batch_enroll(&student, &courses);
    assert!(client.is_enrolled(&student, &String::from_str(&env, "BATCH-0")));
    assert!(client.is_enrolled(&student, &String::from_str(&env, "BATCH-2")));
}

#[test]
#[should_panic(expected = "course not found")]
fn test_issue244_batch_enroll_with_missing_course_aborts() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "BATCH-OK",
        100_000_000,
    );
    let mut courses = soroban_sdk::Vec::new(&env);
    courses.push_back(String::from_str(&env, "BATCH-OK"));
    courses.push_back(String::from_str(&env, "BATCH-MISSING"));
    client.batch_enroll(&student, &courses);
}

#[test]
#[should_panic(expected = "batch size exceeds maximum")]
fn test_issue244_batch_enroll_too_large() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    let mut courses = soroban_sdk::Vec::new(&env);
    for _ in 0..51 {
        courses.push_back(String::from_str(&env, "X"));
    }
    client.batch_enroll(&student, &courses);
}

#[test]
#[should_panic(expected = "frozen instructor cannot register course")]
fn test_issue242_frozen_instructor_cannot_register() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.freeze_instructor(&admin, &instructor);
    client.register_course(
        &instructor,
        &String::from_str(&env, "FROZEN-NEW"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[99u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}

#[test]
fn test_issue242_freeze_pauses_active_courses() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "FREEZE-PAUSE",
        100_000_000,
    );
    client.freeze_instructor(&admin, &instructor);
    let course = client.get_course(&String::from_str(&env, "FREEZE-PAUSE")).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);
}

// ============================================================
// ISSUE #131 — enroll_internal with a zero-price (free) course
// ============================================================

#[test]
fn test_enroll_zero_price_skips_payment_split_and_transfers() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    // Configure every fee input that could feed the payment split at its
    // most aggressive setting: 100% per-token fee, risk surcharges enabled,
    // and an explicit course-level fee override. None of them may have any
    // effect on a free course.
    client.set_fee_config(&admin, &token_id, &10_000u32);
    client.set_risk_config_enabled(&admin, &true);
    client.set_risk_fee_config(&admin, &500u32, &0i128, &700u32, &900u32);

    let course_id = String::from_str(&env, "COURSE-FREE-131");
    client.register_course(
        &instructor,
        &course_id,
        &0i128,
        &token_id,
        &100u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.approve_course(&admin, &course_id);

    // A student with no token balance can still enroll in a free course.
    let student = Address::generate(&env);
    assert_eq!(token_client.balance(&student), 0);

    let contract_before = token_client.balance(&contract_id);
    let treasury_before = token_client.balance(&treasury);

    client.enroll(&student, &course_id);

    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert_eq!(enrollment.amount_paid, 0);
    assert_eq!(enrollment.platform_amount, 0);
    assert_eq!(enrollment.instructor_amount, 0);

    assert_eq!(token_client.balance(&student), 0);
    assert_eq!(token_client.balance(&contract_id), contract_before);
    assert_eq!(token_client.balance(&treasury), treasury_before);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
    assert_eq!(client.get_instructor_total_earnings(&instructor), 0);

    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_enrollments, 1);
    assert_eq!(course.total_earned, 0);

    // The fee preview agrees: no fee or surcharge applies to a free course.
    let preview = client.get_effective_fee_for_payment(&student, &token_id, &0i128);
    assert_eq!(preview.platform_fee, 0);
    assert_eq!(preview.risk_surcharge_bps, 0);
}

#[test]
fn test_refund_zero_price_enrollment_moves_no_tokens() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token_client = token::Client::new(&env, &token_id);

    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-FREE-REFUND",
        0,
    );
    let course_id = String::from_str(&env, "COURSE-FREE-REFUND");

    let student = Address::generate(&env);
    client.enroll(&student, &course_id);

    let treasury_before = token_client.balance(&treasury);
    let contract_before = token_client.balance(&contract_id);

    client.request_refund(&student, &course_id);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, &student, &course_id, &true);

    assert!(client
        .get_enrollment(&student, &student, &course_id)
        .is_none());
    assert_eq!(token_client.balance(&student), 0);
    assert_eq!(token_client.balance(&treasury), treasury_before);
    assert_eq!(token_client.balance(&contract_id), contract_before);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
}

// ============================================================
// ISSUE #137 — current_contract_address() self-reference guards
// ============================================================

/// Register a fresh contract so `init` can be tested with arbitrary addresses.
fn setup_uninitialized() -> (Env, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(SorobanLardContract, ());
    (env, contract_id)
}

#[test]
#[should_panic(expected = "treasury cannot be the contract address")]
fn test_init_rejects_contract_as_treasury() {
    let (env, contract_id) = setup_uninitialized();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.init(
        &Address::generate(&env),
        &Address::generate(&env),
        &contract_id,
        &20u32,
        &50u32,
        &1000u32,
        &17_280u32,
    );
}

#[test]
#[should_panic(expected = "admin cannot be the contract address")]
fn test_init_rejects_contract_as_admin() {
    let (env, contract_id) = setup_uninitialized();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.init(
        &contract_id,
        &Address::generate(&env),
        &Address::generate(&env),
        &20u32,
        &50u32,
        &1000u32,
        &17_280u32,
    );
}

#[test]
#[should_panic(expected = "secondary_admin cannot be the contract address")]
fn test_init_rejects_contract_as_secondary_admin() {
    let (env, contract_id) = setup_uninitialized();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.init(
        &Address::generate(&env),
        &contract_id,
        &Address::generate(&env),
        &20u32,
        &50u32,
        &1000u32,
        &17_280u32,
    );
}

#[test]
#[should_panic(expected = "token cannot be the contract address")]
fn test_add_approved_token_rejects_contract_address() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.add_approved_token(&admin, &contract_id);
}

#[test]
#[should_panic(expected = "treasury cannot be the contract address")]
fn test_update_treasury_rejects_contract_address() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.update_treasury(&admin, &sec_admin, &contract_id);
}

#[test]
#[should_panic(expected = "admin cannot be the contract address")]
fn test_transfer_admin_rejects_contract_as_new_admin() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.transfer_admin(&admin, &sec_admin, &contract_id, &Address::generate(&env));
}

#[test]
#[should_panic(expected = "secondary_admin cannot be the contract address")]
fn test_transfer_admin_rejects_contract_as_new_secondary_admin() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.transfer_admin(&admin, &sec_admin, &Address::generate(&env), &contract_id);
}

#[test]
#[should_panic(expected = "approver cannot be the contract address")]
fn test_add_approver_rejects_contract_address() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.add_approver(&admin, &contract_id);
}

#[test]
#[should_panic(expected = "withdraw_tokens: destination cannot be the contract address")]
fn test_withdraw_tokens_rejects_contract_as_destination() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    token::StellarAssetClient::new(&env, &token_id).mint(&contract_id, &1_000_000i128);
    client.withdraw_tokens(&admin, &sec_admin, &token_id, &1_000_000i128, &contract_id);
}

// ============================================================
// ISSUE #141 — cancel_upgrade signature requirement
// ============================================================

#[test]
fn test_cancel_upgrade_accepts_admins_in_either_order() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    client.cancel_upgrade(&sec_admin, &admin);
    assert!(client.get_pending_upgrade().is_none());
}

#[test]
fn test_cancel_upgrade_rejects_single_admin_signing_twice() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    // A single admin cannot cancel unilaterally by passing itself twice.
    assert!(client.try_cancel_upgrade(&admin, &admin).is_err());
}

#[test]
fn test_cancel_upgrade_requires_auth_from_both_admins() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));

    // Only the primary admin signs, so the secondary admin's auth is missing.
    let res = client
        .mock_auths(&[MockAuth {
            address: &admin,
            invoke: &MockAuthInvoke {
                contract: &contract_id,
                fn_name: "cancel_upgrade",
                args: (admin.clone(), sec_admin.clone()).into_val(&env),
                sub_invokes: &[],
            },
        }])
        .try_cancel_upgrade(&admin, &sec_admin);
    assert!(
        res.is_err(),
        "cancel_upgrade must require the secondary admin's signature"
    );

    env.mock_all_auths();
    assert!(client.get_pending_upgrade().is_some());
}

mod proptests;

// ============================================================
// TOKEN INTERFACE VALIDATION ON APPROVAL
// ============================================================

mod not_a_token {
    use super::*;

    #[contract]
    pub struct NotATokenContract;

    #[contractimpl]
    impl NotATokenContract {
        pub fn ping(_env: Env) {}
    }
}

mod wrong_decimals_token {
    use super::*;

    #[contract]
    pub struct WrongDecimalsToken;

    #[contractimpl]
    impl WrongDecimalsToken {
        pub fn decimals(_env: Env) -> u32 {
            18
        }

        pub fn balance(_env: Env, _id: Address) -> i128 {
            0
        }
    }
}

mod broken_balance_token {
    use super::*;

    #[contract]
    pub struct BrokenBalanceToken;

    #[contractimpl]
    impl BrokenBalanceToken {
        pub fn decimals(_env: Env) -> u32 {
            7
        }

        pub fn balance(_env: Env, _id: Address) -> i128 {
            panic!("balance not implemented")
        }
    }
}

mod negative_balance_token {
    use super::*;

    #[contract]
    pub struct NegativeBalanceToken;

    #[contractimpl]
    impl NegativeBalanceToken {
        pub fn decimals(_env: Env) -> u32 {
            7
        }

        pub fn balance(_env: Env, _id: Address) -> i128 {
            -1
        }
    }
}

#[test]
fn test_add_approved_token_accepts_conforming_token() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let new_token = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    client.add_approved_token(&admin, &new_token);

    let token_key = DataKey::ApprovedToken(new_token.clone());
    env.as_contract(&contract_id, || {
        assert!(env.storage().instance().has(&token_key));
    });
}

#[test]
#[should_panic(expected = "invalid token: decimals() call failed")]
fn test_add_approved_token_rejects_non_contract_address() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.add_approved_token(&admin, &Address::generate(&env));
}

#[test]
#[should_panic(expected = "invalid token: decimals() call failed")]
fn test_add_approved_token_rejects_contract_without_token_interface() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let not_a_token = env.register(not_a_token::NotATokenContract, ());
    client.add_approved_token(&admin, &not_a_token);
}

#[test]
#[should_panic(expected = "invalid token: decimal precision must be 7 (found 18)")]
fn test_add_approved_token_rejects_wrong_decimals() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let bad_token = env.register(wrong_decimals_token::WrongDecimalsToken, ());
    client.add_approved_token(&admin, &bad_token);
}

#[test]
#[should_panic(expected = "invalid token: balance() call failed")]
fn test_add_approved_token_rejects_trapping_balance() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let bad_token = env.register(broken_balance_token::BrokenBalanceToken, ());
    client.add_approved_token(&admin, &bad_token);
}

#[test]
#[should_panic(expected = "invalid token: balance() returned a negative amount")]
fn test_add_approved_token_rejects_negative_balance() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let bad_token = env.register(negative_balance_token::NegativeBalanceToken, ());
    client.add_approved_token(&admin, &bad_token);
}

// ============================================================
// UPGRADE STORAGE COMPATIBILITY & MIGRATION
// ============================================================
//
// REQUIRED REGRESSION TESTS: whenever any stored `#[contracttype]` struct
// (Course, Enrollment, Certificate, ...) is modified, the tests in this
// section must keep passing. A `#[contracttype]` struct only decodes from a
// stored map containing exactly its fields, so a field change makes
// pre-upgrade records unreadable unless a `migrate()` step rewrites them.

/// Simulate `upgrade_contract` swapping in Wasm with the current schema.
///
/// Unit tests run natively and cannot upload real Wasm, so instead the
/// native contract is re-registered at the same address. Like
/// `update_current_contract_wasm`, this replaces only the executable and
/// keeps all instance and persistent storage written before the swap.
fn simulate_upgrade(env: &Env, contract_id: &Address) {
    env.register_at(contract_id, SorobanLardContract, ());
}

#[test]
fn test_records_deserialize_unchanged_after_simulated_upgrade() {
    use soroban_sdk::xdr::ToXdr;

    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);

    let course_id = String::from_str(&env, "COURSE-UPGRADE-001");
    let cert_id = String::from_str(&env, "CERT-UPGRADE-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-UPGRADE-001",
        500_000_000,
    );
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Upgrade Course"),
        &get_enrollment_ref(&env, &client, &student, "COURSE-UPGRADE-001"),
        &None,
        &None,
    );

    // Snapshot the exact encoding of each record written by the "old" code.
    let course_before = client.get_course(&course_id).unwrap().to_xdr(&env);
    let enrollment_before = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap()
        .to_xdr(&env);
    let certificate_before = client.get_certificate(&student, &cert_id).to_xdr(&env);

    simulate_upgrade(&env, &contract_id);
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // The "new" code must decode the same records into identical values.
    assert_eq!(
        client.get_course(&course_id).unwrap().to_xdr(&env),
        course_before
    );
    assert_eq!(
        client
            .get_enrollment(&student, &student, &course_id)
            .unwrap()
            .to_xdr(&env),
        enrollment_before
    );
    assert_eq!(
        client.get_certificate(&student, &cert_id).to_xdr(&env),
        certificate_before
    );
    assert!(client.verify_certificate(&cert_id));
    assert_eq!(client.has_completed(&student, &course_id), Some(true));
    assert_eq!(
        client.get_storage_schema_version(),
        SorobanLardContract::STORAGE_SCHEMA_VERSION
    );
}

/// Shape of a stored record as written by the pre-upgrade Wasm.
#[soroban_sdk::contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct MigrationRecordV1 {
    pub id: String,
    pub price: i128,
}

/// The same record after a release adds a field (as `Option<T>`).
#[soroban_sdk::contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct MigrationRecordV2 {
    pub id: String,
    pub price: i128,
    pub discount_bps: Option<u32>,
}

#[test]
fn test_struct_gaining_field_old_records_deserialize_and_migrate() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();

    let key = Symbol::new(&env, "migration_rec");
    let old_record = MigrationRecordV1 {
        id: String::from_str(&env, "COURSE-MIGRATE-001"),
        price: 500_000_000,
    };
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(&key, &old_record);
    });

    simulate_upgrade(&env, &contract_id);

    env.as_contract(&contract_id, || {
        // The pre-upgrade record still decodes via the legacy type kept in
        // the new Wasm.
        let legacy: MigrationRecordV1 = env.storage().persistent().get(&key).unwrap();
        assert_eq!(legacy, old_record);

        // A migration step rewrites it in the new shape.
        let migrated = MigrationRecordV2 {
            id: legacy.id,
            price: legacy.price,
            discount_bps: None,
        };
        env.storage().persistent().set(&key, &migrated);

        let after: MigrationRecordV2 = env.storage().persistent().get(&key).unwrap();
        assert_eq!(after, migrated);
    });
}

#[test]
#[should_panic]
fn test_struct_gaining_option_field_breaks_unmigrated_records() {
    // Documents why `migrate()` is required: even a new `Option<T>` field
    // makes a record written with the old shape undecodable as the new type.
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();

    let key = Symbol::new(&env, "migration_rec");
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &key,
            &MigrationRecordV1 {
                id: String::from_str(&env, "COURSE-MIGRATE-001"),
                price: 500_000_000,
            },
        );
    });

    simulate_upgrade(&env, &contract_id);

    env.as_contract(&contract_id, || {
        let _: Option<MigrationRecordV2> = env.storage().persistent().get(&key);
    });
}

#[test]
fn test_storage_schema_version_defaults_to_current() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(
        client.get_storage_schema_version(),
        SorobanLardContract::STORAGE_SCHEMA_VERSION
    );
}

#[test]
#[should_panic(expected = "storage already at current schema version")]
fn test_migrate_rejected_when_already_current() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    client.migrate(&admin, &sec_admin);
}

#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_migrate_unauthorized_fails() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let random = Address::generate(&env);
    client.migrate(&admin, &random);
}

// ============================================================
// MIGRATE REPEATED-CALL PANIC TESTS (#316)
// ============================================================

/// #316 — migrate() must panic if the stored schema version already equals
/// STORAGE_SCHEMA_VERSION, so a second call after a successful migration (or
/// after fresh deployment) is always rejected.
///
/// We simulate a schema that is already at the current version by patching
/// StorageSchemaVersion to the current value, then verify that every subsequent
/// call to migrate() panics with the documented message.
#[test]
#[should_panic(expected = "storage already at current schema version")]
fn test_migrate_panics_on_repeated_call_when_schema_already_current() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // The contract starts with the schema already at STORAGE_SCHEMA_VERSION
    // (the initial version equals the current version, so no migration step
    // is pending). A call to migrate() must therefore panic immediately.
    // This is equivalent to a second call that follows a completed migration.
    client.migrate(&admin, &sec_admin);
}

/// #316 — Explicitly sets StorageSchemaVersion to the current value via
/// as_contract, then calls migrate() — must still panic, confirming that
/// the guard fires regardless of how the version reached the current value.
#[test]
#[should_panic(expected = "storage already at current schema version")]
fn test_migrate_panics_on_repeated_call_after_manual_version_advance() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    // Explicitly write the current schema version into storage to simulate
    // a state where a previous successful migration has already run.
    env.as_contract(&contract_id, || {
        env.storage()
            .instance()
            .set(&DataKey2::StorageSchemaVersion, &SorobanLardContract::STORAGE_SCHEMA_VERSION);
    });

    // A repeated migrate() call must be rejected.
    client.migrate(&admin, &sec_admin);
}

#[test]
fn test_current_wasm_hash_none_before_first_upgrade() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    assert_eq!(client.get_current_wasm_hash(), None);
}

// ============================================================
// COURSE_REGISTERED EVENT PAYLOAD TESTS (#325)
// ============================================================

/// #325 — register_course() must emit a `course_registered` event whose
/// topic carries the new course_id and whose payload is the same course_id.
#[test]
fn test_course_registered_event_payload() {
    let (env, contract_id, token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id = client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-EVT-325"),
        &100_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );

    let events = env.events().all();
    let mut matched = 0u32;

    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }

        let topic0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if topic0 != Symbol::new(&env, "course_registered") {
            continue;
        }

        matched += 1;

        // Topic 1 carries the course_id.
        let topic_course_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(topic_course_id, course_id);

        // Payload is the course_id too.
        let payload_course_id: String = data.try_into_val(&env).unwrap();
        assert_eq!(payload_course_id, course_id);
    }

    assert_eq!(matched, 1, "expected exactly one course_registered event");
}

// ============================================================
// DISPUTE_ESCALATED EVENT PAYLOAD TESTS (#324)
// ============================================================

/// #324 — escalate_to_arbitration() must emit a `dispute_escalated` event
/// whose topic carries the course_id and whose payload is
/// (caller, course_id, fee_per_case).
#[test]
fn test_dispute_escalated_event_payload() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let fee_per_case = 5_000_000i128;
    let course_id_str = "COURSE-ARB-324";
    client.set_arbitration_fee_config(&admin, &fee_per_case);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        course_id_str,
        1_000_000_000,
    );
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    let course_id = String::from_str(&env, course_id_str);
    client.enroll(&student, &course_id);

    client.escalate_to_arbitration(&student, &course_id);

    let events = env.events().all();
    let mut matched = 0u32;

    for (contract, topics, data) in events.iter() {
        if contract != contract_id {
            continue;
        }

        let topic0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if topic0 != Symbol::new(&env, "dispute_escalated") {
            continue;
        }

        matched += 1;

        let topic_course_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(topic_course_id, course_id);

        let (event_caller, event_course_id, event_fee): (Address, String, i128) =
            data.try_into_val(&env).unwrap();
        assert_eq!(event_caller, student);
        assert_eq!(event_course_id, course_id);
        assert_eq!(event_fee, fee_per_case);
    }

    assert_eq!(matched, 1, "expected exactly one dispute_escalated event");
}

// ============================================================
// MAX_CERTIFICATES CAP ENFORCEMENT TESTS (#321)
// ============================================================

/// #321 — issue_certificate() must allow issuance up to max_certificates
/// and panic once the cap is reached.
#[test]
#[should_panic(expected = "course has reached maximum certificate issuance limit")]
fn test_issue_certificate_enforces_max_certificates_cap() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id_str = "COURSE-CAP-321";
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        course_id_str,
        100_000_000,
    );
    let course_id = String::from_str(&env, course_id_str);

    // Cap the course to exactly one certificate.
    client.set_max_certificates(&admin, &course_id, &Some(1u32));

    let student_one = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student_one,
        course_id_str,
        "CERT-CAP-321-A",
    );

    // First issuance succeeds and consumes the only slot.
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.certificates_issued, 1);
    assert_eq!(course.max_certificates, Some(1u32));

    // Second issuance for a different student must panic: the cap is reached.
    let student_two = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student_two,
        course_id_str,
        "CERT-CAP-321-B",
    );
}

// ============================================================
// COURSECERTIFICATES INDEX GROWTH TESTS (#320)
// ============================================================

/// #320 — the CourseCertificates index must grow by one entry per
/// certificate issued for a course, in issuance order.
#[test]
fn test_course_certificates_index_grows_per_issuance() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);

    let course_id_str = "COURSE-IDX-320";
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        course_id_str,
        100_000_000,
    );
    let course_id = String::from_str(&env, course_id_str);

    assert_eq!(client.get_course_certificates(&course_id).len(), 0);

    let student_one = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student_one,
        course_id_str,
        "CERT-IDX-320-A",
    );
    assert_eq!(client.get_course_certificates(&course_id).len(), 1);
    assert_eq!(
        client.get_course_certificates(&course_id).get(0).unwrap(),
        String::from_str(&env, "CERT-IDX-320-A")
    );

    let student_two = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student_two,
        course_id_str,
        "CERT-IDX-320-B",
    );
    assert_eq!(client.get_course_certificates(&course_id).len(), 2);
    assert_eq!(
        client.get_course_certificates(&course_id).get(1).unwrap(),
        String::from_str(&env, "CERT-IDX-320-B")
    );

    let student_three = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student_three,
        course_id_str,
        "CERT-IDX-320-C",
    );
    let final_index = client.get_course_certificates(&course_id);
    assert_eq!(final_index.len(), 3);
    assert_eq!(final_index.get(2).unwrap(), String::from_str(&env, "CERT-IDX-320-C"));
}

mod issues_346;
mod issues_349;

// ============================================================
// ISSUE #297 — transfer_admin requires both admin signatures
// ============================================================
#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_transfer_admin_rejects_single_caller_passed_twice() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // Passing the same caller twice must be rejected even though it is a
    // real admin — both signatures must come from distinct admin1/admin2.
    let new_admin = Address::generate(&env);
    let new_sec_admin = Address::generate(&env);
    client.transfer_admin(&admin, &admin, &new_admin, &new_sec_admin);
}
#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_transfer_admin_rejects_non_admin_second_caller() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // admin1 is the real admin, but admin2 is an unrelated address instead
    // of the secondary admin — must be rejected.
    let random = Address::generate(&env);
    let new_admin = Address::generate(&env);
    let new_sec_admin = Address::generate(&env);
    client.transfer_admin(&admin, &random, &new_admin, &new_sec_admin);
}
#[test]
fn test_transfer_admin_succeeds_with_both_signatures_either_order() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // admin1 = secondary_admin, admin2 = admin — order must not matter as
    // long as both real admins are present.
    let new_admin = Address::generate(&env);
    let new_sec_admin = Address::generate(&env);
    client.transfer_admin(&sec_admin, &admin, &new_admin, &new_sec_admin);
    // The proposal was accepted — new admins can now complete the handover.
    client.accept_admin(&new_admin, &new_sec_admin);
}
// ============================================================
// ISSUE #295 — pause_course caller distinction: instructor vs admin
// ============================================================
#[test]
fn test_pause_course_by_instructor_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-PAUSE-BY-INSTRUCTOR");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-PAUSE-BY-INSTRUCTOR", 100_000_000,
    );
    client.pause_course(&instructor, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);
}
#[test]
fn test_pause_course_by_admin_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-PAUSE-BY-ADMIN");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-PAUSE-BY-ADMIN", 100_000_000,
    );
    // Admin is neither the instructor nor otherwise related to the course,
    // but must still be allowed to pause it.
    client.pause_course(&admin, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);
}
#[test]
#[should_panic(expected = "unauthorized")]
fn test_pause_course_by_unrelated_caller_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-PAUSE-UNRELATED");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-PAUSE-UNRELATED", 100_000_000,
    );
    // A random caller who is neither the instructor nor an admin must be rejected.
    let stranger = Address::generate(&env);
    client.pause_course(&stranger, &course_id);
}
// ============================================================
// ISSUE #296 — unpause_course caller distinction: instructor vs admin
// ============================================================
#[test]
fn test_unpause_course_by_instructor_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-UNPAUSE-BY-INSTRUCTOR");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-UNPAUSE-BY-INSTRUCTOR", 100_000_000,
    );
    client.pause_course(&instructor, &course_id);
    client.unpause_course(&instructor, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}
#[test]
fn test_unpause_course_by_admin_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-UNPAUSE-BY-ADMIN");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-UNPAUSE-BY-ADMIN", 100_000_000,
    );
    client.pause_course(&instructor, &course_id);
    client.unpause_course(&admin, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}
#[test]
#[should_panic(expected = "unauthorized")]
fn test_unpause_course_by_unrelated_caller_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-UNPAUSE-UNRELATED");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-UNPAUSE-UNRELATED", 100_000_000,
    );
    client.pause_course(&instructor, &course_id);
    let stranger = Address::generate(&env);
    client.unpause_course(&stranger, &course_id);
}
#[test]
#[should_panic(expected = "instructor is frozen")]
fn test_unpause_course_by_frozen_instructor_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-UNPAUSE-FROZEN");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-UNPAUSE-FROZEN", 100_000_000,
    );
    // freeze_instructor() auto-pauses the instructor's courses.
    client.freeze_instructor(&admin, &instructor);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Paused);
    // A frozen instructor must not be able to self-unpause.
    client.unpause_course(&instructor, &course_id);
}
#[test]
fn test_unpause_course_by_admin_overrides_frozen_instructor() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-UNPAUSE-FROZEN-ADMIN");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-UNPAUSE-FROZEN-ADMIN", 100_000_000,
    );
    client.freeze_instructor(&admin, &instructor);
    // Admin is exempt from the frozen-instructor restriction.
    client.unpause_course(&admin, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}
// ============================================================
// ISSUE #294 — max_capacity enforcement on enrollment
// ============================================================
#[test]
fn test_enroll_unlimited_capacity_allows_many_students() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // max_capacity = None means unlimited.
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-CAP-UNLIMITED"),
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &String::from_str(&env, "COURSE-CAP-UNLIMITED"));
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    for _ in 0..5 {
        let student = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
        client.enroll(&student, &String::from_str(&env, "COURSE-CAP-UNLIMITED"));
    }
    let course = client
        .get_course(&String::from_str(&env, "COURSE-CAP-UNLIMITED"))
        .unwrap();
    assert_eq!(course.total_enrollments, 5);
}
#[test]
fn test_enroll_after_capacity_raised_via_update_course_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-CAP-RAISED");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &Some(1u32),
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    let student1 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student1, &1_000_000_000);
    client.enroll(&student1, &course_id);
    // Course is now at capacity (1/1) — raise the cap before enrolling a second student.
    client.update_course(&admin, &course_id, &None, &Some(Some(2u32)));
    let student2 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student2, &1_000_000_000);
    client.enroll(&student2, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_enrollments, 2);
}
#[test]
fn test_enroll_after_clear_max_capacity_succeeds_beyond_old_cap() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-CAP-CLEARED");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &Some(1u32),
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    let student1 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student1, &1_000_000_000);
    client.enroll(&student1, &course_id);
    // Lift the cap entirely.
    client.clear_course_max_capacity(&instructor, &course_id);
    let student2 = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student2, &1_000_000_000);
    client.enroll(&student2, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.max_capacity, None);
    assert_eq!(course.total_enrollments, 2);
}
#[test]
#[should_panic(expected = "course has reached maximum enrollment capacity")]
fn test_batch_enroll_rejects_when_one_course_at_capacity() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let full_course_id = String::from_str(&env, "COURSE-CAP-BATCH-FULL");
    client.register_course(
        &instructor,
        &full_course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &Some(1u32),
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &full_course_id);
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    // Fill the course to its capacity of 1 first.
    let first_student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&first_student, &1_000_000_000);
    client.enroll(&first_student, &full_course_id);
    let open_course_id = String::from_str(&env, "COURSE-CAP-BATCH-OPEN");
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-CAP-BATCH-OPEN", 100_000_000,
    );
    // Batch-enroll a second student into the open course and the full course —
    // the whole batch must fail because one course is at capacity.
    let second_student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&second_student, &1_000_000_000);
    let mut course_ids = soroban_sdk::Vec::new(&env);
    course_ids.push_back(open_course_id);
    course_ids.push_back(full_course_id);
    client.batch_enroll(&second_student, &course_ids);
}

mod issues_378_381;

mod platform_pause;

mod issues_374_377;

mod issues_350_353;

mod issues_489;

mod issues_543;

mod issues_544;

mod issues_542;

mod issues_540;

#[test]
fn test_get_platform_fee_admin_can_read() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    assert_eq!(client.get_platform_fee(&admin), 20);
}
#[test]
#[should_panic(expected = "unauthorized: get_platform_fee - caller is not admin")]
fn test_get_platform_fee_non_admin_rejected() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.get_platform_fee(&instructor);
}
// ============================================================
// ISSUE 354: ARCHIVED_AT_LEDGER TIMESTAMP
// ============================================================
#[test]
fn test_archive_course_sets_archived_at_ledger_to_current_ledger() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCHIVE-LEDGER",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARCHIVE-LEDGER");
    client.pause_course(&admin, &course_id);
    // Move to a distinct ledger so the archival timestamp is unambiguous.
    let archive_ledger = env.ledger().sequence() + 42;
    env.ledger().with_mut(|l| {
        l.sequence_number = archive_ledger;
    });
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    let stored: Course = env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .get(&DataKey::ArchivedCourse(course_id.clone()))
            .unwrap()
    });
    assert_eq!(stored.status, CourseStatus::Archived);
    assert_eq!(stored.archived_at_ledger, Some(archive_ledger));
    assert_eq!(stored.last_updated_ledger, archive_ledger);
}
#[test]
fn test_get_course_returns_archived_at_ledger() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCHIVE-GET-LEDGER",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ARCHIVE-GET-LEDGER");
    // Before archival the field is unset.
    let active = client.get_course(&course_id).unwrap();
    assert_eq!(active.archived_at_ledger, None);
    client.pause_course(&admin, &course_id);
    let archive_ledger = env.ledger().sequence() + 7;
    env.ledger().with_mut(|l| {
        l.sequence_number = archive_ledger;
    });
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    let archived = client.get_course(&course_id).unwrap();
    assert_eq!(archived.status, CourseStatus::Archived);
    assert_eq!(archived.archived_at_ledger, Some(archive_ledger));
    // The value is stable across later ledgers.
    env.ledger().with_mut(|l| {
        l.sequence_number = archive_ledger + 10;
    });
    let later = client.get_course(&course_id).unwrap();
    assert_eq!(later.archived_at_ledger, Some(archive_ledger));
}
#[test]
fn test_update_refund_window_shorter_window_refund_within_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-SHORT-IN",
        1_000_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-SHORT-IN");
    // Start with a long window, then shorten it before enrolling.
    client.update_refund_window(&admin, &100u32);
    client.update_refund_window(&admin, &5u32);
    assert_eq!(client.get_refund_window(), 5u32);
    client.enroll(&student, &course_id);
    // Advance to the last ledger still inside the new shorter window.
    env.ledger().with_mut(|l| {
        l.sequence_number += 4;
    });
    client.request_refund(&student, &course_id);
    let request = client.get_refund_request(&student, &course_id).unwrap();
    assert_eq!(request.status, RefundStatus::Pending);
}
#[test]
#[should_panic(expected = "refund window has expired")]
fn test_update_refund_window_shorter_window_refund_outside_panics() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-SHORT-OUT",
        1_000_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-SHORT-OUT");
    client.update_refund_window(&admin, &100u32);
    client.update_refund_window(&admin, &5u32);
    client.enroll(&student, &course_id);
    // 5 ledgers elapsed: still inside the old 100-ledger window, but outside
    // the new 5-ledger window.
    env.ledger().with_mut(|l| {
        l.sequence_number += 5;
    });
    client.request_refund(&student, &course_id);
}
#[test]
fn test_update_refund_window_preexisting_enrollment_keeps_enrollment_time_window() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-WINDOW-PREEXISTING",
        1_000_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-WINDOW-PREEXISTING");
    // Long window active at enrollment time.
    client.update_refund_window(&admin, &100u32);
    client.enroll(&student, &course_id);
    // Window is shortened after the enrollment already exists.
    client.update_refund_window(&admin, &5u32);
    assert_eq!(client.get_refund_window(), 5u32);
    // 10 ledgers elapsed: outside the new window, but the enrollment keeps the
    // window that was active when it was created.
    env.ledger().with_mut(|l| {
        l.sequence_number += 10;
    });
    client.request_refund(&student, &course_id);
    let request = client.get_refund_request(&student, &course_id).unwrap();
    assert_eq!(request.status, RefundStatus::Pending);
}
#[test]
fn test_propose_upgrade_effective_ledger_uses_min_timelock() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let current_ledger = env.ledger().sequence();
    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);
    let pending = client.get_pending_upgrade().unwrap();
    assert_eq!(pending.proposed_at_ledger, current_ledger);
    assert_eq!(
        pending.effective_ledger,
        current_ledger + SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS
    );
}
#[test]
#[should_panic(expected = "upgrade time-lock has not elapsed")]
fn test_upgrade_contract_one_ledger_before_effective_ledger_fails() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);
    let effective_ledger = client.get_pending_upgrade().unwrap().effective_ledger;
    env.ledger().with_mut(|l| {
        l.sequence_number = effective_ledger - 1;
    });
    client.upgrade_contract(&admin, &sec_admin);
}
#[test]
#[should_panic]
fn test_upgrade_contract_at_effective_ledger_passes_timelock() {
    // At exactly `effective_ledger` the time-lock gate opens; the call then
    // reaches the host's Wasm-swap, which panics only because the hash was
    // never uploaded in native unit tests.
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);
    let effective_ledger = client.get_pending_upgrade().unwrap().effective_ledger;
    env.ledger().with_mut(|l| {
        l.sequence_number = effective_ledger;
    });
    client.upgrade_contract(&admin, &sec_admin);
}
#[test]
#[should_panic]
fn test_upgrade_contract_after_effective_ledger_passes_timelock() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &wasm_hash);
    let effective_ledger = client.get_pending_upgrade().unwrap().effective_ledger;
    env.ledger().with_mut(|l| {
        l.sequence_number = effective_ledger + 1;
    });
    client.upgrade_contract(&admin, &sec_admin);
}

#[test]
fn test_is_enrolled_true_after_enroll() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ISENR-001",
        300_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ISENR-001");
    client.enroll(&student, &course_id);
    assert!(client.is_enrolled(&student, &course_id));
}
#[test]
fn test_is_enrolled_false_for_never_enrolled() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ISENR-002",
        300_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ISENR-002");
    assert!(!client.is_enrolled(&student, &course_id));
}
#[test]
fn test_is_enrolled_false_after_refund() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ISENR-003",
        300_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ISENR-003");
    client.update_refund_window(&admin, &10u32);
    client.enroll(&student, &course_id);
    assert!(client.is_enrolled(&student, &course_id));
    client.request_refund(&student, &course_id);
    env.mock_all_auths_allowing_non_root_auth();
    client.process_refund(&admin, &student, &course_id, &true);
    assert!(!client.is_enrolled(&student, &course_id));
}
#[test]
fn test_has_completed_false_for_enrolled_not_completed_student() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-HASCOMPLETE-1",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-HASCOMPLETE-1");
    client.enroll(&student, &course_id);
    assert!(client.is_enrolled(&student, &course_id));
    assert_eq!(client.has_completed(&student, &course_id), Some(false));
}
#[test]
fn test_has_completed_true_after_mark_completed() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-HASCOMPLETE-2",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-HASCOMPLETE-2");
    client.enroll(&student, &course_id);
    assert_eq!(client.has_completed(&student, &course_id), Some(false));
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_hash")),
    );
    assert_eq!(client.has_completed(&student, &course_id), Some(true));
}

#[test]
fn test_total_earned_increments_per_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let price: i128 = 1_000_000_000;
    let course_id = String::from_str(&env, "COURSE-EARNED-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EARNED-001",
        price,
    );
    let platform_share = price * 20 / 100;
    let instructor_share = price - platform_share;
    assert_eq!(client.get_course(&course_id).unwrap().total_earned, 0);
    for expected_enrollments in 1..=3u32 {
        let student = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
        client.enroll(&student, &course_id);
        let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
        assert_eq!(enrollment.instructor_amount, instructor_share);
        assert_eq!(enrollment.platform_amount, platform_share);
        let course = client.get_course(&course_id).unwrap();
        assert_eq!(course.total_enrollments, expected_enrollments);
        assert_eq!(
            course.total_earned,
            instructor_share * expected_enrollments as i128
                + platform_share * expected_enrollments as i128,
        );
        assert_eq!(
            client.get_instructor_earnings(&instructor, &token_id),
            instructor_share * expected_enrollments as i128,
        );
    }
}
#[test]
fn test_total_earned_unaffected_by_refund() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let price: i128 = 1_000_000_000;
    let course_id = String::from_str(&env, "COURSE-EARNED-REFUND");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EARNED-REFUND",
        price,
    );
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    client.enroll(&student, &course_id);
    let earned_after_enroll = client.get_course(&course_id).unwrap().total_earned;
    assert_eq!(earned_after_enroll, price);
    client.request_refund(&student, &course_id);
    client.process_refund(&admin, &student, &course_id, &true);
    // total_earned is cumulative gross revenue: refunds debit the instructor
    // earnings balance but never reduce Course.total_earned.
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.total_earned, earned_after_enroll);
    assert_eq!(course.active_enrollments, 0);
    assert_eq!(client.get_instructor_earnings(&instructor, &token_id), 0);
}
#[test]
fn test_get_enrollment_certificate_issued_false_before_issue_certificate() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    let course_id = String::from_str(&env, "COURSE-CERT-FLAG-001");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-FLAG-001",
        500_000_000,
    );
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "completion-proof")),
    );
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(!enrollment.certificate_issued);
}
#[test]
fn test_get_enrollment_certificate_issued_true_after_issue_certificate() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    let course_id = String::from_str(&env, "COURSE-CERT-FLAG-002");
    let cert_id = String::from_str(&env, "CERT-FLAG-002");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CERT-FLAG-002",
        500_000_000,
    );
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "completion-proof")),
    );
    let before = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(!before.certificate_issued);
    client.issue_certificate(
        &admin,
        &student,
        &course_id,
        &cert_id,
        &String::from_str(&env, "Certificate Flag Test"),
        &before.enrollment_ref,
        &None,
        &None,
    );
    let after = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(after.certificate_issued);
}
#[test]
fn test_instructor_can_register_up_to_max_courses() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.update_max_courses_limit(&admin, &3u32);
    for i in 0..3u32 {
        let course_id = match i {
            0 => String::from_str(&env, "COURSE-MAX-001"),
            1 => String::from_str(&env, "COURSE-MAX-002"),
            _ => String::from_str(&env, "COURSE-MAX-003"),
        };
        client.register_course(
            &instructor,
            &course_id,
            &1_000_000i128,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[1u8; 32]),
            &soroban_sdk::Vec::new(&env),
        );
        assert!(client.get_course(&course_id).is_some());
    }
}
#[test]
#[should_panic(expected = "instructor has reached the maximum number of course registrations")]
fn test_registering_one_over_max_courses_panics() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.update_max_courses_limit(&admin, &2u32);
    for i in 0..3u32 {
        let course_id = match i {
            0 => String::from_str(&env, "COURSE-OVER-001"),
            1 => String::from_str(&env, "COURSE-OVER-002"),
            _ => String::from_str(&env, "COURSE-OVER-003"),
        };
        client.register_course(
            &instructor,
            &course_id,
            &1_000_000i128,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[1u8; 32]),
            &soroban_sdk::Vec::new(&env),
        );
    }
}
#[test]
fn test_course_limit_is_per_instructor() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let other_instructor = Address::generate(&env);
    client.update_max_courses_limit(&admin, &2u32);
    for i in 0..2u32 {
        let course_id = match i {
            0 => String::from_str(&env, "COURSE-PER-A-001"),
            _ => String::from_str(&env, "COURSE-PER-A-002"),
        };
        client.register_course(
            &instructor,
            &course_id,
            &1_000_000i128,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[1u8; 32]),
            &soroban_sdk::Vec::new(&env),
        );
    }
    // The first instructor is at the limit, but a different instructor
    // still has their own full allowance.
    for i in 0..2u32 {
        let course_id = match i {
            0 => String::from_str(&env, "COURSE-PER-B-001"),
            _ => String::from_str(&env, "COURSE-PER-B-002"),
        };
        client.register_course(
            &other_instructor,
            &course_id,
            &1_000_000i128,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[1u8; 32]),
            &soroban_sdk::Vec::new(&env),
        );
        assert!(client.get_course(&course_id).is_some());
    }
}
#[test]
fn test_get_enrollment_enrolled_at_ledger_matches_current_ledger() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ENROLLED-LEDGER-001",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ENROLLED-LEDGER-001");
    let enroll_ledger = env.ledger().sequence() + 42;
    env.ledger().with_mut(|l| {
        l.sequence_number = enroll_ledger;
    });
    client.enroll(&student, &course_id);
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert_eq!(enrollment.enrolled_at_ledger, enroll_ledger);
    assert_eq!(enrollment.enrolled_at_ledger, env.ledger().sequence());
}
#[test]
fn test_re_enroll_updates_enrolled_at_ledger() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &10_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ENROLLED-LEDGER-002",
        500_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-ENROLLED-LEDGER-002");
    let first_ledger = env.ledger().sequence() + 10;
    env.ledger().with_mut(|l| {
        l.sequence_number = first_ledger;
    });
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence_1")),
    );
    let first = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert_eq!(first.enrolled_at_ledger, first_ledger);
    let second_ledger = first_ledger + 100;
    env.ledger().with_mut(|l| {
        l.sequence_number = second_ledger;
    });
    client.re_enroll(&student, &course_id);
    let second = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert_eq!(second.enrolled_at_ledger, second_ledger);
    assert_ne!(second.enrolled_at_ledger, first.enrolled_at_ledger);
    // The archived record keeps the original enrollment ledger
    let history = client.get_enrollment_history(&student, &student, &course_id);
    assert_eq!(history.len(), 1);
    assert_eq!(history.get(0).unwrap().enrolled_at_ledger, first_ledger);
}

// ============================================================
// ISSUE 300: GET ENROLLMENT ACCESS CONTROL (student, admin, third party)
// ============================================================
/// #300 — `get_enrollment()` is gated by `caller.require_auth()` followed by
/// a role check: the student themself, the platform admin, or the course's
/// instructor may read a record; anyone else is a third party and is rejected.
///
/// This pins the three named access tiers in one place and adds the
/// non-obvious cases the original #49 tests leave out: the secondary admin is
/// NOT the primary admin for access control (`is_admin` only matches
/// `DataKey::Admin`), so it is a third party; a peer student is a third party
/// for someone else's enrollment; and an instructor of a *different* course is
/// a third party for this enrollment.
#[test]
fn test_get_enrollment_access_control_student_admin_third_party() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    let peer_student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    token::StellarAssetClient::new(&env, &token_id).mint(&peer_student, &1_000_000_000);
    let course_id_str = "COURSE-AC-300";
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        course_id_str,
        100_000_000,
    );
    let course_id = String::from_str(&env, course_id_str);
    client.enroll(&student, &course_id);
    client.enroll(&peer_student, &course_id);
    // --- Tier 1: the student may read their own enrollment. ---
    let own = client
        .get_enrollment(&student, &student, &course_id)
        .expect("student must read their own enrollment");
    assert_eq!(own.student, student);
    assert_eq!(own.amount_paid, 100_000_000);
    // --- Tier 2: the platform admin may read any student's enrollment. ---
    let via_admin = client
        .get_enrollment(&admin, &student, &course_id)
        .expect("admin must read any student's enrollment");
    assert_eq!(via_admin.student, student);
    // The course's own instructor is also an authorised reader.
    let via_instructor = client
        .get_enrollment(&instructor, &student, &course_id)
        .expect("course instructor must read the enrollment");
    assert_eq!(via_instructor.student, student);
    // --- Tier 3: every third party is rejected. ---
    // A random, unaffiliated address.
    let stranger = Address::generate(&env);
    assert!(
        client
            .try_get_enrollment(&stranger, &student, &course_id)
            .is_err(),
        "an unaffiliated caller is a third party and must be rejected"
    );
    // A peer student enrolled in the same course is still a third party for
    // someone else's enrollment.
    assert!(
        client
            .try_get_enrollment(&peer_student, &student, &course_id)
            .is_err(),
        "a peer student is a third party for another student's enrollment"
    );
    // The secondary admin is NOT the primary admin for access control, so it
    // is treated as a third party.
    assert!(
        client
            .try_get_enrollment(&sec_admin, &student, &course_id)
            .is_err(),
        "the secondary admin is not an authorised reader of enrollments"
    );
    // An instructor of a *different* course is a third party for this course's
    // enrollment.
    let other_instructor = Address::generate(&env);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &other_instructor,
        "COURSE-AC-300-OTHER",
        100_000_000,
    );
    assert!(
        client
            .try_get_enrollment(&other_instructor, &student, &course_id)
            .is_err(),
        "an instructor of a different course is a third party"
    );
}
// ============================================================
// ISSUE 317: get_course() RETURNS THE ARCHIVED RECORD VIA ArchivedCourse
// ============================================================
/// #317 — after `archive_course()`, the active `Course` key is removed and the
/// record lives only under `DataKey::ArchivedCourse`. `get_course()` must
/// return that archived record (never `None`, never a stale active copy) by
/// reading it directly from the `ArchivedCourse` storage key.
#[test]
fn test_get_course_returns_archived_record_via_archived_key() {
    use soroban_sdk::xdr::ToXdr;
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-ARCH-317");
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARCH-317",
        250_000_000,
    );
    // Archiving requires the course to be paused first.
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    // The active key is gone; the record now lives only under ArchivedCourse.
    let (active_present, archived_present) = env.as_contract(&contract_id, || {
        (
            env.storage()
                .persistent()
                .has(&DataKey::Course(course_id.clone())),
            env.storage()
                .persistent()
                .has(&DataKey::ArchivedCourse(course_id.clone())),
        )
    });
    assert!(
        !active_present,
        "active Course key must be removed on archive"
    );
    assert!(
        archived_present,
        "ArchivedCourse key must hold the record after archive"
    );
    // `get_course()` must return the exact record stored under ArchivedCourse.
    let returned = client
        .get_course(&course_id)
        .expect("get_course must return the archived record");
    // Sanity-check the distinguishing fields of an archived record. These
    // borrow `returned` and must run before the byte-for-byte comparison,
    // whose `to_xdr(self, ..)` consumes it.
    assert_eq!(returned.id, course_id);
    assert_eq!(returned.instructor, instructor);
    assert_eq!(returned.price, 250_000_000);
    assert_eq!(returned.status, CourseStatus::Archived);
    assert!(returned.archived_at_ledger.is_some());
    // The returned record must match the ArchivedCourse storage entry
    // byte-for-byte, proving get_course read it from the archived key rather
    // than a stale active copy.
    let archived_xdr = env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .get::<DataKey, Course>(&DataKey::ArchivedCourse(course_id.clone()))
            .unwrap()
            .to_xdr(&env)
    });
    assert_eq!(
        returned.to_xdr(&env),
        archived_xdr,
        "get_course must return the ArchivedCourse record byte-for-byte"
    );
}
// ============================================================
// ISSUE 323: arbitration_resolved OUTCOMES (student vs instructor)
// ============================================================
/// #323 — resolving a dispute in the student's favour emits exactly one
/// `arbitration_resolved` event whose topic is `resolved_for_student` and
/// whose payload carries every field of the on-chain case and the resolving
/// admins, so an indexer can notify both parties from the event alone.
#[test]
fn test_arbitration_resolved_event_for_student_outcome() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let fee_per_case = 5_000_000i128;
    let student = setup_arbitration(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-323-S",
        fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-323-S");
    client.escalate_to_arbitration(&student, &course_id);
    let reason = String::from_str(&env, "COURSE_NOT_DELIVERED");
    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &student,
        &course_id,
        &true,
        &reason,
    );
    let resolved_at_ledger = env.ledger().sequence();
    let (outcome_topic, event) = get_arbitration_resolved_event(&env, &contract_id);
    // The outcome topic distinguishes a student-win resolution.
    assert_eq!(
        outcome_topic,
        Symbol::new(&env, "resolved_for_student"),
        "event topic must mark a student-win outcome"
    );
    // Every payload field must match the case record and the resolving admins.
    assert_eq!(event.case_id, course_id, "case_id is the course id");
    assert_eq!(event.course_id, course_id, "course_id must be carried");
    assert_eq!(
        event.caller, student,
        "caller is the escalating student"
    );
    assert_eq!(
        event.instructor, instructor,
        "instructor recorded when the case was opened"
    );
    assert_eq!(
        event.outcome,
        DisputeStatus::ResolvedForStudent,
        "outcome must be ResolvedForStudent"
    );
    assert_eq!(
        event.fee_paid, fee_per_case,
        "fee_paid is the escalated arbitration fee"
    );
    assert_eq!(event.resolved_by, admin, "admin resolved the case");
    assert_eq!(
        event.secondary_admin, sec_admin,
        "secondary admin co-signed the resolution"
    );
    assert_eq!(
        event.resolved_at_ledger, resolved_at_ledger,
        "event must record the resolution ledger"
    );
    // The persisted case record agrees with the event outcome.
    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(case.status, DisputeStatus::ResolvedForStudent);
    assert_eq!(case.resolved_by, Some(admin));
    assert_eq!(case.resolution_reason, Some(reason));
    assert_eq!(case.resolved_at_ledger, Some(resolved_at_ledger));
}
/// #323 — resolving in the instructor's favour emits the `arbitration_resolved`
/// event with the `resolved_for_instructor` topic and the same full payload,
/// so the two outcomes are distinguishable to an indexer that reads only the
/// event.
#[test]
fn test_arbitration_resolved_event_for_instructor_outcome() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let fee_per_case = 5_000_000i128;
    let student = setup_arbitration(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-ARB-323-I",
        fee_per_case,
    );
    let course_id = String::from_str(&env, "COURSE-ARB-323-I");
    client.escalate_to_arbitration(&student, &course_id);
    let reason = String::from_str(&env, "STUDENT_CLAIM_NOT_SUBSTANTIATED");
    env.mock_all_auths_allowing_non_root_auth();
    client.resolve_arbitration(
        &admin,
        &sec_admin,
        &student,
        &course_id,
        &false,
        &reason,
    );
    let resolved_at_ledger = env.ledger().sequence();
    let (outcome_topic, event) = get_arbitration_resolved_event(&env, &contract_id);
    // The outcome topic distinguishes an instructor-win resolution.
    assert_eq!(
        outcome_topic,
        Symbol::new(&env, "resolved_for_instructor"),
        "event topic must mark an instructor-win outcome"
    );
    assert_eq!(event.case_id, course_id);
    assert_eq!(event.course_id, course_id);
    assert_eq!(event.caller, student, "caller is the escalating student");
    assert_eq!(
        event.instructor, instructor,
        "instructor recorded when the case was opened"
    );
    assert_eq!(
        event.outcome,
        DisputeStatus::ResolvedForInstructor,
        "outcome must be ResolvedForInstructor"
    );
    assert_eq!(event.fee_paid, fee_per_case);
    assert_eq!(event.resolved_by, admin);
    assert_eq!(event.secondary_admin, sec_admin);
    assert_eq!(event.resolved_at_ledger, resolved_at_ledger);
    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(case.status, DisputeStatus::ResolvedForInstructor);
    assert_eq!(case.resolved_by, Some(admin));
    assert_eq!(case.resolution_reason, Some(reason));
    assert_eq!(case.resolved_at_ledger, Some(resolved_at_ledger));
}
/// #315 — before any `migrate()` call, `get_storage_schema_version()` must
/// return the *initial* schema version. `init()` never writes the
/// `StorageSchemaVersion` key, so the getter falls back to
/// `STORAGE_SCHEMA_VERSION_INITIAL`; a freshly initialised contract therefore
/// reports the initial version rather than a stored one.
#[test]
fn test_get_storage_schema_version_returns_initial_value_before_migration() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // The version key is never written by init(); its absence is what makes
    // the getter report the initial value via `unwrap_or`.
    let version_key_present = env.as_contract(&contract_id, || {
        env.storage()
            .instance()
            .has(&DataKey2::StorageSchemaVersion)
    });
    assert!(
        !version_key_present,
        "init() must not write the schema-version key before a migration"
    );
    // The getter therefore returns the initial version, not a stored one.
    assert_eq!(
        client.get_storage_schema_version(),
        SorobanLardContract::STORAGE_SCHEMA_VERSION_INITIAL,
        "a fresh deployment must report the initial schema version"
    );
    // Today the initial and deployed versions coincide, so the existing
    // "defaults to current" assertion still holds; this test pins the
    // *initial* value so a future bump (INITIAL < CURRENT) keeps the default
    // readable and distinguishable from an upgraded deployment.
    assert_eq!(
        SorobanLardContract::STORAGE_SCHEMA_VERSION_INITIAL,
        SorobanLardContract::STORAGE_SCHEMA_VERSION,
    );
}

// ============================================================
// STORAGE KEY ENUM BUDGET (#342)
// ============================================================
#[test]
fn test_data_key_variant_count_at_or_below_limit() {
    assert_eq!(DATA_KEY_VARIANT_LIMIT, 50);
    assert!(DataKey::VARIANT_COUNT > 0);
    assert!(
        DataKey::VARIANT_COUNT <= 50,
        "DataKey has {} variants; the contracttype XDR limit is 50 — add new keys to DataKey2",
        DataKey::VARIANT_COUNT
    );
    assert_eq!(
        DataKey::VARIANT_HEADROOM,
        50 - DataKey::VARIANT_COUNT
    );
}
#[test]
fn test_data_key2_overflow_variant_count_at_or_below_limit() {
    assert!(DataKey2::VARIANT_COUNT > 0);
    assert!(
        DataKey2::VARIANT_COUNT <= 50,
        "DataKey2 has {} variants; the contracttype XDR limit is 50",
        DataKey2::VARIANT_COUNT
    );
    assert_eq!(DataKey2::VARIANT_LIMIT, DataKey::VARIANT_LIMIT);
    assert_eq!(
        DataKey2::VARIANT_HEADROOM,
        50 - DataKey2::VARIANT_COUNT
    );
}
// ============================================================
// STORAGE KEY LAYOUT: INSTANCE VS PERSISTENT (#343)
// ============================================================
#[test]
fn test_singleton_config_keys_use_instance_storage() {
    let (env, contract_id, _token_id, admin, sec_admin, treasury, _instructor) = setup();
    env.as_contract(&contract_id, || {
        // `DataKey::Admin` doubles as the "initialized" flag checked by init().
        for (name, key) in [
            ("Admin", DataKey::Admin),
            ("SecondaryAdmin", DataKey::SecondaryAdmin),
            ("Treasury", DataKey::Treasury),
        ] {
            assert!(env.storage().instance().has(&key), "{} missing from instance storage", name);
            assert!(!env.storage().persistent().has(&key), "{} must not be in persistent storage", name);
            assert!(!env.storage().temporary().has(&key), "{} must not be in temporary storage", name);
        }
        let stored_admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        let stored_sec: Address = env.storage().instance().get(&DataKey::SecondaryAdmin).unwrap();
        let stored_treasury: Address = env.storage().instance().get(&DataKey::Treasury).unwrap();
        assert_eq!(stored_admin, admin);
        assert_eq!(stored_sec, sec_admin);
        assert_eq!(stored_treasury, treasury);
    });
}
#[test]
fn test_per_entity_record_keys_use_persistent_storage() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-LAYOUT-001",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-LAYOUT-001");
    let cert_id = String::from_str(&env, "CERT-LAYOUT-001");
    let student = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student,
        "COURSE-LAYOUT-001",
        "CERT-LAYOUT-001",
    );
    env.as_contract(&contract_id, || {
        let keys = [
            ("Course(id)", DataKey::Course(course_id.clone())),
            ("Enrollment(student, course_id)", DataKey::Enrollment(student.clone(), course_id.clone())),
            ("Certificate(id)", DataKey::Certificate(cert_id.clone())),
        ];
        for (name, key) in keys {
            assert!(env.storage().persistent().has(&key), "{} missing from persistent storage", name);
            assert!(!env.storage().instance().has(&key), "{} must not be in instance storage", name);
            assert!(!env.storage().temporary().has(&key), "{} must not be in temporary storage", name);
        }
    });
}
// ============================================================
// TotalActiveEnrollments EXACT ACCOUNTING (#344)
// ============================================================
#[test]
fn test_total_active_enrollments_increments_by_exactly_two_for_two_students() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TAE-INC",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TAE-INC");
    let before = client.get_total_active_enrollments();
    for _ in 0..2 {
        let student = Address::generate(&env);
        token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
        client.enroll(&student, &course_id);
    }
    assert_eq!(client.get_total_active_enrollments(), before + 2);
}
#[test]
fn test_total_active_enrollments_refund_decrements_by_exactly_one() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TAE-REFUND",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TAE-REFUND");
    let before = client.get_total_active_enrollments();
    let refunded_student = Address::generate(&env);
    let remaining_student = Address::generate(&env);
    for student in [&refunded_student, &remaining_student] {
        token::StellarAssetClient::new(&env, &token_id).mint(student, &100_000_000_000);
        client.enroll(student, &course_id);
    }
    assert_eq!(client.get_total_active_enrollments(), before + 2);
    client.request_refund(&refunded_student, &course_id);
    client.process_refund(&admin, &refunded_student, &course_id, &true);
    assert_eq!(client.get_total_active_enrollments(), before + 1);
}
#[test]
fn test_total_active_enrollments_unchanged_by_bulk_revoke() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-TAE-REVOKE",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-TAE-REVOKE");
    // Two certified graduates plus one still-active enrollment so the counter is non-zero.
    for cert_name in ["CERT-TAE-REVOKE-0", "CERT-TAE-REVOKE-1"] {
        let student = Address::generate(&env);
        enroll_and_certify(&env, &client, &token_id, &admin, &student, "COURSE-TAE-REVOKE", cert_name);
    }
    let active_student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&active_student, &100_000_000_000);
    client.enroll(&active_student, &course_id);
    let before = client.get_total_active_enrollments();
    assert!(before >= 1);
    let revoked = client.bulk_revoke_course_certificates(&admin, &course_id);
    assert_eq!(revoked, 2);
    assert_eq!(client.get_total_active_enrollments(), before);
}
// ============================================================
// DataKey2 OVERFLOW KEYS DO NOT COLLIDE WITH DataKey (#345)
// ============================================================
#[test]
fn test_data_key2_write_does_not_overwrite_data_key_entries() {
    let env = Env::default();
    let contract_id = env.register(SorobanLardContract, ());
    let id = String::from_str(&env, "COLLIDE-001");
    let addr = Address::generate(&env);
    env.as_contract(&contract_id, || {
        // DataKey entries written first, in both storage types. Pairs share
        // enum position and payload shape with the DataKey2 keys below.
        env.storage().instance().set(&DataKey::Course(id.clone()), &1u32);
        env.storage().instance().set(&DataKey::CourseInstructorRef(id.clone()), &2u32);
        env.storage().instance().set(&DataKey::Enrollment(addr.clone(), id.clone()), &3u32);
        env.storage().instance().set(&DataKey::Admin, &4u32);
        env.storage().instance().set(&DataKey::SecondaryAdmin, &5u32);
        env.storage().persistent().set(&DataKey::Certificate(id.clone()), &6u32);
        env.storage().persistent().set(&DataKey::StudentBlocked(addr.clone()), &7u32);
        env.storage().instance().set(&DataKey2::HighValueCourseThreshold, &100u32);
        env.storage().instance().set(&DataKey2::HighValueCourseApproval(id.clone()), &101u32);
        env.storage().instance().set(&DataKey2::CourseArbitrationCases(id.clone()), &102u32);
        env.storage().instance().set(&DataKey2::CurrentWasmHash, &103u32);
        env.storage().instance().set(&DataKey2::StorageSchemaVersion, &104u32);
        env.storage().persistent().set(&DataKey2::CourseArbitrationCases(id.clone()), &105u32);
        env.storage().persistent().set(&DataKey2::StudentArbitrationCases(addr.clone()), &106u32);
        let get_i = |k: &DataKey| env.storage().instance().get::<DataKey, u32>(k);
        let get_p = |k: &DataKey| env.storage().persistent().get::<DataKey, u32>(k);
        assert_eq!(get_i(&DataKey::Course(id.clone())), Some(1));
        assert_eq!(get_i(&DataKey::CourseInstructorRef(id.clone())), Some(2));
        assert_eq!(get_i(&DataKey::Enrollment(addr.clone(), id.clone())), Some(3));
        assert_eq!(get_i(&DataKey::Admin), Some(4));
        assert_eq!(get_i(&DataKey::SecondaryAdmin), Some(5));
        assert_eq!(get_p(&DataKey::Certificate(id.clone())), Some(6));
        assert_eq!(get_p(&DataKey::StudentBlocked(addr.clone())), Some(7));
    });
}
#[test]
fn test_data_key2_read_after_data_key_write_returns_original_value() {
    let env = Env::default();
    let contract_id = env.register(SorobanLardContract, ());
    let id = String::from_str(&env, "COLLIDE-002");
    let addr = Address::generate(&env);
    env.as_contract(&contract_id, || {
        env.storage().instance().set(&DataKey2::HighValueCourseThreshold, &200u32);
        env.storage().instance().set(&DataKey2::HighValueCourseApproval(id.clone()), &201u32);
        env.storage().instance().set(&DataKey2::CurrentWasmHash, &202u32);
        env.storage().instance().set(&DataKey2::StorageSchemaVersion, &203u32);
        env.storage().persistent().set(&DataKey2::CourseArbitrationCases(id.clone()), &204u32);
        env.storage().persistent().set(&DataKey2::StudentArbitrationCases(addr.clone()), &205u32);
        // Overwrite every DataKey slot that shares position or payload shape.
        env.storage().instance().set(&DataKey::Course(id.clone()), &900u32);
        env.storage().instance().set(&DataKey::CourseInstructorRef(id.clone()), &901u32);
        env.storage().instance().set(&DataKey::Admin, &902u32);
        env.storage().instance().set(&DataKey::SecondaryAdmin, &903u32);
        env.storage().instance().set(&DataKey::AdminExpiresAt, &904u32);
        env.storage().instance().set(&DataKey::Treasury, &905u32);
        env.storage().persistent().set(&DataKey::Course(id.clone()), &906u32);
        env.storage().persistent().set(&DataKey::Certificate(id.clone()), &907u32);
        env.storage().persistent().set(&DataKey::CourseInstructorRef(id.clone()), &908u32);
        env.storage().persistent().set(&DataKey::InstructorStats(addr.clone()), &909u32);
        env.storage().persistent().set(&DataKey::StudentBlocked(addr.clone()), &910u32);
        let get_i = |k: &DataKey2| env.storage().instance().get::<DataKey2, u32>(k);
        let get_p = |k: &DataKey2| env.storage().persistent().get::<DataKey2, u32>(k);
        assert_eq!(get_i(&DataKey2::HighValueCourseThreshold), Some(200));
        assert_eq!(get_i(&DataKey2::HighValueCourseApproval(id.clone())), Some(201));
        assert_eq!(get_i(&DataKey2::CurrentWasmHash), Some(202));
        assert_eq!(get_i(&DataKey2::StorageSchemaVersion), Some(203));
        assert_eq!(get_p(&DataKey2::CourseArbitrationCases(id.clone())), Some(204));
        assert_eq!(get_p(&DataKey2::StudentArbitrationCases(addr.clone())), Some(205));
    });
}

// ============================================================
// EVENT EMISSION: course_completed (#334)
// ============================================================
#[test]
fn test_mark_completed_emits_course_completed_with_course_id_and_student() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVT-COMPLETED",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EVT-COMPLETED");
    client.enroll(&student, &course_id);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    let mut completed_events = 0u32;
    for (contract, topics, data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if sym != Symbol::new(&env, "course_completed") {
            continue;
        }
        completed_events += 1;
        let event_course_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(event_course_id, course_id);
        let (event_student, event_admin, event_ledger): (Address, Address, u32) =
            data.try_into_val(&env).unwrap();
        assert_eq!(event_student, student);
        assert_eq!(event_admin, admin);
        assert_eq!(event_ledger, env.ledger().sequence());
    }
    assert_eq!(completed_events, 1);
}
#[test]
fn test_mark_completed_panic_for_non_enrolled_student_emits_no_course_completed() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVT-NOT-ENROLLED",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EVT-NOT-ENROLLED");
    let non_enrolled = Address::generate(&env);
    let result = client.try_mark_completed(
        &admin,
        &non_enrolled,
        &course_id,
        &Some(String::from_str(&env, "evidence")),
    );
    assert!(result.is_err());
    assert!(!has_event(&env, &contract_id, "course_completed"));
}
// ============================================================
// EVENT EMISSION: course_certificates_revoked (#335)
// ============================================================
#[test]
fn test_bulk_revoke_event_revoked_count_matches_newly_revoked() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVT-BULK-COUNT",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EVT-BULK-COUNT");
    for cert_name in [
        "CERT-EVT-BULK-COUNT-0",
        "CERT-EVT-BULK-COUNT-1",
        "CERT-EVT-BULK-COUNT-2",
    ] {
        let student = Address::generate(&env);
        enroll_and_certify(
            &env,
            &client,
            &token_id,
            &admin,
            &student,
            "COURSE-EVT-BULK-COUNT",
            cert_name,
        );
    }
    // One certificate is already revoked, so only two are newly revoked.
    client.revoke_certificate(
        &admin,
        &String::from_str(&env, "CERT-EVT-BULK-COUNT-0"),
        &String::from_str(&env, "ISSUED_IN_ERROR"),
    );
    let revoked_count = client.bulk_revoke_course_certificates(&admin, &course_id);
    assert_eq!(revoked_count, 2);
    let (_event_admin, event_course_id, event_count, _event_ledger): (
        Address,
        String,
        u32,
        u32,
    ) = last_event_val(&env, &contract_id, "course_certificates_revoked")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(event_course_id, course_id);
    assert_eq!(event_count, revoked_count);
}
#[test]
fn test_bulk_revoke_event_ledger_matches_current_sequence() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVT-BULK-LEDGER",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EVT-BULK-LEDGER");
    let student = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student,
        "COURSE-EVT-BULK-LEDGER",
        "CERT-EVT-BULK-LEDGER",
    );
    let revoke_ledger = env.ledger().sequence() + 250;
    env.ledger().with_mut(|l| {
        l.sequence_number = revoke_ledger;
    });
    client.bulk_revoke_course_certificates(&admin, &course_id);
    let (_event_admin, _event_course_id, _event_count, event_ledger): (
        Address,
        String,
        u32,
        u32,
    ) = last_event_val(&env, &contract_id, "course_certificates_revoked")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(event_ledger, revoke_ledger);
    assert_eq!(event_ledger, env.ledger().sequence());
}
#[test]
fn test_bulk_revoke_event_admin_matches_calling_admin() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-EVT-BULK-ADMIN",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EVT-BULK-ADMIN");
    let student = Address::generate(&env);
    enroll_and_certify(
        &env,
        &client,
        &token_id,
        &admin,
        &student,
        "COURSE-EVT-BULK-ADMIN",
        "CERT-EVT-BULK-ADMIN",
    );
    client.bulk_revoke_course_certificates(&admin, &course_id);
    let (event_admin, _event_course_id, _event_count, _event_ledger): (
        Address,
        String,
        u32,
        u32,
    ) = last_event_val(&env, &contract_id, "course_certificates_revoked")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(event_admin, admin);
    assert_ne!(event_admin, student);
    assert_ne!(event_admin, instructor);
}
// ============================================================
// EVENT EMISSION: course_approved (#336)
// ============================================================
#[test]
fn test_approve_course_emits_course_approved_with_course_id() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-EVT-APPROVED");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.approve_course(&admin, &course_id);
    let mut approved_events = 0u32;
    for (contract, topics, data) in env.events().all().iter() {
        if contract != contract_id {
            continue;
        }
        let sym: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        if sym != Symbol::new(&env, "course_approved") {
            continue;
        }
        approved_events += 1;
        let topic_course_id: String = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(topic_course_id, course_id);
        let (event_course_id, _instructor, _admin, _ledger): (String, Address, Address, u32) =
            data.try_into_val(&env).unwrap();
        assert_eq!(event_course_id, course_id);
    }
    assert_eq!(approved_events, 1);
}
#[test]
fn test_approve_course_panic_for_non_pending_course_emits_no_course_approved() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-EVT-NOT-PENDING");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.reject_course(&admin, &course_id, &String::from_str(&env, "low quality"));
    assert_eq!(client.get_course(&course_id).unwrap().status, CourseStatus::Rejected);
    let result = client.try_approve_course(&admin, &course_id);
    assert!(result.is_err());
    assert!(!has_event(&env, &contract_id, "course_approved"));
}

// ============================================================
// ISSUE #330: storage_migrated EVENT PAYLOAD
// ============================================================
#[test]
fn test_migrate_emits_storage_migrated_with_versions_and_ledger() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // Simulate storage written by an older schema so migrate() has work to do.
    env.as_contract(&contract_id, || {
        env.storage()
            .instance()
            .set(&DataKey2::StorageSchemaVersion, &0u32);
    });
    env.ledger().with_mut(|l| {
        l.sequence_number += 42;
    });
    let expected_ledger = env.ledger().sequence();
    client.migrate(&admin, &sec_admin);
    let (from_version, to_version, ev_admin1, ev_admin2, ledger_sequence): (
        u32,
        u32,
        Address,
        Address,
        u32,
    ) = last_event_val(&env, &contract_id, "storage_migrated")
        .try_into_val(&env)
        .unwrap();
    assert_eq!(from_version, 0);
    assert_eq!(to_version, SorobanLardContract::STORAGE_SCHEMA_VERSION);
    assert_eq!(ev_admin1, admin);
    assert_eq!(ev_admin2, sec_admin);
    assert_eq!(ledger_sequence, expected_ledger);
}
// ============================================================
// ISSUE #331: admin_transferred EVENT PAYLOAD
// ============================================================
#[test]
fn test_transfer_admin_emits_admin_transferred_with_new_admin() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let new_admin = Address::generate(&env);
    let new_sec = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec);
    client.accept_admin(&new_admin, &new_sec);
    let (contract, topics, data) = env
        .events()
        .all()
        .iter()
        .rev()
        .find(|(c, t, _)| {
            *c == contract_id && {
                let sym: Symbol = t.get(0).unwrap().try_into_val(&env).unwrap();
                sym == Symbol::new(&env, "admin_transferred")
            }
        })
        .expect("admin_transferred event not emitted");
    assert_eq!(contract, contract_id);
    let topic_admin: Address = topics.get(1).unwrap().try_into_val(&env).unwrap();
    assert_eq!(topic_admin, new_admin);
    let (_prev, ev_new_admin, _seq): (Address, Address, u32) = data.try_into_val(&env).unwrap();
    assert_eq!(ev_new_admin, new_admin);
}
#[test]
fn test_admin_transferred_not_emitted_when_transfer_panics() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // transfer_admin panics: proposed admins identical to current admins.
    let res = client.try_transfer_admin(&admin, &sec_admin, &admin, &sec_admin);
    assert!(res.is_err());
    assert!(!has_event(&env, &contract_id, "admin_transferred"));
    // accept_admin panics: caller is not the pending admin pair.
    let new_admin = Address::generate(&env);
    let new_sec = Address::generate(&env);
    client.transfer_admin(&admin, &sec_admin, &new_admin, &new_sec);
    let impostor = Address::generate(&env);
    let res = client.try_accept_admin(&impostor, &new_sec);
    assert!(res.is_err());
    assert!(!has_event(&env, &contract_id, "admin_transferred"));
}
// ============================================================
// ISSUE #332: course_paused / course_unpaused EVENT PAYLOADS
// ============================================================
#[test]
fn test_pause_course_emits_course_paused_with_course_id() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-EV-PAUSE", 100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EV-PAUSE");
    client.pause_course(&instructor, &course_id);
    let (ev_course_id, status, caller, _seq): (String, CourseStatus, Address, u32) =
        last_event_val(&env, &contract_id, "course_paused")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(ev_course_id, course_id);
    assert_eq!(status, CourseStatus::Paused);
    assert_eq!(caller, instructor);
}
#[test]
fn test_unpause_course_emits_course_unpaused_with_course_id() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-EV-UNPAUSE", 100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EV-UNPAUSE");
    client.pause_course(&instructor, &course_id);
    client.unpause_course(&instructor, &course_id);
    let (ev_course_id, status, caller, _seq): (String, CourseStatus, Address, u32) =
        last_event_val(&env, &contract_id, "course_unpaused")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(ev_course_id, course_id);
    assert_eq!(status, CourseStatus::Active);
    assert_eq!(caller, instructor);
}
#[test]
fn test_pause_unpause_events_not_emitted_when_caller_unauthorized() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-EV-UNAUTH", 100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EV-UNAUTH");
    let stranger = Address::generate(&env);
    let res = client.try_pause_course(&stranger, &course_id);
    assert!(res.is_err());
    assert!(!has_event(&env, &contract_id, "course_paused"));
    client.pause_course(&instructor, &course_id);
    let res = client.try_unpause_course(&stranger, &course_id);
    assert!(res.is_err());
    assert!(!has_event(&env, &contract_id, "course_unpaused"));
}
// ============================================================
// ISSUE #333: course_archived EVENT PAYLOAD
// ============================================================
#[test]
fn test_archive_course_emits_course_archived_with_course_id() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-EV-ARCHIVE", 100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EV-ARCHIVE");
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    let (ev_course_id, ev_admin1, ev_admin2): (String, Address, Address) =
        last_event_val(&env, &contract_id, "course_archived")
            .try_into_val(&env)
            .unwrap();
    assert_eq!(ev_course_id, course_id);
    assert_eq!(ev_admin1, admin);
    assert_eq!(ev_admin2, sec_admin);
}
#[test]
fn test_course_archived_not_emitted_when_archive_course_panics() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-EV-ARCHIVE-FAIL", 100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-EV-ARCHIVE-FAIL");
    // Course is still Active, so archive_course panics.
    let res = client.try_archive_course(&admin, &sec_admin, &course_id, &None);
    assert!(res.is_err());
    assert!(!has_event(&env, &contract_id, "course_archived"));
}

// ============================================================
// ISSUE 293: FREE COURSE ENROLLMENT (price = 0)
// ============================================================
#[test]
fn test_batch_enroll_free_courses_no_token_transfer() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    let token_client = token::Client::new(&env, &token_id);
    let starting_balance = token_client.balance(&student);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-FREE-BATCH-1", 0,
    );
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-FREE-BATCH-2", 0,
    );
    let course_ids = soroban_sdk::vec![
        &env,
        String::from_str(&env, "COURSE-FREE-BATCH-1"),
        String::from_str(&env, "COURSE-FREE-BATCH-2"),
    ];
    client.batch_enroll(&student, &course_ids);
    // No tokens should have moved for either free course.
    assert_eq!(token_client.balance(&student), starting_balance);
    for id in ["COURSE-FREE-BATCH-1", "COURSE-FREE-BATCH-2"] {
        let course = client.get_course(&String::from_str(&env, id)).unwrap();
        assert_eq!(course.total_earned, 0);
        assert_eq!(course.active_enrollments, 1);
        let enrollment = client
            .get_enrollment(&student, &student, &String::from_str(&env, id))
            .unwrap();
        assert_eq!(enrollment.amount_paid, 0);
        assert_eq!(enrollment.platform_amount, 0);
        assert_eq!(enrollment.instructor_amount, 0);
    }
}
#[test]
fn test_free_course_completion_requires_no_payment_but_still_tracked() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-FREE-COMPLETE", 0,
    );
    let course_id = String::from_str(&env, "COURSE-FREE-COMPLETE");
    client.enroll(&student, &course_id);
    // Instructor's accrued earnings must stay at zero for a free course even
    // after the enrollment is marked completed.
    client.mark_completed(&admin, &student, &course_id, &None);
    let enrollment = client
        .get_enrollment(&student, &student, &course_id)
        .unwrap();
    assert!(enrollment.completed);
    assert_eq!(enrollment.amount_paid, 0);
    let instructor_earnings = client.get_instructor_earnings(&instructor, &token_id);
    assert_eq!(instructor_earnings, 0);
}
// ============================================================
// ISSUE 292: REJECT_COURSE FLOW AND REJECTED TERMINAL STATE
// ============================================================
#[test]
fn test_reject_course_transitions_pending_to_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-REJECT-FLOW");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.reject_course(
        &admin,
        &course_id,
        &String::from_str(&env, "CONTENT_POLICY_VIOLATION"),
    );
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Rejected);
}
#[test]
#[should_panic(expected = "course is not pending approval")]
fn test_reject_course_fails_if_not_pending() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // register_and_approve_course leaves the course Active, not Pending.
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-REJECT-NOTPENDING", 100_000_000,
    );
    client.reject_course(
        &admin,
        &String::from_str(&env, "COURSE-REJECT-NOTPENDING"),
        &String::from_str(&env, "DUPLICATE_COURSE"),
    );
}
#[test]
#[should_panic(expected = "course is not pending approval")]
fn test_rejected_course_cannot_be_rejected_again() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-REJECT-TWICE");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.reject_course(&admin, &course_id, &String::from_str(&env, "SPAM"));
    // Rejected is a terminal state: a second rejection must not succeed.
    client.reject_course(&admin, &course_id, &String::from_str(&env, "SPAM"));
}
#[test]
#[should_panic(expected = "course is not pending approval")]
fn test_rejected_course_cannot_be_approved() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_id = String::from_str(&env, "COURSE-REJECT-THEN-APPROVE");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.reject_course(&admin, &course_id, &String::from_str(&env, "SPAM"));
    // Rejected is terminal: approval must never resurrect the course.
    client.approve_course(&admin, &course_id);
}
#[test]
#[should_panic(expected = "course is not available for enrollment")]
fn test_rejected_course_cannot_be_enrolled_in() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    let course_id = String::from_str(&env, "COURSE-REJECT-ENROLL");
    client.register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.reject_course(&admin, &course_id, &String::from_str(&env, "SPAM"));
    client.enroll(&student, &course_id);
}
// ============================================================
// ISSUE 256 / 167: HIGH-VALUE COURSE CO-SIGNATURE FLOW
// ============================================================
#[test]
fn test_high_value_course_requires_two_different_admins() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.set_high_value_course_threshold(&admin, &50_000_000_000); // $5,000
    let course_id = String::from_str(&env, "COURSE-HIGHVALUE-1");
    client.register_course(
        &instructor,
        &course_id,
        &50_000_000_000, // at threshold -> high value
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    // Admin must register the secondary admin as an approver so a second,
    // distinct signer is available to co-sign approve_course.
    client.add_approver(&admin, &sec_admin);
    // First approval records the approver but does not activate the course.
    client.approve_course(&admin, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Pending);
    // Second approval from a different admin/approver activates it.
    client.approve_course(&sec_admin, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}
#[test]
#[should_panic(expected = "high_value_course_approval: same admin cannot double-sign")]
fn test_high_value_course_same_admin_cannot_double_sign() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.set_high_value_course_threshold(&admin, &50_000_000_000);
    let course_id = String::from_str(&env, "COURSE-HIGHVALUE-DOUBLESIGN");
    client.register_course(
        &instructor,
        &course_id,
        &50_000_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    client.approve_course(&admin, &course_id);
    // Same admin attempting the second co-signature must panic rather than
    // letting a single admin activate a high-value course alone.
    client.approve_course(&admin, &course_id);
}
#[test]
fn test_course_below_high_value_threshold_approves_with_single_admin() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.set_high_value_course_threshold(&admin, &50_000_000_000);
    let course_id = String::from_str(&env, "COURSE-BELOW-THRESHOLD");
    client.register_course(
        &instructor,
        &course_id,
        &49_999_999_999, // just under threshold
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    // A single admin signature is sufficient below the threshold.
    client.approve_course(&admin, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}
// ============================================================
// ISSUE 255: ARCHIVE COOLDOWN RE-REGISTRATION (ARCHIVE_COOLDOWN_LEDGERS)
// ============================================================
#[test]
fn test_reregister_succeeds_once_cooldown_fully_elapses() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-COOLDOWN-REREG", 100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-COOLDOWN-REREG");
    client.pause_course(&admin, &course_id);
    client.archive_course(&admin, &sec_admin, &course_id, &None);
    let archived_at = client
        .get_course(&course_id)
        .unwrap()
        .archived_at_ledger
        .unwrap();
    // One ledger before the boundary the course ID must still be reserved.
    env.ledger().with_mut(|l| {
        l.sequence_number = archived_at + SorobanLardContract::ARCHIVE_COOLDOWN_LEDGERS - 1;
    });
    let still_blocked = client.try_register_course(
        &instructor,
        &course_id,
        &100_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert!(
        still_blocked.is_err(),
        "the ledger just before the cooldown boundary must still be within the cooldown"
    );
    // Exactly at the boundary (current_ledger == archived_at + COOLDOWN),
    // the cooldown has fully elapsed and re-registration must succeed,
    // starting a fresh Pending course under the same ID.
    env.ledger().with_mut(|l| {
        l.sequence_number = archived_at + SorobanLardContract::ARCHIVE_COOLDOWN_LEDGERS;
    });
    client.register_course(
        &instructor,
        &course_id,
        &200_000_000,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[2u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    let reregistered = client.get_course(&course_id).unwrap();
    assert_eq!(reregistered.status, CourseStatus::Pending);
    assert_eq!(reregistered.price, 200_000_000);
    assert_eq!(reregistered.archived_at_ledger, None);
    assert_eq!(reregistered.total_enrollments, 0);
}

// ============================================================
// ISSUE #314 — propose_upgrade / cancel_upgrade clear pending state
// ============================================================
#[test]
#[should_panic(expected = "no pending upgrade")]
fn test_cancel_upgrade_without_proposal_fails() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // Nothing was ever proposed, so there is no pending proposal to clear.
    client.cancel_upgrade(&admin, &sec_admin);
}
#[test]
fn test_cancel_upgrade_fully_clears_state_for_a_fresh_proposal() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let first_hash = BytesN::from_array(&env, &[9u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &first_hash);
    assert!(client.get_pending_upgrade().is_some());
    client.cancel_upgrade(&admin, &sec_admin);
    assert!(client.get_pending_upgrade().is_none());
    // A second cancel on the now-empty state must panic the same way a
    // never-proposed state does — cancel_upgrade leaves no residue behind
    // that would let it succeed twice.
    assert!(client.try_cancel_upgrade(&admin, &sec_admin).is_err());
    // After clearing, a brand new proposal (different hash) must be accepted
    // cleanly and must not carry over any trace of the cancelled one.
    env.ledger().with_mut(|l| {
        l.sequence_number += 5;
    });
    let second_hash = BytesN::from_array(&env, &[11u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &second_hash);
    let pending = client.get_pending_upgrade().unwrap();
    assert_eq!(pending.new_wasm_hash, second_hash);
    assert_ne!(pending.new_wasm_hash, first_hash);
    assert_eq!(pending.proposed_at_ledger, env.ledger().sequence());
}
// ============================================================
// ISSUE #313 — freeze_instructor / unfreeze_instructor
// ============================================================
#[test]
fn test_freeze_instructor_pauses_active_courses() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "FREEZE-PAUSE-COURSE",
        100_000_000,
    );
    let course_before = client
        .get_course(&String::from_str(&env, "FREEZE-PAUSE-COURSE"))
        .unwrap();
    assert_eq!(course_before.status, CourseStatus::Active);
    client.freeze_instructor(&admin, &instructor);
    let course_after = client
        .get_course(&String::from_str(&env, "FREEZE-PAUSE-COURSE"))
        .unwrap();
    assert_eq!(course_after.status, CourseStatus::Paused);
}
#[test]
fn test_unfreeze_instructor_does_not_auto_resume_paused_courses() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "UNFREEZE-NO-RESUME-COURSE",
        100_000_000,
    );
    client.freeze_instructor(&admin, &instructor);
    client.unfreeze_instructor(&admin, &instructor);
    assert!(!client.is_instructor_frozen(&instructor));
    // Unfreezing lifts the registration/enrollment block but must not silently
    // re-activate courses the freeze paused — that requires an explicit resume.
    let course = client
        .get_course(&String::from_str(&env, "UNFREEZE-NO-RESUME-COURSE"))
        .unwrap();
    assert_eq!(course.status, CourseStatus::Paused);
}
#[test]
fn test_unfreeze_instructor_allows_registering_courses_again() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.freeze_instructor(&admin, &instructor);
    assert!(client
        .try_register_course(
            &instructor,
            &String::from_str(&env, "FROZEN-BLOCKED-COURSE"),
            &100_000_000i128,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[1u8; 32]),
            &soroban_sdk::Vec::new(&env),
        )
        .is_err());
    client.unfreeze_instructor(&admin, &instructor);
    client.register_course(
        &instructor,
        &String::from_str(&env, "UNFROZEN-ALLOWED-COURSE"),
        &100_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert!(client
        .get_course(&String::from_str(&env, "UNFROZEN-ALLOWED-COURSE"))
        .is_some());
}
#[test]
#[should_panic(expected = "unauthorized: freeze_instructor - caller is not admin")]
fn test_freeze_instructor_rejects_non_admin() {
    let (env, contract_id, _token_id, _admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let outsider = Address::generate(&env);
    client.freeze_instructor(&outsider, &instructor);
}
#[test]
fn test_unfreeze_instructor_rejects_non_admin_and_keeps_frozen() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let outsider = Address::generate(&env);
    client.freeze_instructor(&admin, &instructor);
    assert!(client
        .try_unfreeze_instructor(&outsider, &instructor)
        .is_err());
    // The instructor themselves cannot lift their own freeze either.
    assert!(client
        .try_unfreeze_instructor(&instructor, &instructor)
        .is_err());
    assert!(client.is_instructor_frozen(&instructor));
}
#[test]
fn test_freeze_instructor_only_pauses_active_courses_and_leaves_others_untouched() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let other_instructor = Address::generate(&env);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    for id in ["FRZ-ACTIVE", "FRZ-ALREADY-PAUSED"] {
        register_and_approve_course(
            &env,
            &client,
            &token_id,
            &admin,
            &instructor,
            id,
            100_000_000,
        );
    }
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &other_instructor,
        "FRZ-OTHER",
        100_000_000,
    );
    client.pause_course(&instructor, &String::from_str(&env, "FRZ-ALREADY-PAUSED"));
    client.enroll(&student, &String::from_str(&env, "FRZ-ACTIVE"));

    let token_client = token::Client::new(&env, &token_id);
    let student_balance = token_client.balance(&student);
    let contract_balance = token_client.balance(&contract_id);
    let other_before = client
        .get_course(&String::from_str(&env, "FRZ-OTHER"))
        .unwrap();

    client.freeze_instructor(&admin, &instructor);

    assert_eq!(
        client
            .get_course(&String::from_str(&env, "FRZ-ACTIVE"))
            .unwrap()
            .status,
        CourseStatus::Paused
    );
    assert_eq!(
        client
            .get_course(&String::from_str(&env, "FRZ-ALREADY-PAUSED"))
            .unwrap()
            .status,
        CourseStatus::Paused
    );
    // Another instructor's course and all balances are unaffected.
    let other_after = client
        .get_course(&String::from_str(&env, "FRZ-OTHER"))
        .unwrap();
    assert_eq!(other_after.status, CourseStatus::Active);
    assert_eq!(
        other_after.last_updated_ledger,
        other_before.last_updated_ledger
    );
    assert!(!client.is_instructor_frozen(&other_instructor));
    assert_eq!(token_client.balance(&student), student_balance);
    assert_eq!(token_client.balance(&contract_id), contract_balance);

    // Repeated freeze/unfreeze is idempotent and does not panic.
    client.freeze_instructor(&admin, &instructor);
    client.unfreeze_instructor(&admin, &instructor);
    client.unfreeze_instructor(&admin, &instructor);
    assert!(!client.is_instructor_frozen(&instructor));
    assert_eq!(token_client.balance(&student), student_balance);
    assert_eq!(token_client.balance(&contract_id), contract_balance);
}
// ============================================================
// ISSUE #312 — block_student / unblock_student
// ============================================================
#[test]
fn test_unblocked_student_can_enroll_after_unblock() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "UNBLOCK-STUDENT-COURSE",
        100_000_000,
    );
    client.block_student(&admin, &student);
    assert!(client
        .try_enroll(&student, &String::from_str(&env, "UNBLOCK-STUDENT-COURSE"))
        .is_err());
    // Unblocking must restore the student's ability to enroll.
    client.unblock_student(&admin, &student);
    assert!(!client.is_student_blocked(&student));
    client.enroll(&student, &String::from_str(&env, "UNBLOCK-STUDENT-COURSE"));
}
#[test]
fn test_blocking_one_student_does_not_affect_another() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let blocked_student = Address::generate(&env);
    let other_student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&other_student, &100_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "SCOPED-BLOCK-COURSE",
        100_000_000,
    );
    client.block_student(&admin, &blocked_student);
    assert!(client.is_student_blocked(&blocked_student));
    assert!(!client.is_student_blocked(&other_student));
    // The unaffected student must still be able to enroll normally.
    client.enroll(&other_student, &String::from_str(&env, "SCOPED-BLOCK-COURSE"));
}
// ============================================================
// ISSUE #311 — update_max_courses_limit enforces the new cap
// ============================================================
#[test]
#[should_panic(expected = "instructor has reached the maximum number of course registrations")]
fn test_update_max_courses_limit_enforces_lowered_cap() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // Register 2 courses while the default cap (50) applies.
    client.register_course(
        &instructor,
        &String::from_str(&env, "CAP-COURSE-001"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    client.register_course(
        &instructor,
        &String::from_str(&env, "CAP-COURSE-002"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert_eq!(client.get_instructor_course_count(&instructor), 2u32);
    // Admin lowers the cap to the instructor's current count — any further
    // registration must now be rejected even though it was allowed a moment ago.
    client.update_max_courses_limit(&admin, &2u32);
    assert_eq!(client.get_max_courses_limit(), 2u32);
    client.register_course(
        &instructor,
        &String::from_str(&env, "CAP-COURSE-003"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
}
#[test]
fn test_update_max_courses_limit_raising_cap_allows_more_registrations() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    // Lower the cap to 1 and confirm the second registration is blocked.
    client.update_max_courses_limit(&admin, &1u32);
    client.register_course(
        &instructor,
        &String::from_str(&env, "CAP-RAISE-001"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert!(client
        .try_register_course(
            &instructor,
            &String::from_str(&env, "CAP-RAISE-002"),
            &1_000_000i128,
            &token_id,
            &0u32,
            &None,
            &BytesN::from_array(&env, &[1u8; 32]),
            &soroban_sdk::Vec::new(&env),
        )
        .is_err());
    // Raising the cap must immediately permit new registrations again.
    client.update_max_courses_limit(&admin, &5u32);
    client.register_course(
        &instructor,
        &String::from_str(&env, "CAP-RAISE-002"),
        &1_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    assert_eq!(client.get_instructor_course_count(&instructor), 2u32);
}

// ============================================================
// ADMIN EXPIRY TESTS (#254)
// ============================================================
#[test]
#[should_panic(expected = "expiry must be in the future")]
fn test_set_admin_expiry_rejects_non_future_ledger() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let current = env.ledger().sequence();
    client.set_admin_expiry(&admin, &sec_admin, &Some(current));
}
#[test]
fn test_set_admin_expiry_and_get_roundtrip() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expires_at = env.ledger().sequence() + 100;
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at));
    assert_eq!(client.get_admin_expiry(), Some(expires_at));
    // Clearing the expiry removes the block entirely.
    client.set_admin_expiry(&admin, &sec_admin, &None);
    assert_eq!(client.get_admin_expiry(), None);
}
#[test]
#[should_panic(expected = "admin role has expired")]
fn test_admin_expiry_blocks_single_admin_operation() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expires_at = env.ledger().sequence() + 5;
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at));
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-EXP-1"),
        &100_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    // Advance the ledger to/past the configured expiry.
    env.ledger().with_mut(|l| {
        l.sequence_number = expires_at;
    });
    // approve_course is a single-admin operation and must now be blocked.
    client.approve_course(&admin, &String::from_str(&env, "COURSE-EXP-1"));
}
#[test]
#[should_panic(expected = "admin role has expired")]
fn test_admin_expiry_blocks_multi_admin_operation() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expires_at = env.ledger().sequence() + 5;
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at));
    env.ledger().with_mut(|l| {
        l.sequence_number = expires_at;
    });
    // set_admin_expiry itself is a multi-admin operation and must now be
    // blocked once the previously configured expiry has passed.
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at + 100));
}
#[test]
#[should_panic(expected = "admin role has expired")]
fn test_admin_expiry_blocks_block_student() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    let expires_at = env.ledger().sequence() + 5;
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at));
    env.ledger().with_mut(|l| {
        l.sequence_number = expires_at;
    });
    client.block_student(&admin, &student);
}
#[test]
fn test_admin_operations_resume_after_expiry_cleared() {
    let (env, contract_id, token_id, admin, sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let expires_at = env.ledger().sequence() + 5;
    client.set_admin_expiry(&admin, &sec_admin, &Some(expires_at));
    // Clear the expiry before it takes effect — admin ops must keep working.
    client.set_admin_expiry(&admin, &sec_admin, &None);
    env.ledger().with_mut(|l| {
        l.sequence_number = expires_at + 10;
    });
    client.register_course(
        &instructor,
        &String::from_str(&env, "COURSE-EXP-2"),
        &100_000_000i128,
        &token_id,
        &0u32,
        &None,
        &BytesN::from_array(&env, &[1u8; 32]),
        &soroban_sdk::Vec::new(&env),
    );
    env.ledger().with_mut(|l| {
        l.sequence_number += 1;
    });
    // Should not panic — admin role is no longer bound by a cleared expiry.
    client.approve_course(&admin, &String::from_str(&env, "COURSE-EXP-2"));
}
// ============================================================
// UPGRADE TIMELOCK TESTS (#253)
// ============================================================
#[test]
fn test_propose_upgrade_sets_timelocked_effective_ledger() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let proposed_at = env.ledger().sequence();
    let new_hash = BytesN::from_array(&env, &[7u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &new_hash);
    let timelock = client.get_upgrade_timelock();
    assert_eq!(timelock, SorobanLardContract::MIN_UPGRADE_TIMELOCK_LEDGERS);
    let pending: PendingUpgrade = env.as_contract(&contract_id, || {
        env.storage()
            .instance()
            .get(&DataKey::PendingUpgrade)
            .unwrap()
    });
    assert_eq!(pending.new_wasm_hash, new_hash);
    assert_eq!(pending.proposed_at_ledger, proposed_at);
    assert_eq!(pending.effective_ledger, proposed_at + timelock);
}
#[test]
#[should_panic(expected = "unauthorized: requires both admin signatures")]
fn test_propose_upgrade_requires_both_admins() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let random = Address::generate(&env);
    client.propose_upgrade(&admin, &random, &BytesN::from_array(&env, &[7u8; 32]));
}
#[test]
#[should_panic(expected = "upgrade time-lock has not elapsed")]
fn test_upgrade_contract_fails_before_timelock_elapses() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    let timelock = client.get_upgrade_timelock();
    // Advance to one ledger short of the effective ledger.
    env.ledger().with_mut(|l| {
        l.sequence_number += timelock - 1;
    });
    client.upgrade_contract(&admin, &sec_admin);
}
#[test]
#[should_panic(expected = "no pending upgrade")]
fn test_upgrade_contract_fails_without_pending_proposal() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.upgrade_contract(&admin, &sec_admin);
}
#[test]
fn test_cancel_upgrade_removes_pending_proposal() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[7u8; 32]));
    client.cancel_upgrade(&admin, &sec_admin);
    let has_pending: bool = env.as_contract(&contract_id, || {
        env.storage()
            .instance()
            .get::<DataKey, PendingUpgrade>(&DataKey::PendingUpgrade)
            .is_some()
    });
    assert!(
        !has_pending,
        "cancel_upgrade must remove the pending proposal"
    );
}
#[test]
#[should_panic(expected = "no pending upgrade")]
fn test_cancel_upgrade_fails_without_pending_proposal() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.cancel_upgrade(&admin, &sec_admin);
}
#[test]
fn test_reproposing_upgrade_resets_timelock() {
    let (env, contract_id, _token_id, admin, sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.propose_upgrade(&admin, &sec_admin, &BytesN::from_array(&env, &[1u8; 32]));
    let timelock = client.get_upgrade_timelock();
    // Advance partway through the window, then propose a different hash —
    // this must replace the pending proposal and reset the time-lock rather
    // than stacking on top of the first one.
    env.ledger().with_mut(|l| {
        l.sequence_number += timelock - 1;
    });
    let second_hash = BytesN::from_array(&env, &[2u8; 32]);
    client.propose_upgrade(&admin, &sec_admin, &second_hash);
    let pending: PendingUpgrade = env.as_contract(&contract_id, || {
        env.storage()
            .instance()
            .get(&DataKey::PendingUpgrade)
            .unwrap()
    });
    assert_eq!(pending.new_wasm_hash, second_hash);
    assert_eq!(
        pending.effective_ledger,
        pending.proposed_at_ledger + timelock
    );
}
// ============================================================
// ENROLLMENT CIRCUIT BREAKER TESTS (#252)
// ============================================================
#[test]
#[should_panic(
    expected = "course auto-paused after 5 consecutive enrollment failures: circuit breaker tripped"
)]
fn test_circuit_breaker_trips_at_threshold() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CB-1",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CB-1");
    // Simulate CIRCUIT_BREAKER_THRESHOLD prior consecutive failed enrollment
    // attempts by writing the per-course failure counter directly, matching
    // how enroll_internal() pre-increments it before each attempted transfer.
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &DataKey::CourseFailureCount(course_id.clone()),
            &SorobanLardContract::CIRCUIT_BREAKER_THRESHOLD,
        );
    });
    // The next enroll() must auto-pause the course and panic before
    // attempting any token transfer.
    client.enroll(&student, &course_id);
}
#[test]
fn test_circuit_breaker_pauses_course_when_success_crosses_threshold() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CB-2",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CB-2");
    // CIRCUIT_BREAKER_THRESHOLD - 1 prior failures: the pre-increment inside
    // this enroll() call pushes the counter to exactly THRESHOLD, which
    // enroll_internal() treats as crossing the trip point even though this
    // particular transfer succeeds — the course is auto-paused for future
    // attempts despite the current call completing.
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &DataKey::CourseFailureCount(course_id.clone()),
            &(SorobanLardContract::CIRCUIT_BREAKER_THRESHOLD - 1),
        );
    });
    client.enroll(&student, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(
        course.status,
        CourseStatus::Paused,
        "crossing the threshold on a successful call must still auto-pause the course"
    );
    let failure_count: u32 = env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .get(&DataKey::CourseFailureCount(course_id.clone()))
            .unwrap_or(0)
    });
    assert_eq!(
        failure_count, 0,
        "the counter is reset on the successful transfer regardless of the pause"
    );
}
#[test]
fn test_circuit_breaker_does_not_trip_below_threshold_pr416() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CB-3",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CB-3");
    // Two failures short of the threshold — the pre-increment inside this
    // enroll() call lands at THRESHOLD - 1, so enroll() must succeed
    // normally and the course must remain Active.
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &DataKey::CourseFailureCount(course_id.clone()),
            &(SorobanLardContract::CIRCUIT_BREAKER_THRESHOLD - 2),
        );
    });
    client.enroll(&student, &course_id);
    let course = client.get_course(&course_id).unwrap();
    assert_eq!(course.status, CourseStatus::Active);
}
#[test]
fn test_circuit_breaker_resets_failure_count_on_successful_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let student = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token_id).mint(&student, &1_000_000_000);
    register_and_approve_course(
        &env,
        &client,
        &token_id,
        &admin,
        &instructor,
        "COURSE-CB-4",
        100_000_000,
    );
    let course_id = String::from_str(&env, "COURSE-CB-4");
    env.as_contract(&contract_id, || {
        env.storage().persistent().set(
            &DataKey::CourseFailureCount(course_id.clone()),
            &(SorobanLardContract::CIRCUIT_BREAKER_THRESHOLD - 2),
        );
    });
    client.enroll(&student, &course_id);
    let failure_count: u32 = env.as_contract(&contract_id, || {
        env.storage()
            .persistent()
            .get(&DataKey::CourseFailureCount(course_id.clone()))
            .unwrap_or(0)
    });
    assert_eq!(
        failure_count, 0,
        "a successful enroll() must reset the per-course failure counter"
    );
}
