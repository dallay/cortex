use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::*;

#[tokio::test(flavor = "current_thread")]
async fn blocked_worker_keeps_runtime_responsive_and_defers_queued_preparation() {
    let capacity = Arc::new(tokio::sync::Semaphore::new(1));
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let ticks = Arc::new(AtomicUsize::new(0));
    let second_started = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let first_active = Arc::clone(&active);
    let first_max = Arc::clone(&max_active);
    let first = tokio::spawn(run_inference(Arc::clone(&capacity), move || {
        move || {
            let running = first_active.fetch_add(1, Ordering::SeqCst) + 1;
            first_max.fetch_max(running, Ordering::SeqCst);
            let _ = started_tx.send(());
            release_rx.recv().expect("release worker");
            first_active.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }
    }));
    tokio::time::timeout(Duration::from_secs(1), started_rx)
        .await
        .expect("worker startup watchdog")
        .expect("worker started");

    let release_ticks = Arc::clone(&ticks);
    let release_second = Arc::clone(&second_started);
    let releaser = std::thread::spawn(move || {
        let observation_started = Instant::now();
        let minimum_wait = observation_started + Duration::from_millis(50);
        let deadline = observation_started + Duration::from_secs(1);
        while Instant::now() < deadline
            && (release_ticks.load(Ordering::SeqCst) == 0 || Instant::now() < minimum_wait)
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let snapshot = (
            release_ticks.load(Ordering::SeqCst),
            release_second.load(Ordering::SeqCst),
        );
        let _ = release_tx.send(());
        snapshot
    });

    let second_active = Arc::clone(&active);
    let second_max = Arc::clone(&max_active);
    let second_started_flag = Arc::clone(&second_started);
    let second = tokio::spawn(run_inference(Arc::clone(&capacity), move || {
        second_started_flag.store(1, Ordering::SeqCst);
        move || {
            let running = second_active.fetch_add(1, Ordering::SeqCst) + 1;
            second_max.fetch_max(running, Ordering::SeqCst);
            second_active.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }
    }));
    let ticker_ticks = Arc::clone(&ticks);
    let ticker = tokio::spawn(async move {
        for _ in 0..10_000 {
            ticker_ticks.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
        }
    });

    ticker.await.expect("ticker");
    first
        .await
        .expect("first worker task")
        .expect("first worker");
    second
        .await
        .expect("second worker task")
        .expect("second worker");
    let (ticks_while_blocked, second_was_started) = releaser.join().expect("releaser");
    assert!(ticks_while_blocked > 0);
    assert_eq!(second_was_started, 0);
    assert_eq!(max_active.load(Ordering::SeqCst), 1);
}
