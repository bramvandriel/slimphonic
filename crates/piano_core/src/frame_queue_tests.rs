use crate::frame_queue::{FrameQueue, Overflow};

#[test]
fn events_come_out_in_the_order_pushed_and_only_when_due() {
    let mut q: FrameQueue<u32, 8> = FrameQueue::new(Overflow::Drop);
    assert!(q.is_empty() && q.next_frame().is_none());
    for (frame, item) in [(5, 50), (5, 51), (9, 90)] {
        assert_eq!(q.push(frame, item), None);
    }
    assert_eq!(q.next_frame(), Some(5));
    assert_eq!(q.pop_before(5), None, "due before 5 means not 5");
    assert_eq!(q.pop_before(6), Some((5, 50)));
    assert_eq!(q.pop_before(6), Some((5, 51)));
    assert_eq!(q.pop_before(6), None);
    assert_eq!(q.front(), Some((9, 90)));
    assert_eq!(q.pop(), Some((9, 90)));
    assert!(q.is_empty());
}

#[test]
fn a_full_queue_drops_the_newest_with_drop() {
    let mut q: FrameQueue<u32, 3> = FrameQueue::new(Overflow::Drop);
    for i in 0..5 {
        assert_eq!(q.push(u64::from(i), i), None);
    }
    let all: Vec<_> = std::iter::from_fn(|| q.pop()).collect();
    assert_eq!(all, [(0, 0), (1, 1), (2, 2)]);
}

#[test]
fn a_full_queue_folds_the_newest_into_the_last_with_fold() {
    let mut q: FrameQueue<u32, 3> = FrameQueue::new(Overflow::Fold);
    for i in 0..5 {
        assert_eq!(q.push(u64::from(i), i), None);
    }
    let all: Vec<_> = std::iter::from_fn(|| q.pop()).collect();
    assert_eq!(all, [(0, 0), (1, 1), (2, 4)], "the last keeps its frame");
}

#[test]
fn a_full_queue_hands_the_newest_back_with_reject() {
    let mut q: FrameQueue<u32, 3> = FrameQueue::new(Overflow::Reject);
    for i in 0..3 {
        assert_eq!(q.push(u64::from(i), i), None);
    }
    assert_eq!(q.push(3, 3), Some(3));
    assert_eq!(q.pop(), Some((0, 0)));
    assert_eq!(q.push(4, 4), None, "a popped place is free again");
}

#[test]
fn the_queue_wraps_around_its_storage_and_clears() {
    let mut q: FrameQueue<u32, 4> = FrameQueue::new(Overflow::Drop);
    for i in 0..20u32 {
        assert_eq!(q.push(u64::from(i), i), None);
        assert_eq!(q.pop(), Some((u64::from(i), i)));
    }
    q.push(1, 1);
    q.push(2, 2);
    q.clear();
    assert!(q.is_empty() && q.pop().is_none());
}

#[test]
fn pushing_and_popping_allocate_nothing() {
    let mut q: FrameQueue<(f32, u8), 16> = FrameQueue::new(Overflow::Fold);
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    for i in 0..100u64 {
        q.push(i, (i as f32, 1));
        if i % 3 == 0 {
            q.pop();
        }
    }
    assert_eq!(events(), before);
}
