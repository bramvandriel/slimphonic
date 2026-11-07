use super::*;

fn realtime_context() -> (WorkerContext, Arc<CallbackPriority>) {
    let priority = Arc::new(CallbackPriority::default());
    let context = WorkerContext::new(
        1,
        WorkerContextKind::Realtime {
            priority: priority.clone(),
        },
    );
    (context, priority)
}

/// What `join` would ask on both tiers for an `AudioWorker`.
fn requested(context: &WorkerContext) -> (i32, u32) {
    RtRole::AudioWorker.requested_priority(context.priority_hint())
}

#[test]
fn a_zero_priority_hint_uses_the_role_constants() {
    let (context, _) = realtime_context();
    assert_eq!(context.priority_hint(), None);
    assert_eq!(
        requested(&context),
        RtRole::AudioWorker.requested_priority(None)
    );
    assert_eq!(
        WorkerContext::new(2, WorkerContextKind::Test).priority_hint(),
        None
    );
}

#[test]
fn a_set_priority_hint_is_requested_exactly() {
    let (context, priority) = realtime_context();
    priority.settle(63);
    assert_eq!(context.priority_hint(), Some(63));
    assert_eq!(requested(&context), (63, 63));
    // The same context, cloned into the pool, sees the later write.
    priority.settle(0);
    assert_eq!(context.clone().priority_hint(), None);
}

#[test]
fn a_settled_hint_is_requested_exactly_on_rejoin() {
    let (context, priority) = realtime_context();
    // Before the callback settles, a joining worker asks the role constants.
    assert_eq!(priority.state(), CallbackPriorityState::Pending);
    assert_eq!(
        requested(&context),
        RtRole::AudioWorker.requested_priority(None)
    );
    // The same context, republished under a newer generation, asks the settled value on
    // both tiers; the pool holds a clone sharing the one hint.
    let rejoin = WorkerContext::new(2, context.kind.clone());
    priority.settle(20);
    assert_eq!(priority.state(), CallbackPriorityState::Known(20));
    assert_eq!(requested(&rejoin), (20, 20));
    priority.settle(0);
    assert_eq!(priority.state(), CallbackPriorityState::NotRealtime);
    assert_eq!(rejoin.priority_hint(), None);
}
