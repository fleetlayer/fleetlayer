use super::*;

#[test]
fn own_ids_are_short_plain_words() {
    assert!(check_client_id("order-17.b_2").is_ok());
    assert!(check_client_id("").is_err());
    assert!(check_client_id(&"a".repeat(65)).is_err());
    assert!(check_client_id("a b").is_err());
    assert!(check_client_id("ü").is_err());
}

#[test]
fn a_prune_three_hours_late_is_reported() {
    let h = 3600 * 1000;
    assert!(prune_problem(0, 0, 10 * h).is_empty(), "not watched here");
    assert!(prune_problem(0, h, 2 * h).is_empty(), "just started");
    assert_eq!(prune_problem(0, h, 5 * h).len(), 1, "never finished");
    assert!(prune_problem(4 * h, h, 5 * h).is_empty());
    assert_eq!(prune_problem(h, h, 5 * h).len(), 1);
}
