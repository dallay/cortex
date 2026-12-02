use huginn_core::{FollowUpQueue, SteeringQueue};

#[test]
fn follow_up_queue_is_fifo_independent_and_closes_when_drained() {
    let follow_up = FollowUpQueue::default();
    let steering = SteeringQueue::default();
    steering.push("steer now").unwrap();
    follow_up.begin_operation().unwrap();
    follow_up.push("follow-up one").unwrap();
    follow_up.push("follow-up two").unwrap();

    assert_eq!(follow_up.next_or_close(), Some("follow-up one".into()));
    assert_eq!(follow_up.next_or_close(), Some("follow-up two".into()));
    assert_eq!(follow_up.next_or_close(), None);
    assert!(follow_up.push("outside an operation").is_err());
    assert_eq!(steering.take(), vec!["steer now"]);
}

#[test]
fn cancellation_returns_pending_follow_ups_and_closes_the_operation() {
    let queue = FollowUpQueue::default();
    queue.begin_operation().unwrap();
    queue.push("first").unwrap();
    queue.push("second").unwrap();

    assert_eq!(queue.cancel_and_drain(), vec!["first", "second"]);
    assert!(queue.push("must remain in the composer").is_err());
    queue.begin_operation().unwrap();
    assert_eq!(queue.next_or_close(), None);
}

#[test]
fn queue_limits_reject_without_replacing_pending_messages() {
    let queue = FollowUpQueue::default();
    queue.begin_operation().unwrap();

    assert!(queue.push(" \n ").is_err());
    assert!(queue.push(&"é".repeat(2049)).is_err());
    for index in 0..8 {
        queue.push(&format!("message-{index}")).unwrap();
    }
    assert!(queue.push("ninth message").is_err());
    assert_eq!(
        queue.cancel_and_drain(),
        (0..8)
            .map(|index| format!("message-{index}"))
            .collect::<Vec<_>>()
    );
}

#[test]
fn steering_drain_closes_the_old_turn_and_prevents_stale_delivery() {
    let queue = SteeringQueue::default();
    queue.begin_turn().unwrap();
    queue.push("late steering").unwrap();

    assert_eq!(queue.finish_turn(), vec!["late steering"]);
    assert!(queue.push("must not leak").is_err());

    queue.begin_turn().unwrap();
    queue.push("fresh steering").unwrap();
    assert_eq!(queue.take(), vec!["fresh steering"]);
    assert!(queue.finish_turn().is_empty());
}
