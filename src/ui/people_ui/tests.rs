//! The People pill and its list: the view over who is there and who holds what, and the pill,
//! the list and its two buttons through real frames.

use super::*;
use crate::app_locks_tests::{edit_song, edit_sound, plant_holders, rest_after, writer};
use crate::collab::locks::{self, Holding};
use crate::headless_frame::run_frame;
use crate::project::presence::{self, Person};
use crate::ui::panel_probe::find_text;
use test_tmp::TestDir;

type Holder = (PieceName, u64, &'static str);
type Row = (&'static str, Option<u8>, bool, Vec<PieceName>);

fn person(id: u64, hue: u8, label: &str) -> Person {
    Person {
        id,
        hue,
        label: label.into(),
    }
}

#[test]
fn the_list_has_me_first_then_each_person_once_by_name_with_their_pieces_in_the_songs_order() {
    use PieceName::{Master, Song};
    let (ann, bob) = (person(7, 3, "Ann"), person(6, 4, "Bob"));
    #[allow(clippy::type_complexity)]
    let cases: Vec<(&str, Vec<Person>, Vec<Holder>, Vec<Row>)> = vec![
        (
            "two windows of one person",
            vec![ann.clone(), ann.clone()],
            vec![],
            vec![
                ("Me", Some(1), true, vec![]),
                ("Ann", Some(3), false, vec![]),
            ],
        ),
        (
            "a holder who is not there any more",
            vec![],
            vec![(Master, 9, "Cy")],
            vec![
                ("Me", Some(1), true, vec![]),
                ("Cy", None, false, vec![Master]),
            ],
        ),
        (
            "by name, pieces in the song's order",
            vec![bob, ann],
            vec![(Master, 7, "Ann"), (Song, 7, "Ann")],
            vec![
                ("Me", Some(1), true, vec![]),
                ("Ann", Some(3), false, vec![Song, Master]),
                ("Bob", Some(4), false, vec![]),
            ],
        ),
    ];
    crate::settings::with_temp_config_home(|| {
        for (what, people, holders, expected) in cases {
            let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
            let save = &mut app.save;
            (save.presence.name, save.presence.hue) = ("Me".into(), Some(1));
            save.presence.people = people;
            for (piece, id, label) in holders {
                let label = label.to_string();
                save.locks.others.insert(piece, Holding { id, label });
            }
            let view = app.people_view();
            let seen: Vec<_> = view
                .iter()
                .map(|p| {
                    let pieces = p.pieces.iter().map(|piece| piece.piece).collect();
                    (p.name.as_str(), p.hue, p.mine, pieces)
                })
                .collect();
            assert_eq!(seen, expected, "{what}");
            assert_eq!(
                app.save.people_count(),
                view.len(),
                "{what}: the pill's count"
            );
        }
    });
}

#[test]
fn the_pill_shows_only_with_company_and_its_list_gives_a_piece_back_or_asks_to_take_one_over() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("people_ui");
        let (mut app, ids) = writer(&rig);
        let ctx = crate::fonts::context();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
        // A simulated clock: a tooltip waits on time, not on how busy the machine is.
        let clock = std::cell::Cell::new(0.0);
        let frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            clock.set(clock.get() + 0.1);
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(clock.get()),
                events,
                ..Default::default()
            };
            run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
        };
        let click = |app: &mut SlimphonicApp, at: egui::Pos2| {
            let press = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(at), press(true)]);
            frame(app, vec![press(false)]);
            frame(app, Vec::new());
            frame(app, Vec::new())
        };
        // The pieces my own lock file holds, read from disk.
        let held = |rig: &TestDir| {
            let mut files =
                locks::read(rig.path(), &mut Default::default(), &mut Default::default());
            let me = crate::settings::load_collaborator_id().unwrap();
            files.remove(&me).map_or(0, |mine| mine.held().count())
        };

        frame(&mut app, Vec::new());
        let alone = frame(&mut app, Vec::new());
        assert!(
            find_text(&alone.shapes, "People 1").is_none(),
            "alone: no pill"
        );

        // Mine: the Song and a Sound, both unsaved. Another there holds a Lane, one gone the Master.
        plant_holders(rig.path(), &[PieceName::Lane(ids.synth)], true);
        app.ui_time += presence::HEARTBEAT_SECS;
        app.presence_settled();
        edit_song(&mut app);
        edit_sound(&mut app, &ids);
        frame(&mut app, Vec::new());
        let shown = frame(&mut app, Vec::new());
        let pill = find_text(&shown.shapes, "People 3").expect("the pill counts three");
        let song_tag = find_text(&shown.shapes, &app.save.presence.name).expect("the Song's tag");
        assert!(
            song_tag.min.x > pill.max.x,
            "the Song's tag is last in the row"
        );
        let open = click(&mut app, pill.center());
        let give = find_text(&open.shapes, "Give back").expect("my pieces' button");
        assert!(find_text(&open.shapes, "Take over…").is_some());

        click(&mut app, give.center());
        assert_eq!(held(&rig), 2, "greyed while unsaved: nothing given back");
        ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
        // Hovering after the click: egui shows no tooltip for a click the pointer rests on.
        let aside = give.center() + egui::vec2(2.0, 0.0);
        frame(&mut app, vec![egui::Event::PointerMoved(aside)]);
        frame(&mut app, Vec::new());
        let hover = frame(&mut app, Vec::new());
        assert!(find_text(&hover.shapes, "Save the song first").is_some());

        app.save_project(crate::app_state::SaveTier::Full).unwrap();
        rest_after(&mut app, 1.0);
        let open = frame(&mut app, Vec::new());
        let give = find_text(&open.shapes, "Give back").unwrap();
        click(&mut app, give.center());
        assert_eq!(held(&rig), 1, "one piece given back, the other still held");

        let open = frame(&mut app, Vec::new());
        let take = find_text(&open.shapes, "Take over…").unwrap();
        click(&mut app, take.center());
        assert!(app.dialogs.take_over_question.is_some());
        let after = frame(&mut app, Vec::new());
        assert!(
            find_text(&after.shapes, "Give back").is_none(),
            "the list closed"
        );
        // A read-only window knows no holders: no pill.
        app.save.read_only = Some(presence::Seen::Open("elsewhere".into()));
        let read_only = frame(&mut app, Vec::new());
        assert!(find_text(&read_only.shapes, "People 3").is_none());
    });
}
