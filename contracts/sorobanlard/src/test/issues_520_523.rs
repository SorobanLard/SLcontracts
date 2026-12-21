//! Tests for #520-#523: arbitration fee handling and minimum completion ledgers.

use super::*;

/// Mints exactly `amount` to a fresh address that is not enrolled anywhere.
fn jh_funded_caller(env: &Env, token_id: &Address, amount: i128) -> Address {
    let caller = Address::generate(env);
    if amount > 0 {
        token::StellarAssetClient::new(env, token_id).mint(&caller, &amount);
    }
    caller
}

/// #523 - the contract has no "already refunded" guard on escalation. Once a
/// refund is approved the request is no longer Pending, so the former student
/// can escalate and pays the fee like any other caller. The refunded
/// enrollment stays archived and is not revived by the escalation.
#[test]
fn jh_escalation_after_approved_refund_is_accepted_and_charges_fee() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token = token::Client::new(&env, &token_id);
    let fee = 5_000_000i128;
    let course_str = "COURSE-JH-523";
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, course_str, fee,
    );
    let course_id = String::from_str(&env, course_str);
    let bystander = mint_and_enroll_student(&env, &client, &token_id, course_str);

    client.request_refund(&student, &course_id);
    client.process_refund(&admin, &student, &course_id, &true);

    let student_before = token.balance(&student);
    let contract_before = token.balance(&contract_id);
    let bystander_before = token.balance(&bystander);

    client.escalate_to_arbitration(&student, &course_id);

    assert_eq!(token.balance(&student), student_before - fee);
    assert_eq!(token.balance(&contract_id), contract_before + fee);
    assert_eq!(token.balance(&bystander), bystander_before);

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(case.status, DisputeStatus::Open);
    assert_eq!(case.fee_paid, fee);

    // The refunded enrollment is not restored and stays flagged in history.
    assert!(client.get_enrollment(&student, &student, &course_id).is_none());
    let history = client.get_enrollment_history(&student, &student, &course_id);
    assert_eq!(history.len(), 1);
    assert!(history.get(0).unwrap().is_refunded);

    // The unrelated enrollment is untouched.
    let other = client.get_enrollment(&bystander, &bystander, &course_id).unwrap();
    assert!(!other.is_refunded);
    assert!(client.get_arbitration_case(&bystander, &course_id).is_none());
}

/// #523 - while the refund is still Pending, escalation is refused and no fee
/// moves.
#[test]
fn jh_escalation_with_pending_refund_is_rejected_without_charge() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token = token::Client::new(&env, &token_id);
    let course_str = "COURSE-JH-523-P";
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, course_str, 5_000_000,
    );
    let course_id = String::from_str(&env, course_str);

    client.request_refund(&student, &course_id);
    let before = token.balance(&student);

    assert!(client.try_escalate_to_arbitration(&student, &course_id).is_err());
    assert_eq!(token.balance(&student), before);
    assert!(client.get_arbitration_case(&student, &course_id).is_none());
}

/// #523 - after a rejected refund the enrollment remains active and
/// escalation is accepted.
#[test]
fn jh_escalation_after_rejected_refund_is_accepted() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_str = "COURSE-JH-523-R";
    let student = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, course_str, 5_000_000,
    );
    let course_id = String::from_str(&env, course_str);

    client.request_refund(&student, &course_id);
    client.process_refund(&admin, &student, &course_id, &false);
    client.escalate_to_arbitration(&student, &course_id);

    let case = client.get_arbitration_case(&student, &course_id).unwrap();
    assert_eq!(case.status, DisputeStatus::Open);
    let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
    assert!(!enrollment.is_refunded);
}

/// #522 - the fee is read from config, not passed by the caller. A caller
/// holding exactly the configured fee can escalate and ends at zero balance.
#[test]
fn jh_escalation_with_exact_fee_balance_succeeds() {
    let (env, contract_id, token_id, admin, _sec_admin, treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token = token::Client::new(&env, &token_id);
    let fee = 7_000_000i128;
    let course_str = "COURSE-JH-522";
    let _enrolled = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, course_str, fee,
    );
    let course_id = String::from_str(&env, course_str);
    let caller = jh_funded_caller(&env, &token_id, fee);
    let contract_before = token.balance(&contract_id);
    let treasury_before = token.balance(&treasury);

    client.escalate_to_arbitration(&caller, &course_id);

    assert_eq!(token.balance(&caller), 0);
    assert_eq!(token.balance(&contract_id), contract_before + fee);
    assert_eq!(token.balance(&treasury), treasury_before);
    let case = client.get_arbitration_case(&caller, &course_id).unwrap();
    assert_eq!(case.fee_paid, fee);
    assert_eq!(case.status, DisputeStatus::Open);
}

/// #522 - a later fee change does not alter the fee recorded on an open case.
#[test]
fn jh_fee_change_after_escalation_does_not_alter_recorded_fee() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token = token::Client::new(&env, &token_id);
    let fee = 3_000_000i128;
    let course_str = "COURSE-JH-522-C";
    let _enrolled = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, course_str, fee,
    );
    let course_id = String::from_str(&env, course_str);
    let caller = jh_funded_caller(&env, &token_id, fee);

    client.escalate_to_arbitration(&caller, &course_id);
    client.set_arbitration_fee_config(&admin, &(fee * 4));

    assert_eq!(
        client.get_arbitration_case(&caller, &course_id).unwrap().fee_paid,
        fee
    );
    assert_eq!(token.balance(&caller), 0);
}

/// #522 - fee configuration is admin-only and a rejected call leaves the
/// configured fee unchanged.
#[test]
fn jh_non_admin_cannot_change_arbitration_fee() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.set_arbitration_fee_config(&admin, &1_000_000i128);
    let before = client.get_arbitration_fee_config().fee_per_case;

    let stranger = Address::generate(&env);
    assert!(client
        .try_set_arbitration_fee_config(&stranger, &9_000_000i128)
        .is_err());
    assert_eq!(client.get_arbitration_fee_config().fee_per_case, before);
}

/// #521 - a caller holding less than the fee is rejected: nothing is
/// transferred and no case is recorded. Boundary: fee - 1.
#[test]
fn jh_escalation_with_balance_below_fee_is_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let token = token::Client::new(&env, &token_id);
    let fee = 7_000_000i128;
    let course_str = "COURSE-JH-521";
    let _enrolled = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, course_str, fee,
    );
    let course_id = String::from_str(&env, course_str);
    let caller = jh_funded_caller(&env, &token_id, fee - 1);
    let contract_before = token.balance(&contract_id);

    assert!(client.try_escalate_to_arbitration(&caller, &course_id).is_err());

    assert_eq!(token.balance(&caller), fee - 1);
    assert_eq!(token.balance(&contract_id), contract_before);
    assert!(client.get_arbitration_case(&caller, &course_id).is_none());
    assert_eq!(client.get_arbitration_cases_by_course(&course_id).len(), 0);
}

/// #521 - a caller with no funds at all is rejected the same way.
#[test]
fn jh_escalation_with_zero_balance_is_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_str = "COURSE-JH-521-Z";
    let _enrolled = setup_arbitration(
        &env, &client, &token_id, &admin, &instructor, course_str, 1_000_000,
    );
    let course_id = String::from_str(&env, course_str);
    let caller = jh_funded_caller(&env, &token_id, 0);

    assert!(client.try_escalate_to_arbitration(&caller, &course_id).is_err());
    assert!(client.get_arbitration_case(&caller, &course_id).is_none());
}

/// #521 - with no fee configured the contract refuses escalation outright.
#[test]
#[should_panic(expected = "arbitration fee not configured")]
fn jh_escalation_without_configured_fee_is_rejected() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, "COURSE-JH-521-N", 1_000_000_000,
    );
    let caller = jh_funded_caller(&env, &token_id, 10_000_000);

    client.escalate_to_arbitration(&caller, &String::from_str(&env, "COURSE-JH-521-N"));
}

/// #520 - `update_min_completion_ledgers` is not retroactive: a course
/// registered under the old default keeps it, so an existing enrollment can
/// still be completed immediately after the default is raised.
#[test]
fn jh_raising_default_does_not_block_existing_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let course_str = "COURSE-JH-520-A";
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, course_str, 1_000_000_000,
    );
    let course_id = String::from_str(&env, course_str);
    let student = mint_and_enroll_student(&env, &client, &token_id, course_str);

    client.update_min_completion_ledgers(&admin, &500u32);

    assert_eq!(client.get_min_completion_ledgers(), 500);
    assert_eq!(client.get_course(&course_id).unwrap().min_completion_ledgers, 0);
    client.mark_completed(
        &admin,
        &student,
        &course_id,
        &Some(String::from_str(&env, "proof")),
    );
    let enrollment = client.get_enrollment(&student, &student, &course_id).unwrap();
    assert!(enrollment.completed);
}

/// #520 - a course keeps the duration it was registered with: lowering the
/// default afterwards does not release an enrollment that is still too early,
/// and the original boundary (exactly 100 ledgers) still applies.
#[test]
fn jh_lowering_default_does_not_release_existing_enrollment() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.update_min_completion_ledgers(&admin, &100u32);
    let course_str = "COURSE-JH-520-B";
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, course_str, 1_000_000_000,
    );
    let course_id = String::from_str(&env, course_str);
    let student = mint_and_enroll_student(&env, &client, &token_id, course_str);
    let enrolled_at = env.ledger().sequence();
    let proof = Some(String::from_str(&env, "proof"));

    // Before the update: one ledger short of the minimum is refused.
    env.ledger().with_mut(|l| l.sequence_number = enrolled_at + 99);
    assert!(client
        .try_mark_completed(&admin, &student, &course_id, &proof)
        .is_err());

    // After the update the existing course still requires 100 ledgers.
    client.update_min_completion_ledgers(&admin, &0u32);
    assert_eq!(client.get_min_completion_ledgers(), 0);
    assert_eq!(client.get_course(&course_id).unwrap().min_completion_ledgers, 100);
    assert!(client
        .try_mark_completed(&admin, &student, &course_id, &proof)
        .is_err());
    assert!(!client
        .get_enrollment(&student, &student, &course_id)
        .unwrap()
        .completed);

    // Exactly at the boundary it completes.
    env.ledger().with_mut(|l| l.sequence_number = enrolled_at + 100);
    client.mark_completed(&admin, &student, &course_id, &proof);
    assert!(client
        .get_enrollment(&student, &student, &course_id)
        .unwrap()
        .completed);
}

/// #520 - a course registered after the update picks up the new default.
#[test]
fn jh_new_course_after_update_uses_new_default() {
    let (env, contract_id, token_id, admin, _sec_admin, _treasury, instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    let old_str = "COURSE-JH-520-OLD";
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, old_str, 1_000_000_000,
    );
    client.update_min_completion_ledgers(&admin, &250u32);
    let new_str = "COURSE-JH-520-NEW";
    register_and_approve_course(
        &env, &client, &token_id, &admin, &instructor, new_str, 1_000_000_000,
    );

    let old_course = client.get_course(&String::from_str(&env, old_str)).unwrap();
    let new_course = client.get_course(&String::from_str(&env, new_str)).unwrap();
    assert_eq!(old_course.min_completion_ledgers, 0);
    assert_eq!(new_course.min_completion_ledgers, 250);
}

/// #520 - only an admin can change the default; a rejected call leaves it
/// unchanged.
#[test]
fn jh_non_admin_cannot_update_min_completion_ledgers() {
    let (env, contract_id, _token_id, admin, _sec_admin, _treasury, _instructor) = setup();
    let client = SorobanLardContractClient::new(&env, &contract_id);
    client.update_min_completion_ledgers(&admin, &40u32);

    let stranger = Address::generate(&env);
    assert!(client
        .try_update_min_completion_ledgers(&stranger, &1u32)
        .is_err());
    assert_eq!(client.get_min_completion_ledgers(), 40);
}
