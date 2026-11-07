//! A Pulse source's volume as a gain in dB over its *base volume* (PipeWire's 0 dB point),
//! the unit a recording dialog can show: the system's own 100 % is often +60 dB on an
//! internal microphone codec. One short blocking Pulse session per call, so these run on a
//! worker, never the GUI thread (`app_inputs.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libpulse_binding as pulse;
use pulse::callbacks::ListResult;
use pulse::volume::{ChannelVolumes, Volume, VolumeDB};

use super::pulse_input::{iterate_until, with_pulse_context};
use crate::audio_input::SourceGain;

/// The lowest gain the dialog offers.
const MIN_GAIN_DB: f32 = -20.0;
/// The highest gain the dialog offers (less when the hardware stops sooner).
const MAX_GAIN_DB: f32 = 30.0;
const NO_SERVER: &str = "no sound server answered";

/// The gain of a source whose volume reads `volume_db` (dB, from the full scale), against a
/// base volume of `base_db` and a hardware maximum of `max_db`.
fn gain_from_db(volume_db: f64, base_db: f64, max_db: f64) -> SourceGain {
    let hardware_max = ((max_db - base_db) as f32).max(0.0);
    SourceGain {
        db: (volume_db - base_db) as f32,
        min_db: MIN_GAIN_DB,
        max_db: MAX_GAIN_DB.min(hardware_max),
    }
}

/// Volume, base volume and channel layout of one source.
struct SourceVolume {
    volume: ChannelVolumes,
    base: Volume,
}

fn db_of(volume: Volume) -> f64 {
    VolumeDB::from(volume).0
}

fn read_volume(name: &str) -> Result<SourceVolume, String> {
    with_pulse_context("SlimphonicInputGain", |mainloop, context| {
        let found: Rc<RefCell<Option<SourceVolume>>> = Rc::new(RefCell::new(None));
        let done = Rc::new(Cell::new(false));
        let (cb_found, cb_done) = (found.clone(), done.clone());
        let _op = context
            .introspect()
            .get_source_info_by_name(name, move |result| match result {
                ListResult::Item(info) => {
                    *cb_found.borrow_mut() = Some(SourceVolume {
                        volume: info.volume,
                        base: info.base_volume,
                    });
                }
                ListResult::End | ListResult::Error => cb_done.set(true),
            });
        iterate_until(mainloop, &done);
        let result = found.borrow_mut().take();
        result.ok_or_else(|| format!("the source \"{name}\" has no volume"))
    })
    .unwrap_or_else(|| Err(NO_SERVER.to_string()))
}

/// `pulse_name`'s volume in dB over its base volume, with the range the dialog offers.
pub(crate) fn source_gain(pulse_name: &str) -> Result<SourceGain, String> {
    let v = read_volume(pulse_name)?;
    let channels = v.volume.len().max(1) as f64;
    let mean_db = v.volume.get().iter().map(|c| db_of(*c)).sum::<f64>() / channels;
    if !mean_db.is_finite() {
        // Muted: no dB to show; the dialog sits at the bottom of its range.
        return Ok(gain_from_db(
            db_of(v.base) + f64::from(MIN_GAIN_DB),
            db_of(v.base),
            db_of(Volume::NORMAL),
        ));
    }
    Ok(gain_from_db(mean_db, db_of(v.base), db_of(Volume::NORMAL)))
}

/// Sets every channel of `pulse_name` to `db` over its base volume (at most the hardware's own
/// maximum).
pub(crate) fn set_source_gain(pulse_name: &str, db: f32) -> Result<(), String> {
    let v = read_volume(pulse_name)?;
    // The dialog's knob keeps to its range; only the hardware's own maximum limits a set, so a
    // volume read back (the system's +60 dB) can be put back as it was.
    let hardware_max = db_of(Volume::NORMAL) - db_of(v.base);
    let target = Volume::from(VolumeDB(db_of(v.base) + f64::from(db).min(hardware_max)));
    let mut volume = v.volume;
    for channel in volume.get_mut() {
        *channel = target;
    }
    with_pulse_context("SlimphonicInputGain", |mainloop, context| {
        let ok = Rc::new(Cell::new(None));
        let done = Rc::new(Cell::new(false));
        let (cb_ok, cb_done) = (ok.clone(), done.clone());
        let _op = context.introspect().set_source_volume_by_name(
            pulse_name,
            &volume,
            Some(Box::new(move |success| {
                cb_ok.set(Some(success));
                cb_done.set(true);
            })),
        );
        iterate_until(mainloop, &done);
        match ok.get() {
            Some(true) => Ok(()),
            Some(false) => Err(format!(
                "the system refused to set the volume of \"{pulse_name}\""
            )),
            None => Err("the sound server did not answer".to_string()),
        }
    })
    .unwrap_or_else(|| Err(NO_SERVER.to_string()))
}

/// The Pulse source whose description is `description`: how a JACK source (named by its
/// client, which is the description) finds its volume control.
pub(crate) fn pulse_source_name_for_description(description: &str) -> Option<String> {
    with_pulse_context("SlimphonicInputGain", |mainloop, context| {
        let found: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let done = Rc::new(Cell::new(false));
        let (cb_found, cb_done) = (found.clone(), done.clone());
        let wanted = description.to_string();
        let _op = context
            .introspect()
            .get_source_info_list(move |result| match result {
                ListResult::Item(info) => {
                    if info.description.as_deref() == Some(wanted.as_str()) {
                        if let Some(name) = &info.name {
                            cb_found
                                .borrow_mut()
                                .get_or_insert_with(|| name.to_string());
                        }
                    }
                }
                ListResult::End | ListResult::Error => cb_done.set(true),
            });
        iterate_until(mainloop, &done);
        let result = found.borrow_mut().take();
        result
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_is_volume_minus_base_in_db() {
        // The internal mic: the server's 100 % is 0 dB and the base volume -60 dB.
        let g = gain_from_db(0.0, -60.0, 0.0);
        assert_eq!(g.db, 60.0);
        let g = gain_from_db(-60.0, -60.0, 0.0);
        assert_eq!(g.db, 0.0);
        let g = gain_from_db(-57.0, -60.0, 0.0);
        assert!((g.db - 3.0).abs() < 1e-6);
    }

    #[test]
    fn the_range_is_minus_20_to_plus_30_clamped_to_the_hardware() {
        let wide = gain_from_db(-60.0, -60.0, 0.0);
        assert_eq!((wide.min_db, wide.max_db), (-20.0, 30.0));
        let narrow = gain_from_db(-12.0, -12.0, 0.0);
        assert_eq!((narrow.min_db, narrow.max_db), (-20.0, 12.0));
        // A base above the hardware maximum still offers 0 dB, never a negative top.
        let odd = gain_from_db(0.0, 3.0, 0.0);
        assert_eq!(odd.max_db, 0.0);
    }

    /// Reads the internal microphone's gain, sets 0 dB, reads it back and restores it. Silent;
    /// changes the system volume of the source for a second.
    #[test]
    #[ignore = "changes the system microphone volume; SLIMPHONIC_PULSE_LIVE=1"]
    fn live_internal_mic_gain_reads_and_restores() {
        if std::env::var("SLIMPHONIC_PULSE_LIVE").is_err() {
            return;
        }
        let name = "alsa_input.pci-0000_06_00.6.analog-stereo";
        let before = source_gain(name).expect("read the gain");
        set_source_gain(name, 0.0).expect("set 0 dB");
        let after = source_gain(name).expect("read back");
        // Restore first, so a failed assert leaves the volume as it was.
        set_source_gain(name, before.db).expect("restore");
        let restored = source_gain(name).expect("read restored");
        println!(
            "[gain] before {:+.1} dB, after {:+.1} dB, restored {:+.1} dB",
            before.db, after.db, restored.db
        );
        assert!(after.db.abs() < 0.5, "0 dB read back as {}", after.db);
        assert!((restored.db - before.db).abs() < 0.5);
    }
}
