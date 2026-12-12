//! The Channels row: a pair of vertical peak meters (left, right) per track cabled to the
//! Bridge's owner, then the owner's own, each with its name under it. Peaks fall at 20 dB/s
//! and a hold line stays 1.5 s; both live in egui memory, per shown track.

use std::collections::HashMap;

use eframe::egui;

use crate::ui::effects_ui::SourcePicks;
use crate::ui::widgets::{level_bar, BarColour};

const BAR_WIDTH: f32 = 12.0;
const BAR_HEIGHT: f32 = 88.0;
const COLUMN_WIDTH: f32 = 56.0;
/// The room the references' separator takes.
const SEPARATOR_WIDTH: f32 = 8.0;
const RANGE_DBFS: (f32, f32) = (-60.0, 0.0);
const FALL_DB_PER_S: f32 = 20.0;
const HOLD_S: f64 = 1.5;
/// Green below -12 dBFS, yellow to -3, red above.
pub(super) const ZONES: [(f32, egui::Color32); 3] = [
    (RANGE_DBFS.0, egui::Color32::from_rgb(60, 190, 80)),
    (-12.0, egui::Color32::from_rgb(230, 200, 50)),
    (-3.0, egui::Color32::from_rgb(220, 60, 50)),
];

/// One shown track: what the row needs this frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChannelFeed {
    /// The track's id; `u64::MAX` for Master.
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) colour: egui::Color32,
    /// A reference track: listed first, a separator after the last one.
    pub(crate) reference: bool,
    /// Left, right: the latest post-fader peaks, dBFS.
    pub(crate) peaks: [f32; 2],
}

/// The reference tracks cabled to `owner` (through their computed edge) in their own order,
/// the other tracks in Mixer order, then the owner's own pair.
pub(crate) fn channel_feeds(
    picks: &SourcePicks,
    owner: crate::RouteTarget,
    owner_colour: egui::Color32,
) -> Vec<ChannelFeed> {
    let feed = |i: usize| {
        let t = &picks.tracks[i];
        let colour = t.color.unwrap_or(egui::Color32::from_gray(160));
        ChannelFeed {
            id: t.id,
            name: t.name.clone(),
            colour,
            reference: t.kind == crate::TrackKind::Reference,
            peaks: picks
                .levels
                .get(i)
                .copied()
                .unwrap_or([f32::NEG_INFINITY; 2]),
        }
    };
    let (mut feeds, others): (Vec<_>, Vec<_>) = (0..picks.tracks.len())
        .filter(|&i| picks.tracks[i].routes_to.contains(&owner))
        .map(feed)
        .partition(|f| f.reference);
    feeds.extend(others);
    feeds.extend(match owner {
        crate::RouteTarget::Master => Some(ChannelFeed {
            id: u64::MAX,
            name: "Master".into(),
            colour: owner_colour,
            reference: false,
            peaks: picks.master_levels,
        }),
        crate::RouteTarget::Track(id) => {
            picks
                .tracks
                .iter()
                .position(|t| t.id == id)
                .map(|i| ChannelFeed {
                    reference: false,
                    ..feed(i)
                })
        }
    });
    feeds
}

/// One side's bar level and hold line.
#[derive(Clone, Copy)]
struct Side {
    level: f32,
    held: f32,
    held_at: f64,
}

impl Side {
    fn advance(self, peak: f32, now: f64, dt: f32) -> Self {
        let level = peak.max(self.level - FALL_DB_PER_S * dt).max(RANGE_DBFS.0);
        if level >= self.held || now - self.held_at > HOLD_S {
            Side {
                level,
                held: level,
                held_at: now,
            }
        } else {
            Side { level, ..self }
        }
    }
}

const FLOOR: Side = Side {
    level: RANGE_DBFS.0,
    held: RANGE_DBFS.0,
    held_at: 0.0,
};

/// Every shown track's sides, and when they were last advanced.
#[derive(Clone, Default)]
struct Falls {
    last: Option<f64>,
    sides: HashMap<u64, [Side; 2]>,
}

/// A thin vertical line as tall as a bar, between the references and the song's channels.
fn draw_separator(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(SEPARATOR_WIDTH, BAR_HEIGHT),
        egui::Sense::hover(),
    );
    let colour = ui.visuals().widgets.noninteractive.bg_stroke.color;
    ui.painter().vline(
        rect.center().x,
        rect.y_range(),
        egui::Stroke::new(crate::theme::BORDER_WIDTH, colour),
    );
}

pub(super) fn draw(ui: &mut egui::Ui, feeds: &[ChannelFeed]) {
    let id = ui.id().with("channel_falls");
    let mut falls = ui.data(|d| d.get_temp::<Falls>(id)).unwrap_or_default();
    let now = ui.input(|i| i.time);
    let mut moving = false;
    let dt = falls.last.map_or(0.0, |t| (now - t).max(0.0)) as f32;
    falls.last = Some(now);
    falls.sides.retain(|k, _| feeds.iter().any(|f| f.id == *k));
    egui::ScrollArea::horizontal()
        .id_salt("channels_scroll")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, feed) in feeds.iter().enumerate() {
                    if i > 0 && feeds[i - 1].reference && !feed.reference {
                        draw_separator(ui);
                    }
                    let sides = falls.sides.entry(feed.id).or_insert([FLOOR; 2]);
                    ui.vertical(|ui| {
                        ui.set_width(COLUMN_WIDTH);
                        ui.horizontal(|ui| {
                            for (side, peak) in sides.iter_mut().zip(feed.peaks) {
                                *side = side.advance(peak, now, dt);
                                moving |= side.level > RANGE_DBFS.0 || side.held > RANGE_DBFS.0;
                                let hold = (side.held > RANGE_DBFS.0).then_some(side.held);
                                let size = egui::vec2(BAR_WIDTH, BAR_HEIGHT);
                                level_bar(
                                    ui,
                                    size,
                                    RANGE_DBFS,
                                    Some(side.level),
                                    hold,
                                    BarColour::Zones(&ZONES),
                                )
                                // not a text: a live level reading
                                .on_hover_text(format!("{:.1} dBFS", side.level));
                            }
                        });
                        let name = egui::RichText::new(&feed.name).small().color(feed.colour);
                        ui.add(egui::Label::new(name).truncate());
                    });
                }
            });
        });
    ui.data_mut(|d| d.insert_temp(id, falls));
    // Only a bar or a hold line still moving needs the next frame.
    if moving {
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
    }
}
