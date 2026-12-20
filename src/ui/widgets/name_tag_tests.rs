//! The name tag painter: a long name is cut, a person who is not there is grey.

use super::name_tag::{paint_name_tag, GONE_GREY};
use crate::collab::locks::Tag;
use crate::name_color;
use egui::Align2;

/// The text and the fill the tag painted.
fn painted(name: &str, hue: Option<u8>) -> (String, egui::Color32) {
    let tag = Tag {
        name: name.into(),
        hue,
        mine: false,
    };
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        paint_name_tag(
            ui.painter(),
            egui::pos2(10.0, 10.0),
            Align2::LEFT_TOP,
            &tag,
            "",
        );
    });
    let (mut text, mut fill) = (String::new(), egui::Color32::TRANSPARENT);
    for c in out.shapes {
        match c.shape {
            egui::Shape::Text(t) => text = t.galley.text().to_string(),
            egui::Shape::Rect(r) => fill = r.fill,
            _ => {}
        }
    }
    (text, fill)
}

#[test]
fn a_long_name_ends_in_an_ellipsis_and_a_person_who_is_gone_is_grey() {
    assert_eq!(painted("studio-pc", None).0, "studio-pc");
    let long = "a-very-long-computer-name-that-never-fits-a-tag-at-all";
    let (text, _) = painted(long, None);
    assert!(text.ends_with('…') && text.len() < long.len(), "{text}");
    assert_eq!(painted("x", None).1, egui::Color32::from_gray(GONE_GREY));
    assert_eq!(painted("x", Some(2)).1, name_color::person_color(2));
}
