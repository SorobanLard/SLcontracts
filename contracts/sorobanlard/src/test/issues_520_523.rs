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
