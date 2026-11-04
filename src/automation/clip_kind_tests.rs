use super::*;
use crate::lane_owner::LaneOwner;
use crate::midi_clip::MidiAutomationTarget;

const MODES: [ClipMode; 3] = [ClipMode::Absolute, ClipMode::Add, ClipMode::Multiply];

fn piano_roll() -> LaneOwner {
    LaneOwner::MidiLane {
        midi_clip_id: 1,
        target: MidiAutomationTarget::ModWheel,
    }
}

#[test]
fn fits_refuses_tempo_add_and_adjust_modes_on_a_piano_roll_lane() {
    let lane = piano_roll();
    assert!(clip_fits(ClipDomain::Knob, ClipMode::Absolute, &lane));
    assert!(!clip_fits(ClipDomain::Knob, ClipMode::Add, &lane));
    assert!(!clip_fits(ClipDomain::Knob, ClipMode::Multiply, &lane));
    for mode in MODES {
        assert!(!clip_fits(ClipDomain::Tempo, mode, &lane), "{mode:?}");
    }
}

#[test]
fn fits_matches_the_domain_to_the_owner_and_refuses_tempo_add() {
    for mode in MODES {
        assert!(
            clip_fits(ClipDomain::Knob, mode, &LaneOwner::Track(0)),
            "{mode:?}"
        );
        assert!(
            !clip_fits(ClipDomain::Knob, mode, &LaneOwner::TempoRow),
            "{mode:?}"
        );
        assert!(
            !clip_fits(ClipDomain::Tempo, mode, &LaneOwner::Track(0)),
            "{mode:?}"
        );
    }
    assert!(clip_fits(
        ClipDomain::Tempo,
        ClipMode::Absolute,
        &LaneOwner::TempoRow
    ));
    assert!(clip_fits(
        ClipDomain::Tempo,
        ClipMode::Multiply,
        &LaneOwner::TempoRow
    ));
    assert!(!clip_fits(
        ClipDomain::Tempo,
        ClipMode::Add,
        &LaneOwner::TempoRow
    ));
}

#[test]
fn domain_and_mode_spellings_round_trip() {
    for mode in MODES {
        assert_eq!(ClipMode::from_project_str(mode.project_str()), Some(mode));
    }
    for domain in [ClipDomain::Knob, ClipDomain::Tempo] {
        assert_eq!(
            ClipDomain::from_project_str(domain.project_str()),
            Some(domain)
        );
    }
    assert_eq!(ClipMode::from_project_str("adjustment"), None);
}
