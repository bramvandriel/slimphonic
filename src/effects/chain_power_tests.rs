use super::*;

#[derive(Default)]
struct Counts {
    process: AtomicUsize,
    deliver: AtomicUsize,
    reset: AtomicUsize,
}

/// Halves the signal and counts every call it gets.
struct CountingEffect(Arc<Counts>);
impl Effect for CountingEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        self.0.process.fetch_add(1, Ordering::Relaxed);
        buffer.iter_mut().for_each(|s| *s *= 0.5);
    }
    fn deliver_pending_params(&mut self) {
        self.0.deliver.fetch_add(1, Ordering::Relaxed);
    }
    fn reset(&mut self) {
        self.0.reset.fetch_add(1, Ordering::Relaxed);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn chain_of(latencies: &[u32]) -> (EffectChain, Vec<Arc<Counts>>) {
    let chain = EffectChain::new();
    let mut counts = Vec::new();
    for latency in latencies {
        let c = Arc::new(Counts::default());
        let slot = EffectSlot::new(
            "Test".to_string(),
            PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(CountingEffect(c.clone())),
            None,
        );
        slot.store_latency(*latency);
        chain.edit(|slots| slots.push(slot));
        counts.push(c);
    }
    (chain, counts)
}

fn run(chain: &EffectChain, buffer: &mut [f32]) {
    let transport = crate::instrument::TransportInfo::default();
    let mut scratch = Vec::new();
    chain.process(
        buffer,
        2,
        48_000,
        &transport,
        0,
        InputLateness::NONE,
        &mut scratch,
        &mut |_, _| None,
    );
}

#[test]
fn a_chain_that_is_off_passes_the_buffer_untouched_and_calls_no_process() {
    // No latency: a latent slot would play its line (`bypass_latency_tests`).
    let (chain, counts) = chain_of(&[0, 0]);
    chain.set_enabled(false);
    let original = [0.25f32, -0.5, 0.75, 1.0];
    let mut buffer = original;
    run(&chain, &mut buffer);
    assert_eq!(buffer, original);
    for c in &counts {
        assert_eq!(c.process.load(Ordering::Relaxed), 0);
        assert_eq!(c.deliver.load(Ordering::Relaxed), 1, "params still arrive");
    }
    chain.set_enabled(true);
    run(&chain, &mut buffer);
    assert_eq!(buffer[0], 0.0625);
}

#[test]
fn a_chain_that_is_off_still_counts_every_slots_latency() {
    let (chain, _) = chain_of(&[10, 20]);
    let second = chain.snapshot()[1].id;
    assert_eq!(chain.total_latency_samples(), 30);
    assert_eq!(chain.latency_before_slot(second, 5), Some(15));
    chain.set_enabled(false);
    assert_eq!(chain.total_latency_samples(), 30);
    assert_eq!(chain.latency_before_slot(second, 5), Some(15));
}

#[test]
fn turning_a_chain_on_resets_each_slot_before_its_next_process() {
    let (chain, counts) = chain_of(&[0, 0]);
    let mut buffer = [1.0f32; 4];
    run(&chain, &mut buffer);
    assert!(counts.iter().all(|c| c.reset.load(Ordering::Relaxed) == 0));
    chain.set_enabled(false);
    run(&chain, &mut buffer);
    assert!(counts.iter().all(|c| c.reset.load(Ordering::Relaxed) == 0));
    chain.set_enabled(true);
    run(&chain, &mut buffer);
    run(&chain, &mut buffer);
    for c in &counts {
        assert_eq!(c.reset.load(Ordering::Relaxed), 1, "once, not every block");
        assert_eq!(c.process.load(Ordering::Relaxed), 3);
    }
}

#[test]
fn a_slot_that_is_skipped_or_frozen_leaves_no_stale_zuiver_readout() {
    let (chain, _) = chain_of(&[0]);
    let slot = chain.snapshot()[0].clone();
    let fresh = || {
        slot.readouts.set_zuiver(Some(Default::default()));
        assert!(slot.readouts.zuiver().is_some());
    };
    let mut buffer = [1.0f32; 4];
    fresh();
    run(&chain, &mut buffer);
    assert!(slot.readouts.zuiver().is_some(), "a running slot keeps it");
    slot.set_bypassed(true);
    run(&chain, &mut buffer);
    assert!(slot.readouts.zuiver().is_none(), "a bypassed slot");
    slot.set_bypassed(false);
    fresh();
    chain.skip_frozen_block();
    assert!(slot.readouts.zuiver().is_none(), "a frozen track");
    fresh();
    chain.set_enabled(false);
    run(&chain, &mut buffer);
    assert!(slot.readouts.zuiver().is_none(), "a chain that is off");
}

#[test]
fn apply_panic_resets_every_slot_while_the_chain_is_off() {
    let (chain, counts) = chain_of(&[0]);
    chain.set_enabled(false);
    chain.apply_panic(1);
    assert_eq!(counts[0].reset.load(Ordering::Relaxed), 1);
}
