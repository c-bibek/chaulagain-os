// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Bounded restarts.

mod support;

use std::cell::Cell;
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_session::restart_policy::{Limits, RestartPolicy};
use support::{run_for, run_until};

fn policy(limits: Limits) -> (RestartPolicy, Rc<Cell<i32>>) {
    let restarts = Rc::new(Cell::new(0));
    let counted = restarts.clone();
    (RestartPolicy::with_limits("test", move || counted.set(counted.get() + 1), limits), restarts)
}

fn limits(max_restarts: i32, stable_uptime_ms: i64, delay_ms: i32, backoff_ms: i32) -> Limits {
    Limits { max_restarts, stable_uptime_ms, delay_ms, backoff_ms }
}

#[test]
fn gives_up_after_the_limit() {
    let event_loop = EventLoop::new().unwrap();
    let (policy, restarts) = policy(limits(3, 60000, 10, 10));
    policy.started();
    for i in 0..3 {
        policy.exited(1, true);
        assert!(policy.is_pending());
        assert!(run_until(&event_loop, || restarts.get() == i + 1, 5000));
        policy.started();
    }
    policy.exited(1, true);
    assert!(!policy.is_pending());
    assert!(policy.has_given_up());
}

#[test]
fn backs_off() {
    let event_loop = EventLoop::new().unwrap();
    let (policy, restarts) = policy(limits(5, 60000, 50, 200));
    policy.started();
    policy.exited(1, true);
    assert!(run_until(&event_loop, || restarts.get() == 1, 5000));
    policy.started();
    policy.exited(1, true);
    run_for(&event_loop, 150);
    assert_eq!(restarts.get(), 1);
    assert!(run_until(&event_loop, || restarts.get() == 2, 5000));
}

#[test]
fn stable_uptime_resets_the_count() {
    let event_loop = EventLoop::new().unwrap();
    let (policy, restarts) = policy(limits(1, 100, 10, 10));
    policy.started();
    policy.exited(1, true);
    assert!(run_until(&event_loop, || restarts.get() == 1, 5000));
    policy.started();
    run_for(&event_loop, 150);
    policy.exited(1, true);
    assert!(run_until(&event_loop, || restarts.get() == 2, 5000));
    assert!(!policy.has_given_up());
}

#[test]
fn stop_cancels_a_pending_restart() {
    let event_loop = EventLoop::new().unwrap();
    let (policy, restarts) = policy(limits(5, 60000, 50, 10));
    policy.started();
    policy.exited(0, false);
    policy.stop();
    run_for(&event_loop, 100);
    assert_eq!(restarts.get(), 0);
    policy.exited(0, false);
    assert!(!policy.is_pending());
}

#[test]
fn an_exit_while_a_restart_is_pending_is_ignored() {
    let event_loop = EventLoop::new().unwrap();
    let (policy, restarts) = policy(limits(5, 60000, 30, 10));
    policy.started();
    policy.exited(1, false);
    policy.exited(1, false);
    assert!(run_until(&event_loop, || restarts.get() == 1, 5000));
    run_for(&event_loop, 100);
    assert_eq!(restarts.get(), 1);
}
