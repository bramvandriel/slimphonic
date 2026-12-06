use super::*;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;

/// Does nothing; `id` tells slots apart.
struct NullEffect;
impl Effect for NullEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Records, when dropped, whether either of the chain's locks was held.
struct DropProbe {
    chain: Arc<EffectChain>,
    locked_at_drop: Arc<AtomicBool>,
}
impl Effect for DropProbe {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
impl Drop for DropProbe {
    fn drop(&mut self) {
        let locked = self.chain.try_audio_slots().is_err()
            || self.chain.gui_slots.try_lock_ignore_poison().is_err();
        self.locked_at_drop.store(locked, Ordering::Relaxed);
    }
}

fn slot(processor: Box<dyn Effect>) -> Arc<EffectSlot> {
    EffectSlot::new(
        "Test".to_string(),
        PluginSource::Ladspa {
            path: PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        processor,
        None,
    )
}

fn ids(slots: &[Arc<EffectSlot>]) -> Vec<u64> {
    slots.iter().map(|s| s.id).collect()
}

fn assert_in_sync(chain: &EffectChain) {
    let audio = chain
        .try_audio_slots()
        .expect("nothing holds the audio lock");
    assert_eq!(ids(&chain.snapshot()), ids(&audio));
}

#[test]
fn the_mirror_and_the_audio_list_agree_after_add_remove_and_reorder() {
    let chain = EffectChain::new();
    let (a, b, c) = (
        slot(Box::new(NullEffect)),
        slot(Box::new(NullEffect)),
        slot(Box::new(NullEffect)),
    );
    chain.edit(|s| s.extend([a.clone(), b.clone(), c.clone()]));
    assert_in_sync(&chain);
    assert_eq!(ids(&chain.snapshot()), vec![a.id, b.id, c.id]);

    chain.edit(|s| {
        let moved = s.remove(0);
        s.insert(2, moved);
    });
    assert_in_sync(&chain);
    assert_eq!(ids(&chain.snapshot()), vec![b.id, c.id, a.id]);

    let removed = chain.edit(|s| s.remove(1));
    assert_eq!(removed.id, c.id);
    assert_in_sync(&chain);
    assert_eq!(ids(&chain.snapshot()), vec![b.id, a.id]);
}

/// While an `edit` closure runs (standing in for slow work, which must
/// never happen inside it anyway), the audio thread's `try_lock` keeps
/// succeeding: `slots` is taken only for the swap afterwards.
#[test]
fn edit_never_holds_the_audio_lock_while_its_closure_runs() {
    let chain = Arc::new(EffectChain::new());
    let in_closure = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let misses_in_closure = Arc::new(AtomicUsize::new(0));
    let tries_in_closure = Arc::new(AtomicUsize::new(0));
    let audio = {
        let (chain, in_closure, done) = (chain.clone(), in_closure.clone(), done.clone());
        let (misses, tries) = (misses_in_closure.clone(), tries_in_closure.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                let inside = in_closure.load(Ordering::Acquire);
                let missed = chain.try_audio_slots().is_err();
                // Only count a miss that began and ended inside the closure.
                if inside && in_closure.load(Ordering::Acquire) {
                    tries.fetch_add(1, Ordering::Relaxed);
                    if missed {
                        misses.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        })
    };
    let new_slot = slot(Box::new(NullEffect));
    chain.edit(|s| {
        in_closure.store(true, Ordering::Release);
        std::thread::sleep(std::time::Duration::from_millis(50));
        s.push(new_slot);
        in_closure.store(false, Ordering::Release);
    });
    done.store(true, Ordering::Release);
    audio.join().unwrap();
    assert!(
        tries_in_closure.load(Ordering::Relaxed) > 0,
        "the audio side really tried"
    );
    assert_eq!(misses_in_closure.load(Ordering::Relaxed), 0);
    assert_eq!(chain.try_audio_slots().unwrap().len(), 1);
}

#[test]
fn a_removed_slot_is_dropped_outside_every_chain_lock() {
    let chain = Arc::new(EffectChain::new());
    let locked_at_drop = Arc::new(AtomicBool::new(true));
    chain.edit(|s| {
        s.push(slot(Box::new(DropProbe {
            chain: chain.clone(),
            locked_at_drop: locked_at_drop.clone(),
        })))
    });
    let removed = chain.edit(|s| s.remove(0));
    drop(removed);
    assert!(!locked_at_drop.load(Ordering::Relaxed));

    // Even one discarded inside the closure: the audio list still holds
    // it until `edit` drops that list after releasing the lock.
    locked_at_drop.store(true, Ordering::Relaxed);
    chain.edit(|s| {
        s.push(slot(Box::new(DropProbe {
            chain: chain.clone(),
            locked_at_drop: locked_at_drop.clone(),
        })))
    });
    chain.edit(|s| {
        s.remove(0);
    });
    assert!(!locked_at_drop.load(Ordering::Relaxed));
}
