use super::*;
use std::sync::atomic::AtomicU32;

fn realtime_context() -> (WorkerContext, Arc<AtomicU32>) {
    let priority = Arc::new(AtomicU32::new(0));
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
    priority.store(63, Ordering::Relaxed);
    assert_eq!(context.priority_hint(), Some(63));
    assert_eq!(requested(&context), (63, 63));
    // The same context, cloned into the pool, sees the later write.
    priority.store(0, Ordering::Relaxed);
    assert_eq!(context.clone().priority_hint(), None);
}
